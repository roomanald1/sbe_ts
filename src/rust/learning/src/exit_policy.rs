//! Point-in-time replay for Learning-owned profit-protection policy selection.
//!
//! This module deliberately fails closed: observations missing the effective
//! baseline parameters, executable quote path, fee data, or observation time
//! are excluded. The persisted live path is sampled (typically once per
//! minute after exit), so trigger timing is approximate at quote cadence. A
//! caller must wire it into profile generation and only publish a selected
//! profile when `select_exit_policy` returns `Some`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MIN_OBSERVATIONS: usize = 40;
const MIN_TRAIN_OBSERVATIONS: usize = 30;
const MIN_VALIDATION_OBSERVATIONS: usize = 10;
const MIN_VALIDATION_GAIN_PERCENT: f64 = 0.02;
const MAX_VALIDATION_LOSS_PERCENT: f64 = 0.01;
const MAX_VALIDATION_NEGATIVE_DIFFERENCE_RATE: f64 = 0.60;
const MIN_VALIDATION_TENTH_PERCENTILE_DIFFERENCE_PERCENT: f64 = -0.25;
const MIN_VALIDATION_WORST_DIFFERENCE_PERCENT: f64 = -0.50;
const MAX_CANDIDATES_PER_PARAMETER: usize = 16;
const MIN_POST_EXIT_PATH_SAMPLES: usize = 10;
const MIN_HORIZON_COVERAGE_PERCENT: u64 = 80;
const MAX_POST_EXIT_PATH_GAP_PERCENT: u64 = 20;
// AutoTrader persists post-exit observations at 60s and declares a 120s
// maximum gap; pre-exit replay remains subject to the 1s executable-path rule.
const MAX_DURABLE_POST_EXIT_SAMPLE_GAP_MS: u64 = 120_000;
const MAX_COUNTERFACTUAL_EXIT_FEE_RATE: f64 = 0.1;
const MS_PER_DAY: f64 = 86_400_000.0;

const ACTIVATION_KEY: &str = "profit_protection_activation_percent";
const GIVEBACK_KEY: &str = "profit_protection_giveback_percent";
const MINIMUM_LOCK_KEY: &str = "profit_protection_minimum_lock_percent";
const TRAILING_ACTIVATION_KEY: &str = "trailing_activation_percent";
const TRAILING_DISTANCE_KEY: &str = "trailing_distance_percent";
const BREAKEVEN_ACTIVATION_KEY: &str = "breakeven_activation_percent";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProfitProtectionParameters {
    pub stop_loss_percent: f64,
    pub take_profit_percent: f64,
    pub activation_percent: f64,
    pub giveback_percent: f64,
    pub minimum_lock_percent: f64,
    pub trailing_activation_percent: Option<f64>,
    pub trailing_distance_percent: Option<f64>,
    pub breakeven_activation_percent: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct ExitPolicyEvidence {
    pub profile_id: Option<String>,
    pub profile_version: Option<u64>,
    pub as_of_ms: u64,
    pub sample_count: usize,
    pub training_count: usize,
    pub validation_count: usize,
    pub baseline_validation_mean_percent: f64,
    pub selected_validation_mean_percent: f64,
    pub validation_gain_percent: f64,
    pub validation_positive_rate: f64,
    pub validation_negative_difference_rate: f64,
    pub validation_tenth_percentile_difference_percent: f64,
    pub validation_worst_difference_percent: f64,
    pub stop_loss_percent: f64,
    pub take_profit_percent: f64,
    pub parameters: ProfitProtectionParameters,
    pub maximum_holding_duration_ms: Option<u64>,
    pub metrics: strategy::ExitPolicyMetricReport,
}

#[derive(Clone, Debug)]
pub(crate) struct ReplayObservation {
    event_id: String,
    exit_timestamp_ms: u64,
    observed_at_ms: u64,
    direction: f64,
    entry_price: f64,
    quantity: f64,
    entry_fees: f64,
    initial_risk_quote: Option<f64>,
    initial_risk_currency: Option<String>,
    quote_currency: Option<String>,
    fx_path: Option<BTreeMap<u64, FxQuote>>,
    market_regime: Option<String>,
    entry_timestamp_ms: Option<u64>,
    maximum_holding_duration_days: Option<f64>,
    profile_id: Option<String>,
    profile_version: Option<u64>,
    initial_entry_notional_quote: Option<f64>,
    entry_fill_timing: Option<Vec<EntryFillTiming>>,
    execution_costs_complete: bool,
    counterfactual_exit_fee_attribution: CounterfactualExitFeeAttribution,
    gross_executable_mfe_percent: f64,
    gross_executable_mae_percent: f64,
    net_executable_mfe_percent: f64,
    net_executable_mae_percent: f64,
    measured_slippage_quote: Option<f64>,
    measured_slippage_currency: Option<String>,
    independent_reconciliation_complete: bool,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    baseline: ProfitProtectionParameters,
    #[allow(dead_code)]
    actual_exit_net_return_percent: f64,
    #[allow(dead_code)]
    exit_reason: String,
    path: Vec<Quote>,
}

pub(crate) fn unique_replay_observation_count(samples: &[ReplayObservation]) -> usize {
    samples
        .iter()
        .map(|sample| sample.event_id.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

#[derive(Clone, Debug)]
struct EntryFillTiming {
    timestamp_ms: u64,
    notional_quote: f64,
}

#[derive(Clone, Copy, Debug)]
struct Quote {
    timestamp_ms: u64,
    bid: f64,
    ask: f64,
}

#[derive(Clone, Copy, Debug)]
struct FxQuote {
    timestamp_ms: u64,
    bid: f64,
    ask: f64,
    freshness_max_age_ms: u64,
}

#[derive(Clone, Debug)]
struct CounterfactualExitFeeAttribution {
    rate_by_timestamp: BTreeMap<u64, f64>,
    fee_currency_by_timestamp: BTreeMap<u64, String>,
    quote_currency: String,
    fx_rate_to_quote_by_timestamp: BTreeMap<u64, Option<f64>>,
}

#[derive(Clone, Copy, Debug)]
struct CandidateScore {
    parameters: ProfitProtectionParameters,
    maximum_holding_duration_days: Option<f64>,
    training_mean: f64,
    training_risk_adjusted: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct CandidateTrainingScore {
    mean: f64,
    risk_adjusted: Option<f64>,
}

#[derive(Clone, Copy)]
enum ExitPolicyDimension {
    StopLoss,
    TakeProfit,
    Activation,
    Giveback,
    MinimumLock,
    TrailingActivation,
    TrailingDistance,
    BreakevenActivation,
}

impl ExitPolicyDimension {
    const ALL: [Self; 8] = [
        Self::StopLoss,
        Self::TakeProfit,
        Self::Activation,
        Self::Giveback,
        Self::MinimumLock,
        Self::TrailingActivation,
        Self::TrailingDistance,
        Self::BreakevenActivation,
    ];

    fn parameter_key(self) -> &'static str {
        match self {
            Self::StopLoss => "stop_loss_percent",
            Self::TakeProfit => "take_profit_percent",
            Self::Activation => ACTIVATION_KEY,
            Self::Giveback => GIVEBACK_KEY,
            Self::MinimumLock => MINIMUM_LOCK_KEY,
            Self::TrailingActivation => TRAILING_ACTIVATION_KEY,
            Self::TrailingDistance => TRAILING_DISTANCE_KEY,
            Self::BreakevenActivation => BREAKEVEN_ACTIVATION_KEY,
        }
    }
}

#[derive(Clone, Copy)]
struct ParameterGrid {
    min: f64,
    max: f64,
    step: f64,
}

fn policy_parameter_grids(strategy: strategy::Strategy) -> BTreeMap<&'static str, ParameterGrid> {
    strategy
        .parameter_specs()
        .into_iter()
        .filter_map(|spec| {
            let key = match spec.key.as_str() {
                "stop_loss_percent"
                | "take_profit_percent"
                | ACTIVATION_KEY
                | GIVEBACK_KEY
                | MINIMUM_LOCK_KEY
                | TRAILING_ACTIVATION_KEY
                | TRAILING_DISTANCE_KEY
                | BREAKEVEN_ACTIVATION_KEY => spec.key.as_str(),
                _ => return None,
            };
            Some((
                key,
                ParameterGrid {
                    min: spec.min,
                    max: spec.max,
                    step: spec.step,
                },
            ))
        })
        .collect()
}

fn grid_contains(grid: ParameterGrid, value: f64) -> bool {
    let boundary_tolerance = grid.step.abs().max(1.0) * 1e-9;
    if !value.is_finite()
        || !grid.min.is_finite()
        || !grid.max.is_finite()
        || !grid.step.is_finite()
        || grid.min > grid.max
        || grid.step <= 0.0
        || value < grid.min - boundary_tolerance
        || value > grid.max + boundary_tolerance
    {
        return false;
    }
    let step_position = (value - grid.min) / grid.step;
    step_position.is_finite() && (step_position - step_position.round()).abs() <= 1e-6
}

fn snap_to_grid(grid: ParameterGrid, value: f64) -> Option<f64> {
    if !value.is_finite()
        || !grid.min.is_finite()
        || !grid.max.is_finite()
        || !grid.step.is_finite()
        || grid.min > grid.max
        || grid.step <= 0.0
    {
        return None;
    }
    let intervals = (grid.max - grid.min) / grid.step;
    let nearest_interval = intervals.round();
    let maximum_step = if (intervals - nearest_interval).abs() <= 1e-9 {
        nearest_interval
    } else {
        intervals.floor()
    };
    let step_position = ((value - grid.min) / grid.step).round();
    if !maximum_step.is_finite() || !step_position.is_finite() {
        return None;
    }
    let value = grid.min + step_position.clamp(0.0, maximum_step) * grid.step;
    let boundary_tolerance = grid.step.abs().max(1.0) * 1e-9;
    let value = if value > grid.max && value - grid.max <= boundary_tolerance {
        grid.max
    } else {
        value
    };
    grid_contains(grid, value).then_some(value)
}

fn valid_policy_parameters_with_grids(
    parameters: ProfitProtectionParameters,
    grids: &BTreeMap<&'static str, ParameterGrid>,
) -> bool {
    valid_policy_parameters(parameters)
        && [
            ("stop_loss_percent", parameters.stop_loss_percent),
            ("take_profit_percent", parameters.take_profit_percent),
            (ACTIVATION_KEY, parameters.activation_percent),
            (GIVEBACK_KEY, parameters.giveback_percent),
            (MINIMUM_LOCK_KEY, parameters.minimum_lock_percent),
        ]
        .into_iter()
        .all(|(key, value)| {
            grids
                .get(key)
                .is_none_or(|grid| grid_contains(*grid, value))
        })
        && [
            (
                TRAILING_ACTIVATION_KEY,
                parameters.trailing_activation_percent,
            ),
            (TRAILING_DISTANCE_KEY, parameters.trailing_distance_percent),
            (
                BREAKEVEN_ACTIVATION_KEY,
                parameters.breakeven_activation_percent,
            ),
        ]
        .into_iter()
        .all(|(key, value)| {
            value.is_none_or(|value| {
                grids
                    .get(key)
                    .is_some_and(|grid| grid_contains(*grid, value))
            })
        })
}

fn valid_candidate_policy_parameters(
    candidate: ProfitProtectionParameters,
    baseline: ProfitProtectionParameters,
    grids: &BTreeMap<&'static str, ParameterGrid>,
) -> bool {
    valid_policy_parameters_with_grids(candidate, grids)
        && [
            (
                "stop_loss_percent",
                candidate.stop_loss_percent,
                baseline.stop_loss_percent,
            ),
            (
                "take_profit_percent",
                candidate.take_profit_percent,
                baseline.take_profit_percent,
            ),
            (
                ACTIVATION_KEY,
                candidate.activation_percent,
                baseline.activation_percent,
            ),
            (
                GIVEBACK_KEY,
                candidate.giveback_percent,
                baseline.giveback_percent,
            ),
            (
                MINIMUM_LOCK_KEY,
                candidate.minimum_lock_percent,
                baseline.minimum_lock_percent,
            ),
        ]
        .into_iter()
        .all(|(key, candidate_value, baseline_value)| {
            grids.contains_key(key) || candidate_value == baseline_value
        })
        && [
            (
                TRAILING_ACTIVATION_KEY,
                candidate.trailing_activation_percent,
                baseline.trailing_activation_percent,
            ),
            (
                TRAILING_DISTANCE_KEY,
                candidate.trailing_distance_percent,
                baseline.trailing_distance_percent,
            ),
            (
                BREAKEVEN_ACTIVATION_KEY,
                candidate.breakeven_activation_percent,
                baseline.breakeven_activation_percent,
            ),
        ]
        .into_iter()
        .all(|(key, candidate_value, baseline_value)| {
            grids.contains_key(key) || candidate_value == baseline_value
        })
}

impl ProfitProtectionParameters {
    fn set(&mut self, dimension: ExitPolicyDimension, value: f64) {
        match dimension {
            ExitPolicyDimension::StopLoss => self.stop_loss_percent = value,
            ExitPolicyDimension::TakeProfit => self.take_profit_percent = value,
            ExitPolicyDimension::Activation => self.activation_percent = value,
            ExitPolicyDimension::Giveback => self.giveback_percent = value,
            ExitPolicyDimension::MinimumLock => self.minimum_lock_percent = value,
            ExitPolicyDimension::TrailingActivation => {
                self.trailing_activation_percent = Some(value);
            }
            ExitPolicyDimension::TrailingDistance => {
                self.trailing_distance_percent = Some(value);
            }
            ExitPolicyDimension::BreakevenActivation => {
                self.breakeven_activation_percent = Some(value);
            }
        }
    }
}

struct EmpiricalPolicyCandidates([Vec<f64>; 8]);

impl EmpiricalPolicyCandidates {
    fn values(&self, dimension: ExitPolicyDimension) -> &[f64] {
        match dimension {
            ExitPolicyDimension::StopLoss => &self.0[0],
            ExitPolicyDimension::TakeProfit => &self.0[1],
            ExitPolicyDimension::Activation => &self.0[2],
            ExitPolicyDimension::Giveback => &self.0[3],
            ExitPolicyDimension::MinimumLock => &self.0[4],
            ExitPolicyDimension::TrailingActivation => &self.0[5],
            ExitPolicyDimension::TrailingDistance => &self.0[6],
            ExitPolicyDimension::BreakevenActivation => &self.0[7],
        }
    }
}

fn median_baseline(samples: &[ReplayObservation]) -> Option<ProfitProtectionParameters> {
    let median = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values.get(values.len() / 2).copied()
    };
    let median_optional = |values: Vec<Option<f64>>| -> Option<Option<f64>> {
        if values.iter().any(Option::is_none) {
            return Some(None);
        }
        median(values.into_iter().flatten().collect()).map(Some)
    };
    Some(ProfitProtectionParameters {
        stop_loss_percent: median(
            samples
                .iter()
                .map(|sample| sample.stop_loss_percent)
                .collect(),
        )?,
        take_profit_percent: median(
            samples
                .iter()
                .map(|sample| sample.take_profit_percent)
                .collect(),
        )?,
        activation_percent: median(
            samples
                .iter()
                .map(|sample| sample.baseline.activation_percent)
                .collect(),
        )?,
        giveback_percent: median(
            samples
                .iter()
                .map(|sample| sample.baseline.giveback_percent)
                .collect(),
        )?,
        minimum_lock_percent: median(
            samples
                .iter()
                .map(|sample| sample.baseline.minimum_lock_percent)
                .collect(),
        )?,
        trailing_activation_percent: median_optional(
            samples
                .iter()
                .map(|s| s.baseline.trailing_activation_percent)
                .collect(),
        )?,
        trailing_distance_percent: median_optional(
            samples
                .iter()
                .map(|s| s.baseline.trailing_distance_percent)
                .collect(),
        )?,
        breakeven_activation_percent: median_optional(
            samples
                .iter()
                .map(|s| s.baseline.breakeven_activation_percent)
                .collect(),
        )?,
    })
}

fn empirical_policy_candidates(
    samples: &[ReplayObservation],
    grids: &BTreeMap<&'static str, ParameterGrid>,
) -> EmpiricalPolicyCandidates {
    let mut values: [Vec<f64>; 8] = std::array::from_fn(|_| Vec::new());
    for sample in samples {
        values[0].push(sample.stop_loss_percent);
        values[1].push(sample.take_profit_percent);
        values[2].push(sample.baseline.activation_percent);
        values[3].push(sample.baseline.giveback_percent);
        values[4].push(sample.baseline.minimum_lock_percent);
        values[5].extend(sample.baseline.trailing_activation_percent);
        values[6].extend(sample.baseline.trailing_distance_percent);
        values[7].extend(sample.baseline.breakeven_activation_percent);

        let mut peak = f64::NEG_INFINITY;
        for quote in &sample.path {
            let Some(net) = replay_quote_return(sample, quote) else {
                continue;
            };
            peak = peak.max(net);
            if net < 0.0 {
                values[0].push(-net);
            } else {
                values[1].push(net);
                values[2].push(net);
                values[4].push(net);
                values[5].push(net);
                values[7].push(net);
            }
            let giveback = peak - net;
            if giveback > 0.0 {
                values[3].push(giveback);
                values[6].push(giveback);
            }
        }
    }
    for (index, candidates) in values.iter_mut().enumerate() {
        candidates.retain(|value| {
            value.is_finite()
                && if index == 4 {
                    *value >= 0.0
                } else {
                    *value > 0.0
                }
        });
        let Some(grid) = grids
            .get(ExitPolicyDimension::ALL[index].parameter_key())
            .copied()
        else {
            candidates.clear();
            continue;
        };
        *candidates = candidates
            .iter()
            .filter_map(|value| snap_to_grid(grid, *value))
            .collect();
        candidates.sort_by(f64::total_cmp);
        candidates.dedup_by(|left, right| (*left - *right).abs() <= f64::EPSILON);
        if candidates.len() > MAX_CANDIDATES_PER_PARAMETER {
            let original = std::mem::take(candidates);
            let last = original.len() - 1;
            candidates.extend((0..MAX_CANDIDATES_PER_PARAMETER).map(|index| {
                let position = index * last / (MAX_CANDIDATES_PER_PARAMETER - 1);
                original[position]
            }));
            candidates.dedup_by(|left, right| (*left - *right).abs() <= f64::EPSILON);
        }
    }
    EmpiricalPolicyCandidates(values)
}

fn maximum_hold_duration_candidates(
    samples: &[ReplayObservation],
    strategy_name: &str,
) -> Vec<f64> {
    let Some((_, minimum, maximum, step)) = maximum_hold_days_spec(strategy_name) else {
        return Vec::new();
    };
    if samples.is_empty()
        || samples.iter().any(|sample| {
            sample.maximum_holding_duration_days.is_none() || sample.entry_timestamp_ms.is_none()
        })
    {
        return Vec::new();
    }
    let count =
        (((maximum - minimum) / step).floor() as usize + 1).min(MAX_CANDIDATES_PER_PARAMETER);
    let full_count = ((maximum - minimum) / step).floor() as usize + 1;
    if count == 0 || full_count == 0 {
        return Vec::new();
    }
    (0..count)
        .map(|index| {
            let source_index = if count == 1 {
                0
            } else {
                index * (full_count - 1) / (count - 1)
            };
            minimum + source_index as f64 * step
        })
        .filter(|days| valid_maximum_hold_days(strategy_name, *days))
        .collect()
}

fn baseline_maximum_hold_duration(samples: &[ReplayObservation]) -> Option<f64> {
    if samples.is_empty()
        || samples
            .iter()
            .any(|sample| sample.maximum_holding_duration_days.is_none())
    {
        return None;
    }
    let mut values = samples
        .iter()
        .filter_map(|sample| sample.maximum_holding_duration_days)
        .collect::<Vec<_>>();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

fn valid_policy_parameters(parameters: ProfitProtectionParameters) -> bool {
    [
        parameters.stop_loss_percent,
        parameters.take_profit_percent,
        parameters.activation_percent,
        parameters.giveback_percent,
        parameters.minimum_lock_percent,
    ]
    .into_iter()
    .all(|value| value.is_finite())
        && parameters.stop_loss_percent > 0.0
        && parameters.take_profit_percent > 0.0
        && parameters.activation_percent > 0.0
        && parameters.giveback_percent > 0.0
        && parameters.minimum_lock_percent >= 0.0
        && parameters.minimum_lock_percent <= parameters.activation_percent
        && parameters.trailing_activation_percent.is_some()
            == parameters.trailing_distance_percent.is_some()
        && [
            parameters.trailing_activation_percent,
            parameters.trailing_distance_percent,
            parameters.breakeven_activation_percent,
        ]
        .into_iter()
        .flatten()
        .all(|value| value.is_finite() && value > 0.0)
}

fn optional_enabled_policy_parameter(value: &Value) -> Option<Option<f64>> {
    match value.as_f64() {
        Some(value) if value.is_finite() && value == 0.0 => Some(None),
        Some(value) if value.is_finite() && value > 0.0 => Some(Some(value)),
        None => Some(None),
        _ => None,
    }
}

/// Assess empirical policy candidates against complete executable paths.
/// Candidate hold duration is evaluated only when every training sample has
/// a valid entry timestamp and captured profile duration in the catalog range.
#[cfg(test)]
pub(crate) fn select_exit_policy<'a, I>(
    observations: I,
    symbol: &str,
    strategy_name: &str,
    cutoff_timestamp_ms: u64,
) -> Option<ExitPolicyEvidence>
where
    I: IntoIterator<Item = &'a Value>,
{
    strategy::Strategy::from_name(strategy_name)?;
    let samples = observations
        .into_iter()
        .filter_map(|value| parse_observation(value, symbol, strategy_name, cutoff_timestamp_ms))
        .collect::<Vec<_>>();
    select_exit_policy_from_samples(samples, strategy_name)
}

pub(crate) fn parse_exit_policy_observation_for_profile(
    value: &Value,
    symbol: &str,
    strategy_name: &str,
    profile_id: &str,
    profile_version: u64,
    cutoff_timestamp_ms: u64,
) -> Option<ReplayObservation> {
    if value["symbol"].as_str() != Some(symbol)
        || value["strategy"].as_str() != Some(strategy_name)
        || !observation_matches_profile_version(value, profile_id, profile_version)
    {
        return None;
    }
    parse_observation(value, symbol, strategy_name, cutoff_timestamp_ms)
}

pub(crate) fn replay_observation_path_rows(sample: &ReplayObservation) -> usize {
    sample.path.len()
}

pub(crate) fn replay_observation_path_bytes(sample: &ReplayObservation) -> usize {
    sample
        .path
        .len()
        .saturating_mul(std::mem::size_of::<Quote>())
}

pub(crate) fn replay_observation_has_quote_currency_initial_risk(
    sample: &ReplayObservation,
) -> bool {
    sample.initial_risk_quote.is_some()
        && sample.initial_risk_currency == sample.quote_currency
        && sample.quote_currency.is_some()
}

pub(crate) fn quote_path_bytes_for_rows(rows: usize) -> usize {
    rows.saturating_mul(std::mem::size_of::<Quote>())
}

pub(crate) fn select_exit_policy_from_samples(
    mut samples: Vec<ReplayObservation>,
    strategy_name: &str,
) -> Option<ExitPolicyEvidence> {
    let policy_strategy = strategy::Strategy::from_name(strategy_name)?;
    samples.sort_by_key(|sample| (sample.exit_timestamp_ms, sample.observed_at_ms));
    let mut seen_event_ids = BTreeSet::new();
    samples.retain(|sample| seen_event_ids.insert(sample.event_id.clone()));
    if samples.len() < MIN_OBSERVATIONS {
        return None;
    }
    let parameter_grids = policy_parameter_grids(policy_strategy);

    // Reserve the newest chronological quarter as an untouched validation set.
    let validation_count = (samples.len() / 4).max(MIN_VALIDATION_OBSERVATIONS);
    let split = samples.len().checked_sub(validation_count)?;
    if split < MIN_TRAIN_OBSERVATIONS || samples.len() - split < MIN_VALIDATION_OBSERVATIONS {
        return None;
    }
    let (training, validation) = samples.split_at(split);
    let historical_baseline_score = baseline_score(training)?;
    let baseline_parameters = median_baseline(training)?;
    if !valid_policy_parameters_with_grids(baseline_parameters, &parameter_grids) {
        return None;
    }
    let baseline_hold_duration_days = baseline_maximum_hold_duration(training);
    let baseline_training_score =
        score_with_hold_duration(training, baseline_parameters, baseline_hold_duration_days)?;
    let mut best = CandidateScore {
        parameters: baseline_parameters,
        maximum_holding_duration_days: baseline_hold_duration_days,
        training_mean: baseline_training_score.mean,
        training_risk_adjusted: baseline_training_score.risk_adjusted,
    };
    let candidates = empirical_policy_candidates(training, &parameter_grids);
    let hold_duration_candidates = maximum_hold_duration_candidates(training, strategy_name);
    let mut improved = true;
    while improved {
        improved = false;
        for dimension in ExitPolicyDimension::ALL {
            if matches!(
                dimension,
                ExitPolicyDimension::TrailingActivation | ExitPolicyDimension::TrailingDistance
            ) {
                continue;
            }
            for value in candidates.values(dimension) {
                let mut parameters = best.parameters;
                parameters.set(dimension, *value);
                if !valid_candidate_policy_parameters(
                    parameters,
                    baseline_parameters,
                    &parameter_grids,
                ) {
                    continue;
                }
                let Some(candidate_score) = score_with_hold_duration(
                    training,
                    parameters,
                    best.maximum_holding_duration_days,
                ) else {
                    continue;
                };
                if candidate_training_score_improves(candidate_score, &best) {
                    best = CandidateScore {
                        parameters,
                        maximum_holding_duration_days: best.maximum_holding_duration_days,
                        training_mean: candidate_score.mean,
                        training_risk_adjusted: candidate_score.risk_adjusted,
                    };
                    improved = true;
                }
            }
        }
        for activation in candidates.values(ExitPolicyDimension::TrailingActivation) {
            for distance in candidates.values(ExitPolicyDimension::TrailingDistance) {
                let mut parameters = best.parameters;
                parameters.trailing_activation_percent = Some(*activation);
                parameters.trailing_distance_percent = Some(*distance);
                if !valid_candidate_policy_parameters(
                    parameters,
                    baseline_parameters,
                    &parameter_grids,
                ) {
                    continue;
                }
                let Some(candidate_score) = score_with_hold_duration(
                    training,
                    parameters,
                    best.maximum_holding_duration_days,
                ) else {
                    continue;
                };
                if candidate_training_score_improves(candidate_score, &best) {
                    best = CandidateScore {
                        parameters,
                        maximum_holding_duration_days: best.maximum_holding_duration_days,
                        training_mean: candidate_score.mean,
                        training_risk_adjusted: candidate_score.risk_adjusted,
                    };
                    improved = true;
                }
            }
        }
        for days in &hold_duration_candidates {
            let Some(candidate_score) =
                score_with_hold_duration(training, best.parameters, Some(*days))
            else {
                continue;
            };
            if candidate_training_score_improves(candidate_score, &best) {
                best = CandidateScore {
                    parameters: best.parameters,
                    maximum_holding_duration_days: Some(*days),
                    training_mean: candidate_score.mean,
                    training_risk_adjusted: candidate_score.risk_adjusted,
                };
                improved = true;
            }
        }
    }

    // Require an in-sample gain over the per-position captured baseline before
    // considering the untouched chronological validation block.
    let training_candidate_improved = best.training_mean > historical_baseline_score;

    // Require paired validation improvement and a one-sided 95% lower bound
    // above the baseline. A positive mean alone is not enough to promote.
    let paired = validation
        .iter()
        .filter_map(|sample| {
            Some((
                sample,
                replay_net_return(sample, sample.baseline)?,
                replay_net_return_with_hold_duration(
                    sample,
                    best.parameters,
                    best.maximum_holding_duration_days,
                )?,
                replay_outcome_with_hold_duration(
                    sample,
                    best.parameters,
                    best.maximum_holding_duration_days,
                )?,
            ))
        })
        .collect::<Vec<_>>();
    if paired.len() < MIN_VALIDATION_OBSERVATIONS {
        return None;
    }
    let baseline_mean = paired.iter().map(|pair| pair.1).sum::<f64>() / paired.len() as f64;
    let selected_mean = paired.iter().map(|pair| pair.2).sum::<f64>() / paired.len() as f64;
    let differences = paired
        .iter()
        .map(|pair| pair.2 - pair.1)
        .collect::<Vec<_>>();
    let gain = selected_mean - baseline_mean;
    let positive_rate =
        differences.iter().filter(|value| **value > 0.0).count() as f64 / differences.len() as f64;
    let negative_difference_rate =
        differences.iter().filter(|value| **value < 0.0).count() as f64 / differences.len() as f64;
    let mut sorted_differences = differences.clone();
    sorted_differences.sort_by(f64::total_cmp);
    let tenth_percentile_difference = nearest_rank_percentile(&sorted_differences, 0.10)?;
    let worst_difference = *sorted_differences.first()?;
    let lower_bound = mean_lower_bound_95(&differences)?;
    let mut metrics =
        exit_policy_metrics(&paired, strategy_name, best.maximum_holding_duration_days);
    let profile_identity_complete = samples.first().is_some_and(|first| {
        first
            .profile_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            && first.profile_version.is_some()
            && samples.iter().all(|sample| {
                sample.profile_id == first.profile_id
                    && sample.profile_version == first.profile_version
            })
    });
    if !profile_identity_complete {
        metrics
            .promotion_blockers
            .push("profile_version_identity_unavailable_or_mixed".to_owned());
    }
    if !training_candidate_improved {
        metrics
            .promotion_blockers
            .push("training_expectancy_did_not_improve_over_captured_baseline".to_owned());
    }
    if gain < MIN_VALIDATION_GAIN_PERCENT {
        metrics
            .promotion_blockers
            .push("validation_gain_below_minimum".to_owned());
    }
    if lower_bound <= 0.0 {
        metrics
            .promotion_blockers
            .push("validation_confidence_interval_not_positive".to_owned());
    }
    if selected_mean < baseline_mean - MAX_VALIDATION_LOSS_PERCENT {
        metrics
            .promotion_blockers
            .push("validation_mean_exceeds_allowed_loss".to_owned());
    }
    if !passes_downside_gate(
        negative_difference_rate,
        tenth_percentile_difference,
        worst_difference,
    ) {
        metrics
            .promotion_blockers
            .push("validation_downside_gate_failed".to_owned());
    }
    metrics.promotion_blockers.sort();
    metrics.promotion_blockers.dedup();
    metrics.promotion_eligible = metrics.promotion_blockers.is_empty();
    Some(ExitPolicyEvidence {
        profile_id: samples.first().and_then(|sample| sample.profile_id.clone()),
        profile_version: samples.first().and_then(|sample| sample.profile_version),
        as_of_ms: samples.iter().map(|sample| sample.observed_at_ms).max()?,
        sample_count: samples.len(),
        training_count: training.len(),
        validation_count: paired.len(),
        baseline_validation_mean_percent: baseline_mean,
        selected_validation_mean_percent: selected_mean,
        validation_gain_percent: gain,
        validation_positive_rate: positive_rate,
        validation_negative_difference_rate: negative_difference_rate,
        validation_tenth_percentile_difference_percent: tenth_percentile_difference,
        validation_worst_difference_percent: worst_difference,
        stop_loss_percent: best.parameters.stop_loss_percent,
        take_profit_percent: best.parameters.take_profit_percent,
        parameters: best.parameters,
        maximum_holding_duration_ms: if metrics.coverage["maximum_holding_duration_ms"].status
            == strategy::ExitPolicyMetricCoverageStatus::Complete
        {
            metrics.values["maximum_holding_duration_ms"]
                .is_finite()
                .then(|| metrics.values["maximum_holding_duration_ms"].ceil() as u64)
        } else {
            None
        },
        metrics,
    })
}

pub(crate) fn observation_matches_profile_version(
    value: &Value,
    profile_id: &str,
    profile_version: u64,
) -> bool {
    let provenance_id = value["exit_parameter_provenance"]["profile_id"].as_str();
    let decision_id = value["entry_context"]["strategy_decision"]["learning_profile_id"].as_str();
    let provenance_version = value["exit_parameter_provenance"]["profile_version"].as_u64();
    let decision_version =
        value["entry_context"]["strategy_decision"]["learning_profile_version"].as_u64();
    if provenance_id
        .zip(decision_id)
        .is_some_and(|(left, right)| left != right)
        || provenance_version
            .zip(decision_version)
            .is_some_and(|(left, right)| left != right)
    {
        return false;
    }
    provenance_id.or(decision_id) == Some(profile_id)
        && provenance_version.or(decision_version) == Some(profile_version)
}

pub(crate) fn unavailable_exit_policy_assessment_for_profile<'a, I>(
    observations: I,
    symbol: &str,
    strategy_name: &str,
    profile_id: &str,
    profile_version: u64,
    cutoff_timestamp_ms: u64,
) -> strategy::LearnedExitPolicyAssessment
where
    I: IntoIterator<Item = &'a Value>,
{
    let matching = observations
        .into_iter()
        .filter(|value| {
            value["symbol"].as_str() == Some(symbol)
                && value["strategy"].as_str() == Some(strategy_name)
        })
        .collect::<Vec<_>>();
    let exact_profile_observations = matching
        .iter()
        .copied()
        .filter(|value| observation_matches_profile_version(value, profile_id, profile_version))
        .collect::<Vec<_>>();
    let mut assessment = unavailable_exit_policy_assessment(
        exact_profile_observations.iter().copied(),
        symbol,
        strategy_name,
        cutoff_timestamp_ms,
    );
    assessment.profile_id = Some(profile_id.to_owned());
    assessment.profile_version = Some(profile_version);
    if exact_profile_observations.len() < matching.len() && !matching.is_empty() {
        assessment
            .metrics
            .promotion_blockers
            .push("broader_profile_evidence_not_pooled".to_owned());
        assessment.metrics.coverage.insert(
            "exact_profile_replay_coverage".to_owned(),
            metric_coverage(
                strategy::ExitPolicyMetricCoverageStatus::Partial,
                exact_profile_observations.len(),
                &["exit_parameter_provenance.profile_id", "exit_parameter_provenance.profile_version"],
                Some("other profile versions exist but are not pooled into this profile-specific assessment"),
            ),
        );
    }
    assessment.metrics.promotion_blockers.sort();
    assessment.metrics.promotion_blockers.dedup();
    assessment
}

/// Produce an explicit no-candidate assessment for the profile snapshot when
/// the selector cannot produce a score. This keeps insufficient path/fee
/// coverage visible without inventing fallback parameters or zero metrics.
pub(crate) fn unavailable_exit_policy_assessment<'a, I>(
    observations: I,
    symbol: &str,
    strategy_name: &str,
    cutoff_timestamp_ms: u64,
) -> strategy::LearnedExitPolicyAssessment
where
    I: IntoIterator<Item = &'a Value>,
{
    use strategy::ExitPolicyMetricCoverageStatus::Unavailable;

    let matching = observations
        .into_iter()
        .filter(|value| {
            value["symbol"].as_str() == Some(symbol)
                && value["strategy"].as_str() == Some(strategy_name)
        })
        .collect::<Vec<_>>();
    let complete_samples = matching
        .iter()
        .filter(|value| {
            parse_observation(value, symbol, strategy_name, cutoff_timestamp_ms).is_some()
        })
        .count();
    let mut metrics = strategy::ExitPolicyMetricReport::default();
    let reason = if matching.is_empty() {
        "no matching executable exit observations are available"
    } else if complete_samples < MIN_OBSERVATIONS {
        "fewer than the minimum complete fee- and path-covered observations are available"
    } else {
        "no candidate score passed the effective-sample and chronological validation prerequisites"
    };
    for key in [
        "net_expectancy_percent",
        "expectancy_r",
        "profit_factor",
        "payoff_ratio",
        "average_winner_percent",
        "average_loser_percent",
        "gross_executable_mfe_percent",
        "gross_executable_mae_percent",
        "net_executable_mfe_percent",
        "net_executable_mae_percent",
        "counterfactual_exit_fee_schedule_source_coverage_percent",
        "winner_preservation_rate",
        "loser_recovery_rate",
        "max_trade_sequence_drawdown_percent_points",
        "mean_to_sample_standard_deviation",
        "mean_position_duration_ms",
        "maximum_holding_duration_ms",
        "capital_efficiency",
        "modeled_fee_burden_percent",
        "measured_slippage_percent_of_notional",
        "account_currency_expectancy_percent",
        "worst_market_regime_improvement_percent",
        "worst_direction_improvement_percent",
        "independently_reconciled_sample_coverage_percent",
    ] {
        metrics.coverage.insert(
            key.to_owned(),
            metric_coverage(Unavailable, complete_samples, &[], Some(reason)),
        );
    }
    let gross_only_excursions = matching
        .iter()
        .filter_map(|value| gross_only_excursion_for_observation(value, symbol, strategy_name))
        .collect::<Vec<_>>();
    let fee_schedule_covered = matching
        .iter()
        .filter(|value| counterfactual_exit_fee_contract_complete(value))
        .count();
    for (key, index) in [
        ("gross_executable_mfe_percent", 0),
        ("gross_executable_mae_percent", 1),
    ] {
        let values = gross_only_excursions
            .iter()
            .map(|excursion| excursion[index])
            .collect::<Vec<_>>();
        let mean = (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
        add_metric(
            &mut metrics,
            key,
            mean,
            metric_coverage(
                if matching.is_empty() || values.is_empty() {
                    Unavailable
                } else if values.len() == matching.len() {
                    strategy::ExitPolicyMetricCoverageStatus::Complete
                } else {
                    strategy::ExitPolicyMetricCoverageStatus::Partial
                },
                values.len(),
                &[
                    "pre_exit_price_path.bid",
                    "pre_exit_price_path.ask",
                    "entry_context.average_price",
                ],
                Some(
                    "gross excursion only; fee-adjusted attribution requires a sourced versioned schedule",
                ),
            ),
        );
    }
    let fee_covered = matching
        .iter()
        .filter(|value| {
            let quote_currency = value["symbol"]
                .as_str()
                .and_then(|symbol| symbol.rsplit_once('-').map(|(_, quote)| quote));
            entry_fee_quote(&value["entry_context"], quote_currency).is_some()
        })
        .count();
    let path_covered = matching
        .iter()
        .filter(|value| {
            value["pre_exit_price_path_evidence"]["complete"].as_bool() == Some(true)
                && value["price_path_evidence"]["complete"].as_bool() == Some(true)
                && is_supported_quote_path(&value["pre_exit_price_path"])
                && is_supported_quote_path(&value["price_path"])
        })
        .count();
    let initial_risk_covered = matching
        .iter()
        .filter(|value| {
            value["entry_context"]["initial_risk_reference"]["schema_version"].as_u64() == Some(1)
                && value["entry_context"]["initial_risk_reference"]["status"].as_str()
                    == Some("complete")
                && value["realized_r_evidence"]["status"].as_str() == Some("complete")
        })
        .count();
    let measured_cost_covered = matching
        .iter()
        .filter(|value| {
            value["measured_slippage_quote"].as_f64().is_some()
                && value["measured_slippage_currency"].as_str().is_some()
                && value["execution_costs_complete"].as_bool() == Some(true)
        })
        .count();
    let fx_covered = matching
        .iter()
        .filter(|value| {
            value["fx_path"]
                .as_array()
                .is_some_and(|path| !path.is_empty())
        })
        .count();
    let reconciled = matching
        .iter()
        .filter(|value| {
            value["independent_reconciliation"]["status"].as_str() == Some("reconciled")
                && value["independent_reconciliation"]["source"].as_str()
                    == Some("paper_exchange_execution_ledger")
                && value["independent_reconciliation"]["evidence_epoch_id"]
                    .as_str()
                    .is_some()
        })
        .count();
    for (key, covered, source, unavailable_reason) in [
        (
            "counterfactual_exit_fee_schedule_source_coverage_percent",
            fee_schedule_covered,
            "counterfactual_exit_fee_attribution",
            "sourced versioned fee schedule and quote-aligned order-class attribution are required",
        ),
        (
            "entry_fee_source_coverage_percent",
            fee_covered,
            "entry_context.entry_fee_currencies,entry_context.entry_fill_links",
            "fee amount and linked fill currencies are missing or not in the quote currency",
        ),
        (
            "executable_path_source_coverage_percent",
            path_covered,
            "pre_exit_price_path_evidence,price_path_evidence",
            "complete pre-exit identity/path and post-exit path evidence are required",
        ),
        (
            "authoritative_initial_risk_source_coverage_percent",
            initial_risk_covered,
            "entry_context.initial_risk_reference,realized_r_evidence",
            "complete versioned initial-risk reference and linked realized-R evidence are required",
        ),
        (
            "measured_execution_cost_source_coverage_percent",
            measured_cost_covered,
            "measured_slippage_quote,measured_slippage_currency,execution_costs_complete",
            "measured quote-currency slippage and complete execution-cost evidence are required",
        ),
        (
            "timestamped_fx_source_coverage_percent",
            fx_covered,
            "fx_path",
            "sourced timestamp-aligned FX path is unavailable",
        ),
        (
            "independent_settlement_source_coverage_percent",
            reconciled,
            "independent_reconciliation",
            "independently reconciled Paper Exchange execution ledger and evidence epoch are unavailable",
        ),
    ] {
        let status = if matching.is_empty() {
            Unavailable
        } else if covered == matching.len() {
            strategy::ExitPolicyMetricCoverageStatus::Complete
        } else if covered > 0 {
            strategy::ExitPolicyMetricCoverageStatus::Partial
        } else {
            Unavailable
        };
        let value = (!matching.is_empty()).then(|| covered as f64 / matching.len() as f64 * 100.0);
        add_metric(
            &mut metrics,
            key,
            value,
            metric_coverage(
                status,
                covered,
                &source.split(',').collect::<Vec<_>>(),
                (matching.is_empty() || covered < matching.len()).then_some(unavailable_reason),
            ),
        );
    }
    metrics.coverage.insert(
        "complete_replay_input_coverage_percent".to_owned(),
        metric_coverage(
            if matching.is_empty() {
                Unavailable
            } else if complete_samples == matching.len() {
                strategy::ExitPolicyMetricCoverageStatus::Complete
            } else {
                strategy::ExitPolicyMetricCoverageStatus::Partial
            },
            complete_samples,
            &[
                "entry_context",
                "pre_exit_price_path_evidence",
                "price_path_evidence",
            ],
            (!matching.is_empty() && complete_samples < matching.len()).then_some(
                "one or more matching observations lack complete executable replay inputs",
            ),
        ),
    );
    metrics
        .promotion_blockers
        .push(if complete_samples < MIN_OBSERVATIONS {
            "insufficient_complete_executable_path_observations".to_owned()
        } else {
            "candidate_training_or_validation_prerequisite_not_met".to_owned()
        });
    strategy::LearnedExitPolicyAssessment {
        symbol: symbol.to_owned(),
        strategy: strategy_name.to_owned(),
        profile_id: None,
        profile_version: None,
        stop_loss_percent: None,
        take_profit_percent: None,
        activation_percent: None,
        giveback_percent: None,
        minimum_lock_percent: None,
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        breakeven_activation_percent: None,
        maximum_holding_duration_ms: None,
        sample_count: complete_samples,
        training_count: 0,
        validation_count: 0,
        as_of_ms: matching
            .iter()
            .filter_map(|value| value["observed_at_ms"].as_u64())
            .filter(|timestamp| *timestamp <= cutoff_timestamp_ms)
            .max()
            .unwrap_or_default(),
        status: if complete_samples < MIN_OBSERVATIONS {
            "insufficient_evidence".to_owned()
        } else {
            "candidate_rejected".to_owned()
        },
        metrics,
    }
}

fn valid_evidence_identifier(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
    })
}

fn fee_schedule_covers(schedule: &Value, timestamp_ms: u64) -> bool {
    let Some(effective_from) = schedule["effective_from_utc_ms"].as_u64() else {
        return false;
    };
    if !schedule["effective_to_utc_ms"].is_null()
        && schedule["effective_to_utc_ms"].as_u64().is_none()
    {
        return false;
    }
    let effective_to = schedule["effective_to_utc_ms"].as_u64();
    effective_from <= timestamp_ms && effective_to.is_none_or(|to| timestamp_ms < to)
}

fn validate_fee_currency_conversion(
    conversion: &Value,
    fee_currency: &str,
    quote_currency: &str,
    timestamp_ms: u64,
) -> Option<f64> {
    let from = conversion["from_currency"].as_str()?;
    let to = conversion["to_currency"].as_str()?;
    let rate_to_quote = conversion["rate_to_quote"]
        .as_f64()
        .filter(|rate| rate.is_finite() && *rate > 0.0)?;
    let effective_from = conversion["effective_from_utc_ms"].as_u64()?;
    if !conversion["effective_to_utc_ms"].is_null()
        && conversion["effective_to_utc_ms"].as_u64().is_none()
    {
        return None;
    }
    let effective_to = conversion["effective_to_utc_ms"].as_u64();
    let source_timestamp = conversion["source_timestamp_utc_ms"].as_u64()?;
    (conversion["schema_version"].as_u64() == Some(1)
        && conversion["source_schema_version"].as_str()
            == Some("paper_exchange_financial_evidence:v1")
        && from == fee_currency
        && to == quote_currency
        && effective_from <= timestamp_ms
        && effective_to.is_none_or(|to| timestamp_ms < to)
        && source_timestamp <= timestamp_ms
        && valid_evidence_identifier(conversion["source_system"].as_str())
        && valid_evidence_identifier(conversion["source_epoch"].as_str())
        && conversion["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
        && valid_evidence_identifier(conversion["source_record_id"].as_str()))
    .then_some(rate_to_quote)
}

/// Validate the source contract used to charge counterfactual exit fees.
/// The legacy `counterfactual_exit_fee_rate` is deliberately not consulted:
/// without this versioned attribution it is display-only and cannot enter
/// net replay, modeled fee burden, or policy eligibility.
fn counterfactual_exit_fee_attribution(
    value: &Value,
    symbol: &str,
    quote_currency: &str,
    path: &[Quote],
) -> Option<CounterfactualExitFeeAttribution> {
    let attribution = &value["counterfactual_exit_fee_attribution"];
    if attribution["schema_version"].as_u64() != Some(1) || path.is_empty() {
        return None;
    }

    let mut schedules = BTreeMap::<(String, String), &Value>::new();
    for schedule in attribution["fee_schedules"].as_array()? {
        let schedule_id = schedule["fee_schedule_id"].as_str()?;
        let schedule_version = schedule["fee_schedule_version"].as_str()?;
        let maker_rate = schedule["maker_rate"].as_f64()?;
        let taker_rate = schedule["taker_rate"].as_f64()?;
        let effective_from = schedule["effective_from_utc_ms"].as_u64()?;
        let source_timestamp = schedule["source_timestamp_utc_ms"].as_u64()?;
        if schedule["source_system"].as_str() != Some("paper_exchange_simulator_configuration")
            || schedule["source_schema_version"].as_str()
                != Some("paper_exchange_financial_evidence:v1")
            || schedule["symbol"].as_str() != Some(symbol)
            || !valid_evidence_identifier(Some(schedule_id))
            || !valid_evidence_identifier(Some(schedule_version))
            || !valid_evidence_identifier(schedule["source_event_id"].as_str())
            || !valid_evidence_identifier(schedule["source_epoch"].as_str())
            || !valid_evidence_identifier(schedule["source_record_id"].as_str())
            || schedule["source_cursor"]
                .as_u64()
                .is_none_or(|cursor| cursor == 0)
            || source_timestamp == 0
            || !valid_counterfactual_exit_fee_rate(maker_rate)
            || !valid_counterfactual_exit_fee_rate(taker_rate)
            || effective_from == 0
            || (!schedule["effective_to_utc_ms"].is_null()
                && schedule["effective_to_utc_ms"].as_u64().is_none())
            || schedule["effective_to_utc_ms"]
                .as_u64()
                .is_some_and(|effective_to| effective_to <= effective_from)
            || schedules
                .insert(
                    (schedule_id.to_owned(), schedule_version.to_owned()),
                    schedule,
                )
                .is_some()
        {
            return None;
        }
    }
    if schedules.is_empty() {
        return None;
    }
    let fee_fill_matches_schedule = |fill: &Value, timestamp: Option<u64>| {
        let schedule_key = (
            fill["paper_exchange_fee_schedule_id"].as_str(),
            fill["paper_exchange_fee_schedule_version"].as_str(),
        );
        let (Some(schedule_id), Some(schedule_version)) = schedule_key else {
            return false;
        };
        let Some(schedule) = schedules.get(&(schedule_id.to_owned(), schedule_version.to_owned()))
        else {
            return false;
        };
        let fee = fill["fee_amount"].as_f64();
        let paper_fee = fill["paper_exchange_fee_amount"].as_f64();
        let currency = fill["fee_currency"].as_str();
        let paper_currency = fill["paper_exchange_fee_currency"].as_str();
        let class = fill["paper_exchange_fee_order_class"].as_str();
        let rate = match class {
            Some("maker") => schedule["maker_rate"].as_f64(),
            Some("taker") => schedule["taker_rate"].as_f64(),
            _ => None,
        };
        fee.is_some_and(|value| value.is_finite())
            && paper_fee.is_some_and(|value| value.is_finite() && value < 0.0)
            && fee.zip(paper_fee).is_some_and(|(pm, paper)| {
                (pm.abs() - paper.abs()).abs() <= 1e-9 * pm.abs().max(paper.abs()).max(1.0)
            })
            && currency == Some(quote_currency)
            && paper_currency == currency
            && rate.is_some_and(valid_counterfactual_exit_fee_rate)
            && timestamp.is_none_or(|timestamp| fee_schedule_covers(schedule, timestamp))
    };
    let entry_fills = value["entry_context"]["entry_fill_links"].as_array()?;
    let exit_fills = value["exit_fill_evidence"]["fills"].as_array()?;
    if entry_fills.is_empty()
        || exit_fills.is_empty()
        || entry_fills
            .iter()
            .any(|fill| !fee_fill_matches_schedule(fill, fill["timestamp_ms"].as_u64()))
        || exit_fills
            .iter()
            .any(|fill| !fee_fill_matches_schedule(fill, None))
    {
        return None;
    }

    let exit_timestamp = value["exit_timestamp_ms"].as_u64()?;
    let exit_ref = &attribution["exit_fee_schedule_ref"];
    let exit_schedule_key = (
        exit_ref["fee_schedule_id"].as_str()?.to_owned(),
        exit_ref["fee_schedule_version"].as_str()?.to_owned(),
    );
    let exit_schedule = *schedules.get(&exit_schedule_key)?;
    let exit_order_class = exit_ref["exit_order_class"].as_str()?;
    let exit_rate = exit_ref["applied_rate"]
        .as_f64()
        .filter(|rate| valid_counterfactual_exit_fee_rate(*rate))?;
    let exit_fee_currency = exit_ref["fee_currency"].as_str()?;
    let exit_expected_rate = match exit_order_class {
        "maker" => exit_schedule["maker_rate"].as_f64()?,
        "taker" => exit_schedule["taker_rate"].as_f64()?,
        _ => return None,
    };
    if exit_ref["timestamp_ms"].as_u64() != Some(exit_timestamp)
        || exit_rate != exit_expected_rate
        || !valid_evidence_identifier(Some(exit_fee_currency))
        || !fee_schedule_covers(exit_schedule, exit_timestamp)
        || schedules
            .values()
            .filter(|schedule| fee_schedule_covers(schedule, exit_timestamp))
            .count()
            != 1
    {
        return None;
    }
    if exit_fee_currency == quote_currency {
        if !exit_ref["fee_currency_conversion"].is_null() {
            return None;
        }
    } else {
        validate_fee_currency_conversion(
            &exit_ref["fee_currency_conversion"],
            exit_fee_currency,
            quote_currency,
            exit_timestamp,
        )?;
    }

    let raw_quotes = ["pre_exit_price_path", "price_path"]
        .into_iter()
        .flat_map(|key| executable_quote_path(&value[key]).unwrap_or_default())
        .collect::<Vec<_>>();
    let mut raw_by_timestamp = BTreeMap::<u64, &Value>::new();
    for quote in &raw_quotes {
        let timestamp = quote["timestamp"].as_u64()?;
        if let Some(previous) = raw_by_timestamp.get(&timestamp)
            && (previous["bid"] != quote["bid"] || previous["ask"] != quote["ask"])
        {
            return None;
        }
        raw_by_timestamp.insert(timestamp, quote);
    }
    if raw_by_timestamp.len() != path.len() {
        return None;
    }

    let quote_observations = attribution["quote_observations"].as_array()?;
    if quote_observations.len() != path.len() {
        return None;
    }
    let mut fx_rate_to_quote_by_timestamp = BTreeMap::new();
    let mut rate_by_timestamp = BTreeMap::new();
    let mut fee_currency_by_timestamp = BTreeMap::new();
    for (quote, source) in path.iter().zip(quote_observations) {
        let (timestamp, schedule_id, schedule_version, order_class, applied_rate, fee_currency) =
            if source.is_array() {
                (
                    source[0].as_u64()?,
                    source[1].as_str()?,
                    source[2].as_str()?,
                    source[3].as_str()?,
                    source[4].as_f64()?,
                    source[5].as_str()?,
                )
            } else {
                (
                    source["timestamp_ms"].as_u64()?,
                    source["fee_schedule_id"].as_str()?,
                    source["fee_schedule_version"].as_str()?,
                    source["exit_order_class"].as_str()?,
                    source["applied_rate"].as_f64()?,
                    source["fee_currency"].as_str()?,
                )
            };
        let raw = raw_by_timestamp.get(&timestamp)?;
        let quote_epoch = raw["epoch"].as_str()?;
        let quote_sequence = raw["sequence"].as_u64()?;
        let source_updated_at = raw["source_updated_at_ms"].as_u64()?;
        let freshness_max_age = raw["freshness_max_age_ms"].as_u64()?;
        let source_system = raw["quote_source_system"].as_str()?;
        let source_epoch = raw["quote_source_epoch"].as_str()?;
        let source_cursor = raw["quote_source_cursor"].as_u64()?;
        let source_record_id = raw["quote_source_record_id"].as_str()?;
        let schedule_key = (schedule_id.to_owned(), schedule_version.to_owned());
        let schedule = *schedules.get(&schedule_key)?;
        let expected_rate = match order_class {
            "maker" => schedule["maker_rate"].as_f64()?,
            "taker" => schedule["taker_rate"].as_f64()?,
            _ => return None,
        };
        let applied_rate = applied_rate
            .is_finite()
            .then_some(applied_rate)
            .filter(|rate| valid_counterfactual_exit_fee_rate(*rate))?;
        if timestamp != quote.timestamp_ms
            || quote_sequence == 0
            || source_updated_at > timestamp
            || timestamp.saturating_sub(source_updated_at) > freshness_max_age
            || freshness_max_age == 0
            || raw["freshness_contract_version"].as_u64() != Some(1)
            || raw["source_fresh"] != Value::Bool(true)
            || !valid_evidence_identifier(Some(quote_epoch))
            || !valid_evidence_identifier(Some(source_system))
            || !valid_evidence_identifier(Some(source_epoch))
            || source_cursor == 0
            || !valid_evidence_identifier(Some(source_record_id))
            || schedule_id != schedule_key.0
            || schedule_version != schedule_key.1
            || applied_rate != expected_rate
            || !fee_schedule_covers(schedule, timestamp)
            || schedules
                .values()
                .filter(|schedule| fee_schedule_covers(schedule, timestamp))
                .count()
                != 1
            || quote.timestamp_ms != timestamp
            || raw["epoch"].as_str().is_none()
            || raw["sequence"].as_u64().is_none()
            || raw["source_updated_at_ms"].as_u64().is_none()
            || raw["source_fresh"].as_bool() != Some(true)
            || raw["freshness_contract_version"].as_u64() != Some(1)
        {
            return None;
        }
        if !valid_evidence_identifier(Some(fee_currency)) {
            return None;
        }
        let conversion = if source.is_array() {
            &Value::Null
        } else {
            &source["fee_currency_conversion"]
        };
        let fx_rate = if fee_currency == quote_currency {
            if !conversion.is_null() {
                return None;
            }
            None
        } else {
            Some(validate_fee_currency_conversion(
                conversion,
                fee_currency,
                quote_currency,
                timestamp,
            )?)
        };
        if fx_rate_to_quote_by_timestamp
            .insert(timestamp, fx_rate)
            .is_some()
        {
            return None;
        }
        rate_by_timestamp.insert(timestamp, applied_rate);
        fee_currency_by_timestamp.insert(timestamp, fee_currency.to_owned());
    }
    Some(CounterfactualExitFeeAttribution {
        rate_by_timestamp,
        fee_currency_by_timestamp,
        quote_currency: quote_currency.to_owned(),
        fx_rate_to_quote_by_timestamp,
    })
}

fn counterfactual_exit_fee_contract_complete(value: &Value) -> bool {
    let Some(symbol) = value["symbol"].as_str() else {
        return false;
    };
    let Some(quote_currency) = symbol.rsplit_once('-').map(|(_, quote)| quote) else {
        return false;
    };
    let raw_paths = ["pre_exit_price_path", "price_path"]
        .into_iter()
        .map(|key| executable_quote_path(&value[key]))
        .collect::<Option<Vec<_>>>();
    let Some(raw_paths) = raw_paths else {
        return value["durable_path_hydration"]["schema_version"].as_u64() == Some(1)
            && compact_counterfactual_exit_fee_source_complete(value, symbol, quote_currency);
    };
    let quotes = raw_paths
        .into_iter()
        .flatten()
        .map(|quote| parse_quote(&quote))
        .collect::<Option<Vec<_>>>();
    let Some(mut quotes) = quotes else {
        return false;
    };
    if quotes.is_empty() {
        return value["durable_path_hydration"]["schema_version"].as_u64() == Some(1)
            && compact_counterfactual_exit_fee_source_complete(value, symbol, quote_currency);
    }
    quotes.sort_by_key(|quote| quote.timestamp_ms);
    quotes.dedup_by_key(|quote| quote.timestamp_ms);
    counterfactual_exit_fee_attribution(value, symbol, quote_currency, &quotes).is_some()
}

/// Coverage for a compacted event can verify its persisted fee source contract
/// without pretending the durable quote pages have been replayed. Executable
/// eligibility still requires hydration and the full raw-quote validator above.
fn compact_counterfactual_exit_fee_source_complete(
    value: &Value,
    symbol: &str,
    quote_currency: &str,
) -> bool {
    let attribution = &value["counterfactual_exit_fee_attribution"];
    let Some(schedules) = attribution["fee_schedules"].as_array() else {
        return false;
    };
    let Some(quote_observations) = attribution["quote_observations"].as_array() else {
        return false;
    };
    if attribution["schema_version"].as_u64() != Some(1)
        || schedules.is_empty()
        || quote_observations.is_empty()
    {
        return false;
    }
    let mut schedule_map = BTreeMap::<(String, String), &Value>::new();
    for schedule in schedules {
        let (Some(id), Some(version)) = (
            schedule["fee_schedule_id"].as_str(),
            schedule["fee_schedule_version"].as_str(),
        ) else {
            return false;
        };
        let (Some(maker_rate), Some(taker_rate), Some(effective_from), Some(source_timestamp)) = (
            schedule["maker_rate"].as_f64(),
            schedule["taker_rate"].as_f64(),
            schedule["effective_from_utc_ms"].as_u64(),
            schedule["source_timestamp_utc_ms"].as_u64(),
        ) else {
            return false;
        };
        if schedule["source_schema_version"].as_str()
            != Some("paper_exchange_financial_evidence:v1")
            || schedule["source_system"].as_str() != Some("paper_exchange_simulator_configuration")
            || schedule["symbol"].as_str() != Some(symbol)
            || !valid_evidence_identifier(Some(id))
            || !valid_evidence_identifier(Some(version))
            || !valid_evidence_identifier(schedule["source_event_id"].as_str())
            || !valid_evidence_identifier(schedule["source_epoch"].as_str())
            || !valid_evidence_identifier(schedule["source_record_id"].as_str())
            || schedule["source_cursor"]
                .as_u64()
                .is_none_or(|cursor| cursor == 0)
            || source_timestamp == 0
            || effective_from == 0
            || !valid_counterfactual_exit_fee_rate(maker_rate)
            || !valid_counterfactual_exit_fee_rate(taker_rate)
            || (!schedule["effective_to_utc_ms"].is_null()
                && schedule["effective_to_utc_ms"].as_u64().is_none())
            || schedule["effective_to_utc_ms"]
                .as_u64()
                .is_some_and(|end| end <= effective_from)
            || schedule_map
                .insert((id.to_owned(), version.to_owned()), schedule)
                .is_some()
        {
            return false;
        }
    }
    let mut seen_timestamps = BTreeSet::new();
    for source in quote_observations {
        let (timestamp, id, version, order_class, rate, currency) = if source.is_array() {
            let (
                Some(timestamp),
                Some(id),
                Some(version),
                Some(order_class),
                Some(rate),
                Some(currency),
            ) = (
                source[0].as_u64(),
                source[1].as_str(),
                source[2].as_str(),
                source[3].as_str(),
                source[4].as_f64(),
                source[5].as_str(),
            )
            else {
                return false;
            };
            (timestamp, id, version, order_class, rate, currency)
        } else {
            let (
                Some(timestamp),
                Some(id),
                Some(version),
                Some(order_class),
                Some(rate),
                Some(currency),
            ) = (
                source["timestamp_ms"].as_u64(),
                source["fee_schedule_id"].as_str(),
                source["fee_schedule_version"].as_str(),
                source["exit_order_class"].as_str(),
                source["applied_rate"].as_f64(),
                source["fee_currency"].as_str(),
            )
            else {
                return false;
            };
            (timestamp, id, version, order_class, rate, currency)
        };
        let Some(schedule) = schedule_map.get(&(id.to_owned(), version.to_owned())) else {
            return false;
        };
        let expected_rate = match order_class {
            "maker" => schedule["maker_rate"].as_f64(),
            "taker" => schedule["taker_rate"].as_f64(),
            _ => None,
        };
        if timestamp == 0
            || !seen_timestamps.insert(timestamp)
            || currency != quote_currency
            || !valid_counterfactual_exit_fee_rate(rate)
            || expected_rate != Some(rate)
            || !fee_schedule_covers(schedule, timestamp)
        {
            return false;
        }
    }
    let exit_ref = &attribution["exit_fee_schedule_ref"];
    let Some(exit_timestamp) = value["exit_timestamp_ms"].as_u64() else {
        return false;
    };
    let (Some(exit_id), Some(exit_version), Some(exit_class), Some(exit_rate)) = (
        exit_ref["fee_schedule_id"].as_str(),
        exit_ref["fee_schedule_version"].as_str(),
        exit_ref["exit_order_class"].as_str(),
        exit_ref["applied_rate"].as_f64(),
    ) else {
        return false;
    };
    let Some(exit_schedule) = schedule_map.get(&(exit_id.to_owned(), exit_version.to_owned()))
    else {
        return false;
    };
    let exit_expected_rate = match exit_class {
        "maker" => exit_schedule["maker_rate"].as_f64(),
        "taker" => exit_schedule["taker_rate"].as_f64(),
        _ => None,
    };
    if exit_ref["timestamp_ms"].as_u64() != Some(exit_timestamp)
        || exit_ref["fee_currency"].as_str() != Some(quote_currency)
        || !exit_ref["fee_currency_conversion"].is_null()
        || exit_expected_rate != Some(exit_rate)
        || !fee_schedule_covers(exit_schedule, exit_timestamp)
    {
        return false;
    }
    counterfactual_fee_fills_match_schedules(value, quote_currency, &schedule_map)
}

fn counterfactual_fee_fills_match_schedules(
    value: &Value,
    quote_currency: &str,
    schedules: &BTreeMap<(String, String), &Value>,
) -> bool {
    let (Some(entry_fills), Some(exit_fills)) = (
        value["entry_context"]["entry_fill_links"].as_array(),
        value["exit_fill_evidence"]["fills"].as_array(),
    ) else {
        return false;
    };
    if entry_fills.is_empty() || exit_fills.is_empty() {
        return false;
    }
    entry_fills
        .iter()
        .all(|fill| counterfactual_fee_fill_matches_schedule(fill, quote_currency, schedules, true))
        && exit_fills.iter().all(|fill| {
            counterfactual_fee_fill_matches_schedule(fill, quote_currency, schedules, false)
        })
}

fn counterfactual_fee_fill_matches_schedule(
    fill: &Value,
    quote_currency: &str,
    schedules: &BTreeMap<(String, String), &Value>,
    require_timestamp_coverage: bool,
) -> bool {
    let (Some(id), Some(version)) = (
        fill["paper_exchange_fee_schedule_id"].as_str(),
        fill["paper_exchange_fee_schedule_version"].as_str(),
    ) else {
        return false;
    };
    let Some(schedule) = schedules.get(&(id.to_owned(), version.to_owned())) else {
        return false;
    };
    let (Some(pm_fee), Some(paper_fee), Some(currency), Some(paper_currency), Some(class)) = (
        fill["fee_amount"].as_f64(),
        fill["paper_exchange_fee_amount"].as_f64(),
        fill["fee_currency"].as_str(),
        fill["paper_exchange_fee_currency"].as_str(),
        fill["paper_exchange_fee_order_class"].as_str(),
    ) else {
        return false;
    };
    let expected_rate = match class {
        "maker" => schedule["maker_rate"].as_f64(),
        "taker" => schedule["taker_rate"].as_f64(),
        _ => None,
    };
    let Some(rate) = expected_rate else {
        return false;
    };
    let timestamp = if require_timestamp_coverage {
        fill["timestamp_ms"].as_u64()
    } else {
        None
    };
    pm_fee.is_finite()
        && paper_fee.is_finite()
        && paper_fee < 0.0
        && (pm_fee.abs() - paper_fee.abs()).abs()
            <= 1e-9 * pm_fee.abs().max(paper_fee.abs()).max(1.0)
        && currency == quote_currency
        && paper_currency == quote_currency
        && valid_counterfactual_exit_fee_rate(rate)
        && (!require_timestamp_coverage
            || timestamp.is_some_and(|timestamp| fee_schedule_covers(schedule, timestamp)))
}

fn gross_executable_excursion_extrema(
    entry_price: f64,
    quantity: f64,
    direction: f64,
    path: &[Quote],
) -> Option<(f64, f64)> {
    let notional = entry_price * quantity;
    if !notional.is_finite() || notional <= 0.0 || path.is_empty() {
        return None;
    }
    let returns = path
        .iter()
        .map(|quote| {
            let executable_price = if direction > 0.0 {
                quote.bid
            } else {
                quote.ask
            };
            ((executable_price - entry_price) * quantity * direction) / notional * 100.0
        })
        .filter(|value| value.is_finite())
        .collect::<Vec<_>>();
    Some((
        returns.iter().copied().reduce(f64::max)?,
        returns.iter().copied().reduce(f64::min)?,
    ))
}

fn net_executable_excursion_extrema(
    entry_price: f64,
    quantity: f64,
    direction: f64,
    entry_fees_quote: f64,
    path: &[Quote],
    attribution: &CounterfactualExitFeeAttribution,
) -> Option<(f64, f64)> {
    let notional = entry_price * quantity;
    if !notional.is_finite()
        || notional <= 0.0
        || !entry_fees_quote.is_finite()
        || entry_fees_quote < 0.0
        || path.is_empty()
        || attribution.quote_currency.trim().is_empty()
    {
        return None;
    }
    let returns = path
        .iter()
        .map(|quote| {
            let executable_price = if direction > 0.0 {
                quote.bid
            } else {
                quote.ask
            };
            let fee_currency = attribution
                .fee_currency_by_timestamp
                .get(&quote.timestamp_ms)?;
            let fee_rate = attribution.rate_by_timestamp.get(&quote.timestamp_ms)?;
            let fee_in_quote = if fee_currency == &attribution.quote_currency {
                executable_price * quantity * fee_rate
            } else {
                let fx_rate = attribution
                    .fx_rate_to_quote_by_timestamp
                    .get(&quote.timestamp_ms)
                    .copied()
                    .flatten()
                    .filter(|rate| rate.is_finite() && *rate > 0.0)?;
                let notional_in_fee_currency = executable_price * quantity / fx_rate;
                let fee_in_fee_currency = notional_in_fee_currency * fee_rate;
                fee_in_fee_currency * fx_rate
            };
            let net = ((executable_price - entry_price) * quantity * direction
                - entry_fees_quote
                - fee_in_quote)
                / notional
                * 100.0;
            net.is_finite().then_some(net)
        })
        .collect::<Option<Vec<_>>>()?;
    Some((
        returns.iter().copied().reduce(f64::max)?,
        returns.iter().copied().reduce(f64::min)?,
    ))
}

fn gross_only_excursion_for_observation(
    value: &Value,
    symbol: &str,
    strategy_name: &str,
) -> Option<[f64; 2]> {
    if value["symbol"].as_str()? != symbol
        || value["strategy"].as_str()? != strategy_name
        || value["pre_exit_price_path_evidence"]["complete"].as_bool() != Some(true)
        || value["pre_exit_price_path_evidence"]["identity_complete"].as_bool() != Some(true)
    {
        return None;
    }
    let entry = &value["entry_context"];
    let entry_price = entry["average_price"].as_f64()?;
    let quantity = entry["quantity"].as_f64()?;
    let direction = match value["side"].as_str()? {
        "sell" => 1.0,
        "buy" => -1.0,
        _ => return None,
    };
    let raw_path = executable_quote_path(&value["pre_exit_price_path"])?;
    let path = raw_path
        .iter()
        .map(parse_quote)
        .collect::<Option<Vec<_>>>()?;
    let (mfe, mae) = gross_executable_excursion_extrema(entry_price, quantity, direction, &path)?;
    Some([mfe, mae])
}

fn parse_observation(
    value: &Value,
    symbol: &str,
    strategy_name: &str,
    cutoff_timestamp_ms: u64,
) -> Option<ReplayObservation> {
    if value["symbol"].as_str()? != symbol || value["strategy"].as_str()? != strategy_name {
        return None;
    }
    if !matches!(
        value["reason"].as_str()?,
        "profit-protection"
            | "take-profit"
            | "stop-loss"
            | "trailing-stop"
            | "breakeven-protection"
            | "maximum-hold"
    ) {
        return None;
    }
    let exit_timestamp_ms = value["exit_timestamp_ms"].as_u64()?;
    let observed_at_ms = value["observed_at_ms"].as_u64()?;
    let event_id = value["event_id"].as_str()?.trim();
    let horizon_ms = value["horizon_ms"].as_u64()?;
    if exit_timestamp_ms == 0
        || event_id.is_empty()
        || horizon_ms == 0
        || observed_at_ms > cutoff_timestamp_ms
        || observed_at_ms < exit_timestamp_ms
    {
        return None;
    }
    let entry = &value["entry_context"];
    let quote_currency = symbol.rsplit_once('-').map(|(_, quote)| quote.to_owned());
    let entry_price = entry["average_price"].as_f64()?;
    let quantity = entry["quantity"].as_f64()?;
    let entry_fees = entry_fee_quote(entry, quote_currency.as_deref())?;
    let direction = match value["side"].as_str()? {
        "sell" => 1.0,
        "buy" => -1.0,
        _ => return None,
    };
    let stop_loss_percent = value["effective_stop_loss_percent"].as_f64()?;
    let take_profit_percent = value["effective_take_profit_percent"].as_f64()?;
    // strategy_decision is copied from the entry audit and preserves the
    // actual parameters applied to this position. Never infer a baseline
    // from current defaults: old/open-position policy can differ.
    let parameters = &value["strategy_decision"]["strategy_parameters"];
    let baseline = ProfitProtectionParameters {
        stop_loss_percent,
        take_profit_percent,
        activation_percent: parameters[ACTIVATION_KEY].as_f64()?,
        giveback_percent: parameters[GIVEBACK_KEY].as_f64()?,
        minimum_lock_percent: parameters[MINIMUM_LOCK_KEY].as_f64()?,
        trailing_activation_percent: optional_enabled_policy_parameter(
            &parameters[TRAILING_ACTIVATION_KEY],
        )?,
        trailing_distance_percent: optional_enabled_policy_parameter(
            &parameters[TRAILING_DISTANCE_KEY],
        )?,
        breakeven_activation_percent: optional_enabled_policy_parameter(
            &parameters[BREAKEVEN_ACTIVATION_KEY],
        )?,
    };
    if ![
        entry_price,
        quantity,
        entry_fees,
        stop_loss_percent,
        take_profit_percent,
        baseline.activation_percent,
        baseline.giveback_percent,
        baseline.minimum_lock_percent,
    ]
    .iter()
    .all(|number| number.is_finite())
        || entry_price <= 0.0
        || quantity <= 0.0
        || entry_fees < 0.0
    {
        return None;
    }
    let risk_reference = &entry["initial_risk_reference"];
    let initial_risk_currency = risk_reference["quote_currency"].as_str().map(str::to_owned);
    let entry_fill_ids = entry["entry_fill_ids"].as_array();
    let risk_fill_ids = risk_reference["fill_ids"].as_array();
    let realized_r_fill_ids = value["realized_r_evidence"]["initial_risk_fill_ids"].as_array();
    let initial_risk_quote = risk_reference["quote_amount"]
        .as_f64()
        .filter(|risk| risk.is_finite() && *risk > 0.0)
        .filter(|_| {
            risk_reference["schema_version"].as_u64() == Some(1)
                && risk_reference["status"].as_str() == Some("complete")
                && risk_reference["quote_currency"].as_str() == quote_currency.as_deref()
                && entry["entry_fill_costs_complete"].as_bool() == Some(true)
                && value["pre_exit_price_path_evidence"]["identity_complete"].as_bool()
                    == Some(true)
                && value["realized_r_evidence"]["status"].as_str() == Some("complete")
                && value["realized_r_evidence"]["schema_version"].as_u64() == Some(1)
                && value["realized_r_evidence"]["quote_currency"].as_str()
                    == quote_currency.as_deref()
                && value["realized_r_evidence"]["expected_quote_currency"].as_str()
                    == quote_currency.as_deref()
                && value["realized_r_evidence"]["initial_risk_quote_amount"].as_f64()
                    == risk_reference["quote_amount"].as_f64()
                && realized_r_fill_ids
                    .is_some_and(|ids| risk_fill_ids.is_some_and(|risk_ids| ids == risk_ids))
                && entry_fill_ids.is_some_and(|ids| !ids.is_empty())
                && risk_fill_ids.is_some_and(|ids| {
                    entry_fill_ids.is_some_and(|entry_ids| {
                        ids.len() == entry_ids.len() && ids.iter().all(|id| entry_ids.contains(id))
                    })
                })
        });
    let independent_reconciliation = &value["independent_reconciliation"];
    let independent_reconciliation_complete = independent_reconciliation["status"].as_str()
        == Some("reconciled")
        && independent_reconciliation["source"].as_str() == Some("paper_exchange_execution_ledger")
        && independent_reconciliation["evidence_epoch_id"]
            .as_str()
            .is_some_and(|epoch| !epoch.trim().is_empty());
    let post_path_evidence = &value["price_path_evidence"];
    let pre_path_evidence = &value["pre_exit_price_path_evidence"];
    if post_path_evidence["complete"].as_bool() != Some(true)
        || pre_path_evidence["complete"].as_bool() != Some(true)
    {
        return None;
    }
    let pre_exit_path = executable_quote_samples(&value["pre_exit_price_path"])?;
    if pre_exit_path.is_empty()
        || pre_exit_path
            .iter()
            .any(|quote| quote.timestamp_ms > exit_timestamp_ms)
    {
        return None;
    }
    let post_exit_path = executable_quote_samples(&value["price_path"])?;
    if post_exit_path
        .iter()
        .any(|quote| quote.timestamp_ms < exit_timestamp_ms)
    {
        return None;
    }
    if !has_horizon_coverage(&post_exit_path, exit_timestamp_ms, horizon_ms) {
        return None;
    }
    let mut path = pre_exit_path.clone();
    path.extend(post_exit_path);
    path.sort_by_key(|quote| quote.timestamp_ms);
    path.dedup_by_key(|quote| quote.timestamp_ms);
    if path.len() < 2 || path.last()?.timestamp_ms > observed_at_ms {
        return None;
    }
    let quote_currency_str = quote_currency.as_deref()?;
    let fee_attribution =
        counterfactual_exit_fee_attribution(value, symbol, quote_currency_str, &path)?;
    if fee_attribution.rate_by_timestamp.is_empty()
        || fee_attribution
            .rate_by_timestamp
            .values()
            .any(|rate| !valid_counterfactual_exit_fee_rate(*rate))
        || !valid_exit_policy_inputs(
            strategy_name,
            stop_loss_percent,
            take_profit_percent,
            baseline,
        )
    {
        return None;
    }
    // Gross and net MFE/MAE use only the path before the actual close. The
    // post-exit path is reserved for counterfactual holding replay.
    let (gross_executable_mfe_percent, gross_executable_mae_percent) =
        gross_executable_excursion_extrema(entry_price, quantity, direction, &pre_exit_path)?;
    let (net_executable_mfe_percent, net_executable_mae_percent) =
        net_executable_excursion_extrema(
            entry_price,
            quantity,
            direction,
            entry_fees,
            &pre_exit_path,
            &fee_attribution,
        )?;
    let actual_exit_net_return_percent = value["exit_return_percent"].as_f64()?;
    if !actual_exit_net_return_percent.is_finite() {
        return None;
    }
    let entry_timestamp_ms = entry["timestamp_ms"].as_u64();
    let maximum_holding_duration_days =
        value["strategy_decision"]["strategy_parameters"]["maximum_hold_days"]
            .as_f64()
            .filter(|days| valid_maximum_hold_days(strategy_name, *days));
    let provenance_profile_id = value["exit_parameter_provenance"]["profile_id"]
        .as_str()
        .map(str::to_owned);
    let decision_profile_id = entry["strategy_decision"]["learning_profile_id"]
        .as_str()
        .map(str::to_owned);
    let provenance_profile_version = value["exit_parameter_provenance"]["profile_version"].as_u64();
    let decision_profile_version = entry["strategy_decision"]["learning_profile_version"].as_u64();
    if provenance_profile_id
        .as_ref()
        .zip(decision_profile_id.as_ref())
        .is_some_and(|(provenance, decision)| provenance != decision)
        || provenance_profile_version
            .zip(decision_profile_version)
            .is_some_and(|(provenance, decision)| provenance != decision)
    {
        return None;
    }
    let (initial_entry_notional_quote, entry_fill_timing) =
        entry_fill_timing(entry, Some(quote_currency_str))
            .map(|(notional, fills)| (Some(notional), Some(fills)))
            .unwrap_or((None, None));
    let measured_slippage_quote = measured_slippage_from_fill_lineage(value, quote_currency_str);
    let measured_slippage_currency = measured_slippage_quote.map(|_| quote_currency_str.to_owned());
    let fx_path = parse_timestamped_quote_currency_fx_path(
        &value["fx_path"],
        symbol,
        quote_currency_str,
        &path,
    );
    Some(ReplayObservation {
        event_id: event_id.to_owned(),
        exit_timestamp_ms,
        observed_at_ms,
        direction,
        entry_price,
        quantity,
        entry_fees,
        initial_risk_quote,
        initial_risk_currency,
        quote_currency,
        fx_path,
        market_regime: value["market_regime"]
            .as_str()
            .or_else(|| value["strategy_decision"]["market_regime"].as_str())
            .map(str::to_owned),
        entry_timestamp_ms,
        maximum_holding_duration_days,
        profile_id: provenance_profile_id.or(decision_profile_id),
        profile_version: provenance_profile_version.or(decision_profile_version),
        initial_entry_notional_quote,
        entry_fill_timing,
        execution_costs_complete: entry["entry_fill_costs_complete"].as_bool() == Some(true)
            && value["exit_fill_evidence"]["fees_complete"].as_bool() == Some(true)
            && value["realized_r_evidence"]["fee_coverage_complete"].as_bool() == Some(true),
        counterfactual_exit_fee_attribution: fee_attribution,
        gross_executable_mfe_percent,
        gross_executable_mae_percent,
        net_executable_mfe_percent,
        net_executable_mae_percent,
        measured_slippage_quote,
        measured_slippage_currency,
        independent_reconciliation_complete,
        stop_loss_percent,
        take_profit_percent,
        baseline,
        actual_exit_net_return_percent,
        exit_reason: value["reason"].as_str()?.to_owned(),
        path,
    })
}

fn replay_exit_reason_name(reason: ReplayExitReason) -> &'static str {
    match reason {
        ReplayExitReason::StopLoss => "stop_loss",
        ReplayExitReason::BreakevenProtection => "breakeven_protection",
        ReplayExitReason::TrailingStop => "trailing_stop",
        ReplayExitReason::ProfitProtection => "profit_protection",
        ReplayExitReason::MaximumHold => "maximum_hold",
        ReplayExitReason::TakeProfit => "take_profit",
        ReplayExitReason::Horizon => "horizon",
    }
}

#[derive(Clone)]
struct DurableReplayFeeSchedule {
    id: String,
    version: String,
    effective_from_ms: u64,
    effective_to_ms: Option<u64>,
    maker_rate: f64,
    taker_rate: f64,
    source_event_id: String,
    source_epoch: String,
    source_cursor: u64,
    source_record_id: String,
    source_timestamp_ms: u64,
}

impl DurableReplayFeeSchedule {
    fn covers(&self, timestamp_ms: u64) -> bool {
        self.effective_from_ms <= timestamp_ms
            && self.effective_to_ms.is_none_or(|to| timestamp_ms < to)
    }
}

#[derive(Clone)]
struct StreamingPolicyState {
    parameters: ProfitProtectionParameters,
    peak_net_return_percent: f64,
    outcome: Option<ReplayOutcome>,
    exit_source: Option<Value>,
}

impl StreamingPolicyState {
    fn new(parameters: ProfitProtectionParameters) -> Self {
        Self {
            parameters,
            peak_net_return_percent: f64::NEG_INFINITY,
            outcome: None,
            exit_source: None,
        }
    }

    fn observe(
        &mut self,
        timestamp_ms: u64,
        executable_price: f64,
        net_return_percent: f64,
        entry_timestamp_ms: u64,
        maximum_hold_ms: Option<u64>,
        sample: &Value,
    ) {
        if self.outcome.is_some() {
            return;
        }
        self.peak_net_return_percent = self.peak_net_return_percent.max(net_return_percent);
        let parameters = self.parameters;
        let reason = if net_return_percent <= -parameters.stop_loss_percent {
            Some(ReplayExitReason::StopLoss)
        } else if parameters
            .breakeven_activation_percent
            .is_some_and(|activation| {
                self.peak_net_return_percent >= activation && net_return_percent <= 0.0
            })
        {
            Some(ReplayExitReason::BreakevenProtection)
        } else if let (Some(activation), Some(distance)) = (
            parameters.trailing_activation_percent,
            parameters.trailing_distance_percent,
        ) && self.peak_net_return_percent >= activation
            && net_return_percent <= self.peak_net_return_percent - distance
        {
            Some(ReplayExitReason::TrailingStop)
        } else if self.peak_net_return_percent >= parameters.activation_percent
            && net_return_percent
                <= (self.peak_net_return_percent - parameters.giveback_percent)
                    .max(parameters.minimum_lock_percent)
        {
            Some(ReplayExitReason::ProfitProtection)
        } else if maximum_hold_ms
            .is_some_and(|maximum| timestamp_ms.saturating_sub(entry_timestamp_ms) >= maximum)
        {
            Some(ReplayExitReason::MaximumHold)
        } else if net_return_percent >= parameters.take_profit_percent {
            Some(ReplayExitReason::TakeProfit)
        } else {
            None
        };
        if let Some(reason) = reason {
            self.outcome = Some(ReplayOutcome {
                net_return_percent,
                exit_price: executable_price,
                exit_timestamp_ms: timestamp_ms,
                exit_reason: reason,
            });
            self.exit_source = Some(sample.clone());
        }
    }

    fn finish(
        &mut self,
        last_timestamp_ms: u64,
        last_executable_price: f64,
        last_net_return_percent: f64,
        last_sample: &Value,
    ) -> Option<()> {
        if self.outcome.is_none() {
            self.outcome = Some(ReplayOutcome {
                net_return_percent: last_net_return_percent,
                exit_price: last_executable_price,
                exit_timestamp_ms: last_timestamp_ms,
                exit_reason: ReplayExitReason::Horizon,
            });
            self.exit_source = Some(last_sample.clone());
        }
        Some(())
    }
}

/// Bounded-memory replay state. Callers stream chronological SQLite pages via
/// `push_sample`; no full path vector or per-quote fee map is retained.
pub struct DurableTradeWhatIfReplay {
    context: Value,
    trade_id: String,
    symbol: String,
    strategy_name: String,
    quote_currency: String,
    path_epoch: String,
    total_sample_count: u64,
    entry_price: f64,
    quantity: f64,
    direction: f64,
    entry_fees: f64,
    entry_notional: f64,
    entry_timestamp_ms: u64,
    exit_timestamp_ms: u64,
    horizon_ms: u64,
    baseline_maximum_hold_ms: Option<u64>,
    baseline_maximum_hold_days: Option<f64>,
    candidate_maximum_hold_ms: Option<u64>,
    candidate_maximum_hold_days: Option<f64>,
    schedules: Vec<DurableReplayFeeSchedule>,
    baseline: StreamingPolicyState,
    candidate: StreamingPolicyState,
    candidate_policy_id: String,
    candidate_policy_version: String,
    threshold_crossings: Vec<Value>,
    matched_threshold_crossings: usize,
    sample_count: u64,
    post_exit_sample_count: u64,
    previous_timestamp_ms: Option<u64>,
    previous_sequence: Option<u64>,
    first_timestamp_ms: Option<u64>,
    last_timestamp_ms: Option<u64>,
    first_post_exit_ms: Option<u64>,
    last_post_exit_ms: Option<u64>,
    previous_post_exit_ms: Option<u64>,
    maximum_post_exit_gap_ms: u64,
    last_sample: Option<Value>,
    last_net_return_percent: Option<f64>,
}

impl DurableTradeWhatIfReplay {
    pub fn new(
        context: &Value,
        path_metadata: &Value,
        candidate_policy_id: &str,
        candidate_policy_version: &str,
        candidate: ProfitProtectionParameters,
    ) -> Option<Self> {
        Self::new_with_maximum_holding_duration(
            context,
            path_metadata,
            candidate_policy_id,
            candidate_policy_version,
            candidate,
            None,
        )
    }

    pub fn new_with_maximum_holding_duration(
        context: &Value,
        path_metadata: &Value,
        candidate_policy_id: &str,
        candidate_policy_version: &str,
        candidate: ProfitProtectionParameters,
        candidate_maximum_holding_duration_days: Option<f64>,
    ) -> Option<Self> {
        let trade_id = context["trade_id"].as_str()?.trim();
        let symbol = context["symbol"].as_str()?;
        let strategy_name = context["strategy"].as_str()?;
        let policy_strategy = strategy::Strategy::from_name(strategy_name)?;
        let parameter_grids = policy_parameter_grids(policy_strategy);
        let quote_currency = symbol.rsplit_once('-')?.1;
        let path_epoch = path_metadata["path_epoch"].as_str()?;
        let total_sample_count = path_metadata["sample_count"].as_u64()?;
        if trade_id.is_empty()
            || context["durable_context_schema_version"].as_u64() != Some(1)
            || path_metadata["trade_id"].as_str()? != trade_id
            || path_metadata["history_complete"].as_bool() != Some(true)
            || path_metadata["complete"].as_bool() != Some(true)
            || path_metadata["segment_count"].as_u64() != Some(1)
            || total_sample_count == 0
            || !valid_evidence_identifier(Some(candidate_policy_id))
            || !valid_evidence_identifier(Some(candidate_policy_version))
        {
            return None;
        }
        let entry = &context["entry_context"];
        let entry_price = entry["average_price"].as_f64()?;
        let quantity = entry["quantity"].as_f64()?;
        let entry_timestamp_ms = entry["timestamp_ms"].as_u64()?;
        let entry_fees = entry_fee_quote(entry, Some(quote_currency))?;
        let entry_notional = entry_price * quantity;
        let direction = match context["side"].as_str()? {
            "sell" => 1.0,
            "buy" => -1.0,
            _ => return None,
        };
        if !entry_price.is_finite()
            || entry_price <= 0.0
            || !quantity.is_finite()
            || quantity <= 0.0
            || !entry_notional.is_finite()
            || entry_notional <= 0.0
        {
            return None;
        }
        let exit_timestamp_ms = context["exit_timestamp_ms"].as_u64()?;
        let horizon_ms = context["horizon_ms"].as_u64()?;
        if exit_timestamp_ms == 0
            || horizon_ms == 0
            || context["observed_at_ms"].as_u64()? < exit_timestamp_ms
            || context["exit_fill_evidence"]["fees_complete"].as_bool() != Some(true)
            || context["exit_fill_evidence"]["fills"]
                .as_array()?
                .is_empty()
            || context["independent_reconciliation"]["status"].as_str() != Some("reconciled")
            || context["independent_reconciliation"]["source"].as_str()
                != Some("paper_exchange_execution_ledger")
            || !valid_evidence_identifier(
                context["independent_reconciliation"]["evidence_epoch_id"].as_str(),
            )
        {
            return None;
        }
        let provenance = &context["exit_parameter_provenance"];
        let entry_decision = &entry["strategy_decision"];
        if provenance["schema_version"].as_u64() != Some(1)
            || provenance["profile_id"].as_str().is_none_or(str::is_empty)
            || provenance["profile_version"].as_u64().is_none()
            || provenance["profile_id"] != entry_decision["learning_profile_id"]
            || provenance["profile_version"] != entry_decision["learning_profile_version"]
            || (provenance["exit_policy_profile_id"].is_string()
                != provenance["exit_policy_profile_version"].is_u64())
        {
            return None;
        }
        let initial_risk = &entry["initial_risk_reference"];
        if initial_risk["schema_version"].as_u64() != Some(1)
            || initial_risk["status"].as_str() != Some("complete")
            || initial_risk["quote_currency"].as_str() != Some(quote_currency)
            || initial_risk["quote_amount"]
                .as_f64()
                .is_none_or(|risk| !risk.is_finite() || risk <= 0.0)
        {
            return None;
        }
        let stop_loss = context["effective_stop_loss_percent"].as_f64()?;
        let take_profit = context["effective_take_profit_percent"].as_f64()?;
        let parameters = &entry_decision["strategy_parameters"];
        let baseline = ProfitProtectionParameters {
            stop_loss_percent: stop_loss,
            take_profit_percent: take_profit,
            activation_percent: parameters[ACTIVATION_KEY].as_f64()?,
            giveback_percent: parameters[GIVEBACK_KEY].as_f64()?,
            minimum_lock_percent: parameters[MINIMUM_LOCK_KEY].as_f64()?,
            trailing_activation_percent: optional_enabled_policy_parameter(
                &parameters[TRAILING_ACTIVATION_KEY],
            )?,
            trailing_distance_percent: optional_enabled_policy_parameter(
                &parameters[TRAILING_DISTANCE_KEY],
            )?,
            breakeven_activation_percent: optional_enabled_policy_parameter(
                &parameters[BREAKEVEN_ACTIVATION_KEY],
            )?,
        };
        if !valid_exit_policy_inputs(strategy_name, stop_loss, take_profit, baseline) {
            return None;
        }
        if !valid_candidate_policy_parameters(candidate, baseline, &parameter_grids) {
            return None;
        }
        let captured_maximum_hold_spec = captured_maximum_hold_days_spec(context);
        let captured_baseline_maximum_hold_ms =
            context["exit_parameter_provenance"]["maximum_holding_duration"]["effective_ms"]
                .as_u64()
                .or_else(|| {
                    context["exit_parameter_provenance"]["maximum_holding_duration"]["selected_ms"]
                        .as_u64()
                });
        let baseline_maximum_hold_ms = if let Some(duration_ms) = captured_baseline_maximum_hold_ms
        {
            if duration_ms == 0 {
                return None;
            }
            Some(duration_ms)
        } else if let Some(days) = parameters["maximum_hold_days"].as_f64() {
            if !days.is_finite() || days <= 0.0 {
                return None;
            }
            Some(hold_duration_days_to_ms(days)?)
        } else {
            None
        };
        let baseline_maximum_hold_days =
            baseline_maximum_hold_ms.map(|duration_ms| duration_ms as f64 / MS_PER_DAY);
        let candidate_maximum_hold_ms = if let Some(days) = candidate_maximum_holding_duration_days
        {
            let (_, min, max, step) = captured_maximum_hold_spec?;
            if !valid_hold_days_in_captured_spec(days, min, max, step) {
                return None;
            }
            Some(hold_duration_days_to_ms(days)?)
        } else {
            baseline_maximum_hold_ms
        };
        let candidate_maximum_hold_days =
            candidate_maximum_holding_duration_days.or(baseline_maximum_hold_days);
        let schedules = durable_replay_fee_schedules(
            &context["counterfactual_exit_fee_attribution"],
            symbol,
            quote_currency,
        )?;
        validate_durable_replay_fills(context, quote_currency, &schedules)?;
        let threshold_crossings = context["pre_exit_price_path_evidence"]["threshold_crossings"]
            .as_array()?
            .clone();
        let mut prior_crossing = None;
        for crossing in &threshold_crossings {
            let timestamp = crossing["timestamp_ms"].as_u64()?;
            let threshold = crossing["threshold_percent"].as_f64()?;
            let observed = crossing["observed_net_return_percent"].as_f64()?;
            let expected_quote_side = if direction > 0.0 { "bid" } else { "ask" };
            let threshold_contract_valid = match crossing["threshold_type"].as_str()? {
                "stop_loss" => {
                    threshold < 0.0
                        && crossing["threshold_comparator"].as_str() == Some("less_than_or_equal")
                        && observed <= threshold
                }
                "take_profit" => {
                    threshold > 0.0
                        && crossing["threshold_comparator"].as_str()
                            == Some("greater_than_or_equal")
                        && observed >= threshold
                }
                _ => false,
            };
            if crossing["schema_version"].as_u64() != Some(1)
                || timestamp < entry_timestamp_ms
                || timestamp > exit_timestamp_ms
                || prior_crossing.is_some_and(|prior| timestamp < prior)
                || crossing["position_path_epoch"].as_str() != Some(path_epoch)
                || crossing["quote_side"].as_str() != Some(expected_quote_side)
                || !threshold_contract_valid
                || !valid_evidence_identifier(crossing["quote_source_system"].as_str())
                || !valid_evidence_identifier(crossing["quote_source_epoch"].as_str())
                || crossing["quote_source_cursor"]
                    .as_u64()
                    .is_none_or(|cursor| cursor == 0)
                || !valid_evidence_identifier(crossing["quote_source_record_id"].as_str())
            {
                return None;
            }
            prior_crossing = Some(timestamp);
        }
        Some(Self {
            context: context.clone(),
            trade_id: trade_id.to_owned(),
            symbol: symbol.to_owned(),
            strategy_name: strategy_name.to_owned(),
            quote_currency: quote_currency.to_owned(),
            path_epoch: path_epoch.to_owned(),
            total_sample_count,
            entry_price,
            quantity,
            direction,
            entry_fees,
            entry_notional,
            entry_timestamp_ms,
            exit_timestamp_ms,
            horizon_ms,
            baseline_maximum_hold_ms,
            baseline_maximum_hold_days,
            candidate_maximum_hold_ms,
            candidate_maximum_hold_days,
            schedules,
            baseline: StreamingPolicyState::new(baseline),
            candidate: StreamingPolicyState::new(candidate),
            candidate_policy_id: candidate_policy_id.to_owned(),
            candidate_policy_version: candidate_policy_version.to_owned(),
            threshold_crossings,
            matched_threshold_crossings: 0,
            sample_count: 0,
            post_exit_sample_count: 0,
            previous_timestamp_ms: None,
            previous_sequence: None,
            first_timestamp_ms: None,
            last_timestamp_ms: None,
            first_post_exit_ms: None,
            last_post_exit_ms: None,
            previous_post_exit_ms: None,
            maximum_post_exit_gap_ms: 0,
            last_sample: None,
            last_net_return_percent: None,
        })
    }

    pub fn push_sample(&mut self, sample: &Value) -> bool {
        let Some(timestamp) = sample["timestamp"].as_u64() else {
            return false;
        };
        let Some(sequence) = sample["sequence"].as_u64() else {
            return false;
        };
        let Some(epoch) = sample["epoch"].as_str() else {
            return false;
        };
        let Some(bid) = sample["bid"].as_f64() else {
            return false;
        };
        let Some(ask) = sample["ask"].as_f64() else {
            return false;
        };
        let Some(source_updated_at) = sample["source_updated_at_ms"].as_u64() else {
            return false;
        };
        let Some(max_age) = sample["freshness_max_age_ms"].as_u64() else {
            return false;
        };
        let post_exit_gap_policy_applies = timestamp > self.exit_timestamp_ms
            || self
                .previous_timestamp_ms
                .is_some_and(|previous| previous > self.exit_timestamp_ms);
        let maximum_sample_gap_ms = if post_exit_gap_policy_applies {
            MAX_DURABLE_POST_EXIT_SAMPLE_GAP_MS
        } else {
            1_000
        };
        if timestamp == 0
            || timestamp > self.context["observed_at_ms"].as_u64().unwrap_or_default()
            || sequence == 0
            || epoch != self.path_epoch
            || !bid.is_finite()
            || bid <= 0.0
            || !ask.is_finite()
            || ask < bid
            || sample["source_fresh"].as_bool() != Some(true)
            || sample["freshness_contract_version"].as_u64() != Some(1)
            || max_age == 0
            || source_updated_at > timestamp
            || timestamp.saturating_sub(source_updated_at) > max_age
            || !valid_evidence_identifier(sample["quote_source_system"].as_str())
            || !valid_evidence_identifier(sample["quote_source_epoch"].as_str())
            || sample["quote_source_cursor"]
                .as_u64()
                .is_none_or(|cursor| cursor == 0)
            || !valid_evidence_identifier(sample["quote_source_record_id"].as_str())
            || self.previous_timestamp_ms.is_some_and(|previous| {
                timestamp <= previous || timestamp.saturating_sub(previous) > maximum_sample_gap_ms
            })
            || self
                .previous_sequence
                .is_some_and(|previous| sequence != previous.saturating_add(1))
            || (self.sample_count == 0 && sequence != 1)
            || (self.sample_count == 0 && timestamp.saturating_sub(self.entry_timestamp_ms) > 1_000)
        {
            return false;
        }
        let covering = self
            .schedules
            .iter()
            .filter(|schedule| {
                schedule.covers(timestamp) && schedule.source_timestamp_ms <= timestamp
            })
            .collect::<Vec<_>>();
        if covering.len() != 1 {
            return false;
        }
        let fee_rate = covering[0].taker_rate;
        let executable = if self.direction > 0.0 { bid } else { ask };
        let exit_fee_quote = executable * self.quantity * fee_rate;
        let net_return_percent = ((executable - self.entry_price) * self.quantity * self.direction
            - self.entry_fees
            - exit_fee_quote)
            / self.entry_notional
            * 100.0;
        if !net_return_percent.is_finite() {
            return false;
        }
        let expected_quote_side = if self.direction > 0.0 { "bid" } else { "ask" };
        while let Some(crossing) = self
            .threshold_crossings
            .get(self.matched_threshold_crossings)
        {
            let crossing_timestamp = crossing["timestamp_ms"].as_u64().unwrap_or_default();
            if crossing_timestamp < timestamp {
                return false;
            }
            if crossing_timestamp > timestamp {
                break;
            }
            if crossing["quote_source_epoch"] != sample["quote_source_epoch"]
                || crossing["quote_source_system"] != sample["quote_source_system"]
                || crossing["quote_source_cursor"] != sample["quote_source_cursor"]
                || crossing["quote_source_record_id"] != sample["quote_source_record_id"]
                || crossing["quote_side"].as_str() != Some(expected_quote_side)
                || crossing["close_mark"].as_f64().is_none_or(|mark| {
                    !mark.is_finite()
                        || (mark - executable).abs()
                            > 1e-12 * mark.abs().max(executable.abs()).max(1.0)
                })
            {
                return false;
            }
            self.matched_threshold_crossings += 1;
        }
        self.baseline.observe(
            timestamp,
            executable,
            net_return_percent,
            self.entry_timestamp_ms,
            self.baseline_maximum_hold_ms,
            sample,
        );
        self.candidate.observe(
            timestamp,
            executable,
            net_return_percent,
            self.entry_timestamp_ms,
            self.candidate_maximum_hold_ms,
            sample,
        );
        if timestamp >= self.exit_timestamp_ms {
            self.post_exit_sample_count = self.post_exit_sample_count.saturating_add(1);
            if let Some(previous) = self.previous_post_exit_ms {
                self.maximum_post_exit_gap_ms = self
                    .maximum_post_exit_gap_ms
                    .max(timestamp.saturating_sub(previous));
            } else {
                self.first_post_exit_ms = Some(timestamp);
            }
            self.last_post_exit_ms = Some(timestamp);
            self.previous_post_exit_ms = Some(timestamp);
        }
        self.first_timestamp_ms.get_or_insert(timestamp);
        self.last_timestamp_ms = Some(timestamp);
        self.previous_timestamp_ms = Some(timestamp);
        self.previous_sequence = Some(sequence);
        self.sample_count = self.sample_count.saturating_add(1);
        self.last_sample = Some(sample.clone());
        self.last_net_return_percent = Some(net_return_percent);
        true
    }

    pub fn processed_sample_count(&self) -> u64 {
        self.sample_count
    }

    pub fn finish(mut self) -> Option<Value> {
        if self.sample_count != self.total_sample_count
            || self.matched_threshold_crossings != self.threshold_crossings.len()
            || self
                .first_timestamp_ms
                .is_none_or(|first| first.saturating_sub(self.entry_timestamp_ms) > 1_000)
        {
            return None;
        }
        let first_post = self.first_post_exit_ms?;
        let last_post = self.last_post_exit_ms?;
        let edge_gap_limit = self
            .horizon_ms
            .saturating_mul(MAX_POST_EXIT_PATH_GAP_PERCENT)
            / 100;
        let coverage_required = self.horizon_ms.saturating_mul(MIN_HORIZON_COVERAGE_PERCENT) / 100;
        if self.post_exit_sample_count < MIN_POST_EXIT_PATH_SAMPLES as u64
            || first_post.saturating_sub(self.exit_timestamp_ms) > edge_gap_limit
            || last_post.saturating_sub(self.exit_timestamp_ms) < coverage_required
            || self.maximum_post_exit_gap_ms > edge_gap_limit
        {
            return None;
        }
        let last_sample = self.last_sample.as_ref()?;
        let last_timestamp = self.last_timestamp_ms?;
        let last_executable = if self.direction > 0.0 {
            last_sample["bid"].as_f64()?
        } else {
            last_sample["ask"].as_f64()?
        };
        let last_net = self.last_net_return_percent?;
        self.baseline
            .finish(last_timestamp, last_executable, last_net, last_sample)?;
        self.candidate
            .finish(last_timestamp, last_executable, last_net, last_sample)?;
        let baseline = self.baseline.outcome?;
        let candidate = self.candidate.outcome?;
        let exit_sample = self.candidate.exit_source.as_ref()?;
        let fee_schedule_versions = self
            .schedules
            .iter()
            .map(|schedule| {
                serde_json::json!({
                    "fee_schedule_id": schedule.id,
                    "fee_schedule_version": schedule.version,
                    "source_event_id": schedule.source_event_id,
                    "source_epoch": schedule.source_epoch,
                    "source_cursor": schedule.source_cursor,
                    "source_record_id": schedule.source_record_id,
                    "source_timestamp_utc_ms": schedule.source_timestamp_ms
                })
            })
            .collect::<Vec<_>>();
        Some(serde_json::json!({
            "schema_version":1,"status":"complete","scope":"research_only_historical_what_if",
            "learning_eligible":false,"trade_id":self.trade_id,
            "source_event_id":self.context["event_id"],"symbol":self.symbol,"strategy":self.strategy_name,
            "durable_path_sample_count":self.sample_count,"path_epoch":self.path_epoch,
            "source_threshold_crossings":self.threshold_crossings,
            "baseline_policy":{
                "profile_id":self.context["exit_parameter_provenance"]["profile_id"],
                "profile_version":self.context["exit_parameter_provenance"]["profile_version"],
                "policy_profile_id":self.context["exit_parameter_provenance"]["exit_policy_profile_id"],
                "policy_profile_version":self.context["exit_parameter_provenance"]["exit_policy_profile_version"],
                "policy_as_of_ms":self.context["exit_parameter_provenance"]["exit_policy_as_of_ms"],
                "parameters":self.baseline.parameters,
                "maximum_holding_duration_days":self.baseline_maximum_hold_days,
                "maximum_holding_duration_ms":self.baseline_maximum_hold_ms,
                "maximum_holding_duration_specification":self.context["exit_parameter_provenance"]["strategy_parameter_specification"]["maximum_hold_days"],
                "duration_unit":"days"
            },
            "candidate_policy":{"policy_id":self.candidate_policy_id,"policy_version":self.candidate_policy_version,
                "parameters":self.candidate.parameters,
                "maximum_holding_duration_days":self.candidate_maximum_hold_days,
                "maximum_holding_duration_ms":self.candidate_maximum_hold_ms,
                "duration_unit":"days"},
            "baseline_replay_net_return_percent":baseline.net_return_percent,
            "candidate_replay_net_return_percent":candidate.net_return_percent,
            "candidate_minus_baseline_net_return_percent":candidate.net_return_percent-baseline.net_return_percent,
            "candidate_exit":{"timestamp_ms":candidate.exit_timestamp_ms,"price":candidate.exit_price,
                "reason":replay_exit_reason_name(candidate.exit_reason),
                "quote_source_system":exit_sample["quote_source_system"],
                "quote_source_epoch":exit_sample["quote_source_epoch"],
                "quote_source_cursor":exit_sample["quote_source_cursor"],
                "quote_source_record_id":exit_sample["quote_source_record_id"]},
            "fee_schedule_versions":fee_schedule_versions,"fx_conversion_count":0,
            "actual_exit_net_return_percent":self.context["exit_return_percent"],
            "actual_exit_reason":self.context["reason"],"quote_currency":self.quote_currency
        }))
    }
}

fn durable_replay_fee_schedules(
    attribution: &Value,
    symbol: &str,
    quote_currency: &str,
) -> Option<Vec<DurableReplayFeeSchedule>> {
    if attribution["schema_version"].as_u64() != Some(1) {
        return None;
    }
    let mut schedules = Vec::new();
    let mut identities = BTreeSet::new();
    for schedule in attribution["fee_schedules"].as_array()? {
        let id = schedule["fee_schedule_id"].as_str()?;
        let version = schedule["fee_schedule_version"].as_str()?;
        let effective_from_ms = schedule["effective_from_utc_ms"].as_u64()?;
        let source_timestamp = schedule["source_timestamp_utc_ms"].as_u64()?;
        let source_event_id = schedule["source_event_id"].as_str()?;
        let maker_rate = schedule["maker_rate"].as_f64()?;
        let taker_rate = schedule["taker_rate"].as_f64()?;
        let source_epoch = schedule["source_epoch"].as_str()?;
        let source_cursor = schedule["source_cursor"].as_u64()?;
        let source_record_id = schedule["source_record_id"].as_str()?;
        if schedule["source_system"].as_str() != Some("paper_exchange_simulator_configuration")
            || schedule["source_schema_version"].as_str()
                != Some("paper_exchange_financial_evidence:v1")
            || schedule["symbol"].as_str() != Some(symbol)
            || !valid_evidence_identifier(Some(id))
            || !valid_evidence_identifier(Some(version))
            || !valid_evidence_identifier(schedule["source_event_id"].as_str())
            || !valid_evidence_identifier(Some(source_epoch))
            || !valid_evidence_identifier(Some(source_record_id))
            || source_cursor == 0
            || effective_from_ms == 0
            || source_timestamp == 0
            || !valid_counterfactual_exit_fee_rate(taker_rate)
            || !valid_counterfactual_exit_fee_rate(maker_rate)
            || (!schedule["effective_to_utc_ms"].is_null()
                && schedule["effective_to_utc_ms"].as_u64().is_none())
        {
            return None;
        }
        let effective_to_ms = schedule["effective_to_utc_ms"].as_u64();
        if effective_to_ms.is_some_and(|to| to <= effective_from_ms)
            || !identities.insert((id.to_owned(), version.to_owned()))
        {
            return None;
        }
        schedules.push(DurableReplayFeeSchedule {
            id: id.to_owned(),
            version: version.to_owned(),
            effective_from_ms,
            effective_to_ms,
            maker_rate,
            taker_rate,
            source_event_id: source_event_id.to_owned(),
            source_epoch: source_epoch.to_owned(),
            source_cursor,
            source_record_id: source_record_id.to_owned(),
            source_timestamp_ms: source_timestamp,
        });
    }
    if schedules.is_empty()
        || schedules
            .iter()
            .any(|schedule| schedule.source_epoch.is_empty())
    {
        return None;
    }
    let exit_ref = &attribution["exit_fee_schedule_ref"];
    let exit_timestamp = exit_ref["timestamp_ms"].as_u64()?;
    let covering_exit = schedules
        .iter()
        .filter(|schedule| schedule.covers(exit_timestamp))
        .collect::<Vec<_>>();
    let exit_id = exit_ref["fee_schedule_id"].as_str()?;
    let exit_version = exit_ref["fee_schedule_version"].as_str()?;
    if covering_exit.len() != 1
        || covering_exit[0].id != exit_id
        || covering_exit[0].version != exit_version
        || exit_ref["exit_order_class"].as_str() != Some("taker")
        || exit_ref["applied_rate"].as_f64() != Some(covering_exit[0].taker_rate)
        || exit_ref["fee_currency"].as_str() != Some(quote_currency)
        || !exit_ref["fee_currency_conversion"].is_null()
    {
        return None;
    }
    Some(schedules)
}

fn validate_durable_replay_fills(
    context: &Value,
    quote_currency: &str,
    schedules: &[DurableReplayFeeSchedule],
) -> Option<()> {
    let exit_timestamp = context["exit_timestamp_ms"].as_u64()?;
    let entry_fills = context["entry_context"]["entry_fill_links"].as_array()?;
    let exit_fills = context["exit_fill_evidence"]["fills"].as_array()?;
    if entry_fills.is_empty() || exit_fills.is_empty() {
        return None;
    }
    for (fills, exit) in [(entry_fills, false), (exit_fills, true)] {
        for fill in fills {
            let id = fill["paper_exchange_fee_schedule_id"].as_str()?;
            let version = fill["paper_exchange_fee_schedule_version"].as_str()?;
            let schedule = schedules
                .iter()
                .find(|schedule| schedule.id == id && schedule.version == version)?;
            let event = &fill["paper_exchange_fee_schedule_evidence"];
            let fee = fill["fee_amount"].as_f64()?;
            let paper_fee = fill["paper_exchange_fee_amount"].as_f64()?;
            let currency = fill["fee_currency"].as_str()?;
            let class = fill["paper_exchange_fee_order_class"].as_str()?;
            let rate = match class {
                "maker" => fill["paper_exchange_fee_schedule_evidence"]["maker_rate"].as_f64()?,
                "taker" => fill["paper_exchange_fee_schedule_evidence"]["taker_rate"].as_f64()?,
                _ => return None,
            };
            let expected_rate = match class {
                "maker" => schedule.maker_rate,
                "taker" => schedule.taker_rate,
                _ => return None,
            };
            let timestamp = if exit {
                fill["timestamp_ms"].as_u64().unwrap_or(exit_timestamp)
            } else {
                fill["timestamp_ms"].as_u64()?
            };
            if fill["fee_known"].as_bool() != Some(true)
                || event["fee_schedule_id"].as_str() != Some(id)
                || event["fee_schedule_version"].as_str() != Some(version)
                || event["source_epoch"].as_str() != Some(schedule.source_epoch.as_str())
                || event["source_cursor"].as_u64() != Some(schedule.source_cursor)
                || event["source_record_id"].as_str() != Some(schedule.source_record_id.as_str())
                || fill["paper_exchange_fee_currency"].as_str() != Some(quote_currency)
                || currency != quote_currency
                || !fee.is_finite()
                || !paper_fee.is_finite() || paper_fee >= 0.0
                || (fee.abs() - paper_fee.abs()).abs()
                    > 1e-9 * fee.abs().max(paper_fee.abs()).max(1.0)
                || !valid_counterfactual_exit_fee_rate(rate)
                || rate != expected_rate
                || schedule.source_timestamp_ms > timestamp
                || (!exit && !schedule.covers(timestamp))
                || (exit && (id != context["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["fee_schedule_id"].as_str()?
                    || version != context["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["fee_schedule_version"].as_str()?))
            {
                return None;
            }
        }
    }
    Some(())
}

fn maximum_hold_days_spec(strategy_name: &str) -> Option<(f64, f64, f64, f64)> {
    let strategy = strategy::Strategy::from_name(strategy_name)?;
    let spec = strategy
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == "maximum_hold_days")?;
    Some((spec.default, spec.min, spec.max, spec.step))
}

fn valid_maximum_hold_days(strategy_name: &str, days: f64) -> bool {
    let Some((_, min, max, step)) = maximum_hold_days_spec(strategy_name) else {
        return false;
    };
    if !days.is_finite() || days < min || days > max || step <= 0.0 {
        return false;
    }
    let step_index = (days - min) / step;
    (step_index - step_index.round()).abs() <= 1e-7
}

fn captured_maximum_hold_days_spec(context: &Value) -> Option<(f64, f64, f64, f64)> {
    let specification = &context["exit_parameter_provenance"]["strategy_parameter_specification"];
    let specification = &specification["maximum_hold_days"];
    if context["exit_parameter_provenance"]["strategy_parameter_specification"]["schema_version"]
        .as_u64()
        != Some(1)
        || specification["key"].as_str() != Some("maximum_hold_days")
        || specification["unit"].as_str() != Some("days")
    {
        return None;
    }
    let default = specification["default"].as_f64()?;
    let minimum = specification["min"].as_f64()?;
    let maximum = specification["max"].as_f64()?;
    let step = specification["step"].as_f64()?;
    let step_count = (maximum - minimum) / step;
    let default_step = (default - minimum) / step;
    (default.is_finite()
        && minimum.is_finite()
        && maximum.is_finite()
        && step.is_finite()
        && minimum >= 0.0
        && minimum <= default
        && default <= maximum
        && minimum < maximum
        && step > 0.0
        && step_count.is_finite()
        && (step_count - step_count.round()).abs() <= 1e-7
        && default_step.is_finite()
        && (default_step - default_step.round()).abs() <= 1e-7)
        .then_some((default, minimum, maximum, step))
}

fn valid_hold_days_in_captured_spec(days: f64, minimum: f64, maximum: f64, step: f64) -> bool {
    if !days.is_finite() || days < minimum || days > maximum || !step.is_finite() || step <= 0.0 {
        return false;
    }
    let step_index = (days - minimum) / step;
    step_index.is_finite() && (step_index - step_index.round()).abs() <= 1e-7
}

fn hold_duration_days_to_ms(days: f64) -> Option<u64> {
    if !days.is_finite() || days <= 0.0 {
        return None;
    }
    let millis = days * MS_PER_DAY;
    (millis.is_finite() && millis > 0.0 && millis <= u64::MAX as f64).then(|| millis.ceil() as u64)
}

fn entry_fee_quote(entry: &Value, quote_currency: Option<&str>) -> Option<f64> {
    let quote_currency = quote_currency?;
    if entry["entry_fill_costs_complete"].as_bool() != Some(true) {
        return None;
    }
    let fee_currencies = entry["entry_fee_currencies"].as_array()?;
    let fill_ids = entry["entry_fill_ids"].as_array()?;
    let fill_links = entry["entry_fill_links"].as_array()?;
    let fill_id_strings = fill_ids
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    let linked_fill_ids = fill_links
        .iter()
        .filter_map(|fill| fill["fill_id"].as_str())
        .collect::<Vec<_>>();
    let linked_fee_total = fill_links
        .iter()
        .map(|fill| {
            fill["fee_amount"]
                .as_f64()
                .filter(|fee| fee.is_finite())
                .map(f64::abs)
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .sum::<f64>();
    let reported_fees = entry["fees"].as_f64()?;
    if fee_currencies.is_empty()
        || fill_ids.is_empty()
        || fill_links.len() != fill_ids.len()
        || fee_currencies
            .iter()
            .any(|currency| currency.as_str() != Some(quote_currency))
        || fill_id_strings.len() != fill_ids.len()
        || fill_id_strings
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            != fill_ids.len()
        || linked_fill_ids.len() != fill_links.len()
        || linked_fill_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            != fill_links.len()
        || fill_id_strings
            .iter()
            .any(|id| !linked_fill_ids.contains(id))
        || !reported_fees.is_finite()
        || reported_fees < 0.0
        || !linked_fee_total.is_finite()
        || (linked_fee_total - reported_fees).abs() > 1e-8_f64.max(reported_fees.abs() * 1e-8)
        || fill_links.iter().any(|fill| {
            fill["fee_known"].as_bool() != Some(true)
                || fill["fee_currency"].as_str() != Some(quote_currency)
                || fill["fee_amount"]
                    .as_f64()
                    .is_none_or(|amount| !amount.is_finite())
        })
    {
        return None;
    }
    Some(reported_fees)
}

fn entry_fill_timing(
    entry: &Value,
    quote_currency: Option<&str>,
) -> Option<(f64, Vec<EntryFillTiming>)> {
    let quote_currency = quote_currency?;
    let initial_notional = entry["initial_entry_notional"]
        .as_f64()
        .filter(|amount| amount.is_finite() && *amount > 0.0)?;
    let links = entry["entry_fill_links"].as_array()?;
    let ids = entry["entry_fill_ids"].as_array()?;
    if entry["entry_fill_costs_complete"].as_bool() != Some(true)
        || links.is_empty()
        || links.len() != ids.len()
    {
        return None;
    }
    let mut seen_ids = BTreeSet::new();
    let mut fills = Vec::with_capacity(links.len());
    let mut total_notional = 0.0;
    for link in links {
        let fill_id = link["fill_id"].as_str()?.trim();
        let timestamp_ms = link["timestamp_ms"].as_u64()?;
        let quantity = link["quantity"].as_f64()?;
        let price = link["execution_price"].as_f64()?;
        if fill_id.is_empty()
            || !seen_ids.insert(fill_id.to_owned())
            || !ids.iter().any(|id| id.as_str() == Some(fill_id))
            || timestamp_ms == 0
            || !quantity.is_finite()
            || quantity <= 0.0
            || !price.is_finite()
            || price <= 0.0
            || link["fee_currency"].as_str() != Some(quote_currency)
            || link["fee_known"].as_bool() != Some(true)
            || link["fee_amount"]
                .as_f64()
                .is_none_or(|fee| !fee.is_finite())
        {
            return None;
        }
        let notional_quote = quantity * price;
        if !notional_quote.is_finite() || notional_quote <= 0.0 {
            return None;
        }
        total_notional += notional_quote;
        fills.push(EntryFillTiming {
            timestamp_ms,
            notional_quote,
        });
    }
    if seen_ids.len() != ids.len()
        || ids
            .iter()
            .any(|id| id.as_str().is_none_or(|id| !seen_ids.contains(id)))
        || !total_notional.is_finite()
        || (total_notional - initial_notional).abs() > 1e-8_f64.max(initial_notional.abs() * 1e-8)
    {
        return None;
    }
    Some((initial_notional, fills))
}

fn measured_slippage_from_fill_lineage(observation: &Value, quote_currency: &str) -> Option<f64> {
    let entry_fills = observation["entry_context"]["entry_fill_links"].as_array()?;
    let exit_fills = observation["exit_fill_evidence"]["fills"].as_array()?;
    if entry_fills.is_empty()
        || exit_fills.is_empty()
        || observation["exit_fill_evidence"]["fees_complete"].as_bool() != Some(true)
    {
        return None;
    }
    let mut measured_cost_quote = 0.0;
    for (fill, timestamp_key, decision_timestamp_key) in entry_fills
        .iter()
        .map(|fill| (fill, "timestamp_ms", "decision_timestamp_ms"))
        .chain(
            exit_fills
                .iter()
                .map(|fill| (fill, "timestamp_ms", "decision_timestamp_ms")),
        )
    {
        let side = fill["side"].as_str()?;
        let quantity = fill["quantity"].as_f64()?;
        let execution_price = fill["execution_price"].as_f64()?;
        let decision_price = fill["decision_price"].as_f64()?;
        let timestamp = fill[timestamp_key].as_u64()?;
        let decision_timestamp = fill[decision_timestamp_key].as_u64()?;
        let slippage = fill["slippage"].as_f64()?;
        let slippage_bps = fill["slippage_bps"].as_f64()?;
        if !matches!(side, "buy" | "sell")
            || !quantity.is_finite()
            || quantity <= 0.0
            || !execution_price.is_finite()
            || execution_price <= 0.0
            || !decision_price.is_finite()
            || decision_price <= 0.0
            || decision_timestamp == 0
            || decision_timestamp > timestamp
            || !slippage.is_finite()
            || !slippage_bps.is_finite()
            || fill["fee_currency"].as_str() != Some(quote_currency)
        {
            return None;
        }
        let expected_favorable_slippage = if side == "sell" {
            execution_price - decision_price
        } else {
            decision_price - execution_price
        };
        let expected_bps = expected_favorable_slippage / decision_price * 10_000.0;
        let tolerance = 1e-9 * expected_favorable_slippage.abs().max(1e-12);
        if (slippage - expected_favorable_slippage).abs() > tolerance
            || (slippage_bps - expected_bps).abs() > 1e-7_f64.max(expected_bps.abs() * 1e-7)
        {
            return None;
        }
        measured_cost_quote += -slippage * quantity;
    }
    measured_cost_quote
        .is_finite()
        .then_some(measured_cost_quote)
}

fn parse_timestamped_quote_currency_fx_path(
    evidence: &Value,
    symbol: &str,
    quote_currency: &str,
    path: &[Quote],
) -> Option<BTreeMap<u64, FxQuote>> {
    if quote_currency == "USD" {
        return (evidence["status"].as_str() == Some("not_required")).then(BTreeMap::new);
    }
    let expected_fx_symbol = format!("{quote_currency}-USD");
    if evidence["schema_version"].as_u64() != Some(1)
        || evidence["status"].as_str() != Some("complete")
        || evidence["currency"].as_str() != Some(quote_currency)
        || evidence["symbol"].as_str() != Some(expected_fx_symbol.as_str())
        || evidence["source_system"].as_str().is_none_or(str::is_empty)
        || evidence["quotes"].as_array()?.len() != path.len()
        || evidence["coverage"]["quote_count"].as_u64() != Some(path.len() as u64)
        || evidence["coverage"]["missing_count"].as_u64() != Some(0)
        || symbol.rsplit_once('-').map(|(_, quote)| quote) != Some(quote_currency)
    {
        return None;
    }
    let rows = evidence["quotes"].as_array()?;
    let mut rates = BTreeMap::new();
    let mut previous_cursor = None;
    let mut previous_fx_timestamp = None;
    let mut previous_quote_timestamp = None;
    let mut source_epoch = None;
    for (quote, fx) in path.iter().zip(rows) {
        let quote_timestamp_ms = fx["quote_timestamp_ms"].as_u64()?;
        let timestamp_ms = fx["timestamp_ms"].as_u64()?;
        let bid = fx["bid"].as_f64()?;
        let ask = fx["ask"].as_f64()?;
        let freshness_max_age_ms = fx["freshness_max_age_ms"].as_u64()?;
        let cursor = fx["source_cursor"].as_u64()?;
        let epoch = fx["source_epoch"].as_str()?;
        if quote_timestamp_ms != quote.timestamp_ms
            || timestamp_ms > quote_timestamp_ms
            || quote_timestamp_ms.saturating_sub(timestamp_ms) > freshness_max_age_ms
            || freshness_max_age_ms == 0
            || !bid.is_finite()
            || bid <= 0.0
            || !ask.is_finite()
            || ask < bid
            || cursor == 0
            || epoch.trim().is_empty()
            || fx["source_system"].as_str() != evidence["source_system"].as_str()
            || fx["source_record_id"].as_str().is_none_or(str::is_empty)
            || source_epoch.is_some_and(|previous| previous != epoch)
            || previous_cursor.is_some_and(|previous| cursor < previous)
            || previous_fx_timestamp.is_some_and(|previous| timestamp_ms < previous)
            || previous_quote_timestamp.is_some_and(|previous| quote_timestamp_ms <= previous)
        {
            return None;
        }
        rates.insert(
            quote_timestamp_ms,
            FxQuote {
                timestamp_ms,
                bid,
                ask,
                freshness_max_age_ms,
            },
        );
        source_epoch = Some(epoch);
        previous_cursor = Some(cursor);
        previous_fx_timestamp = Some(timestamp_ms);
        previous_quote_timestamp = Some(quote_timestamp_ms);
    }
    Some(rates)
}

fn capital_efficiency_sample(
    sample: &ReplayObservation,
    outcome: ReplayOutcome,
) -> Option<(f64, f64)> {
    let initial_notional = sample.initial_entry_notional_quote?;
    let fills = sample.entry_fill_timing.as_ref()?;
    if sample.entry_price * sample.quantity <= 0.0
        || (sample.entry_price * sample.quantity - initial_notional).abs()
            > 1e-8_f64.max(initial_notional.abs() * 1e-8)
        || fills
            .iter()
            .any(|fill| fill.timestamp_ms == 0 || fill.timestamp_ms > outcome.exit_timestamp_ms)
    {
        return None;
    }
    let capital_quote_days = fills
        .iter()
        .map(|fill| {
            fill.notional_quote * outcome.exit_timestamp_ms.saturating_sub(fill.timestamp_ms) as f64
                / MS_PER_DAY
        })
        .sum::<f64>();
    let net_pnl_quote = outcome.net_return_percent / 100.0 * initial_notional;
    (capital_quote_days.is_finite() && capital_quote_days > 0.0 && net_pnl_quote.is_finite())
        .then_some((net_pnl_quote, capital_quote_days))
}

fn valid_exit_policy_inputs(
    strategy_name: &str,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    baseline: ProfitProtectionParameters,
) -> bool {
    let Some(strategy) = strategy::Strategy::from_name(strategy_name) else {
        return false;
    };
    let grids = policy_parameter_grids(strategy);
    stop_loss_percent.is_finite()
        && stop_loss_percent > 0.0
        && take_profit_percent.is_finite()
        && take_profit_percent > 0.0
        && valid_policy_parameters_with_grids(baseline, &grids)
}

fn valid_counterfactual_exit_fee_rate(rate: f64) -> bool {
    rate.is_finite() && (0.0..=MAX_COUNTERFACTUAL_EXIT_FEE_RATE).contains(&rate)
}

fn has_horizon_coverage(path: &[Quote], exit_timestamp_ms: u64, horizon_ms: u64) -> bool {
    if path.len() < MIN_POST_EXIT_PATH_SAMPLES || horizon_ms == 0 {
        return false;
    }
    let mut timestamps = path
        .iter()
        .filter(|quote| quote.timestamp_ms >= exit_timestamp_ms)
        .map(|quote| quote.timestamp_ms)
        .collect::<Vec<_>>();
    timestamps.sort_unstable();
    timestamps.dedup();
    let (Some(first), Some(last)) = (timestamps.first().copied(), timestamps.last().copied())
    else {
        return false;
    };
    let coverage_required = horizon_ms.saturating_mul(MIN_HORIZON_COVERAGE_PERCENT) / 100;
    let edge_gap_limit = horizon_ms.saturating_mul(MAX_POST_EXIT_PATH_GAP_PERCENT) / 100;
    if first.saturating_sub(exit_timestamp_ms) > edge_gap_limit
        || last.saturating_sub(exit_timestamp_ms) < coverage_required
    {
        return false;
    }
    timestamps
        .windows(2)
        .all(|pair| pair[1].saturating_sub(pair[0]) <= edge_gap_limit)
}

fn parse_quote(value: &Value) -> Option<Quote> {
    let quote = Quote {
        timestamp_ms: value["timestamp"].as_u64()?,
        bid: value["bid"].as_f64()?,
        ask: value["ask"].as_f64()?,
    };
    (quote.timestamp_ms > 0
        && quote.bid.is_finite()
        && quote.ask.is_finite()
        && quote.bid > 0.0
        && quote.ask >= quote.bid)
        .then_some(quote)
}

fn is_supported_quote_path(value: &Value) -> bool {
    value.as_array().is_some() || value["encoding"].as_str() == Some("executable_quote_path:v1")
}

pub(crate) fn observation_has_complete_executable_paths(value: &Value) -> bool {
    value["pre_exit_price_path_evidence"]["complete"].as_bool() == Some(true)
        && value["price_path_evidence"]["complete"].as_bool() == Some(true)
        && ["pre_exit_price_path", "price_path"].iter().all(|key| {
            executable_quote_path(&value[*key]).is_some_and(|quotes| {
                !quotes.is_empty() && quotes.iter().all(|quote| parse_quote(quote).is_some())
            })
        })
}

fn executable_quote_path(value: &Value) -> Option<Vec<Value>> {
    if let Some(quotes) = value.as_array() {
        return Some(quotes.clone());
    }
    if value["encoding"].as_str() != Some("executable_quote_path:v1") {
        return None;
    }
    let sources = value["sources"].as_array()?;
    value["quotes"]
        .as_array()?
        .iter()
        .map(|row| {
            let values = row.as_array()?;
            if values.len() != 9 {
                return None;
            }
            let source = sources.get(values[6].as_u64()? as usize)?;
            Some(serde_json::json!({
                "timestamp":values[0],
                "bid":values[1],
                "ask":values[2],
                "sequence":values[3],
                "source_updated_at_ms":values[4],
                "source_fresh":values[5],
                "epoch":source["epoch"],
                "freshness_contract_version":source["freshness_contract_version"],
                "freshness_max_age_ms":source["freshness_max_age_ms"],
                "quote_source_system":source["quote_source_system"],
                "quote_source_epoch":source["quote_source_epoch"],
                "quote_source_cursor":values[7],
                "quote_source_record_id":values[8],
            }))
        })
        .collect()
}

fn executable_quote_samples(value: &Value) -> Option<Vec<Quote>> {
    if let Some(quotes) = value.as_array() {
        return quotes.iter().map(parse_quote).collect();
    }
    if value["encoding"].as_str() != Some("executable_quote_path:v1") {
        return None;
    }
    let sources = value["sources"].as_array()?;
    value["quotes"]
        .as_array()?
        .iter()
        .map(|row| {
            let values = row.as_array()?;
            if values.len() != 9 || sources.get(values[6].as_u64()? as usize).is_none() {
                return None;
            }
            let quote = Quote {
                timestamp_ms: values[0].as_u64()?,
                bid: values[1].as_f64()?,
                ask: values[2].as_f64()?,
            };
            (quote.timestamp_ms > 0
                && quote.bid.is_finite()
                && quote.ask.is_finite()
                && quote.bid > 0.0
                && quote.ask >= quote.bid)
                .then_some(quote)
        })
        .collect()
}

fn replay_net_return(
    sample: &ReplayObservation,
    parameters: ProfitProtectionParameters,
) -> Option<f64> {
    replay_outcome(sample, parameters).map(|outcome| outcome.net_return_percent)
}

fn replay_net_return_with_hold_duration(
    sample: &ReplayObservation,
    parameters: ProfitProtectionParameters,
    maximum_holding_duration_days: Option<f64>,
) -> Option<f64> {
    replay_outcome_with_hold_duration(sample, parameters, maximum_holding_duration_days)
        .map(|outcome| outcome.net_return_percent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplayExitReason {
    StopLoss,
    BreakevenProtection,
    TrailingStop,
    ProfitProtection,
    MaximumHold,
    TakeProfit,
    Horizon,
}

#[derive(Clone, Copy, Debug)]
struct ReplayOutcome {
    net_return_percent: f64,
    exit_price: f64,
    exit_timestamp_ms: u64,
    #[allow(dead_code)]
    exit_reason: ReplayExitReason,
}

fn metric_coverage(
    status: strategy::ExitPolicyMetricCoverageStatus,
    sample_count: usize,
    source_fields: &[&str],
    reason: Option<&str>,
) -> strategy::ExitPolicyMetricCoverage {
    strategy::ExitPolicyMetricCoverage {
        status,
        sample_count,
        source_fields: source_fields
            .iter()
            .map(|field| (*field).to_owned())
            .collect(),
        reason: reason.map(str::to_owned),
    }
}

fn max_drawdown(returns: &[f64]) -> f64 {
    let (mut cumulative, mut peak, mut drawdown) = (0.0_f64, 0.0_f64, 0.0_f64);
    for value in returns {
        cumulative += value;
        peak = peak.max(cumulative);
        drawdown = drawdown.max(peak - cumulative);
    }
    drawdown
}

fn add_metric(
    report: &mut strategy::ExitPolicyMetricReport,
    key: &str,
    value: Option<f64>,
    coverage: strategy::ExitPolicyMetricCoverage,
) {
    if let Some(value) = value.filter(|value| value.is_finite()) {
        report.values.insert(key.to_owned(), value);
    }
    report.coverage.insert(key.to_owned(), coverage);
}

fn quote_currency_fx_rate_at(
    sample: &ReplayObservation,
    timestamp_ms: u64,
    receive_quote_currency: bool,
) -> Option<f64> {
    if sample.quote_currency.as_deref() == Some("USD") {
        return Some(1.0);
    }
    let path = sample.fx_path.as_ref()?;
    let quote = path
        .values()
        .filter(|quote| {
            quote.timestamp_ms <= timestamp_ms
                && timestamp_ms.saturating_sub(quote.timestamp_ms) <= quote.freshness_max_age_ms
        })
        .max_by_key(|quote| quote.timestamp_ms)?;
    let rate = if receive_quote_currency {
        quote.ask
    } else {
        quote.bid
    };
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

fn replay_account_currency_return(
    sample: &ReplayObservation,
    outcome: ReplayOutcome,
) -> Option<f64> {
    let quote_currency = sample.quote_currency.as_deref()?;
    if quote_currency == "USD" {
        return Some(outcome.net_return_percent);
    }
    let entry_timestamp_ms = sample.entry_timestamp_ms?;
    let entry_notional = sample.entry_price * sample.quantity;
    let entry_fx_ask = quote_currency_fx_rate_at(sample, entry_timestamp_ms, true)?;
    let quote_pnl = outcome.net_return_percent / 100.0 * entry_notional;
    let exit_fx = quote_currency_fx_rate_at(sample, outcome.exit_timestamp_ms, quote_pnl < 0.0)?;
    let initial_notional_usd = entry_notional * entry_fx_ask;
    let net_pnl_usd = quote_pnl * exit_fx;
    (initial_notional_usd.is_finite() && initial_notional_usd > 0.0 && net_pnl_usd.is_finite())
        .then_some(net_pnl_usd / initial_notional_usd * 100.0)
}

fn exit_policy_metrics(
    paired: &[(&ReplayObservation, f64, f64, ReplayOutcome)],
    strategy_name: &str,
    selected_hold_duration_days: Option<f64>,
) -> strategy::ExitPolicyMetricReport {
    use strategy::ExitPolicyMetricCoverageStatus::{Complete, Partial, Unavailable};

    let returns = paired.iter().map(|row| row.2).collect::<Vec<_>>();
    let count = returns.len();
    let mean = (!returns.is_empty()).then(|| returns.iter().sum::<f64>() / count as f64);
    let winners = returns
        .iter()
        .copied()
        .filter(|value| *value > 0.0)
        .collect::<Vec<_>>();
    let losers = returns
        .iter()
        .copied()
        .filter(|value| *value < 0.0)
        .collect::<Vec<_>>();
    let gross_wins = winners.iter().sum::<f64>();
    let gross_losses = losers.iter().map(|value| value.abs()).sum::<f64>();
    let average_winner = (!winners.is_empty()).then(|| gross_wins / winners.len() as f64);
    let average_loser = (!losers.is_empty()).then(|| -gross_losses / losers.len() as f64);
    let profit_factor = (gross_losses > 0.0).then(|| gross_wins / gross_losses);
    let payoff_ratio = average_winner
        .zip(average_loser)
        .and_then(|(win, loss)| (loss.abs() > 0.0).then(|| win / loss.abs()));
    let variance = if count > 1 {
        let mean_value = mean.unwrap_or_default();
        Some(
            returns
                .iter()
                .map(|value| (value - mean_value).powi(2))
                .sum::<f64>()
                / (count - 1) as f64,
        )
    } else {
        None
    };
    let risk_adjusted = mean
        .zip(variance)
        .and_then(|(mean, variance)| (variance > 0.0).then(|| mean / variance.sqrt()));
    let drawdown = (!returns.is_empty()).then(|| max_drawdown(&returns));
    let actual_winners = paired
        .iter()
        .filter(|row| row.0.actual_exit_net_return_percent > 0.0);
    let actual_winner_count = actual_winners.clone().count();
    let winner_preservation = (actual_winner_count > 0).then(|| {
        actual_winners.filter(|row| row.2 > 0.0).count() as f64 / actual_winner_count as f64
    });
    let actual_losers = paired
        .iter()
        .filter(|row| row.0.actual_exit_net_return_percent < 0.0);
    let actual_loser_count = actual_losers.clone().count();
    let loser_recovery = (actual_loser_count > 0).then(|| {
        actual_losers
            .filter(|row| row.2 > row.0.actual_exit_net_return_percent)
            .count() as f64
            / actual_loser_count as f64
    });
    let risk_covered = paired
        .iter()
        .filter(|row| row.0.initial_risk_quote.is_some())
        .count();
    let r_values = paired
        .iter()
        .filter_map(|row| {
            let risk = row.0.initial_risk_quote?;
            let quote_currency = row.0.quote_currency.as_deref()?;
            (row.0.initial_risk_currency.as_deref() == Some(quote_currency))
                .then_some((row.2 / 100.0) * row.0.entry_price * row.0.quantity / risk)
        })
        .collect::<Vec<_>>();
    let expectancy_r = (risk_covered == count && count > 0 && r_values.len() == count)
        .then(|| r_values.iter().sum::<f64>() / count as f64);
    let duration_values = paired
        .iter()
        .filter_map(|row| {
            let entry = row.0.entry_timestamp_ms?;
            (entry <= row.3.exit_timestamp_ms)
                .then_some(row.3.exit_timestamp_ms.saturating_sub(entry) as f64)
        })
        .collect::<Vec<_>>();
    let mean_duration_ms = (duration_values.len() == count && count > 0)
        .then(|| duration_values.iter().sum::<f64>() / count as f64);
    let duration_supported = maximum_hold_days_spec(strategy_name).is_some();
    let duration_covered = paired
        .iter()
        .filter(|row| {
            row.0.maximum_holding_duration_days.is_some()
                && row.0.entry_timestamp_ms.is_some()
                && selected_hold_duration_days.is_some()
        })
        .count();
    let duration_coverage_complete = duration_supported && duration_covered == count && count > 0;
    let maximum_holding_duration_ms = duration_coverage_complete
        .then(|| selected_hold_duration_days.and_then(hold_duration_days_to_ms))
        .flatten();
    let extension_values = paired
        .iter()
        .map(|row| {
            row.3
                .exit_timestamp_ms
                .saturating_sub(row.0.exit_timestamp_ms) as f64
        })
        .collect::<Vec<_>>();
    let mean_extension_ms = (!extension_values.is_empty())
        .then(|| extension_values.iter().sum::<f64>() / extension_values.len() as f64);
    let fee_burdens = paired
        .iter()
        .filter_map(|row| {
            let notional = row.0.entry_price * row.0.quantity;
            let modeled_exit_fee =
                counterfactual_exit_fee_quote(row.0, row.3.exit_price, row.3.exit_timestamp_ms)?;
            (notional.is_finite() && notional > 0.0)
                .then_some((row.0.entry_fees + modeled_exit_fee) / notional * 100.0)
        })
        .filter(|value| value.is_finite())
        .collect::<Vec<_>>();
    let modeled_fee_percent = (!fee_burdens.is_empty())
        .then(|| fee_burdens.iter().sum::<f64>() / fee_burdens.len() as f64);
    let capital_efficiency_rows = paired
        .iter()
        .filter_map(|row| capital_efficiency_sample(row.0, row.3))
        .collect::<Vec<_>>();
    let capital_efficiency_covered = capital_efficiency_rows.len();
    let capital_efficiency = (capital_efficiency_covered == count && count > 0).then(|| {
        let net_quote_pnl = capital_efficiency_rows
            .iter()
            .map(|(pnl, _)| pnl)
            .sum::<f64>();
        let capital_quote_days = capital_efficiency_rows
            .iter()
            .map(|(_, capital_days)| capital_days)
            .sum::<f64>();
        net_quote_pnl / capital_quote_days
    });
    let measured_cost_covered = paired
        .iter()
        .filter(|row| {
            row.0.execution_costs_complete
                && row.0.measured_slippage_quote.is_some()
                && row.0.measured_slippage_currency == row.0.quote_currency
        })
        .count();
    let measured_slippage_percent = paired
        .iter()
        .filter_map(|row| {
            if !row.0.execution_costs_complete {
                return None;
            }
            if row.0.measured_slippage_currency != row.0.quote_currency {
                return None;
            }
            let slippage = row.0.measured_slippage_quote?;
            let notional = row.0.entry_price * row.0.quantity;
            (notional.is_finite() && notional > 0.0).then_some(slippage / notional * 100.0)
        })
        .collect::<Vec<_>>();
    let mean_measured_slippage_percent = (!measured_slippage_percent.is_empty()).then(|| {
        measured_slippage_percent.iter().sum::<f64>() / measured_slippage_percent.len() as f64
    });
    let time_normalized_return = mean
        .zip(mean_duration_ms)
        .and_then(|(mean, duration)| (duration > 0.0).then(|| mean / (duration / 3_600_000.0)));

    let mut report = strategy::ExitPolicyMetricReport::default();
    let replay_sources = [
        "price_path.bid",
        "price_path.ask",
        "entry_context.average_price",
        "entry_context.quantity",
        "entry_context.fees",
        "counterfactual_exit_fee_attribution",
    ];
    add_metric(
        &mut report,
        "net_expectancy_percent",
        mean,
        metric_coverage(Complete, count, &replay_sources, None),
    );
    for (key, values, sources) in [
        (
            "gross_executable_mfe_percent",
            paired
                .iter()
                .map(|row| row.0.gross_executable_mfe_percent)
                .collect::<Vec<_>>(),
            vec![
                "pre_exit_price_path.bid",
                "pre_exit_price_path.ask",
                "entry_context.average_price",
            ],
        ),
        (
            "gross_executable_mae_percent",
            paired
                .iter()
                .map(|row| row.0.gross_executable_mae_percent)
                .collect::<Vec<_>>(),
            vec![
                "pre_exit_price_path.bid",
                "pre_exit_price_path.ask",
                "entry_context.average_price",
            ],
        ),
        (
            "net_executable_mfe_percent",
            paired
                .iter()
                .map(|row| row.0.net_executable_mfe_percent)
                .collect::<Vec<_>>(),
            vec![
                "pre_exit_price_path",
                "entry_context.entry_fill_links",
                "counterfactual_exit_fee_attribution",
            ],
        ),
        (
            "net_executable_mae_percent",
            paired
                .iter()
                .map(|row| row.0.net_executable_mae_percent)
                .collect::<Vec<_>>(),
            vec![
                "pre_exit_price_path",
                "entry_context.entry_fill_links",
                "counterfactual_exit_fee_attribution",
            ],
        ),
    ] {
        let mean = (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
        add_metric(
            &mut report,
            key,
            mean,
            metric_coverage(
                if mean.is_some() {
                    Complete
                } else {
                    Unavailable
                },
                values.len(),
                &sources,
                mean.is_none()
                    .then_some("at least one complete chronological holdout pair is required"),
            ),
        );
    }
    add_metric(
        &mut report,
        "profit_factor",
        profit_factor,
        metric_coverage(
            if profit_factor.is_some() {
                Complete
            } else {
                Unavailable
            },
            count,
            &["replayed_net_return_percent"],
            profit_factor
                .is_none()
                .then_some("no replayed losing outcomes"),
        ),
    );
    add_metric(
        &mut report,
        "payoff_ratio",
        payoff_ratio,
        metric_coverage(
            if payoff_ratio.is_some() {
                Complete
            } else {
                Unavailable
            },
            count,
            &["replayed_net_return_percent"],
            payoff_ratio
                .is_none()
                .then_some("winner and loser observations are both required"),
        ),
    );
    add_metric(
        &mut report,
        "average_winner_percent",
        average_winner,
        metric_coverage(
            if average_winner.is_some() {
                Complete
            } else {
                Unavailable
            },
            winners.len(),
            &["replayed_net_return_percent"],
            average_winner
                .is_none()
                .then_some("no replayed winning outcomes"),
        ),
    );
    add_metric(
        &mut report,
        "average_loser_percent",
        average_loser,
        metric_coverage(
            if average_loser.is_some() {
                Complete
            } else {
                Unavailable
            },
            losers.len(),
            &["replayed_net_return_percent"],
            average_loser
                .is_none()
                .then_some("no replayed losing outcomes"),
        ),
    );
    add_metric(
        &mut report,
        "winner_preservation_rate",
        winner_preservation,
        metric_coverage(
            if winner_preservation.is_some() {
                Complete
            } else {
                Unavailable
            },
            actual_winner_count,
            &["exit_return_percent", "replayed_net_return_percent"],
            winner_preservation
                .is_none()
                .then_some("no captured actual winners"),
        ),
    );
    add_metric(
        &mut report,
        "loser_recovery_rate",
        loser_recovery,
        metric_coverage(
            if loser_recovery.is_some() {
                Complete
            } else {
                Unavailable
            },
            actual_loser_count,
            &["exit_return_percent", "replayed_net_return_percent"],
            loser_recovery
                .is_none()
                .then_some("no captured actual losers"),
        ),
    );
    add_metric(
        &mut report,
        "max_trade_sequence_drawdown_percent_points",
        drawdown,
        metric_coverage(
            Complete,
            count,
            &["replayed_net_return_percent", "exit_timestamp_ms"],
            None,
        ),
    );
    add_metric(
        &mut report,
        "mean_to_sample_standard_deviation",
        risk_adjusted,
        metric_coverage(
            if risk_adjusted.is_some() {
                Complete
            } else {
                Unavailable
            },
            count,
            &["replayed_net_return_percent"],
            risk_adjusted
                .is_none()
                .then_some("at least two non-constant replay returns are required"),
        ),
    );
    add_metric(
        &mut report,
        "expectancy_r",
        expectancy_r,
        metric_coverage(
            if expectancy_r.is_some() {
                Complete
            } else {
                Unavailable
            },
            risk_covered,
            &[
                "entry_context.initial_risk_reference.schema_version",
                "entry_context.initial_risk_reference.status",
                "entry_context.initial_risk_reference.quote_amount",
                "entry_context.initial_risk_reference.quote_currency",
                "entry_context.initial_risk_reference.fill_ids",
                "replayed_net_return_percent",
            ],
            expectancy_r.is_none().then_some(
                "authoritative initial risk in the position quote currency is unavailable",
            ),
        ),
    );
    add_metric(&mut report, "mean_position_duration_ms", mean_duration_ms, metric_coverage(if mean_duration_ms.is_some() { Complete } else { Unavailable }, duration_values.len(), &["entry_context.timestamp_ms", "candidate_replay.exit_timestamp_ms"], mean_duration_ms.is_none().then_some("entry timestamp is unavailable; post-exit horizon is not a substitute for holding duration")));
    add_metric(
        &mut report,
        "maximum_holding_duration_ms",
        maximum_holding_duration_ms.map(|duration| duration as f64),
        metric_coverage(
            if !duration_coverage_complete {
                Unavailable
            } else {
                Complete
            },
            duration_covered,
            &[
                "strategy_decision.strategy_parameters.maximum_hold_days",
                "entry_context.timestamp_ms",
                "pre_exit_price_path_evidence.complete",
                "price_path_evidence.complete",
            ],
            if !duration_supported {
                Some("this strategy has no catalog maximum_hold_days parameter")
            } else if duration_covered != count {
                Some(
                    "captured profile duration and entry timestamp must be complete for every replay sample",
                )
            } else {
                None
            },
        ),
    );
    add_metric(
        &mut report,
        "mean_post_exit_extension_ms",
        mean_extension_ms,
        metric_coverage(
            Complete,
            count,
            &["exit_timestamp_ms", "price_path.timestamp"],
            None,
        ),
    );
    add_metric(
        &mut report,
        "modeled_fee_burden_percent",
        modeled_fee_percent,
        metric_coverage(
            Partial,
            count,
            &[
                "entry_context.fees",
                "counterfactual_exit_fee_attribution.fee_schedule_id",
                "counterfactual_exit_fee_attribution.fee_schedule_version",
                "counterfactual_exit_fee_attribution.applied_rate",
            ],
            Some(
                "fee uses a sourced versioned schedule but remains modeled rather than independently settled candidate execution",
            ),
        ),
    );
    add_metric(
        &mut report,
        "time_normalized_return_percent_per_hour",
        time_normalized_return,
        metric_coverage(
            if time_normalized_return.is_some() {
                Partial
            } else {
                Unavailable
            },
            duration_values.len(),
            &["entry_timestamp_ms", "replayed_net_return_percent"],
            time_normalized_return
                .is_none()
                .then_some("entry time and replayed holding duration are required"),
        ),
    );
    add_metric(
        &mut report,
        "capital_efficiency_quote_pnl_per_quote_capital_day",
        capital_efficiency,
        metric_coverage(
            if capital_efficiency_covered == count && count > 0 {
                Partial
            } else {
                Unavailable
            },
            capital_efficiency_covered,
            &[
                "entry_context.initial_entry_notional",
                "entry_context.entry_fill_links[].fill_id",
                "entry_context.entry_fill_links[].timestamp_ms",
                "entry_context.entry_fill_links[].quantity",
                "entry_context.entry_fill_links[].execution_price",
                "candidate_replay.exit_timestamp_ms",
            ],
            (capital_efficiency_covered != count).then_some(
                "every entry fill needs a matching quote-currency notional and timestamp no later than the hypothetical replay exit; the candidate exit fee remains modeled",
            ),
        ),
    );
    let account_currency_returns = paired
        .iter()
        .filter_map(|row| replay_account_currency_return(row.0, row.3))
        .collect::<Vec<_>>();
    let account_currency_expectancy = (account_currency_returns.len() == count && count > 0)
        .then(|| account_currency_returns.iter().sum::<f64>() / count as f64);
    add_metric(
        &mut report,
        "account_currency_expectancy_percent",
        account_currency_expectancy,
        metric_coverage(
            if account_currency_returns.is_empty() {
                Unavailable
            } else if account_currency_returns.len() == count {
                Complete
            } else {
                Partial
            },
            account_currency_returns.len(),
            &[
                "fx_path.entry_quote.ask",
                "fx_path.candidate_exit_quote.bid_or_ask_by_net_pnl_sign",
                "timestamped_fx_source_identity",
            ],
            (account_currency_returns.len() != count).then_some(
                "each entry and candidate exit needs a fresh timestamped quote-currency FX observation",
            ),
        ),
    );

    // Direction is a supported context dimension. Market regime robustness
    // remains unavailable unless at least two explicitly labelled regimes
    // have adequate holdout coverage.
    let mut regimes = BTreeMap::<&str, Vec<(f64, f64)>>::new();
    let mut directions = BTreeMap::<&str, Vec<(f64, f64)>>::new();
    for row in paired {
        if let Some(regime) = row.0.market_regime.as_deref() {
            regimes.entry(regime).or_default().push((row.1, row.2));
        }
        directions
            .entry(if row.0.direction > 0.0 {
                "long"
            } else {
                "short"
            })
            .or_default()
            .push((row.1, row.2));
    }
    let robust_regimes = regimes.len() >= 2 && regimes.values().all(|rows| rows.len() >= 5);
    let worst_regime_improvement = if robust_regimes {
        let improvements = regimes
            .values()
            .map(|rows| rows.iter().map(|row| row.1 - row.0).sum::<f64>() / rows.len() as f64)
            .collect::<Vec<_>>();
        Some(improvements.iter().copied().fold(f64::INFINITY, f64::min))
    } else {
        None
    };
    add_metric(&mut report, "worst_market_regime_improvement_percent", worst_regime_improvement, metric_coverage(if robust_regimes { Complete } else { Unavailable }, regimes.values().map(Vec::len).sum(), &["market_regime", "baseline_replay_net_return_percent", "candidate_replay_net_return_percent"], (!robust_regimes).then_some("at least two explicitly labelled regimes with five holdout observations each are required")));
    let direction_robust = directions.len() == 2 && directions.values().all(|rows| rows.len() >= 5);
    let worst_direction_improvement = if direction_robust {
        directions
            .values()
            .map(|rows| rows.iter().map(|row| row.1 - row.0).sum::<f64>() / rows.len() as f64)
            .fold(f64::INFINITY, f64::min)
    } else {
        f64::NAN
    };
    add_metric(
        &mut report,
        "worst_direction_improvement_percent",
        direction_robust.then_some(worst_direction_improvement),
        metric_coverage(
            if direction_robust {
                Complete
            } else {
                Unavailable
            },
            directions.values().map(Vec::len).sum(),
            &[
                "side",
                "baseline_replay_net_return_percent",
                "candidate_replay_net_return_percent",
            ],
            (!direction_robust)
                .then_some("both long and short directions need five or more holdout observations"),
        ),
    );
    add_metric(&mut report, "measured_slippage_percent_of_notional", mean_measured_slippage_percent, metric_coverage(if measured_cost_covered == count && count > 0 { Complete } else if measured_cost_covered > 0 { Partial } else { Unavailable }, measured_cost_covered, &["measured_slippage_quote", "measured_slippage_currency", "entry_context.average_price", "entry_context.quantity"], (measured_cost_covered != count).then_some("measured slippage in the quote currency is missing or execution-cost evidence is incomplete for one or more replay outcomes")));

    add_metric(
        &mut report,
        "independently_reconciled_sample_coverage_percent",
        (count > 0).then(|| {
            paired.iter().filter(|row| row.0.independent_reconciliation_complete).count() as f64
                / count as f64
                * 100.0
        }),
        metric_coverage(
            if count > 0 && paired.iter().all(|row| row.0.independent_reconciliation_complete) {
                Complete
            } else if paired.iter().any(|row| row.0.independent_reconciliation_complete) {
                Partial
            } else {
                Unavailable
            },
            paired.iter().filter(|row| row.0.independent_reconciliation_complete).count(),
            &["independent_reconciliation.status", "independent_reconciliation.source", "independent_reconciliation.evidence_epoch_id"],
            (count == 0 || paired.iter().any(|row| !row.0.independent_reconciliation_complete)).then_some("an independent reconciled settlement source and evidence epoch are required for every candidate sample"),
        ),
    );

    if expectancy_r.is_none() {
        report
            .promotion_blockers
            .push("authoritative_initial_risk_unavailable".to_owned());
    }
    if measured_cost_covered != count || count == 0 {
        report
            .promotion_blockers
            .push("measured_execution_cost_coverage_incomplete".to_owned());
    }
    if !paired
        .iter()
        .all(|row| row.0.independent_reconciliation_complete)
        || count == 0
    {
        report
            .promotion_blockers
            .push("independent_settlement_reconciliation_unavailable".to_owned());
    }
    for metric in [
        "profit_factor",
        "payoff_ratio",
        "average_winner_percent",
        "average_loser_percent",
        "winner_preservation_rate",
        "loser_recovery_rate",
    ] {
        if !report.values.contains_key(metric) {
            report
                .promotion_blockers
                .push(format!("required_metric_unavailable:{metric}"));
        }
    }
    for (metric, blocker) in [
        (
            "mean_to_sample_standard_deviation",
            "risk_adjusted_return_unavailable",
        ),
        ("mean_position_duration_ms", "holding_duration_unavailable"),
    ] {
        if !report.values.contains_key(metric) {
            report.promotion_blockers.push(blocker.to_owned());
        }
    }
    if !report
        .values
        .contains_key("capital_efficiency_quote_pnl_per_quote_capital_day")
    {
        report
            .promotion_blockers
            .push("capital_efficiency_fill_timing_coverage_incomplete".to_owned());
    }
    if selected_hold_duration_days.is_some() && !duration_coverage_complete {
        report
            .promotion_blockers
            .push("maximum_hold_validation_coverage_incomplete".to_owned());
    }
    if !report
        .values
        .contains_key("account_currency_expectancy_percent")
    {
        report
            .promotion_blockers
            .push("sourced_timestamped_fx_unavailable".to_owned());
    }
    if !robust_regimes || worst_regime_improvement.is_some_and(|improvement| improvement < 0.0) {
        report
            .promotion_blockers
            .push("market_regime_robustness_unavailable".to_owned());
    }
    if !direction_robust || worst_direction_improvement < 0.0 {
        report
            .promotion_blockers
            .push("direction_robustness_unavailable".to_owned());
    }
    report.promotion_eligible = report.promotion_blockers.is_empty();
    report
}

fn counterfactual_exit_fee_quote(
    sample: &ReplayObservation,
    executable_price: f64,
    timestamp_ms: u64,
) -> Option<f64> {
    let quantity = sample.quantity;
    let attribution = &sample.counterfactual_exit_fee_attribution;
    if !executable_price.is_finite()
        || executable_price <= 0.0
        || !quantity.is_finite()
        || quantity <= 0.0
    {
        return None;
    }
    let rate = attribution.rate_by_timestamp.get(&timestamp_ms)?;
    let fee_currency = attribution.fee_currency_by_timestamp.get(&timestamp_ms)?;
    if fee_currency == &attribution.quote_currency {
        return (executable_price * quantity * rate)
            .is_finite()
            .then(|| executable_price * quantity * rate);
    }
    let rate_to_quote = attribution
        .fx_rate_to_quote_by_timestamp
        .get(&timestamp_ms)
        .copied()
        .flatten()
        .filter(|rate| rate.is_finite() && *rate > 0.0)?;
    let notional_in_fee_currency = executable_price * quantity / rate_to_quote;
    let fee_in_fee_currency = notional_in_fee_currency * rate;
    let fee_in_quote = fee_in_fee_currency * rate_to_quote;
    fee_in_quote.is_finite().then_some(fee_in_quote)
}

fn replay_outcome(
    sample: &ReplayObservation,
    parameters: ProfitProtectionParameters,
) -> Option<ReplayOutcome> {
    replay_outcome_with_hold_duration(sample, parameters, sample.maximum_holding_duration_days)
}

fn replay_outcome_with_hold_duration(
    sample: &ReplayObservation,
    parameters: ProfitProtectionParameters,
    maximum_holding_duration_days: Option<f64>,
) -> Option<ReplayOutcome> {
    let notional = sample.entry_price * sample.quantity;
    if !notional.is_finite() || notional <= 0.0 {
        return None;
    }
    let mut peak = f64::NEG_INFINITY;
    let mut exit = None;
    for quote in &sample.path {
        let executable_price = if sample.direction > 0.0 {
            quote.bid
        } else {
            quote.ask
        };
        let net_percent = replay_quote_return(sample, quote)?;
        peak = peak.max(net_percent);
        // Mirror live exit priority at sampled quote resolution: stop loss,
        // profit protection, then take profit.
        if net_percent <= -parameters.stop_loss_percent {
            exit = Some((
                executable_price,
                quote.timestamp_ms,
                ReplayExitReason::StopLoss,
            ));
            break;
        }
        if parameters
            .breakeven_activation_percent
            .is_some_and(|activation| peak >= activation && net_percent <= 0.0)
        {
            exit = Some((
                executable_price,
                quote.timestamp_ms,
                ReplayExitReason::BreakevenProtection,
            ));
            break;
        }
        if let (Some(activation), Some(distance)) = (
            parameters.trailing_activation_percent,
            parameters.trailing_distance_percent,
        ) && peak >= activation
            && net_percent <= peak - distance
        {
            exit = Some((
                executable_price,
                quote.timestamp_ms,
                ReplayExitReason::TrailingStop,
            ));
            break;
        }
        if peak >= parameters.activation_percent
            && net_percent
                <= (peak - parameters.giveback_percent).max(parameters.minimum_lock_percent)
        {
            exit = Some((
                executable_price,
                quote.timestamp_ms,
                ReplayExitReason::ProfitProtection,
            ));
            break;
        }
        if let (Some(entry_timestamp_ms), Some(hold_days)) =
            (sample.entry_timestamp_ms, maximum_holding_duration_days)
        {
            let maximum_hold_ms = hold_duration_days_to_ms(hold_days)?;
            if quote.timestamp_ms.saturating_sub(entry_timestamp_ms) >= maximum_hold_ms {
                exit = Some((
                    executable_price,
                    quote.timestamp_ms,
                    ReplayExitReason::MaximumHold,
                ));
                break;
            }
        }
        if net_percent >= parameters.take_profit_percent {
            exit = Some((
                executable_price,
                quote.timestamp_ms,
                ReplayExitReason::TakeProfit,
            ));
            break;
        }
    }
    let (price, exit_timestamp_ms, exit_reason) = match exit {
        Some(exit) => exit,
        None => {
            let quote = sample.path.last()?;
            (
                if sample.direction > 0.0 {
                    quote.bid
                } else {
                    quote.ask
                },
                quote.timestamp_ms,
                ReplayExitReason::Horizon,
            )
        }
    };
    let exit_fee_quote = counterfactual_exit_fee_quote(sample, price, exit_timestamp_ms)?;
    Some(ReplayOutcome {
        net_return_percent: ((price - sample.entry_price) * sample.quantity * sample.direction
            - sample.entry_fees
            - exit_fee_quote)
            / notional
            * 100.0,
        exit_price: price,
        exit_timestamp_ms,
        exit_reason,
    })
}

fn replay_quote_return(sample: &ReplayObservation, quote: &Quote) -> Option<f64> {
    let notional = sample.entry_price * sample.quantity;
    if !notional.is_finite() || notional <= 0.0 {
        return None;
    }
    let executable_price = if sample.direction > 0.0 {
        quote.bid
    } else {
        quote.ask
    };
    let exit_fee_quote =
        counterfactual_exit_fee_quote(sample, executable_price, quote.timestamp_ms)?;
    let net_percent =
        ((executable_price - sample.entry_price) * sample.quantity * sample.direction
            - sample.entry_fees
            - exit_fee_quote)
            / notional
            * 100.0;
    net_percent.is_finite().then_some(net_percent)
}

fn score_with_hold_duration(
    samples: &[ReplayObservation],
    parameters: ProfitProtectionParameters,
    maximum_holding_duration_days: Option<f64>,
) -> Option<CandidateTrainingScore> {
    let returns = samples
        .iter()
        .map(|sample| {
            replay_net_return_with_hold_duration(sample, parameters, maximum_holding_duration_days)
        })
        .collect::<Option<Vec<_>>>()?;
    if returns.is_empty() {
        return None;
    }
    let mean = returns.iter().sum::<f64>() / returns.len() as f64;
    let risk_adjusted = if returns.len() > 1 {
        let variance = returns
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (returns.len() - 1) as f64;
        (variance.is_finite() && variance > 0.0)
            .then(|| mean / variance.sqrt())
            .filter(|score| score.is_finite())
    } else {
        None
    };
    mean.is_finite().then_some(CandidateTrainingScore {
        mean,
        risk_adjusted,
    })
}

fn candidate_training_score_improves(
    candidate: CandidateTrainingScore,
    current: &CandidateScore,
) -> bool {
    let Some(candidate_risk_adjusted) = candidate.risk_adjusted else {
        return false;
    };
    let Some(current_risk_adjusted) = current.training_risk_adjusted else {
        return false;
    };
    candidate_risk_adjusted > current_risk_adjusted + f64::EPSILON
        || ((candidate_risk_adjusted - current_risk_adjusted).abs() <= f64::EPSILON
            && candidate.mean > current.training_mean + f64::EPSILON)
}

fn baseline_score(samples: &[ReplayObservation]) -> Option<f64> {
    let returns = samples
        .iter()
        .map(|sample| replay_net_return(sample, sample.baseline))
        .collect::<Option<Vec<_>>>()?;
    (!returns.is_empty()).then(|| returns.iter().sum::<f64>() / returns.len() as f64)
}

fn mean_lower_bound_95(values: &[f64]) -> Option<f64> {
    if values.len() < 2 || values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (values.len() - 1) as f64;
    Some(mean - 1.96 * (variance / values.len() as f64).sqrt())
}

fn nearest_rank_percentile(sorted_values: &[f64], quantile: f64) -> Option<f64> {
    if sorted_values.is_empty()
        || !quantile.is_finite()
        || !(0.0..=1.0).contains(&quantile)
        || sorted_values.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let rank = ((sorted_values.len() as f64 * quantile).ceil() as usize)
        .saturating_sub(1)
        .min(sorted_values.len() - 1);
    sorted_values.get(rank).copied()
}

fn passes_downside_gate(
    negative_difference_rate: f64,
    tenth_percentile_difference: f64,
    worst_difference: f64,
) -> bool {
    negative_difference_rate.is_finite()
        && tenth_percentile_difference.is_finite()
        && worst_difference.is_finite()
        && negative_difference_rate <= MAX_VALIDATION_NEGATIVE_DIFFERENCE_RATE
        && tenth_percentile_difference >= MIN_VALIDATION_TENTH_PERCENTILE_DIFFERENCE_PERCENT
        && worst_difference >= MIN_VALIDATION_WORST_DIFFERENCE_PERCENT
}

#[cfg(test)]
fn candidate_values(min: f64, max: f64, step: f64) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() || !step.is_finite() || step <= 0.0 || max < min {
        return Vec::new();
    }
    let count = (((max - min) / step).floor() as usize + 1).min(MAX_CANDIDATES_PER_PARAMETER);
    (0..count)
        .map(|index| (min + index as f64 * step).min(max))
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod tests {
    #![cfg_attr(not(test), allow(dead_code))]

    use super::*;

    fn quote_currency_fee_attribution(
        rate: f64,
        timestamps: &[u64],
    ) -> CounterfactualExitFeeAttribution {
        CounterfactualExitFeeAttribution {
            rate_by_timestamp: timestamps
                .iter()
                .map(|timestamp| (*timestamp, rate))
                .collect(),
            fee_currency_by_timestamp: timestamps
                .iter()
                .map(|timestamp| (*timestamp, "USDT".to_owned()))
                .collect(),
            quote_currency: "USDT".into(),
            fx_rate_to_quote_by_timestamp: timestamps
                .iter()
                .map(|timestamp| (*timestamp, None))
                .collect(),
        }
    }

    #[derive(Debug)]
    struct ReplayReport {
        baseline_mean_net_percent: f64,
        selected_mean_net_percent: f64,
        baseline_max_drawdown_percent: f64,
        selected_max_drawdown_percent: f64,
        actual_exit_reason_counts: [usize; 3],
        baseline_replay_exit_reason_counts: [usize; 7],
        selected_replay_exit_reason_counts: [usize; 7],
        hold_improvement_mean_percent: f64,
        hold_improvement_median_percent: f64,
        hold_improvement_positive_rate: f64,
        long_holdout: DirectionSummary,
        short_holdout: DirectionSummary,
    }

    #[derive(Debug)]
    struct DirectionSummary {
        sample_count: usize,
        baseline_mean_net_percent: f64,
        selected_mean_net_percent: f64,
        hold_improvement_mean_percent: f64,
        hold_improvement_median_percent: f64,
        hold_improvement_positive_rate: f64,
        actual_exit_reason_counts: [usize; 3],
    }

    fn report_replay(
        samples: &[ReplayObservation],
        selected: ProfitProtectionParameters,
        selected_hold_duration_days: Option<f64>,
    ) -> ReplayReport {
        let baseline = samples
            .iter()
            .map(|sample| replay_outcome(sample, sample.baseline).unwrap())
            .collect::<Vec<_>>();
        let candidate = samples
            .iter()
            .map(|sample| {
                replay_outcome_with_hold_duration(sample, selected, selected_hold_duration_days)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let hold_improvements = samples
            .iter()
            .map(|sample| {
                let hold = replay_outcome(
                    sample,
                    ProfitProtectionParameters {
                        stop_loss_percent: 0.5,
                        take_profit_percent: 0.8,
                        activation_percent: f64::MAX,
                        giveback_percent: 0.3,
                        minimum_lock_percent: 0.0,
                        trailing_activation_percent: None,
                        trailing_distance_percent: None,
                        breakeven_activation_percent: None,
                    },
                )
                .unwrap();
                hold.net_return_percent - sample.actual_exit_net_return_percent
            })
            .collect::<Vec<_>>();
        let mut sorted_hold_improvements = hold_improvements.clone();
        sorted_hold_improvements.sort_by(f64::total_cmp);
        ReplayReport {
            baseline_mean_net_percent: mean(
                &baseline
                    .iter()
                    .map(|outcome| outcome.net_return_percent)
                    .collect::<Vec<_>>(),
            ),
            selected_mean_net_percent: mean(
                &candidate
                    .iter()
                    .map(|outcome| outcome.net_return_percent)
                    .collect::<Vec<_>>(),
            ),
            baseline_max_drawdown_percent: max_drawdown(
                &baseline
                    .iter()
                    .map(|outcome| outcome.net_return_percent)
                    .collect::<Vec<_>>(),
            ),
            selected_max_drawdown_percent: max_drawdown(
                &candidate
                    .iter()
                    .map(|outcome| outcome.net_return_percent)
                    .collect::<Vec<_>>(),
            ),
            actual_exit_reason_counts: [
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "profit-protection")
                    .count(),
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "take-profit")
                    .count(),
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "stop-loss")
                    .count(),
            ],
            baseline_replay_exit_reason_counts: reason_counts(&baseline),
            selected_replay_exit_reason_counts: reason_counts(&candidate),
            hold_improvement_mean_percent: mean(&hold_improvements),
            hold_improvement_median_percent: sorted_hold_improvements
                [sorted_hold_improvements.len() / 2],
            hold_improvement_positive_rate: hold_improvements
                .iter()
                .filter(|value| **value > 0.0)
                .count() as f64
                / hold_improvements.len() as f64,
            long_holdout: direction_summary(
                &samples
                    .iter()
                    .filter(|sample| sample.direction > 0.0)
                    .cloned()
                    .collect::<Vec<_>>(),
                selected,
                selected_hold_duration_days,
            ),
            short_holdout: direction_summary(
                &samples
                    .iter()
                    .filter(|sample| sample.direction < 0.0)
                    .cloned()
                    .collect::<Vec<_>>(),
                selected,
                selected_hold_duration_days,
            ),
        }
    }

    fn direction_summary(
        samples: &[ReplayObservation],
        selected: ProfitProtectionParameters,
        selected_hold_duration_days: Option<f64>,
    ) -> DirectionSummary {
        let baseline = samples
            .iter()
            .map(|sample| {
                replay_outcome(sample, sample.baseline)
                    .unwrap()
                    .net_return_percent
            })
            .collect::<Vec<_>>();
        let candidate = samples
            .iter()
            .map(|sample| {
                replay_outcome_with_hold_duration(sample, selected, selected_hold_duration_days)
                    .unwrap()
                    .net_return_percent
            })
            .collect::<Vec<_>>();
        let mut hold_improvements = samples
            .iter()
            .map(|sample| {
                replay_outcome(
                    sample,
                    ProfitProtectionParameters {
                        stop_loss_percent: 0.5,
                        take_profit_percent: 0.8,
                        activation_percent: f64::MAX,
                        giveback_percent: 0.3,
                        minimum_lock_percent: 0.0,
                        trailing_activation_percent: None,
                        trailing_distance_percent: None,
                        breakeven_activation_percent: None,
                    },
                )
                .unwrap()
                .net_return_percent
                    - sample.actual_exit_net_return_percent
            })
            .collect::<Vec<_>>();
        hold_improvements.sort_by(f64::total_cmp);
        DirectionSummary {
            sample_count: samples.len(),
            baseline_mean_net_percent: mean(&baseline),
            selected_mean_net_percent: mean(&candidate),
            hold_improvement_mean_percent: mean(&hold_improvements),
            hold_improvement_median_percent: hold_improvements[hold_improvements.len() / 2],
            hold_improvement_positive_rate: hold_improvements
                .iter()
                .filter(|value| **value > 0.0)
                .count() as f64
                / hold_improvements.len() as f64,
            actual_exit_reason_counts: [
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "profit-protection")
                    .count(),
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "take-profit")
                    .count(),
                samples
                    .iter()
                    .filter(|sample| sample.exit_reason == "stop-loss")
                    .count(),
            ],
        }
    }

    fn mean(values: &[f64]) -> f64 {
        values.iter().sum::<f64>() / values.len() as f64
    }

    #[cfg(test)]
    #[test]
    fn capital_efficiency_uses_candidate_exit_and_time_weighted_fill_notionals() {
        let day_ms = MS_PER_DAY as u64;
        let sample = ReplayObservation {
            event_id: "capital-efficiency-fixture".into(),
            exit_timestamp_ms: day_ms + 1,
            observed_at_ms: day_ms + 1,
            direction: 1.0,
            entry_price: 100.0,
            quantity: 2.0,
            entry_fees: 0.1,
            initial_risk_quote: None,
            initial_risk_currency: None,
            quote_currency: Some("USDT".into()),
            fx_path: None,
            market_regime: None,
            entry_timestamp_ms: Some(1),
            maximum_holding_duration_days: None,
            profile_id: Some("profile-v1".into()),
            profile_version: Some(1),
            initial_entry_notional_quote: Some(200.0),
            entry_fill_timing: Some(vec![
                EntryFillTiming {
                    timestamp_ms: 1,
                    notional_quote: 100.0,
                },
                EntryFillTiming {
                    timestamp_ms: day_ms / 2 + 1,
                    notional_quote: 100.0,
                },
            ]),
            execution_costs_complete: false,
            counterfactual_exit_fee_attribution: quote_currency_fee_attribution(0.001, &[]),
            gross_executable_mfe_percent: 0.0,
            gross_executable_mae_percent: 0.0,
            net_executable_mfe_percent: 0.0,
            net_executable_mae_percent: 0.0,
            measured_slippage_quote: None,
            measured_slippage_currency: None,
            independent_reconciliation_complete: false,
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            baseline: ProfitProtectionParameters {
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                activation_percent: 0.2,
                giveback_percent: 0.15,
                minimum_lock_percent: 0.1,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
                breakeven_activation_percent: None,
            },
            actual_exit_net_return_percent: 3.0,
            exit_reason: "take-profit".into(),
            path: Vec::new(),
        };
        let hypothetical = ReplayOutcome {
            net_return_percent: 3.0,
            exit_price: 103.0,
            exit_timestamp_ms: day_ms + 1,
            exit_reason: ReplayExitReason::TakeProfit,
        };
        assert_eq!(
            capital_efficiency_sample(&sample, hypothetical),
            Some((6.0, 150.0))
        );

        let mut post_exit_fill = sample.clone();
        post_exit_fill.entry_fill_timing.as_mut().unwrap()[1].timestamp_ms = day_ms + 2;
        assert_eq!(
            capital_efficiency_sample(&post_exit_fill, hypothetical),
            None
        );
        let mut mismatched_notional = sample;
        mismatched_notional.initial_entry_notional_quote = Some(201.0);
        assert_eq!(
            capital_efficiency_sample(&mismatched_notional, hypothetical),
            None
        );
    }

    fn reason_counts(outcomes: &[ReplayOutcome]) -> [usize; 7] {
        let mut counts = [0; 7];
        for outcome in outcomes {
            counts[match outcome.exit_reason {
                ReplayExitReason::StopLoss => 0,
                ReplayExitReason::BreakevenProtection => 1,
                ReplayExitReason::TrailingStop => 2,
                ReplayExitReason::ProfitProtection => 3,
                ReplayExitReason::MaximumHold => 4,
                ReplayExitReason::TakeProfit => 5,
                ReplayExitReason::Horizon => 6,
            }] += 1;
        }
        counts
    }

    #[derive(Clone, Copy)]
    pub(crate) enum PathCase {
        TrainingAndHoldoutImprove,
        HoldoutReverses,
        HoldoutFlat,
    }

    fn synthetic_observations(case: PathCase) -> Vec<Value> {
        (0..40)
            .map(|index| {
                // Leave room for the authoritative entry timestamp preceding
                // each synthetic exit; unsigned subtraction must not wrap.
                let timestamp = 10_000_000 + index as u64 * 10_000_000;
                let holdout = index >= 30;
                let is_long = index % 2 == 0;
                let exit_kind = index % 5;
                let mut executable_prices = match exit_kind {
                    0..=2 => match (holdout, case) {
                        (true, PathCase::HoldoutReverses) => {
                            vec![100.10, 100.35, 100.50, 100.25, 100.10, 99.90, 99.80]
                        }
                        (true, PathCase::HoldoutFlat) => {
                            vec![100.10, 100.35, 100.50, 100.25, 100.25, 100.25, 100.25]
                        }
                        _ => vec![100.10, 100.35, 100.50, 100.25, 100.40, 100.40, 100.40],
                    },
                    3 => match (holdout, case) {
                        (true, PathCase::TrainingAndHoldoutImprove) => {
                            vec![100.10, 100.35, 100.35, 100.35, 100.10, 100.10, 100.10]
                        }
                        _ => vec![100.10, 100.50, 101.00, 101.00, 101.00, 101.00, 101.00],
                    },
                    _ => vec![99.90, 99.50, 99.30, 99.30, 99.30, 99.30, 99.30],
                };
                if !is_long {
                    executable_prices = executable_prices
                        .into_iter()
                        .map(|price| 200.0 - price)
                        .collect();
                }
                let mut path = Vec::new();
                for minute in 0..=30 {
                    let price_index = minute.min(executable_prices.len() - 1);
                    let price = executable_prices[price_index];
                    path.push(serde_json::json!({
                        "timestamp": timestamp + minute as u64 * 60_000,
                        "bid": if is_long { price } else { price - 0.02 },
                        "ask": if is_long { price + 0.02 } else { price }
                    }));
                }
                let (reason, actual_return) = match exit_kind {
                    0..=2 => ("profit-protection", 0.14),
                    3 if holdout && matches!(case, PathCase::TrainingAndHoldoutImprove) => {
                        ("profit-protection", 0.08)
                    }
                    3 => ("take-profit", 0.89),
                    _ => ("stop-loss", -0.81),
                };
                let mut observation = serde_json::json!({
                    "event_id": format!("synthetic-{index}"),
                    "symbol": "BTC-USDT",
                    "strategy": "live-momentum",
                    "reason": reason,
                    "side": if is_long { "sell" } else { "buy" },
                    "exit_timestamp_ms": timestamp,
                    "observed_at_ms": timestamp + 30 * 60_000,
                    "horizon_ms": 30 * 60_000,
                    "entry_context": {
                        "average_price": 100.0,
                        "quantity": 1.0,
                        "fees": 0.01,
                        "timestamp_ms": timestamp - 3_600_000,
                        "entry_fill_costs_complete": true,
                        "entry_fill_ids": ["entry-fill-1"],
                        "entry_fee_currencies": ["USDT"],
                        "entry_fill_links": [{"fill_id":"entry-fill-1", "fee_known":true, "fee_amount":0.01, "fee_currency":"USDT", "timestamp_ms":timestamp - 3_600_000, "quantity":1.0, "execution_price":100.0}],
                        "initial_entry_notional": 100.0,
                        "initial_risk_reference": {"schema_version":1, "status":"complete", "quote_amount":0.5, "quote_currency":"USDT", "fill_ids":["entry-fill-1"]},
                        "strategy_decision": {"learning_profile_id":"synthetic-profile-v1", "learning_profile_version":1}
                    },
                    // Deterministic test-only evidence for fields captured by
                    // the current contracts; missing FX/cost/reconciliation
                    // inputs below remain explicitly unavailable.
                    "exit_fill_evidence": {"fees_complete":true},
                    "realized_r_evidence": {"schema_version":1, "status":"complete", "fee_coverage_complete":true, "initial_risk_quote_amount":0.5, "quote_currency":"USDT", "expected_quote_currency":"USDT", "initial_risk_fill_ids":["entry-fill-1"]},
                    "pre_exit_price_path_evidence": {"complete":true, "identity_complete":true},
                    "price_path_evidence": {"complete":true},
                    "independent_reconciliation": {"status":"reconciled", "source":"paper_exchange_execution_ledger", "evidence_epoch_id":"fixture-paper-epoch"},
                    "exit_parameter_provenance": {"profile_id":"synthetic-profile-v1", "profile_version":1},
                    "market_regime": if index % 10 < 5 { "trend" } else { "range" },
                    "exit_return_percent": actual_return,
                    "counterfactual_exit_fee_rate": 0.001,
                    "effective_stop_loss_percent": 0.5,
                    "effective_take_profit_percent": 0.8,
                    "strategy_decision": {"strategy_parameters": {
                        "profit_protection_activation_percent": 0.15,
                        "profit_protection_giveback_percent": 0.10,
                        "profit_protection_minimum_lock_percent": 0.05
                    }},
                    "pre_exit_price_path": [{"timestamp": timestamp - 1, "bid": 100.0, "ask": 100.02}],
                    "price_path": path
                });
                add_synthetic_fee_schedule_attribution(&mut observation);
                observation
            })
            .collect()
    }

    fn add_synthetic_fee_schedule_attribution(observation: &mut Value) {
        let event_id = observation["event_id"].as_str().unwrap().to_owned();
        let symbol = observation["symbol"].as_str().unwrap().to_owned();
        let schedule_id = "fixture-fee-schedule";
        let schedule_version = "v1";
        let epoch = "fixture-feed-epoch";
        let mut quote_observations = Vec::new();
        let mut sequence = 0_u64;
        for key in ["pre_exit_price_path", "price_path"] {
            for quote in observation[key].as_array_mut().unwrap() {
                sequence += 1;
                let timestamp = quote["timestamp"].as_u64().unwrap();
                let updated_at = timestamp.saturating_sub(1);
                quote["epoch"] = serde_json::json!(epoch);
                quote["sequence"] = serde_json::json!(sequence);
                quote["source_updated_at_ms"] = serde_json::json!(updated_at);
                quote["freshness_contract_version"] = serde_json::json!(1);
                quote["freshness_max_age_ms"] = serde_json::json!(5_000);
                quote["source_fresh"] = serde_json::json!(true);
                quote["quote_source_system"] = serde_json::json!("feed_handlers");
                quote["quote_source_epoch"] = serde_json::json!(epoch);
                quote["quote_source_cursor"] = serde_json::json!(sequence);
                quote["quote_source_record_id"] =
                    serde_json::json!(format!("fixture-quote-{event_id}-{sequence}"));
                quote_observations.push(serde_json::json!({
                    "timestamp_ms":timestamp,
                    "quote_epoch":epoch,
                    "quote_sequence":sequence,
                    "quote_source_updated_at_ms":updated_at,
                    "quote_freshness_contract_version":1,
                    "quote_freshness_max_age_ms":5_000,
                    "quote_source_fresh":true,
                    "quote_source_system":"feed_handlers",
                    "quote_source_epoch":epoch,
                    "quote_source_cursor":sequence,
                    "quote_source_record_id":format!("fixture-quote-{event_id}-{sequence}"),
                    "fee_schedule_id":schedule_id,
                    "fee_schedule_version":schedule_version,
                    "exit_order_class":"taker",
                    "applied_rate":0.001,
                    "fee_currency":"USDT",
                    "fee_currency_conversion":null
                }));
            }
        }
        let first_timestamp = observation["entry_context"]["timestamp_ms"]
            .as_u64()
            .unwrap();
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        let fee_schedule_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":"fixture-fee-schedule-event-17",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fixture-paper-ledger-epoch",
            "source_cursor":17,
            "source_record_id":"fixture-fee-schedule-record-17",
            "source_timestamp_utc_ms":first_timestamp,
            "fee_schedule_id":schedule_id,
            "fee_schedule_version":schedule_version,
            "symbol":symbol,
            "effective_from_utc_ms":first_timestamp,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        });
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(-0.01);
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_currency"] =
            serde_json::json!("USDT");
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_schedule_id"] =
            serde_json::json!(schedule_id);
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_schedule_version"] =
            serde_json::json!(schedule_version);
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_order_class"] =
            serde_json::json!("taker");
        observation["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_schedule_evidence"] =
            fee_schedule_event.clone();
        observation["exit_fill_evidence"]["fills"] = serde_json::json!([{
            "fee_amount":0.01,
            "fee_known":true,
            "timestamp_ms":exit_timestamp,
            "fee_currency":"USDT",
            "paper_exchange_fee_amount":-0.01,
            "paper_exchange_fee_currency":"USDT",
            "paper_exchange_fee_schedule_id":schedule_id,
            "paper_exchange_fee_schedule_version":schedule_version,
            "paper_exchange_fee_order_class":"taker",
            "paper_exchange_fee_schedule_evidence":fee_schedule_event
        }]);
        observation["counterfactual_exit_fee_attribution"] = serde_json::json!({
            "schema_version":1,
            "fee_schedules":[{
                "source_schema_version":fee_schedule_event["schema_version"],
                "source_event_id":fee_schedule_event["event_id"],
                "source_system":fee_schedule_event["source_system"],
                "source_epoch":fee_schedule_event["source_epoch"],
                "source_cursor":fee_schedule_event["source_cursor"],
                "source_record_id":fee_schedule_event["source_record_id"],
                "source_timestamp_utc_ms":fee_schedule_event["source_timestamp_utc_ms"],
                "fee_schedule_id":fee_schedule_event["fee_schedule_id"],
                "fee_schedule_version":fee_schedule_event["fee_schedule_version"],
                "symbol":fee_schedule_event["symbol"],
                "effective_from_utc_ms":fee_schedule_event["effective_from_utc_ms"],
                "effective_to_utc_ms":fee_schedule_event["effective_to_utc_ms"],
                "maker_rate":fee_schedule_event["maker_rate"],
                "taker_rate":fee_schedule_event["taker_rate"]
            }],
            "exit_fee_schedule_ref":{
                "timestamp_ms":exit_timestamp,
                "fee_schedule_id":schedule_id,
                "fee_schedule_version":schedule_version,
                "exit_order_class":"taker",
                "applied_rate":0.001,
                "fee_currency":"USDT",
                "fee_currency_conversion":null
            },
            "quote_observations":quote_observations
        });
    }

    fn add_synthetic_slippage_and_fx_evidence(observation: &mut Value) {
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        let entry_timestamp = exit_timestamp - 1;
        let exit_side = observation["side"].clone();
        observation["entry_context"]["timestamp_ms"] = serde_json::json!(entry_timestamp);
        let entry_fill = &mut observation["entry_context"]["entry_fill_links"][0];
        entry_fill["timestamp_ms"] = serde_json::json!(entry_timestamp);
        entry_fill["side"] = serde_json::json!(if exit_side == "sell" { "buy" } else { "sell" });
        entry_fill["decision_timestamp_ms"] = serde_json::json!(entry_timestamp.saturating_sub(1));
        entry_fill["decision_price"] = serde_json::json!(100.0);
        entry_fill["decision_mid_price"] = serde_json::json!(100.0);
        entry_fill["slippage"] = serde_json::json!(0.0);
        entry_fill["slippage_bps"] = serde_json::json!(0.0);
        let exit_fills = observation["exit_fill_evidence"]["fills"]
            .as_array_mut()
            .unwrap();
        for fill in exit_fills {
            fill["timestamp_ms"] = serde_json::json!(exit_timestamp);
            fill["side"] = exit_side.clone();
            fill["quantity"] = serde_json::json!(1.0);
            fill["execution_price"] = serde_json::json!(100.0);
            fill["decision_timestamp_ms"] = serde_json::json!(exit_timestamp.saturating_sub(1));
            fill["decision_price"] = serde_json::json!(100.0);
            fill["decision_mid_price"] = serde_json::json!(100.0);
            fill["slippage"] = serde_json::json!(0.0);
            fill["slippage_bps"] = serde_json::json!(0.0);
        }
        let mut quote_timestamps = observation["pre_exit_price_path"]
            .as_array()
            .unwrap()
            .iter()
            .chain(observation["price_path"].as_array().unwrap())
            .map(|quote| quote["timestamp"].as_u64().unwrap())
            .collect::<Vec<_>>();
        quote_timestamps.sort_unstable();
        quote_timestamps.dedup();
        let quotes = quote_timestamps
            .iter()
            .enumerate()
            .map(|(index, timestamp)| {
                serde_json::json!({
                    "quote_timestamp_ms":timestamp,
                    "timestamp_ms":timestamp.saturating_sub(1),
                    "bid":0.999,"ask":1.001,"freshness_max_age_ms":5_000,
                    "source_system":"paper_exchange.market_data_cache",
                    "source_epoch":"fixture-fx-epoch","source_cursor":index+1,
                    "source_record_id":format!("fixture-fx-{index}")
                })
            })
            .collect::<Vec<_>>();
        observation["fx_path"] = serde_json::json!({
            "schema_version":1,"status":"complete","currency":"USDT","symbol":"USDT-USD",
            "source_system":"paper_exchange.market_data_cache","quotes":quotes,
            "coverage":{"quote_count":quote_timestamps.len(),"missing_count":0}
        });
    }

    pub(crate) fn promotion_ready_synthetic_observations() -> Vec<Value> {
        promotion_ready_synthetic_observations_for(PathCase::TrainingAndHoldoutImprove)
    }

    pub(crate) fn promotion_ready_synthetic_observations_for(case: PathCase) -> Vec<Value> {
        let mut observations = synthetic_observations(case);
        for observation in &mut observations {
            add_synthetic_slippage_and_fx_evidence(observation);
        }
        observations
    }

    fn durable_what_if_fixture() -> (Value, Value, Vec<Value>, ProfitProtectionParameters) {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        let entry_timestamp = exit_timestamp - 2;
        observation["trade_id"] = serde_json::json!("fixture-trade-v1");
        observation["entry_context"]["timestamp_ms"] = serde_json::json!(entry_timestamp);
        observation["entry_context"]["entry_fill_links"][0]["timestamp_ms"] =
            serde_json::json!(entry_timestamp);
        observation["entry_context"]["strategy_decision"]["strategy_parameters"] =
            observation["strategy_decision"]["strategy_parameters"].clone();
        observation["strategy"] = serde_json::json!("rsi2-oversold-rebound");
        observation["entry_context"]["strategy_decision"]["strategy_parameters"]["maximum_hold_days"] =
            serde_json::json!(5.0);
        observation["horizon_ms"] = serde_json::json!(30_000);
        observation["observed_at_ms"] = serde_json::json!(exit_timestamp + 30_000);
        observation["pre_exit_price_path"][0]["bid"] = serde_json::json!(99.0);
        observation["pre_exit_price_path"][0]["ask"] = serde_json::json!(99.02);
        for (index, quote) in observation["price_path"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            quote["timestamp"] = serde_json::json!(exit_timestamp + index as u64 * 1_000);
        }
        observation["exit_parameter_provenance"] = serde_json::json!({
            "schema_version":1,
            "profile_id":"synthetic-profile-v1",
            "profile_version":1,
            "exit_policy_profile_id":"synthetic-exit-policy-v1",
            "exit_policy_profile_version":1,
            "exit_policy_as_of_ms":exit_timestamp-10,
            "maximum_holding_duration":{
                "source":"strategy_profile","selected_days":5.0,
                "selected_ms":432000000,"effective_ms":432000000
            },
            "strategy_parameter_specification":{
                "schema_version":1,
                "maximum_hold_days":{
                    "key":"maximum_hold_days","default":5.0,"min":1.0,
                    "max":15.0,"step":1.0,"unit":"days"
                }
            }
        });
        observation["pre_exit_price_path_evidence"]["threshold_crossings"] =
            serde_json::Value::Array(Vec::new());
        add_synthetic_fee_schedule_attribution(&mut observation);
        let pre = observation["pre_exit_price_path"].as_array().unwrap()[0].clone();
        let pre_bid = pre["bid"].as_f64().unwrap();
        let entry_price = observation["entry_context"]["average_price"]
            .as_f64()
            .unwrap();
        let quantity = observation["entry_context"]["quantity"].as_f64().unwrap();
        let entry_fees = observation["entry_context"]["fees"].as_f64().unwrap();
        let observed_net_return =
            ((pre_bid - entry_price) * quantity - entry_fees - pre_bid * quantity * 0.001)
                / (entry_price * quantity)
                * 100.0;
        observation["pre_exit_price_path_evidence"]["threshold_crossings"] = serde_json::json!([{
            "schema_version":1,
            "threshold_type":"stop_loss",
            "threshold_source":"entry_profile",
            "threshold_percent":-0.5,
            "observed_net_return_percent":observed_net_return,
            "threshold_comparator":"less_than_or_equal",
            "timestamp_ms":pre["timestamp"],
            "position_path_epoch":pre["epoch"],
            "quote_side":"bid",
            "close_mark":pre["bid"],
            "quote_source_system":pre["quote_source_system"],
            "quote_source_epoch":pre["quote_source_epoch"],
            "quote_source_cursor":pre["quote_source_cursor"],
            "quote_source_record_id":pre["quote_source_record_id"],
            "crossing_evidence_status":"observed_but_fee_schedule_unverified"
        }]);
        let sample_rows = observation["pre_exit_price_path"]
            .as_array()
            .unwrap()
            .iter()
            .chain(observation["price_path"].as_array().unwrap())
            .cloned()
            .collect::<Vec<_>>();
        let path_epoch = sample_rows[0]["epoch"].as_str().unwrap();
        let metadata = serde_json::json!({
            "trade_id":"fixture-trade-v1","history_complete":true,"complete":true,
            "segment_count":1,"path_epoch":path_epoch,"sample_count":sample_rows.len()
        });
        let candidate = ProfitProtectionParameters {
            stop_loss_percent: 0.6,
            take_profit_percent: 0.9,
            activation_percent: 0.15,
            giveback_percent: 0.10,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        let mut context = observation;
        context["durable_context_schema_version"] = serde_json::Value::from(1);
        context
            .as_object_mut()
            .unwrap()
            .remove("pre_exit_price_path");
        context.as_object_mut().unwrap().remove("price_path");
        context["counterfactual_exit_fee_attribution"]
            .as_object_mut()
            .unwrap()
            .remove("quote_observations");
        (context, metadata, sample_rows, candidate)
    }

    fn run_durable_what_if(
        context: &Value,
        metadata: &Value,
        samples: &[Value],
        candidate: ProfitProtectionParameters,
    ) -> Option<Value> {
        let mut replay =
            DurableTradeWhatIfReplay::new(context, metadata, "fixture-candidate", "v1", candidate)?;
        for sample in samples {
            if !replay.push_sample(sample) {
                return None;
            }
        }
        replay.finish()
    }

    #[cfg(test)]
    #[test]
    fn durable_what_if_replay_is_deterministic_and_fails_closed_on_missing_lineage() {
        let (context, metadata, samples, candidate) = durable_what_if_fixture();
        let first = run_durable_what_if(&context, &metadata, &samples, candidate).unwrap();
        let second = run_durable_what_if(&context, &metadata, &samples, candidate).unwrap();
        assert_eq!(first, second);
        assert_eq!(first["status"], "complete");
        assert_eq!(first["learning_eligible"], false);
        assert_eq!(first["durable_path_sample_count"], samples.len());
        assert_eq!(
            first["source_threshold_crossings"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(first["candidate_exit"]["quote_source_record_id"].is_string());
        assert!(
            run_durable_what_if(
                &context,
                &metadata,
                &samples[..samples.len() - 1],
                candidate,
            )
            .is_none()
        );
        let mut missing_interval = samples.clone();
        missing_interval.remove(1);
        assert!(run_durable_what_if(&context, &metadata, &missing_interval, candidate).is_none());

        let mut incomplete = metadata.clone();
        incomplete["history_complete"] = Value::Bool(false);
        assert!(
            DurableTradeWhatIfReplay::new(
                &context,
                &incomplete,
                "fixture-candidate",
                "v1",
                candidate,
            )
            .is_none()
        );
        let mut missing_fee = context.clone();
        missing_fee["counterfactual_exit_fee_attribution"]["fee_schedules"] =
            Value::Array(Vec::new());
        assert!(run_durable_what_if(&missing_fee, &metadata, &samples, candidate).is_none());
        let mut positive_paper_fee = context.clone();
        positive_paper_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(0.01);
        assert!(run_durable_what_if(&positive_paper_fee, &metadata, &samples, candidate).is_none());
        let mut mismatched_paper_fee = context.clone();
        mismatched_paper_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(-0.02);
        assert!(
            run_durable_what_if(&mismatched_paper_fee, &metadata, &samples, candidate).is_none()
        );
        let mut missing_fx = context.clone();
        missing_fx["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["fee_currency"] =
            serde_json::json!("BTC");
        assert!(run_durable_what_if(&missing_fx, &metadata, &samples, candidate).is_none());
        let mut missing_profile = context.clone();
        missing_profile["exit_parameter_provenance"]
            .as_object_mut()
            .unwrap()
            .remove("profile_version");
        assert!(run_durable_what_if(&missing_profile, &metadata, &samples, candidate).is_none());
        let mut bad_threshold = context.clone();
        bad_threshold["pre_exit_price_path_evidence"]["threshold_crossings"][0]["quote_source_record_id"] =
            serde_json::json!("wrong-source-row");
        assert!(run_durable_what_if(&bad_threshold, &metadata, &samples, candidate).is_none());
        let mut wrong_crossing_side = context.clone();
        wrong_crossing_side["pre_exit_price_path_evidence"]["threshold_crossings"][0]["quote_side"] =
            serde_json::json!("ask");
        assert!(
            run_durable_what_if(&wrong_crossing_side, &metadata, &samples, candidate).is_none()
        );
        let mut false_crossing = context.clone();
        false_crossing["pre_exit_price_path_evidence"]["threshold_crossings"][0]["observed_net_return_percent"] =
            serde_json::json!(-0.1);
        assert!(run_durable_what_if(&false_crossing, &metadata, &samples, candidate).is_none());
        let mut crossing_after_close = context.clone();
        crossing_after_close["pre_exit_price_path_evidence"]["threshold_crossings"][0]["timestamp_ms"] =
            serde_json::json!(context["exit_timestamp_ms"].as_u64().unwrap() + 1);
        assert!(
            run_durable_what_if(&crossing_after_close, &metadata, &samples, candidate).is_none()
        );
        let mut crossing_source_system_mismatch = context.clone();
        crossing_source_system_mismatch["pre_exit_price_path_evidence"]["threshold_crossings"][0]
            ["quote_source_system"] = serde_json::json!("different-source");
        assert!(
            run_durable_what_if(
                &crossing_source_system_mismatch,
                &metadata,
                &samples,
                candidate,
            )
            .is_none()
        );
    }

    #[cfg(test)]
    #[test]
    fn durable_what_if_gap_boundary_is_one_second_pre_exit_and_120_seconds_post_exit() {
        let (base_context, base_metadata, fixture_samples, candidate) = durable_what_if_fixture();
        let entry_timestamp_ms = base_context["entry_context"]["timestamp_ms"]
            .as_u64()
            .unwrap();
        let exit_timestamp_ms = entry_timestamp_ms + 2_000;
        let horizon_ms = 30 * 60_000_u64;
        let prepare = |timestamps: &[u64]| {
            let mut context = base_context.clone();
            context["exit_timestamp_ms"] = serde_json::json!(exit_timestamp_ms);
            context["horizon_ms"] = serde_json::json!(horizon_ms);
            context["observed_at_ms"] = serde_json::json!(exit_timestamp_ms + horizon_ms);
            context["pre_exit_price_path_evidence"]["threshold_crossings"] =
                Value::Array(Vec::new());
            context["exit_fill_evidence"]["fills"][0]["timestamp_ms"] =
                serde_json::json!(exit_timestamp_ms);
            context["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["timestamp_ms"] =
                serde_json::json!(exit_timestamp_ms);
            let mut metadata = base_metadata.clone();
            metadata["sample_count"] = serde_json::json!(timestamps.len());
            let replay = DurableTradeWhatIfReplay::new(
                &context,
                &metadata,
                "fixture-candidate",
                "v1",
                candidate,
            )
            .expect("boundary fixture retains valid replay lineage");
            let samples = timestamps
                .iter()
                .enumerate()
                .map(|(index, timestamp)| {
                    let mut sample = fixture_samples[0].clone();
                    let sequence = index as u64 + 1;
                    sample["timestamp"] = serde_json::json!(timestamp);
                    sample["sequence"] = serde_json::json!(sequence);
                    sample["source_updated_at_ms"] = serde_json::json!(timestamp.saturating_sub(1));
                    sample["quote_source_cursor"] = serde_json::json!(sequence);
                    sample["quote_source_record_id"] =
                        serde_json::json!(format!("fixture-boundary-row-{sequence}"));
                    sample
                })
                .collect::<Vec<_>>();
            (replay, samples)
        };

        let (mut pre_exit_at_limit, pre_exit_at_limit_samples) = prepare(&[
            entry_timestamp_ms,
            entry_timestamp_ms + 1_000,
            exit_timestamp_ms,
        ]);
        for sample in &pre_exit_at_limit_samples {
            assert!(
                pre_exit_at_limit.push_sample(sample),
                "sample sequence {} at {}: exact exit-boundary quote remains under the pre-exit one-second limit",
                sample["sequence"],
                sample["timestamp"]
            );
        }

        let (mut exit_boundary_over_limit, exit_boundary_samples) = prepare(&[
            entry_timestamp_ms,
            entry_timestamp_ms + 999,
            exit_timestamp_ms,
        ]);
        assert!(exit_boundary_over_limit.push_sample(&exit_boundary_samples[0]));
        assert!(exit_boundary_over_limit.push_sample(&exit_boundary_samples[1]));
        assert!(
            !exit_boundary_over_limit.push_sample(&exit_boundary_samples[2]),
            "the exact exit timestamp does not switch to the coarser post-exit allowance"
        );

        let (mut pre_exit_over_limit, pre_exit_over_limit_samples) =
            prepare(&[entry_timestamp_ms, entry_timestamp_ms + 1_001]);
        assert!(pre_exit_over_limit.push_sample(&pre_exit_over_limit_samples[0]));
        assert!(
            !pre_exit_over_limit.push_sample(&pre_exit_over_limit_samples[1]),
            "pre-exit gaps above one second remain unavailable"
        );

        let (mut post_exit_at_limit, post_exit_at_limit_samples) = prepare(&[
            entry_timestamp_ms,
            entry_timestamp_ms + 1_000,
            exit_timestamp_ms,
            exit_timestamp_ms + MAX_DURABLE_POST_EXIT_SAMPLE_GAP_MS,
        ]);
        for sample in &post_exit_at_limit_samples {
            assert!(
                post_exit_at_limit.push_sample(sample),
                "sample sequence {} at {}: the declared 120-second post-exit gap is accepted",
                sample["sequence"],
                sample["timestamp"]
            );
        }

        let (mut post_exit_over_limit, post_exit_over_limit_samples) = prepare(&[
            entry_timestamp_ms,
            entry_timestamp_ms + 1_000,
            exit_timestamp_ms,
            exit_timestamp_ms + MAX_DURABLE_POST_EXIT_SAMPLE_GAP_MS + 1,
        ]);
        for sample in &post_exit_over_limit_samples[..3] {
            assert!(
                post_exit_over_limit.push_sample(sample),
                "sample sequence {} at {}: pre-exit and boundary rows remain valid",
                sample["sequence"],
                sample["timestamp"]
            );
        }
        assert!(
            !post_exit_over_limit.push_sample(&post_exit_over_limit_samples[3]),
            "post-exit gaps above the durable 120-second contract remain unavailable"
        );
    }

    #[cfg(test)]
    #[test]
    fn durable_what_if_maximum_hold_uses_captured_bounds_and_preserves_baseline() {
        let (context, metadata, samples, candidate) = durable_what_if_fixture();
        let baseline_duration_ms = 5 * 86_400_000_u64;
        for side in ["buy", "sell"] {
            let mut side_context = context.clone();
            side_context["side"] = serde_json::json!(side);
            if side == "buy" {
                let pre_exit_quote = &samples[0];
                let crossing =
                    &mut side_context["pre_exit_price_path_evidence"]["threshold_crossings"][0];
                crossing["threshold_type"] = serde_json::json!("take_profit");
                crossing["threshold_percent"] = serde_json::json!(0.5);
                crossing["observed_net_return_percent"] = serde_json::json!(0.87098);
                crossing["threshold_comparator"] = serde_json::json!("greater_than_or_equal");
                crossing["quote_side"] = serde_json::json!("ask");
                crossing["close_mark"] = pre_exit_quote["ask"].clone();
            }
            let mut replay = DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
                &side_context,
                &metadata,
                "fixture-candidate",
                "v1",
                candidate,
                Some(7.0),
            )
            .unwrap();
            for sample in &samples {
                assert!(replay.push_sample(sample));
            }
            let result = replay.finish().unwrap();
            assert_eq!(result["learning_eligible"], false);
            let expected_price = if side == "sell" { 99.0 } else { 100.12 };
            let expected_reason = if side == "sell" {
                "stop_loss"
            } else {
                "profit_protection"
            };
            let actual_price = result["candidate_exit"]["price"].as_f64().unwrap();
            assert!((actual_price - expected_price).abs() <= 1e-12);
            assert_eq!(result["candidate_exit"]["reason"], expected_reason);
            let direction = if side == "sell" { 1.0 } else { -1.0 };
            let expected_net =
                ((actual_price - 100.0) * direction - 0.01 - actual_price * 0.001) / 100.0 * 100.0;
            assert!(
                (result["candidate_replay_net_return_percent"]
                    .as_f64()
                    .unwrap()
                    - expected_net)
                    .abs()
                    < 1e-12,
                "replay includes linked entry fee and sourced counterfactual exit fee"
            );
            assert_eq!(
                result["baseline_policy"]["maximum_holding_duration_days"],
                5.0
            );
            assert_eq!(
                result["baseline_policy"]["maximum_holding_duration_ms"],
                baseline_duration_ms
            );
            assert_eq!(
                result["candidate_policy"]["maximum_holding_duration_days"],
                7.0
            );
            assert_eq!(
                result["candidate_policy"]["maximum_holding_duration_ms"],
                7 * 86_400_000_u64
            );
            assert_eq!(result["candidate_policy"]["duration_unit"], "days");
        }

        let mut unchanged_baseline = context.clone();
        unchanged_baseline["exit_parameter_provenance"]
            .as_object_mut()
            .unwrap()
            .remove("strategy_parameter_specification");
        let result =
            run_durable_what_if(&unchanged_baseline, &metadata, &samples, candidate).unwrap();
        assert_eq!(
            result["baseline_policy"]["maximum_holding_duration_ms"],
            baseline_duration_ms
        );
        assert_eq!(
            result["candidate_policy"]["maximum_holding_duration_ms"],
            baseline_duration_ms
        );

        let mut effective_policy = context.clone();
        effective_policy["exit_parameter_provenance"]["maximum_holding_duration"]["effective_ms"] =
            serde_json::json!(3 * 86_400_000_u64);
        let result =
            run_durable_what_if(&effective_policy, &metadata, &samples, candidate).unwrap();
        assert_eq!(
            result["baseline_policy"]["maximum_holding_duration_ms"],
            3 * 86_400_000_u64
        );
        assert_eq!(
            result["baseline_policy"]["maximum_holding_duration_days"],
            3.0
        );

        for invalid_days in [Some(16.0), Some(1.5)] {
            assert!(
                DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
                    &context,
                    &metadata,
                    "fixture-candidate",
                    "v1",
                    candidate,
                    invalid_days,
                )
                .is_none()
            );
        }
        let mut missing_spec = context.clone();
        missing_spec["exit_parameter_provenance"]
            .as_object_mut()
            .unwrap()
            .remove("strategy_parameter_specification");
        assert!(
            DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
                &missing_spec,
                &metadata,
                "fixture-candidate",
                "v1",
                candidate,
                Some(7.0),
            )
            .is_none()
        );
        let mut invalid_spec = context.clone();
        invalid_spec["exit_parameter_provenance"]["strategy_parameter_specification"]["maximum_hold_days"]
            ["step"] = serde_json::json!(0.0);
        assert!(
            DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
                &invalid_spec,
                &metadata,
                "fixture-candidate",
                "v1",
                candidate,
                Some(7.0),
            )
            .is_none()
        );
        let mut invalid_range = context.clone();
        invalid_range["exit_parameter_provenance"]["strategy_parameter_specification"]["maximum_hold_days"]
            ["max"] = serde_json::json!(14.5);
        assert!(
            DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
                &invalid_range,
                &metadata,
                "fixture-candidate",
                "v1",
                candidate,
                Some(7.0),
            )
            .is_none()
        );
    }

    #[cfg(test)]
    #[test]
    fn durable_what_if_streams_paths_longer_than_the_memory_window() {
        let (context, mut metadata, mut samples, candidate) = durable_what_if_fixture();
        let exit_timestamp = context["exit_timestamp_ms"].as_u64().unwrap();
        let observed_at = exit_timestamp + 4_998_000;
        let mut quote = samples.last().unwrap().clone();
        for sequence in (samples.len() as u64 + 1)..=5_000 {
            let timestamp = exit_timestamp + (sequence - 2) * 1_000;
            quote["timestamp"] = serde_json::json!(timestamp);
            quote["sequence"] = serde_json::json!(sequence);
            quote["source_updated_at_ms"] = serde_json::json!(timestamp - 1);
            quote["quote_source_cursor"] = serde_json::json!(sequence);
            quote["quote_source_record_id"] = serde_json::json!(format!("fixture-long-{sequence}"));
            samples.push(quote.clone());
        }
        let mut long_context = context.clone();
        long_context["horizon_ms"] = serde_json::json!(4_998_000);
        long_context["observed_at_ms"] = serde_json::json!(observed_at);
        metadata["sample_count"] = serde_json::json!(samples.len());
        let result = run_durable_what_if(&long_context, &metadata, &samples, candidate).unwrap();
        assert_eq!(result["durable_path_sample_count"], 5_000);
        assert_eq!(result["learning_eligible"], false);
    }

    #[cfg(test)]
    #[test]
    fn versioned_fee_schedule_produces_gross_and_net_executable_excursions() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        observation["pre_exit_price_path"] = serde_json::json!([
            {"timestamp":exit_timestamp - 30_000,"bid":100.10,"ask":100.12},
            {"timestamp":exit_timestamp - 20_000,"bid":99.50,"ask":99.52},
            {"timestamp":exit_timestamp - 10_000,"bid":100.60,"ask":100.62}
        ]);
        add_synthetic_fee_schedule_attribution(&mut observation);
        observation
            .as_object_mut()
            .unwrap()
            .remove("counterfactual_exit_fee_rate");

        let sample = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("complete versioned fee attribution permits net replay");
        assert!((sample.gross_executable_mfe_percent - 0.60).abs() < 1e-9);
        assert!((sample.gross_executable_mae_percent + 0.50).abs() < 1e-9);
        assert!((sample.net_executable_mfe_percent - 0.4894).abs() < 1e-8);
        assert!((sample.net_executable_mae_percent + 0.6095).abs() < 1e-8);
        assert!(
            sample
                .counterfactual_exit_fee_attribution
                .rate_by_timestamp
                .values()
                .all(|rate| *rate == 0.001)
        );
        assert!(
            sample
                .counterfactual_exit_fee_attribution
                .fee_currency_by_timestamp
                .values()
                .all(|currency| currency == "USDT")
        );
        assert!(
            sample
                .counterfactual_exit_fee_attribution
                .fx_rate_to_quote_by_timestamp
                .values()
                .all(Option::is_none)
        );

        let mut wrong_source = observation.clone();
        wrong_source["counterfactual_exit_fee_attribution"]["fee_schedules"][0]["source_system"] =
            serde_json::json!("paper_exchange_simulator");
        assert!(parse_observation(&wrong_source, "BTC-USDT", "live-momentum", u64::MAX).is_none());
        assert!(
            durable_replay_fee_schedules(
                &wrong_source["counterfactual_exit_fee_attribution"],
                "BTC-USDT",
                "USDT"
            )
            .is_none()
        );

        let excursion_quote = sample
            .path
            .iter()
            .find(|quote| quote.bid == 100.60)
            .unwrap();
        assert!((replay_quote_return(&sample, excursion_quote).unwrap() - 0.4894).abs() < 1e-8);
    }

    #[cfg(test)]
    #[test]
    fn paper_exchange_fee_amount_requires_signed_negative_magnitude_match() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        add_synthetic_fee_schedule_attribution(&mut observation);
        assert!(parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX).is_some());

        let mut positive_entry_fee = observation.clone();
        positive_entry_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(0.01);
        assert!(
            parse_observation(&positive_entry_fee, "BTC-USDT", "live-momentum", u64::MAX).is_none()
        );

        let mut mismatched_entry_fee = observation.clone();
        mismatched_entry_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(-0.02);
        assert!(
            parse_observation(&mismatched_entry_fee, "BTC-USDT", "live-momentum", u64::MAX)
                .is_none()
        );

        let mut positive_exit_fee = observation.clone();
        positive_exit_fee["exit_fill_evidence"]["fills"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(0.01);
        assert!(
            parse_observation(&positive_exit_fee, "BTC-USDT", "live-momentum", u64::MAX).is_none()
        );

        let mut mismatched_exit_fee = observation;
        mismatched_exit_fee["exit_fill_evidence"]["fills"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(-0.02);
        assert!(
            parse_observation(&mismatched_exit_fee, "BTC-USDT", "live-momentum", u64::MAX)
                .is_none()
        );
    }

    #[cfg(test)]
    #[test]
    fn raw_fee_source_coverage_accepts_signed_fees_and_compacted_paths() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        add_synthetic_fee_schedule_attribution(&mut observation);
        observation["entry_context"]["entry_fill_links"][0]["fee_amount"] =
            serde_json::json!(-0.01);

        let assess = |row: &Value| {
            unavailable_exit_policy_assessment(
                std::iter::once(row),
                "BTC-USDT",
                "live-momentum",
                u64::MAX,
            )
        };
        let raw = assess(&observation);
        assert_eq!(
            raw.metrics.coverage["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            1
        );
        assert_eq!(
            raw.metrics.coverage["entry_fee_source_coverage_percent"].sample_count,
            1
        );
        let mut positive_paper_fee = observation.clone();
        positive_paper_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(0.01);
        assert_eq!(
            assess(&positive_paper_fee).metrics.coverage
                ["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            0
        );
        let mut mismatched_paper_fee = observation.clone();
        mismatched_paper_fee["entry_context"]["entry_fill_links"][0]["paper_exchange_fee_amount"] =
            serde_json::json!(-0.02);
        assert_eq!(
            assess(&mismatched_paper_fee).metrics.coverage
                ["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            0
        );

        let mut compacted = observation;
        compacted
            .as_object_mut()
            .unwrap()
            .remove("pre_exit_price_path");
        compacted.as_object_mut().unwrap().remove("price_path");
        compacted["durable_path_hydration"] = serde_json::json!({"schema_version":1});
        let compact = assess(&compacted);
        assert_eq!(
            compact.metrics.coverage["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            1
        );
        assert_eq!(
            compact.metrics.coverage["entry_fee_source_coverage_percent"].sample_count,
            1
        );
    }

    #[cfg(test)]
    #[test]
    fn producer_fee_attribution_shape_counts_compacted_raw_source_coverage() {
        let schedule = serde_json::json!({
            "source_schema_version":"paper_exchange_financial_evidence:v1",
            "source_event_id":"paper-fee-schedule:fixture-fee-schedule:v1:BTC-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fixture-paper-epoch",
            "source_cursor":500,
            "source_record_id":"configured-fee-schedule:fixture-fee-schedule:v1:BTC-USDT",
            "source_timestamp_utc_ms":1_000,
            "fee_schedule_id":"fixture-fee-schedule",
            "fee_schedule_version":"v1",
            "symbol":"BTC-USDT",
            "effective_from_utc_ms":1_000,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.0001
        });
        let make_quote_observation = |timestamp| {
            serde_json::json!([
                timestamp,
                "fixture-fee-schedule",
                "v1",
                "taker",
                0.0001,
                "USDT"
            ])
        };
        let entry_fill = serde_json::json!({
            "fill_id":"pm-fill:v1:fixture-entry:1",
            "timestamp_ms":1_000,
            "fee_known":true,
            "fee_amount":-0.01,
            "fee_currency":"USDT",
            "paper_exchange_fee_amount":-0.01,
            "paper_exchange_source_complete":true,
            "paper_exchange_fee_currency":"USDT",
            "paper_exchange_fee_schedule_id":"fixture-fee-schedule",
            "paper_exchange_fee_schedule_version":"v1",
            "paper_exchange_fee_order_class":"taker"
        });
        let exit_fill = serde_json::json!({
            "fill_id":"pm-fill:v1:fixture-exit:1",
            "timestamp_ms":2_000,
            "fee_known":true,
            "fee_amount":-0.01002,
            "fee_currency":"USDT",
            "paper_exchange_fee_amount":-0.01002,
            "paper_exchange_source_complete":true,
            "paper_exchange_fee_currency":"USDT",
            "paper_exchange_fee_schedule_id":"fixture-fee-schedule",
            "paper_exchange_fee_schedule_version":"v1",
            "paper_exchange_fee_order_class":"taker"
        });
        let mut observation = serde_json::json!({
            "event_id":"exit-timing:fixture-trade-1",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "reason":"take-profit",
            "exit_timestamp_ms":2_000,
            "observed_at_ms":3_000,
            "durable_path_hydration":{"schema_version":1},
            "entry_context":{
                "fees":0.01,
                "timestamp_ms":1_000,
                "entry_fill_costs_complete":true,
                "entry_fill_ids":["pm-fill:v1:fixture-entry:1"],
                "entry_fee_currencies":["USDT"],
                "entry_fill_links":[entry_fill]
            },
            "exit_fill_evidence":{"fees_complete":true,"fills":[exit_fill]},
            "counterfactual_exit_fee_attribution":{
                "schema_version":1,
                "fee_schedules":[schedule],
                "exit_fee_schedule_ref":{
                    "timestamp_ms":2_000,
                    "fee_schedule_id":"fixture-fee-schedule",
                    "fee_schedule_version":"v1",
                    "exit_order_class":"taker",
                    "applied_rate":0.0001,
                    "fee_currency":"USDT",
                    "fee_currency_conversion":null
                },
                "quote_observations":[
                    make_quote_observation(1_000),
                    make_quote_observation(1_500),
                    make_quote_observation(2_000)
                ]
            }
        });

        assert!(counterfactual_exit_fee_contract_complete(&observation));
        let assessment = unavailable_exit_policy_assessment(
            std::iter::once(&observation),
            "BTC-USDT",
            "live-momentum",
            u64::MAX,
        );
        assert_eq!(
            assessment.metrics.coverage["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            1
        );
        assert_eq!(
            assessment.metrics.coverage["entry_fee_source_coverage_percent"].sample_count,
            1
        );
    }

    #[cfg(test)]
    #[test]
    fn versioned_currency_conversion_is_required_and_applied_at_each_quote_time() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        observation["pre_exit_price_path"] = serde_json::json!([
            {"timestamp":exit_timestamp - 10_000,"bid":100.10,"ask":100.12},
            {"timestamp":exit_timestamp - 5_000,"bid":100.60,"ask":100.62}
        ]);
        add_synthetic_fee_schedule_attribution(&mut observation);
        let quote_observations =
            observation["counterfactual_exit_fee_attribution"]["quote_observations"]
                .as_array_mut()
                .unwrap();
        for quote in quote_observations {
            let timestamp = quote["timestamp_ms"].as_u64().unwrap();
            quote["fee_currency"] = serde_json::json!("BNB");
            quote["fee_currency_conversion"] = serde_json::json!({
                "schema_version":1,
                "source_schema_version":"paper_exchange_financial_evidence:v1",
                "from_currency":"BNB",
                "to_currency":"USDT",
                "rate_to_quote":600.0,
                "effective_from_utc_ms":timestamp - 10_000,
                "effective_to_utc_ms":null,
                "source_system":"paper_exchange_simulator_account",
                "source_epoch":"fx-epoch-v1",
                "source_cursor":timestamp,
                "source_record_id":format!("fx-mark-{timestamp}"),
                "source_timestamp_utc_ms":timestamp
            });
        }
        observation["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["fee_currency"] =
            serde_json::json!("BNB");
        observation["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"]["fee_currency_conversion"] = serde_json::json!({
            "schema_version":1,
            "source_schema_version":"paper_exchange_financial_evidence:v1",
            "from_currency":"BNB",
            "to_currency":"USDT",
            "rate_to_quote":600.0,
            "effective_from_utc_ms":exit_timestamp - 10_000,
            "effective_to_utc_ms":null,
            "source_system":"paper_exchange_simulator_account",
            "source_epoch":"fx-epoch-v1",
            "source_cursor":exit_timestamp,
            "source_record_id":format!("fx-mark-{exit_timestamp}"),
            "source_timestamp_utc_ms":exit_timestamp
        });
        let sample = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("timestamped sourced conversion permits fee normalization");
        assert!((sample.net_executable_mfe_percent - 0.4894).abs() < 1e-8);
        assert!(
            sample
                .counterfactual_exit_fee_attribution
                .fx_rate_to_quote_by_timestamp
                .values()
                .all(|rate| *rate == Some(600.0))
        );
    }

    #[cfg(test)]
    #[test]
    fn replay_attributes_each_quote_to_one_effective_fee_schedule_version() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        observation["pre_exit_price_path"] = serde_json::json!([
            {"timestamp":exit_timestamp - 20_000,"bid":100.10,"ask":100.12},
            {"timestamp":exit_timestamp - 10_000,"bid":100.60,"ask":100.62}
        ]);
        add_synthetic_fee_schedule_attribution(&mut observation);
        let first_schedule =
            observation["counterfactual_exit_fee_attribution"]["fee_schedules"][0].clone();
        let mut first_schedule = first_schedule;
        first_schedule["effective_to_utc_ms"] = serde_json::json!(exit_timestamp);
        let mut second_schedule = first_schedule.clone();
        second_schedule["fee_schedule_id"] = serde_json::json!("fixture-fee-schedule-next");
        second_schedule["fee_schedule_version"] = serde_json::json!("v2");
        second_schedule["source_cursor"] = serde_json::json!(18);
        second_schedule["source_record_id"] = serde_json::json!("fixture-fee-schedule-record-18");
        second_schedule["source_timestamp_utc_ms"] = serde_json::json!(exit_timestamp);
        second_schedule["effective_from_utc_ms"] = serde_json::json!(exit_timestamp);
        second_schedule["effective_to_utc_ms"] = serde_json::Value::Null;
        second_schedule["taker_rate"] = serde_json::json!(0.0015);
        observation["counterfactual_exit_fee_attribution"]["fee_schedules"] =
            serde_json::json!([first_schedule, second_schedule]);
        for quote in observation["counterfactual_exit_fee_attribution"]["quote_observations"]
            .as_array_mut()
            .unwrap()
        {
            if quote["timestamp_ms"].as_u64().unwrap() >= exit_timestamp {
                quote["fee_schedule_id"] = serde_json::json!("fixture-fee-schedule-next");
                quote["fee_schedule_version"] = serde_json::json!("v2");
                quote["applied_rate"] = serde_json::json!(0.0015);
            }
        }
        observation["counterfactual_exit_fee_attribution"]["exit_fee_schedule_ref"] = serde_json::json!({
            "timestamp_ms":exit_timestamp,
            "fee_schedule_id":"fixture-fee-schedule-next",
            "fee_schedule_version":"v2",
            "exit_order_class":"taker",
            "applied_rate":0.0015,
            "fee_currency":"USDT",
            "fee_currency_conversion":null
        });

        let sample = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("each path quote and close timestamp resolve to one versioned schedule");
        assert_eq!(
            sample.counterfactual_exit_fee_attribution.rate_by_timestamp
                [&(exit_timestamp - 10_000)],
            0.001
        );
        assert_eq!(
            sample.counterfactual_exit_fee_attribution.rate_by_timestamp[&exit_timestamp],
            0.0015
        );

        let mut gap = observation.clone();
        gap["counterfactual_exit_fee_attribution"]["fee_schedules"][1]["effective_from_utc_ms"] =
            serde_json::json!(exit_timestamp + 1);
        assert!(parse_observation(&gap, "BTC-USDT", "live-momentum", u64::MAX).is_none());

        let mut overlap = observation;
        overlap["counterfactual_exit_fee_attribution"]["fee_schedules"][0]["effective_to_utc_ms"] =
            serde_json::json!(exit_timestamp + 1);
        assert!(parse_observation(&overlap, "BTC-USDT", "live-momentum", u64::MAX).is_none());
    }

    #[cfg(test)]
    #[test]
    fn missing_mismatched_expired_or_unconverted_fees_keep_gross_only_and_block_replay() {
        let mut base = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp = base["exit_timestamp_ms"].as_u64().unwrap();
        base["pre_exit_price_path"] = serde_json::json!([
            {"timestamp":exit_timestamp - 10_000,"bid":100.10,"ask":100.12},
            {"timestamp":exit_timestamp - 5_000,"bid":100.60,"ask":100.62}
        ]);
        add_synthetic_fee_schedule_attribution(&mut base);

        let mut absent = base.clone();
        absent
            .as_object_mut()
            .unwrap()
            .remove("counterfactual_exit_fee_attribution");
        assert_eq!(absent["counterfactual_exit_fee_rate"], 0.001);

        let mut mismatched = base.clone();
        mismatched["counterfactual_exit_fee_attribution"]["quote_observations"][0]["fee_schedule_version"] =
            serde_json::json!("v2");

        let mut expired = base.clone();
        expired["counterfactual_exit_fee_attribution"]["fee_schedules"][0]["effective_to_utc_ms"] =
            serde_json::json!(exit_timestamp);

        let mut currency_unconverted = base.clone();
        for quote in
            currency_unconverted["counterfactual_exit_fee_attribution"]["quote_observations"]
                .as_array_mut()
                .unwrap()
        {
            quote["fee_currency"] = serde_json::json!("BNB");
        }
        let absent_assessment_input = absent.clone();

        for invalid in [absent, mismatched, expired, currency_unconverted] {
            assert!(
                parse_observation(&invalid, "BTC-USDT", "live-momentum", u64::MAX).is_none(),
                "unsupported fee attribution cannot enter net replay: {invalid}"
            );
            let gross_path = invalid["pre_exit_price_path"]
                .as_array()
                .unwrap()
                .iter()
                .map(parse_quote)
                .collect::<Option<Vec<_>>>()
                .unwrap();
            let (mfe, mae) = gross_executable_excursion_extrema(100.0, 1.0, 1.0, &gross_path)
                .expect("gross excursion remains available independently");
            assert!((mfe - 0.60).abs() < 1e-9);
            assert!((mae - 0.10).abs() < 1e-9);
        }
        let gross_only_assessment = unavailable_exit_policy_assessment(
            std::iter::once(&absent_assessment_input),
            "BTC-USDT",
            "live-momentum",
            u64::MAX,
        );
        assert!(
            (gross_only_assessment.metrics.values["gross_executable_mfe_percent"] - 0.60).abs()
                < 1e-9
        );
        assert!(
            (gross_only_assessment.metrics.values["gross_executable_mae_percent"] - 0.10).abs()
                < 1e-9
        );
        assert!(
            !gross_only_assessment
                .metrics
                .values
                .contains_key("net_executable_mfe_percent")
        );
        assert_eq!(
            gross_only_assessment.metrics.coverage
                ["counterfactual_exit_fee_schedule_source_coverage_percent"]
                .sample_count,
            0
        );
    }

    fn parsed_synthetic(case: PathCase) -> Vec<ReplayObservation> {
        synthetic_observations(case)
            .iter()
            .filter_map(|value| parse_observation(value, "BTC-USDT", "live-momentum", u64::MAX))
            .map(|mut sample| {
                // Keep actual exit outcomes aligned with the captured baseline
                // replay, while retaining the intentionally mixed exit reasons.
                sample.actual_exit_net_return_percent =
                    replay_net_return(&sample, sample.baseline).unwrap();
                sample
            })
            .collect()
    }

    #[cfg(test)]
    #[test]
    fn uses_executable_side_and_charges_both_fees() {
        let sample = ReplayObservation {
            event_id: "long-1".into(),
            exit_timestamp_ms: 1,
            observed_at_ms: 3,
            direction: 1.0,
            entry_price: 100.0,
            quantity: 1.0,
            entry_fees: 0.1,
            initial_risk_quote: None,
            initial_risk_currency: None,
            quote_currency: None,
            fx_path: None,
            market_regime: None,
            entry_timestamp_ms: None,
            maximum_holding_duration_days: None,
            profile_id: None,
            profile_version: None,
            initial_entry_notional_quote: None,
            entry_fill_timing: None,
            execution_costs_complete: false,
            counterfactual_exit_fee_attribution: quote_currency_fee_attribution(0.001, &[2, 3]),
            gross_executable_mfe_percent: 0.0,
            gross_executable_mae_percent: 0.0,
            net_executable_mfe_percent: 0.0,
            net_executable_mae_percent: 0.0,
            measured_slippage_quote: None,
            measured_slippage_currency: None,
            independent_reconciliation_complete: false,
            stop_loss_percent: 5.0,
            take_profit_percent: 5.0,
            baseline: ProfitProtectionParameters {
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                activation_percent: 0.15,
                giveback_percent: 0.1,
                minimum_lock_percent: 0.05,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
                breakeven_activation_percent: None,
            },
            actual_exit_net_return_percent: 0.05,
            exit_reason: "profit-protection".into(),
            path: vec![
                Quote {
                    timestamp_ms: 2,
                    bid: 101.0,
                    ask: 101.2,
                },
                Quote {
                    timestamp_ms: 3,
                    bid: 101.0,
                    ask: 101.2,
                },
            ],
        };
        let result = replay_net_return(&sample, sample.baseline).unwrap();
        assert!((result - 0.799).abs() < 1e-9);
    }

    #[cfg(test)]
    #[test]
    fn profile_scoped_trailing_and_breakeven_candidates_use_executable_paths() {
        let mut sample = parsed_synthetic(PathCase::TrainingAndHoldoutImprove).remove(0);
        sample.direction = 1.0;
        sample.entry_price = 100.0;
        sample.entry_fees = 0.0;
        sample.counterfactual_exit_fee_attribution =
            quote_currency_fee_attribution(0.0, &[10, 20, 30, 40]);
        sample.stop_loss_percent = 0.5;
        sample.take_profit_percent = 20.0;
        sample.baseline = ProfitProtectionParameters {
            stop_loss_percent: 0.5,
            take_profit_percent: 20.0,
            activation_percent: f64::MAX,
            giveback_percent: 0.3,
            minimum_lock_percent: 0.0,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        sample.path = vec![
            Quote {
                timestamp_ms: 10,
                bid: 100.0,
                ask: 100.0,
            },
            Quote {
                timestamp_ms: 20,
                bid: 102.0,
                ask: 102.0,
            },
            Quote {
                timestamp_ms: 30,
                bid: 101.5,
                ask: 101.5,
            },
            Quote {
                timestamp_ms: 40,
                bid: 99.8,
                ask: 99.8,
            },
        ];

        let mut trailing = sample.baseline;
        trailing.trailing_activation_percent = Some(0.5);
        trailing.trailing_distance_percent = Some(0.3);
        let trailing_exit = replay_outcome(&sample, trailing).unwrap();
        assert_eq!(trailing_exit.exit_reason, ReplayExitReason::TrailingStop);
        assert_eq!(trailing_exit.exit_timestamp_ms, 30);

        let mut breakeven = sample.baseline;
        breakeven.breakeven_activation_percent = Some(0.5);
        let breakeven_exit = replay_outcome(&sample, breakeven).unwrap();
        assert_eq!(
            breakeven_exit.exit_reason,
            ReplayExitReason::BreakevenProtection
        );
        assert_eq!(breakeven_exit.exit_timestamp_ms, 40);

        let strategy = strategy::Strategy::from_name("live-momentum").unwrap();
        let grids = policy_parameter_grids(strategy);
        let candidates = empirical_policy_candidates(std::slice::from_ref(&sample), &grids);
        assert!(!candidates.values(ExitPolicyDimension::StopLoss).is_empty());
        assert!(
            !candidates
                .values(ExitPolicyDimension::TakeProfit)
                .is_empty()
        );
        assert!(
            !candidates
                .values(ExitPolicyDimension::Activation)
                .is_empty()
        );
        assert!(!candidates.values(ExitPolicyDimension::Giveback).is_empty());
        assert!(
            !candidates
                .values(ExitPolicyDimension::MinimumLock)
                .is_empty()
        );
        assert!(
            !candidates
                .values(ExitPolicyDimension::TrailingActivation)
                .is_empty()
        );
        assert!(
            !candidates
                .values(ExitPolicyDimension::TrailingDistance)
                .is_empty()
        );
        assert!(
            !candidates
                .values(ExitPolicyDimension::BreakevenActivation)
                .is_empty()
        );
        assert!(valid_policy_parameters(trailing));
        assert!(grid_contains(
            grids[TRAILING_ACTIVATION_KEY],
            trailing.trailing_activation_percent.unwrap()
        ));
        assert!(grid_contains(
            grids[TRAILING_DISTANCE_KEY],
            trailing.trailing_distance_percent.unwrap()
        ));
        sample.entry_timestamp_ms = Some(1);
        sample.maximum_holding_duration_days = Some(5.0);
        assert!(
            !maximum_hold_duration_candidates(
                std::slice::from_ref(&sample),
                "rsi2-oversold-rebound",
            )
            .is_empty()
        );
        assert!(!valid_policy_parameters(ProfitProtectionParameters {
            trailing_activation_percent: Some(0.2),
            ..sample.baseline
        }));
        assert!(!valid_policy_parameters_with_grids(
            ProfitProtectionParameters {
                breakeven_activation_percent: Some(2.05),
                ..sample.baseline
            },
            &grids
        ));
    }

    #[cfg(test)]
    #[test]
    fn exit_policy_candidates_follow_authoritative_strategy_bounds_and_steps() {
        let strategy = strategy::Strategy::from_name("live-momentum").unwrap();
        let grids = policy_parameter_grids(strategy);
        let mut sample = parsed_synthetic(PathCase::TrainingAndHoldoutImprove).remove(0);
        sample.direction = 1.0;
        sample.entry_price = 100.0;
        sample.quantity = 1.0;
        sample.entry_fees = 0.0;
        sample.stop_loss_percent = 0.5;
        sample.take_profit_percent = 0.8;
        sample.baseline = ProfitProtectionParameters {
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            activation_percent: 0.15,
            giveback_percent: 0.1,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        sample.counterfactual_exit_fee_attribution =
            quote_currency_fee_attribution(0.0, &[10, 20, 30]);
        sample.path = vec![
            Quote {
                timestamp_ms: 10,
                bid: 100.0,
                ask: 100.0,
            },
            Quote {
                timestamp_ms: 20,
                bid: 115.0,
                ask: 115.0,
            },
            Quote {
                timestamp_ms: 30,
                bid: 80.0,
                ask: 80.0,
            },
        ];

        let candidates = empirical_policy_candidates(std::slice::from_ref(&sample), &grids);
        for (dimension, key) in [
            (ExitPolicyDimension::StopLoss, "stop_loss_percent"),
            (ExitPolicyDimension::TakeProfit, "take_profit_percent"),
            (ExitPolicyDimension::Activation, ACTIVATION_KEY),
            (ExitPolicyDimension::Giveback, GIVEBACK_KEY),
            (ExitPolicyDimension::MinimumLock, MINIMUM_LOCK_KEY),
            (
                ExitPolicyDimension::TrailingActivation,
                TRAILING_ACTIVATION_KEY,
            ),
            (ExitPolicyDimension::TrailingDistance, TRAILING_DISTANCE_KEY),
            (
                ExitPolicyDimension::BreakevenActivation,
                BREAKEVEN_ACTIVATION_KEY,
            ),
        ] {
            let grid = grids.get(key).copied().unwrap();
            let values = candidates.values(dimension);
            assert!(!values.is_empty(), "{key} should have candidate values");
            assert!(
                values.iter().all(|value| grid_contains(grid, *value)),
                "{key}"
            );
        }
        for key in [
            "stop_loss_percent",
            "take_profit_percent",
            ACTIVATION_KEY,
            GIVEBACK_KEY,
            MINIMUM_LOCK_KEY,
            TRAILING_ACTIVATION_KEY,
            TRAILING_DISTANCE_KEY,
            BREAKEVEN_ACTIVATION_KEY,
        ] {
            let grid = grids[key];
            let expected = grid.min + ((grid.max - grid.min) / grid.step).round() * grid.step;
            let clamped = snap_to_grid(grid, grid.max + 10.0 * grid.step).unwrap();
            assert!((clamped - expected).abs() <= 1e-9, "{key}");
        }

        assert!(!valid_policy_parameters_with_grids(
            ProfitProtectionParameters {
                stop_loss_percent: 1.55,
                ..sample.baseline
            },
            &grids
        ));
    }

    #[cfg(test)]
    #[test]
    fn scout_exit_axes_have_learning_grid_and_replay_support() {
        let strategy = strategy::Strategy::from_name("live-momentum").unwrap();
        let grids = policy_parameter_grids(strategy);
        let scout_axes = [
            "stop_loss_percent",
            "take_profit_percent",
            ACTIVATION_KEY,
            GIVEBACK_KEY,
            MINIMUM_LOCK_KEY,
            TRAILING_ACTIVATION_KEY,
            TRAILING_DISTANCE_KEY,
            BREAKEVEN_ACTIVATION_KEY,
        ];
        let learning_axes = ExitPolicyDimension::ALL
            .iter()
            .map(|dimension| dimension.parameter_key())
            .collect::<BTreeSet<_>>();
        assert_eq!(learning_axes, scout_axes.into_iter().collect());
        for key in scout_axes {
            assert!(
                grids.contains_key(key),
                "missing Learning grid for Scout axis {key}"
            );
        }
        assert!(
            !grids.contains_key("maximum_hold_days"),
            "maximum hold uses its dedicated duration candidate axis"
        );
        assert!(
            !grids.contains_key("minimum_hold_days"),
            "minimum hold remains outside the requested maximum-hold exit replay axis"
        );

        let mut sample = parsed_synthetic(PathCase::TrainingAndHoldoutImprove).remove(0);
        sample.direction = 1.0;
        sample.entry_price = 100.0;
        sample.entry_fees = 0.0;
        sample.stop_loss_percent = 0.5;
        sample.take_profit_percent = 0.8;
        sample.baseline = ProfitProtectionParameters {
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            activation_percent: 0.5,
            giveback_percent: 0.4,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: Some(0.5),
            trailing_distance_percent: Some(0.3),
            breakeven_activation_percent: Some(0.5),
        };
        sample.path = vec![
            Quote {
                timestamp_ms: 10,
                bid: 100.0,
                ask: 100.0,
            },
            Quote {
                timestamp_ms: 20,
                bid: 102.0,
                ask: 102.0,
            },
            Quote {
                timestamp_ms: 30,
                bid: 101.5,
                ask: 101.5,
            },
            Quote {
                timestamp_ms: 40,
                bid: 99.8,
                ask: 99.8,
            },
        ];
        sample.counterfactual_exit_fee_attribution =
            quote_currency_fee_attribution(0.0, &[10, 20, 30, 40]);
        let candidates = empirical_policy_candidates(std::slice::from_ref(&sample), &grids);
        for dimension in ExitPolicyDimension::ALL {
            assert!(
                !candidates.values(dimension).is_empty(),
                "Scout axis {} has no empirical Learning candidates",
                dimension.parameter_key()
            );
        }

        let replay_reason = |prices: &[f64], parameters: ProfitProtectionParameters| {
            let mut replay = sample.clone();
            replay.path = prices
                .iter()
                .enumerate()
                .map(|(index, price)| Quote {
                    timestamp_ms: 10 + index as u64 * 10,
                    bid: *price,
                    ask: *price,
                })
                .collect();
            replay.counterfactual_exit_fee_attribution = quote_currency_fee_attribution(
                0.0,
                &replay
                    .path
                    .iter()
                    .map(|quote| quote.timestamp_ms)
                    .collect::<Vec<_>>(),
            );
            replay_outcome(&replay, parameters).unwrap().exit_reason
        };
        let quiet = ProfitProtectionParameters {
            stop_loss_percent: 50.0,
            take_profit_percent: 50.0,
            activation_percent: 50.0,
            giveback_percent: 50.0,
            minimum_lock_percent: 0.0,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        assert_eq!(
            replay_reason(
                &[100.0, 99.0],
                ProfitProtectionParameters {
                    stop_loss_percent: 0.5,
                    ..quiet
                }
            ),
            ReplayExitReason::StopLoss
        );
        assert_eq!(
            replay_reason(
                &[100.0, 101.0],
                ProfitProtectionParameters {
                    take_profit_percent: 0.8,
                    ..quiet
                }
            ),
            ReplayExitReason::TakeProfit
        );
        assert_eq!(
            replay_reason(
                &[100.0, 101.0, 100.5],
                ProfitProtectionParameters {
                    activation_percent: 0.5,
                    giveback_percent: 0.4,
                    ..quiet
                }
            ),
            ReplayExitReason::ProfitProtection
        );
        assert_eq!(
            replay_reason(
                &[100.0, 102.0, 101.5],
                ProfitProtectionParameters {
                    trailing_activation_percent: Some(0.5),
                    trailing_distance_percent: Some(0.3),
                    ..quiet
                }
            ),
            ReplayExitReason::TrailingStop
        );
        assert_eq!(
            replay_reason(
                &[100.0, 102.0, 99.8],
                ProfitProtectionParameters {
                    breakeven_activation_percent: Some(0.5),
                    ..quiet
                }
            ),
            ReplayExitReason::BreakevenProtection
        );

        let hold_strategy = "rsi2-oversold-rebound";
        let (default_hold, min_hold, max_hold, _) = maximum_hold_days_spec(hold_strategy)
            .expect("Scout maximum-hold axis is in the strategy catalog");
        sample.entry_timestamp_ms = Some(10);
        sample.maximum_holding_duration_days = Some(default_hold);
        let hold_candidates =
            maximum_hold_duration_candidates(std::slice::from_ref(&sample), hold_strategy);
        assert!(!hold_candidates.is_empty());
        assert!(hold_candidates.iter().all(|days| {
            valid_maximum_hold_days(hold_strategy, *days) && *days >= min_hold && *days <= max_hold
        }));
        let hold_days = hold_candidates[0];
        let hold_ms = hold_duration_days_to_ms(hold_days).unwrap();
        let entry_timestamp = 10;
        sample.entry_timestamp_ms = Some(entry_timestamp);
        sample.path = vec![
            Quote {
                timestamp_ms: entry_timestamp,
                bid: 100.0,
                ask: 100.0,
            },
            Quote {
                timestamp_ms: entry_timestamp + hold_ms,
                bid: 100.1,
                ask: 100.1,
            },
        ];
        sample.counterfactual_exit_fee_attribution =
            quote_currency_fee_attribution(0.0, &[entry_timestamp, entry_timestamp + hold_ms]);
        assert_eq!(
            replay_outcome_with_hold_duration(&sample, quiet, Some(hold_days))
                .unwrap()
                .exit_reason,
            ReplayExitReason::MaximumHold
        );
    }

    #[cfg(test)]
    #[test]
    fn strategies_without_stop_or_target_specs_keep_baselines_but_do_not_search_them() {
        let strategy = strategy::Strategy::from_name("dated-futures-carry").unwrap();
        let grids = policy_parameter_grids(strategy);
        assert!(!grids.contains_key("stop_loss_percent"));
        assert!(!grids.contains_key("take_profit_percent"));

        let mut sample = parsed_synthetic(PathCase::TrainingAndHoldoutImprove).remove(0);
        let baseline = sample.baseline;
        let candidates = empirical_policy_candidates(std::slice::from_ref(&sample), &grids);
        assert!(candidates.values(ExitPolicyDimension::StopLoss).is_empty());
        assert!(
            candidates
                .values(ExitPolicyDimension::TakeProfit)
                .is_empty()
        );
        assert!(
            !candidates
                .values(ExitPolicyDimension::Activation)
                .is_empty()
        );
        assert!(valid_policy_parameters_with_grids(baseline, &grids));
        assert!(valid_candidate_policy_parameters(
            baseline, baseline, &grids
        ));

        sample.baseline.stop_loss_percent += 0.05;
        assert!(!valid_candidate_policy_parameters(
            sample.baseline,
            baseline,
            &grids
        ));
    }

    #[cfg(test)]
    #[test]
    fn zero_optional_exit_parameters_are_treated_as_disabled_in_captured_baselines() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        observation["strategy_decision"]["strategy_parameters"][TRAILING_ACTIVATION_KEY] =
            serde_json::json!(0.0);
        observation["strategy_decision"]["strategy_parameters"][TRAILING_DISTANCE_KEY] =
            serde_json::json!(0.0);
        observation["strategy_decision"]["strategy_parameters"][BREAKEVEN_ACTIVATION_KEY] =
            serde_json::json!(0.0);

        let sample = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("catalog zero values disable optional protection dimensions");
        assert_eq!(sample.baseline.trailing_activation_percent, None);
        assert_eq!(sample.baseline.trailing_distance_percent, None);
        assert_eq!(sample.baseline.breakeven_activation_percent, None);
    }

    #[cfg(test)]
    #[test]
    fn short_replay_exits_at_ask() {
        let sample = ReplayObservation {
            event_id: "short-1".into(),
            exit_timestamp_ms: 1,
            observed_at_ms: 3,
            direction: -1.0,
            entry_price: 100.0,
            quantity: 1.0,
            entry_fees: 0.1,
            initial_risk_quote: None,
            initial_risk_currency: None,
            quote_currency: None,
            fx_path: None,
            market_regime: None,
            entry_timestamp_ms: None,
            maximum_holding_duration_days: None,
            profile_id: None,
            profile_version: None,
            initial_entry_notional_quote: None,
            entry_fill_timing: None,
            execution_costs_complete: false,
            counterfactual_exit_fee_attribution: quote_currency_fee_attribution(0.001, &[2]),
            gross_executable_mfe_percent: 0.0,
            gross_executable_mae_percent: 0.0,
            net_executable_mfe_percent: 0.0,
            net_executable_mae_percent: 0.0,
            measured_slippage_quote: None,
            measured_slippage_currency: None,
            independent_reconciliation_complete: false,
            stop_loss_percent: 5.0,
            take_profit_percent: 5.0,
            baseline: ProfitProtectionParameters {
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                activation_percent: 0.15,
                giveback_percent: 0.1,
                minimum_lock_percent: 0.05,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
                breakeven_activation_percent: None,
            },
            actual_exit_net_return_percent: 0.05,
            exit_reason: "profit-protection".into(),
            path: vec![Quote {
                timestamp_ms: 2,
                bid: 98.8,
                ask: 99.0,
            }],
        };
        let result = replay_net_return(&sample, sample.baseline).unwrap();
        assert!((result - 0.801).abs() < 1e-9);
    }

    #[cfg(test)]
    #[test]
    fn stop_loss_threshold_includes_entry_and_exit_fees() {
        let sample = ReplayObservation {
            event_id: "fee-stop-loss".into(),
            exit_timestamp_ms: 1,
            observed_at_ms: 3,
            direction: 1.0,
            entry_price: 100.0,
            quantity: 1.0,
            entry_fees: 0.1,
            initial_risk_quote: None,
            initial_risk_currency: None,
            quote_currency: None,
            fx_path: None,
            market_regime: None,
            entry_timestamp_ms: None,
            maximum_holding_duration_days: None,
            profile_id: None,
            profile_version: None,
            initial_entry_notional_quote: None,
            entry_fill_timing: None,
            execution_costs_complete: false,
            counterfactual_exit_fee_attribution: quote_currency_fee_attribution(0.001, &[2, 3]),
            gross_executable_mfe_percent: 0.0,
            gross_executable_mae_percent: 0.0,
            net_executable_mfe_percent: 0.0,
            net_executable_mae_percent: 0.0,
            measured_slippage_quote: None,
            measured_slippage_currency: None,
            independent_reconciliation_complete: false,
            stop_loss_percent: 0.65,
            take_profit_percent: 5.0,
            baseline: ProfitProtectionParameters {
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                activation_percent: 0.15,
                giveback_percent: 0.1,
                minimum_lock_percent: 0.05,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
                breakeven_activation_percent: None,
            },
            actual_exit_net_return_percent: -0.65,
            exit_reason: "stop-loss".into(),
            path: vec![
                Quote {
                    timestamp_ms: 2,
                    bid: 99.4,
                    ask: 99.6,
                },
                Quote {
                    timestamp_ms: 3,
                    bid: 100.0,
                    ask: 100.2,
                },
            ],
        };
        // Gross loss is only 0.6%, but net loss is 0.7994% after both fees,
        // so the 0.65% net stop must trigger at this sampled executable bid.
        let result = replay_net_return(&sample, sample.baseline).unwrap();
        assert!((result + 0.7994).abs() < 1e-9);
    }

    #[cfg(test)]
    #[test]
    fn take_profit_threshold_includes_entry_and_exit_fees() {
        let sample = ReplayObservation {
            event_id: "fee-take-profit".into(),
            exit_timestamp_ms: 1,
            observed_at_ms: 3,
            direction: 1.0,
            entry_price: 100.0,
            quantity: 1.0,
            entry_fees: 0.1,
            initial_risk_quote: None,
            initial_risk_currency: None,
            quote_currency: None,
            fx_path: None,
            market_regime: None,
            entry_timestamp_ms: None,
            maximum_holding_duration_days: None,
            profile_id: None,
            profile_version: None,
            initial_entry_notional_quote: None,
            entry_fill_timing: None,
            execution_costs_complete: false,
            counterfactual_exit_fee_attribution: quote_currency_fee_attribution(0.001, &[2, 3]),
            gross_executable_mfe_percent: 0.0,
            gross_executable_mae_percent: 0.0,
            net_executable_mfe_percent: 0.0,
            net_executable_mae_percent: 0.0,
            measured_slippage_quote: None,
            measured_slippage_currency: None,
            independent_reconciliation_complete: false,
            stop_loss_percent: 5.0,
            take_profit_percent: 0.5,
            baseline: ProfitProtectionParameters {
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                activation_percent: 0.15,
                giveback_percent: 0.1,
                minimum_lock_percent: 0.05,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
                breakeven_activation_percent: None,
            },
            actual_exit_net_return_percent: 0.5,
            exit_reason: "take-profit".into(),
            path: vec![
                Quote {
                    timestamp_ms: 2,
                    bid: 100.6,
                    ask: 100.8,
                },
                Quote {
                    timestamp_ms: 3,
                    bid: 100.8,
                    ask: 101.0,
                },
            ],
        };
        // The first quote is +0.6% gross but only +0.3994% net, so a 0.5%
        // take-profit threshold must wait for the second executable quote.
        let result = replay_net_return(&sample, sample.baseline).unwrap();
        assert!((result - 0.5992).abs() < 1e-9);
    }

    #[cfg(test)]
    #[test]
    fn rejects_future_evidence_and_missing_baseline_parameters() {
        let value = serde_json::json!({"symbol":"BTC-USDT", "strategy":"live-momentum", "exit_timestamp_ms":10, "observed_at_ms":30});
        assert!(parse_observation(&value, "BTC-USDT", "live-momentum", 29).is_none());
        assert!(parse_observation(&value, "BTC-USDT", "live-momentum", 30).is_none());
    }

    #[cfg(test)]
    #[test]
    fn policy_controlled_close_reasons_enter_replay_and_operator_closes_stay_excluded() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        for (index, reason) in [
            (0, "trailing-stop"),
            (1, "breakeven-protection"),
            (2, "maximum-hold"),
        ] {
            observations[index]["reason"] = Value::String(reason.to_owned());
            let parsed =
                parse_observation(&observations[index], "BTC-USDT", "live-momentum", u64::MAX)
                    .unwrap_or_else(|| panic!("{reason} should be eligible for replay"));
            assert_eq!(parsed.exit_reason, reason);
        }

        let evidence =
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .expect("policy-controlled close reasons should remain in chronological replay");
        assert_eq!(evidence.sample_count, 40);
        assert_eq!(evidence.training_count, 30);
        assert_eq!(evidence.validation_count, 10);

        for reason in ["manual-close", "thesis-failure", "operator-liquidation"] {
            let mut unsupported = observations[3].clone();
            unsupported["reason"] = Value::String(reason.to_owned());
            assert!(
                parse_observation(&unsupported, "BTC-USDT", "live-momentum", u64::MAX).is_none(),
                "unsupported close reason {reason} must stay excluded"
            );
        }
    }

    #[cfg(test)]
    #[test]
    fn missing_quote_fee_identity_or_complete_path_is_not_imputed() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        observations[0]["entry_context"]["entry_fee_currencies"] =
            Value::Array(vec![Value::String("BNB".into())]);
        assert!(
            parse_observation(&observations[0], "BTC-USDT", "live-momentum", u64::MAX).is_none()
        );
        observations[0]["entry_context"]["entry_fee_currencies"] = serde_json::json!(["USDT"]);
        observations[0]["price_path_evidence"]["complete"] = Value::Bool(false);
        assert!(
            parse_observation(&observations[0], "BTC-USDT", "live-momentum", u64::MAX).is_none()
        );
    }

    #[cfg(test)]
    #[test]
    fn measured_slippage_requires_complete_timestamped_entry_and_exit_fill_lineage() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        observation["entry_context"]["entry_fill_links"][0]["side"] = Value::String("buy".into());
        observation["entry_context"]["entry_fill_links"][0]["decision_timestamp_ms"] = Value::from(
            observation["entry_context"]["timestamp_ms"]
                .as_u64()
                .unwrap()
                - 1,
        );
        observation["entry_context"]["entry_fill_links"][0]["decision_price"] = Value::from(100.0);
        observation["entry_context"]["entry_fill_links"][0]["slippage"] = Value::from(0.0);
        observation["entry_context"]["entry_fill_links"][0]["slippage_bps"] = Value::from(0.0);
        let exit_timestamp = observation["exit_timestamp_ms"].as_u64().unwrap();
        for fill in observation["exit_fill_evidence"]["fills"]
            .as_array_mut()
            .expect("synthetic fixture includes fee-lineaged exit fills")
        {
            fill["side"] = Value::String("sell".into());
            fill["quantity"] = Value::from(1.0);
            fill["execution_price"] = Value::from(100.0);
            fill["timestamp_ms"] = Value::from(exit_timestamp);
            fill["decision_timestamp_ms"] = Value::from(exit_timestamp - 1);
            fill["decision_price"] = Value::from(100.0);
            fill["slippage"] = Value::from(0.0);
            fill["slippage_bps"] = Value::from(0.0);
        }
        let parsed = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("complete timestamped source fill references remain replay eligible");
        assert_eq!(parsed.measured_slippage_quote, Some(0.0));
        assert_eq!(parsed.measured_slippage_currency.as_deref(), Some("USDT"));

        observation["exit_fill_evidence"]["fills"][0]["slippage"] = Value::Null;
        assert_eq!(
            measured_slippage_from_fill_lineage(&observation, "USDT"),
            None,
            "missing per-fill measured slippage must not be replaced with modeled costs"
        );
    }

    #[cfg(test)]
    #[test]
    fn timestamped_fx_path_enables_account_currency_counterfactual_metrics() {
        let mut observation = synthetic_observations(PathCase::TrainingAndHoldoutImprove).remove(0);
        let exit_timestamp_ms = observation["exit_timestamp_ms"].as_u64().unwrap();
        let entry_timestamp_ms = exit_timestamp_ms - 2;
        observation["entry_context"]["timestamp_ms"] = Value::from(entry_timestamp_ms);
        observation["entry_context"]["entry_fill_links"][0]["timestamp_ms"] =
            Value::from(entry_timestamp_ms);
        let mut path_quotes = observation["pre_exit_price_path"]
            .as_array()
            .unwrap()
            .iter()
            .chain(observation["price_path"].as_array().unwrap())
            .map(|quote| quote["timestamp"].as_u64().unwrap())
            .collect::<Vec<_>>();
        path_quotes.sort_unstable();
        path_quotes.dedup();
        let fx_quotes = path_quotes
            .iter()
            .enumerate()
            .map(|(index, timestamp)| {
                serde_json::json!({
                    "quote_timestamp_ms":timestamp,
                    "timestamp_ms":timestamp.saturating_sub(1),
                    "bid":0.999,"ask":1.001,"freshness_max_age_ms":5_000,
                    "source_system":"paper_exchange.market_data_cache",
                    "source_epoch":"fx-test-epoch","source_cursor":index+1,
                    "source_record_id":format!("fx-record-{index}")
                })
            })
            .collect::<Vec<_>>();
        observation["fx_path"] = serde_json::json!({
            "schema_version":1,"status":"complete","currency":"USDT","symbol":"USDT-USD",
            "source_system":"paper_exchange.market_data_cache","quotes":fx_quotes,
            "coverage":{"quote_count":path_quotes.len(),"missing_count":0}
        });

        let sample = parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX)
            .expect("fee-complete exit evidence remains replay eligible with FX lineage");
        let outcome = replay_outcome(&sample, sample.baseline).unwrap();
        let account_return = replay_account_currency_return(&sample, outcome)
            .expect("timestamp-aligned FX converts the executable counterfactual return");
        assert!(account_return.is_finite());
        let paired = [(&sample, 0.0, outcome.net_return_percent, outcome)];
        let metrics = exit_policy_metrics(&paired, "live-momentum", None);
        assert_eq!(
            metrics.coverage["account_currency_expectancy_percent"].status,
            strategy::ExitPolicyMetricCoverageStatus::Complete
        );
        assert!(metrics.values["account_currency_expectancy_percent"].is_finite());

        observation["fx_path"]["status"] = Value::String("unavailable".into());
        let without_fx =
            parse_observation(&observation, "BTC-USDT", "live-momentum", u64::MAX).unwrap();
        assert!(
            replay_account_currency_return(
                &without_fx,
                replay_outcome(&without_fx, without_fx.baseline).unwrap()
            )
            .is_none()
        );
    }

    #[cfg(test)]
    #[test]
    fn uses_bounded_candidate_grid() {
        assert_eq!(
            candidate_values(0.0, 10.0, 0.01).len(),
            MAX_CANDIDATES_PER_PARAMETER
        );
        assert_eq!(candidate_values(f64::NAN, 1.0, 0.1).len(), 0);
    }

    #[cfg(test)]
    #[test]
    fn rejects_invalid_fees_exit_thresholds_and_protection_baselines() {
        let baseline = ProfitProtectionParameters {
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            activation_percent: 0.15,
            giveback_percent: 0.1,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        assert!(valid_exit_policy_inputs(
            "live-momentum",
            0.5,
            0.8,
            baseline
        ));
        assert!(valid_counterfactual_exit_fee_rate(0.001));
        assert!(!valid_counterfactual_exit_fee_rate(-0.001));
        assert!(!valid_counterfactual_exit_fee_rate(0.1001));
        assert!(!valid_exit_policy_inputs(
            "live-momentum",
            0.0,
            0.8,
            baseline
        ));
        assert!(!valid_exit_policy_inputs(
            "live-momentum",
            0.5,
            -0.1,
            baseline
        ));
        assert!(!valid_exit_policy_inputs(
            "live-momentum",
            0.5,
            0.8,
            ProfitProtectionParameters {
                minimum_lock_percent: 0.2,
                ..baseline
            }
        ));
    }

    #[cfg(test)]
    #[test]
    fn paired_downside_gate_rejects_mean_winners_with_damaging_tail_losses() {
        assert!(passes_downside_gate(0.4, -0.1, -0.2));
        assert!(!passes_downside_gate(0.7, -0.1, -0.2));
        assert!(!passes_downside_gate(0.4, -0.3, -0.3));
        assert!(!passes_downside_gate(0.4, -0.1, -0.6));

        let mut differences = vec![-0.31, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.9];
        differences.sort_by(f64::total_cmp);
        assert_eq!(nearest_rank_percentile(&differences, 0.10), Some(-0.31));
        assert_eq!(nearest_rank_percentile(&differences, 0.50), Some(0.2));
    }

    #[cfg(test)]
    #[test]
    fn chronological_replay_assesses_bounded_policy_when_later_net_holdout_improves() {
        let observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        let evidence =
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .expect("complete improving chronological holdout should be assessed");
        assert_eq!(evidence.sample_count, 40);
        assert_eq!(evidence.training_count, 30);
        assert_eq!(evidence.validation_count, 10);
        assert!(evidence.validation_gain_percent >= MIN_VALIDATION_GAIN_PERCENT);
        assert_eq!(
            evidence.as_of_ms,
            10_000_000 + 39 * 10_000_000 + 30 * 60_000
        );
        assert!(!evidence.metrics.promotion_eligible);
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"measured_execution_cost_coverage_incomplete".to_owned())
        );
        assert!(
            evidence
                .metrics
                .values
                .contains_key("capital_efficiency_quote_pnl_per_quote_capital_day")
        );
        assert_eq!(
            evidence.metrics.coverage["capital_efficiency_quote_pnl_per_quote_capital_day"].status,
            strategy::ExitPolicyMetricCoverageStatus::Partial
        );
        assert!(
            !evidence
                .metrics
                .promotion_blockers
                .contains(&"capital_efficiency_fill_timing_coverage_incomplete".to_owned())
        );
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"sourced_timestamped_fx_unavailable".to_owned())
        );
        for metric in [
            "net_expectancy_percent",
            "expectancy_r",
            "profit_factor",
            "payoff_ratio",
            "average_winner_percent",
            "average_loser_percent",
            "winner_preservation_rate",
            "loser_recovery_rate",
            "max_trade_sequence_drawdown_percent_points",
            "mean_to_sample_standard_deviation",
            "mean_position_duration_ms",
            "capital_efficiency_quote_pnl_per_quote_capital_day",
            "modeled_fee_burden_percent",
            "worst_market_regime_improvement_percent",
            "worst_direction_improvement_percent",
            "independently_reconciled_sample_coverage_percent",
        ] {
            assert!(evidence.metrics.values.contains_key(metric), "{metric}");
            assert!(evidence.metrics.coverage.contains_key(metric), "{metric}");
        }
        assert_eq!(
            evidence.metrics.coverage["expectancy_r"].source_fields[0],
            "entry_context.initial_risk_reference.schema_version"
        );
        assert_eq!(
            evidence.metrics.values["independently_reconciled_sample_coverage_percent"],
            100.0
        );
        assert!(
            !evidence
                .metrics
                .values
                .contains_key("measured_slippage_percent_of_notional")
        );
        assert_eq!(
            evidence.metrics.coverage["measured_slippage_percent_of_notional"].status,
            strategy::ExitPolicyMetricCoverageStatus::Unavailable
        );
        assert_eq!(
            evidence.metrics.coverage["capital_efficiency_quote_pnl_per_quote_capital_day"].status,
            strategy::ExitPolicyMetricCoverageStatus::Partial
        );
        assert_eq!(
            evidence.metrics.coverage["account_currency_expectancy_percent"].status,
            strategy::ExitPolicyMetricCoverageStatus::Unavailable
        );

        let specs = strategy::Strategy::from_name("live-momentum")
            .unwrap()
            .parameter_specs();
        for (key, value) in [
            (ACTIVATION_KEY, evidence.parameters.activation_percent),
            (GIVEBACK_KEY, evidence.parameters.giveback_percent),
            (MINIMUM_LOCK_KEY, evidence.parameters.minimum_lock_percent),
        ] {
            let spec = specs.iter().find(|spec| spec.key.as_str() == key).unwrap();
            assert!(
                (spec.min..=spec.max).contains(&value),
                "{key} escaped catalog bounds"
            );
        }

        let samples = parsed_synthetic(PathCase::TrainingAndHoldoutImprove);
        let report = report_replay(
            &samples[30..],
            evidence.parameters,
            evidence
                .maximum_holding_duration_ms
                .map(|duration_ms| duration_ms as f64 / 86_400_000.0),
        );
        assert!(report.selected_mean_net_percent > report.baseline_mean_net_percent);
        assert_eq!(report.actual_exit_reason_counts, [8, 0, 2]);
        assert!(report.hold_improvement_mean_percent > 0.0);
        assert!(report.hold_improvement_median_percent > 0.0);
        assert_eq!(report.hold_improvement_positive_rate, 0.6);
        assert_eq!(report.baseline_replay_exit_reason_counts[3..5], [8, 0]);
        assert_eq!(
            report.selected_replay_exit_reason_counts,
            [2, 0, 0, 2, 0, 6, 0]
        );
        assert!(report.selected_max_drawdown_percent <= report.baseline_max_drawdown_percent);
        for direction in [&report.long_holdout, &report.short_holdout] {
            assert_eq!(direction.sample_count, 5);
            assert!(direction.selected_mean_net_percent > direction.baseline_mean_net_percent);
            assert!(direction.hold_improvement_mean_percent > 0.0);
            assert!(direction.hold_improvement_median_percent >= 0.0);
            assert_eq!(direction.hold_improvement_positive_rate, 0.6);
            assert_eq!(direction.actual_exit_reason_counts, [4, 0, 1]);
        }
    }

    #[cfg(test)]
    #[test]
    fn candidate_training_score_uses_net_quote_path_risk_adjustment() {
        let samples = parsed_synthetic(PathCase::TrainingAndHoldoutImprove);
        let training = &samples[..30];
        let parameters = training[0].baseline;
        let hold_duration = baseline_maximum_hold_duration(training);
        let score = score_with_hold_duration(training, parameters, hold_duration)
            .expect("complete training paths produce a mean score");
        let returns = training
            .iter()
            .map(|sample| {
                replay_net_return_with_hold_duration(sample, parameters, hold_duration).unwrap()
            })
            .collect::<Vec<_>>();
        let mean = returns.iter().sum::<f64>() / returns.len() as f64;
        let variance = returns
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (returns.len() - 1) as f64;
        let expected = mean / variance.sqrt();
        assert!((score.mean - mean).abs() < 1e-12);
        assert!((score.risk_adjusted.unwrap() - expected).abs() < 1e-12);
        let constant_training = [training[0].clone(), training[0].clone()];
        let unavailable = score_with_hold_duration(&constant_training, parameters, hold_duration)
            .expect("constant executable paths still have a mean return");
        assert!(unavailable.risk_adjusted.is_none());

        let current = CandidateScore {
            parameters,
            maximum_holding_duration_days: hold_duration,
            training_mean: 0.20,
            training_risk_adjusted: Some(0.8),
        };
        assert!(
            candidate_training_score_improves(
                CandidateTrainingScore {
                    mean: 0.10,
                    risk_adjusted: Some(0.9),
                },
                &current,
            ),
            "candidate ranking uses path-derived risk adjustment before mean-return tie-break"
        );
        assert!(
            !candidate_training_score_improves(
                CandidateTrainingScore {
                    mean: 0.30,
                    risk_adjusted: None,
                },
                &current,
            ),
            "unavailable risk adjustment is not imputed as zero or accepted as an improvement"
        );
    }

    #[cfg(test)]
    #[test]
    fn incomplete_risk_cost_or_regime_evidence_reports_blockers_without_promotion() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        for value in &mut observations {
            value["entry_context"]
                .as_object_mut()
                .unwrap()
                .remove("initial_risk_reference");
            value.as_object_mut().unwrap().remove("market_regime");
            value
                .as_object_mut()
                .unwrap()
                .remove("independent_reconciliation");
        }
        let evidence =
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .expect("net replay remains assessable even though evidence blocks promotion");
        assert!(!evidence.metrics.promotion_eligible);
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"authoritative_initial_risk_unavailable".to_owned())
        );
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"measured_execution_cost_coverage_incomplete".to_owned())
        );
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"market_regime_robustness_unavailable".to_owned())
        );
        assert!(
            evidence
                .metrics
                .promotion_blockers
                .contains(&"independent_settlement_reconciliation_unavailable".to_owned())
        );
        assert!(!evidence.metrics.values.contains_key("expectancy_r"));
        assert_eq!(
            evidence.metrics.coverage["expectancy_r"].status,
            strategy::ExitPolicyMetricCoverageStatus::Unavailable
        );
        assert!(
            !evidence
                .metrics
                .values
                .contains_key("account_currency_expectancy_percent")
        );
        assert!(
            !evidence
                .metrics
                .values
                .contains_key("measured_slippage_percent_of_notional")
        );
    }

    #[cfg(test)]
    #[test]
    fn chronological_replay_reports_candidates_rejected_by_holdout_gates() {
        for case in [PathCase::HoldoutReverses, PathCase::HoldoutFlat] {
            let observations = synthetic_observations(case);
            let assessment =
                select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                    .expect("adequate evidence should preserve rejected candidate assessment");
            assert!(!assessment.metrics.promotion_eligible);
            assert!(
                assessment
                    .metrics
                    .promotion_blockers
                    .iter()
                    .any(|blocker| blocker.starts_with("validation_"))
            );
        }
    }

    #[cfg(test)]
    #[test]
    fn source_complete_fee_slippage_and_fx_evidence_can_validate_policy_promotion() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        for observation in &mut observations {
            add_synthetic_slippage_and_fx_evidence(observation);
        }
        let evidence =
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .expect("40 chronological source-complete observations are assessed");
        assert_eq!(evidence.sample_count, 40);
        assert_eq!(
            evidence.metrics.coverage["account_currency_expectancy_percent"].status,
            strategy::ExitPolicyMetricCoverageStatus::Complete
        );
        assert_eq!(
            evidence.metrics.coverage["measured_slippage_percent_of_notional"].status,
            strategy::ExitPolicyMetricCoverageStatus::Complete
        );
        assert!(
            evidence.metrics.promotion_eligible,
            "all source/cost/FX and chronological holdout gates pass: {:?}",
            evidence.metrics.promotion_blockers
        );
    }

    #[cfg(test)]
    #[test]
    fn overlapping_horizon_revisions_do_not_inflate_effective_sample_count() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        let mut longer_revision = observations[0].clone();
        longer_revision["observed_at_ms"] =
            Value::from(observations[0]["observed_at_ms"].as_u64().unwrap() + 24 * 60 * 60_000);
        longer_revision["horizon_ms"] = Value::from(24 * 60 * 60_000);
        observations.push(longer_revision);

        let evidence =
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .expect("duplicate horizon revision does not invalidate the remaining cohort");
        assert_eq!(evidence.sample_count, 40);
        assert_eq!(evidence.training_count + evidence.validation_count, 40);
    }

    #[cfg(test)]
    #[test]
    fn chronological_replay_requires_adequate_post_exit_path_coverage() {
        let mut observations = synthetic_observations(PathCase::TrainingAndHoldoutImprove);
        for value in &mut observations {
            value["price_path"] =
                serde_json::Value::Array(value["price_path"].as_array().unwrap()[..8].to_vec());
            value["price_path_evidence"]["complete"] = Value::Bool(false);
        }
        assert!(
            select_exit_policy(observations.iter(), "BTC-USDT", "live-momentum", u64::MAX)
                .is_none()
        );
        let assessment = unavailable_exit_policy_assessment(
            observations.iter(),
            "BTC-USDT",
            "live-momentum",
            u64::MAX,
        );
        assert_eq!(assessment.status, "insufficient_evidence");
        assert_eq!(assessment.stop_loss_percent, None);
        assert_eq!(
            assessment.metrics.values["executable_path_source_coverage_percent"],
            0.0
        );
        assert!(
            !assessment
                .metrics
                .values
                .contains_key("net_expectancy_percent")
        );
        assert_eq!(
            assessment.metrics.coverage["net_expectancy_percent"].status,
            strategy::ExitPolicyMetricCoverageStatus::Unavailable
        );
        assert!(
            assessment
                .metrics
                .promotion_blockers
                .contains(&"insufficient_complete_executable_path_observations".to_owned())
        );
    }

    #[cfg(test)]
    #[test]
    fn horizon_coverage_rejects_sparse_or_truncated_paths() {
        let complete = (0..=30)
            .map(|minute| Quote {
                timestamp_ms: minute * 60_000,
                bid: 100.0,
                ask: 100.1,
            })
            .collect::<Vec<_>>();
        assert!(has_horizon_coverage(&complete, 0, 30 * 60_000));
        assert!(!has_horizon_coverage(&complete[..2], 0, 30 * 60_000));
        let truncated = complete[..20].to_vec();
        assert!(!has_horizon_coverage(&truncated, 0, 30 * 60_000));
        let large_gap = complete
            .iter()
            .filter(|quote| !(10 * 60_000..=20 * 60_000).contains(&quote.timestamp_ms))
            .copied()
            .collect::<Vec<_>>();
        assert!(!has_horizon_coverage(&large_gap, 0, 30 * 60_000));
    }

    #[cfg(test)]
    #[test]
    fn maximum_hold_candidates_require_captured_duration_and_stay_inside_profile_bounds() {
        let mut samples = parsed_synthetic(PathCase::TrainingAndHoldoutImprove);
        for sample in &mut samples {
            sample.maximum_holding_duration_days = Some(5.0);
        }
        let candidates = maximum_hold_duration_candidates(
            &samples[..MIN_TRAIN_OBSERVATIONS],
            "rsi2-oversold-rebound",
        );
        assert_eq!(candidates.len(), 15);
        assert_eq!(candidates.first(), Some(&1.0));
        assert_eq!(candidates.last(), Some(&15.0));

        samples[0].maximum_holding_duration_days = None;
        assert!(
            maximum_hold_duration_candidates(
                &samples[..MIN_TRAIN_OBSERVATIONS],
                "rsi2-oversold-rebound"
            )
            .is_empty()
        );
    }

    #[cfg(test)]
    #[test]
    fn profile_replay_requires_exact_consistent_identity_and_version() {
        let mut observation = serde_json::json!({
            "exit_parameter_provenance": {"profile_id":"profile-v1", "profile_version":7},
            "entry_context": {"strategy_decision":{"learning_profile_id":"profile-v1", "learning_profile_version":7}}
        });
        assert!(observation_matches_profile_version(
            &observation,
            "profile-v1",
            7
        ));
        assert!(!observation_matches_profile_version(
            &observation,
            "profile-v2",
            7
        ));
        observation["exit_parameter_provenance"]["profile_version"] = serde_json::json!(8);
        assert!(!observation_matches_profile_version(
            &observation,
            "profile-v1",
            7
        ));
    }
}
