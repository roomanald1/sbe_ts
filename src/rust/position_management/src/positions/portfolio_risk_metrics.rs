const RISK_METRIC_SECONDS_PER_YEAR: f64 = 365.2425 * 24.0 * 60.0 * 60.0;
const MILLIS_PER_DAY: u64 = 86_400_000;

/// The risk endpoint needs only the scalar series contract. In particular,
/// do not materialize the much larger position/provenance/evidence payloads
/// persisted alongside every interval when calculating the same metrics.
#[derive(Clone, Debug, Deserialize)]
pub struct PortfolioRiskIntervalV1 {
    schema_version: u32,
    evidence_id: String,
    portfolio_id: String,
    execution_mode: String,
    interval_start_utc_ms: Option<u64>,
    interval_end_utc_ms: u64,
    baseline_source: Option<String>,
    baseline_evidence_id: Option<String>,
    #[serde(default)]
    is_baseline: bool,
    #[serde(default)]
    opening_cash_total_usd: Option<f64>,
    #[serde(default)]
    complete: bool,
    #[serde(default)]
    portfolio_return_complete: bool,
    #[serde(default)]
    flat_cash_period_return_pct: Option<f64>,
    portfolio_return_scope: String,
}

/// Descriptive statistics over one complete, fixed-cadence PM flat-cash series.
/// This intentionally carries no strategy, exchange, Scout, or independent
/// execution-reconciliation attribution: the PM interval contract has none.
#[derive(Clone, Debug, Serialize)]
pub struct PortfolioRiskMetricResult {
    status: &'static str,
    reason: Option<String>,
    sample_count: usize,
    observation_duration_days: f64,
    population: &'static str,
    portfolio_id: Option<String>,
    source_scope: &'static str,
    return_basis: &'static str,
    capital_basis: &'static str,
    annual_risk_free_rate: f64,
    annualisation: Option<PortfolioRiskAnnualisation>,
    annualised_sharpe: Option<f64>,
    sortino: Option<f64>,
    calmar: Option<f64>,
    maximum_drawdown: Option<f64>,
    annualised_volatility: Option<f64>,
    annualised_downside_deviation: Option<f64>,
    confidence: Option<PortfolioRiskConfidence>,
    confidence_unavailable_reason: Option<&'static str>,
    rolling: BTreeMap<u32, PortfolioRollingRiskMetricResult>,
}

#[derive(Clone, Debug, Serialize)]
struct PortfolioRiskAnnualisation {
    calendar_days_per_year: f64,
    interval_milliseconds: u64,
    periods_per_year: f64,
    serial_correlation: &'static str,
}

#[derive(Clone, Debug, Serialize)]
struct PortfolioRiskConfidence {
    level: f64,
    method: &'static str,
    annualised_excess_return_low: f64,
    annualised_excess_return_high: f64,
}

#[derive(Clone, Debug, Serialize)]
struct PortfolioRollingRiskMetricResult {
    status: &'static str,
    reason: Option<String>,
    sample_count: usize,
    observation_duration_days: f64,
    annualised_sharpe: Option<f64>,
    sortino: Option<f64>,
    calmar: Option<f64>,
    maximum_drawdown: Option<f64>,
    annualised_volatility: Option<f64>,
    annualised_downside_deviation: Option<f64>,
}

#[derive(Clone, Copy)]
struct PortfolioRiskObservation {
    start_ms: u64,
    end_ms: u64,
    net_return: f64,
    attributed_capital_usd: f64,
}

#[derive(Clone, Debug)]
struct PortfolioRiskCore {
    sample_count: usize,
    observation_duration_days: f64,
    interval_ms: u64,
    annualised_sharpe: Option<f64>,
    sortino: Option<f64>,
    calmar: Option<f64>,
    maximum_drawdown: f64,
    annualised_volatility: Option<f64>,
    annualised_downside_deviation: f64,
    confidence: Option<PortfolioRiskConfidence>,
}

fn portfolio_risk_withheld(
    reason: impl Into<String>,
    sample_count: usize,
    duration_days: f64,
    portfolio_id: Option<String>,
    risk_free_rate: f64,
) -> PortfolioRiskMetricResult {
    PortfolioRiskMetricResult {
        status: "withheld",
        reason: Some(reason.into()),
        sample_count,
        observation_duration_days: duration_days,
        population: "pm_portfolio",
        portfolio_id,
        source_scope: "pm_internal_flat_cash_only",
        return_basis: "net_of_costs",
        capital_basis: "opening_cash_total_usd",
        annual_risk_free_rate: risk_free_rate,
        annualisation: None,
        annualised_sharpe: None,
        sortino: None,
        calmar: None,
        maximum_drawdown: None,
        annualised_volatility: None,
        annualised_downside_deviation: None,
        confidence: None,
        confidence_unavailable_reason: None,
        rolling: BTreeMap::new(),
    }
}

fn portfolio_rolling_withheld(
    reason: impl Into<String>,
    sample_count: usize,
    duration_days: f64,
) -> PortfolioRollingRiskMetricResult {
    PortfolioRollingRiskMetricResult {
        status: "withheld",
        reason: Some(reason.into()),
        sample_count,
        observation_duration_days: duration_days,
        annualised_sharpe: None,
        sortino: None,
        calmar: None,
        maximum_drawdown: None,
        annualised_volatility: None,
        annualised_downside_deviation: None,
    }
}

/// Calculate descriptive risk metrics from the exact PM interval DTOs.
///
/// Select the suffix after the latest persisted PM baseline and calculate
/// metrics only if every return interval in that suffix is valid and complete.
/// The values are PM portfolio-only returns, not AutoTrader or Scout metrics.
pub fn calculate_pm_portfolio_risk_metrics(
    intervals: &[PortfolioRiskIntervalV1],
    annual_risk_free_rate: f64,
    confidence_level: f64,
    rolling_days: &[u32],
) -> PortfolioRiskMetricResult {
    let source_count = intervals.len();
    if intervals.is_empty() {
        return portfolio_risk_withheld(
            "no valuation intervals",
            0,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }
    if !annual_risk_free_rate.is_finite() || annual_risk_free_rate <= -1.0 {
        return portfolio_risk_withheld(
            "invalid annual risk-free rate",
            0,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }
    let confidence_quantile = 0.5 + confidence_level / 2.0;
    if !confidence_level.is_finite()
        || confidence_level <= 0.0
        || confidence_level >= 1.0
        || confidence_quantile <= 0.5
        || confidence_quantile >= 1.0
    {
        return portfolio_risk_withheld(
            "invalid confidence level",
            source_count,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }
    if rolling_days.iter().any(|days| *days == 0)
        || rolling_days
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != rolling_days.len()
    {
        return portfolio_risk_withheld(
            "invalid rolling window set",
            source_count,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }

    // Baselines are source-authored capital boundaries, not return samples.
    // Historical rows before the latest baseline belong to an earlier
    // accounting segment. Keep the entire suffix after the selected anchor;
    // later invalid rows must still withhold rather than being skipped.
    let Some(anchor_index) = intervals.iter().rposition(|row| row.is_baseline) else {
        return portfolio_risk_withheld(
            "PM interval history has no source-authored baseline",
            0,
            0.0,
            None,
            annual_risk_free_rate,
        );
    };
    let anchor = &intervals[anchor_index];
    let Some(anchor_start_ms) = anchor.interval_start_utc_ms else {
        return portfolio_risk_withheld(
            "latest PM baseline is missing its timestamp",
            0,
            0.0,
            None,
            annual_risk_free_rate,
        );
    };
    if anchor.schema_version != 1
        || anchor.execution_mode != "paper"
        || anchor.portfolio_return_scope != "pm_internal_flat_cash_only"
        || anchor.portfolio_id.trim().is_empty()
        || anchor.evidence_id.trim().is_empty()
        || !anchor.complete
        || anchor.portfolio_return_complete
        || anchor.interval_end_utc_ms != anchor_start_ms
        || anchor.baseline_source.as_deref().is_none_or(str::is_empty)
        || anchor.baseline_evidence_id.as_deref() != Some(anchor.evidence_id.as_str())
    {
        return portfolio_risk_withheld(
            "latest PM baseline is not a valid non-return anchor",
            0,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }
    let suffix = &intervals[anchor_index + 1..];
    let count = suffix.len();
    if suffix.is_empty() {
        return portfolio_risk_withheld(
            "no return intervals follow the latest PM baseline",
            0,
            0.0,
            Some(anchor.portfolio_id.clone()),
            annual_risk_free_rate,
        );
    }

    let first_portfolio = anchor.portfolio_id.trim();
    if first_portfolio.is_empty() {
        return portfolio_risk_withheld(
            "missing portfolio identity",
            count,
            0.0,
            None,
            annual_risk_free_rate,
        );
    }
    let portfolio_id = Some(first_portfolio.to_owned());
    let mut observations = Vec::with_capacity(count);
    for (index, row) in suffix.iter().enumerate() {
        if row.schema_version != 1
            || row.execution_mode != "paper"
            || row.portfolio_return_scope != "pm_internal_flat_cash_only"
        {
            return portfolio_risk_withheld(
                format!("interval {index} has unsupported PM series identity"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        if row.portfolio_id.trim().is_empty() || row.portfolio_id.trim() != first_portfolio {
            return portfolio_risk_withheld(
                format!("interval {index} has missing or mixed portfolio identity"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        if row.is_baseline {
            return portfolio_risk_withheld(
                format!("interval {index} is an unexpected baseline in the selected suffix"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        if row.baseline_evidence_id.as_deref() != Some(anchor.evidence_id.as_str()) {
            return portfolio_risk_withheld(
                format!("interval {index} does not reference the selected baseline"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        if !row.complete || !row.portfolio_return_complete {
            return portfolio_risk_withheld(
                format!("interval {index} is incomplete"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        let Some(start_ms) = row.interval_start_utc_ms else {
            return portfolio_risk_withheld(
                format!("interval {index} is missing its start timestamp"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        };
        if index == 0 && start_ms != anchor.interval_end_utc_ms {
            return portfolio_risk_withheld(
                format!("interval {index} is missing or discontinuous after the baseline"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        let end_ms = row.interval_end_utc_ms;
        if end_ms <= start_ms {
            return portfolio_risk_withheld(
                format!("interval {index} has invalid bounds"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        let Some(return_pct) = row
            .flat_cash_period_return_pct
            .filter(|value| value.is_finite())
        else {
            return portfolio_risk_withheld(
                format!("interval {index} is missing a finite net return"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        };
        let Some(capital) = row
            .opening_cash_total_usd
            .filter(|value| value.is_finite() && *value > 0.0)
        else {
            return portfolio_risk_withheld(
                format!("interval {index} is missing positive USD opening cash capital"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        };
        let net_return = return_pct / 100.0;
        if !net_return.is_finite() || net_return <= -1.0 {
            return portfolio_risk_withheld(
                format!("interval {index} has invalid net return"),
                count,
                0.0,
                portfolio_id,
                annual_risk_free_rate,
            );
        }
        observations.push(PortfolioRiskObservation {
            start_ms,
            end_ms,
            net_return,
            attributed_capital_usd: capital,
        });
    }

    observations.sort_by_key(|row| row.start_ms);
    let cadence = observations[0].end_ms - observations[0].start_ms;
    if observations
        .iter()
        .any(|row| row.end_ms - row.start_ms != cadence)
    {
        return portfolio_risk_withheld(
            "irregular valuation interval duration",
            count,
            0.0,
            portfolio_id,
            annual_risk_free_rate,
        );
    }
    if observations
        .windows(2)
        .any(|pair| pair[0].end_ms != pair[1].start_ms)
    {
        return portfolio_risk_withheld(
            "missing, overlapping, or discontinuous valuation intervals",
            count,
            0.0,
            portfolio_id,
            annual_risk_free_rate,
        );
    }

    let Some(core) =
        calculate_portfolio_risk_core(&observations, annual_risk_free_rate, confidence_level)
    else {
        return portfolio_risk_withheld(
            "non-finite calculated risk metric",
            count,
            observation_days(&observations),
            portfolio_id,
            annual_risk_free_rate,
        );
    };
    if core.sample_count < 2 {
        return portfolio_risk_withheld(
            "at least two complete intervals are required",
            core.sample_count,
            core.observation_duration_days,
            portfolio_id,
            annual_risk_free_rate,
        );
    }

    let mut rolling = BTreeMap::new();
    let last_end = observations.last().expect("non-empty series").end_ms;
    for days in rolling_days {
        let window_ms = u64::from(*days).checked_mul(MILLIS_PER_DAY);
        let Some(window_start) = window_ms.and_then(|window| last_end.checked_sub(window)) else {
            rolling.insert(
                *days,
                portfolio_rolling_withheld(
                    "window lacks complete boundary-aligned valuation coverage",
                    0,
                    0.0,
                ),
            );
            continue;
        };
        let selected = observations
            .iter()
            .copied()
            .filter(|row| row.start_ms >= window_start)
            .collect::<Vec<_>>();
        if selected
            .first()
            .is_none_or(|row| row.start_ms != window_start)
            || selected.last().is_none_or(|row| row.end_ms != last_end)
        {
            rolling.insert(
                *days,
                portfolio_rolling_withheld(
                    "window lacks complete boundary-aligned valuation coverage",
                    selected.len(),
                    observation_days(&selected),
                ),
            );
            continue;
        }
        let Some(window_core) =
            calculate_portfolio_risk_core(&selected, annual_risk_free_rate, confidence_level)
        else {
            rolling.insert(
                *days,
                portfolio_rolling_withheld(
                    "non-finite calculated risk metric",
                    selected.len(),
                    observation_days(&selected),
                ),
            );
            continue;
        };
        if window_core.sample_count < 2 {
            rolling.insert(
                *days,
                portfolio_rolling_withheld(
                    "at least two complete intervals are required",
                    window_core.sample_count,
                    window_core.observation_duration_days,
                ),
            );
            continue;
        }
        rolling.insert(
            *days,
            PortfolioRollingRiskMetricResult {
                status: "available",
                reason: None,
                sample_count: window_core.sample_count,
                observation_duration_days: window_core.observation_duration_days,
                annualised_sharpe: window_core.annualised_sharpe,
                sortino: window_core.sortino,
                calmar: window_core.calmar,
                maximum_drawdown: Some(window_core.maximum_drawdown),
                annualised_volatility: window_core.annualised_volatility,
                annualised_downside_deviation: Some(window_core.annualised_downside_deviation),
            },
        );
    }

    PortfolioRiskMetricResult {
        status: "available",
        reason: None,
        sample_count: core.sample_count,
        observation_duration_days: core.observation_duration_days,
        population: "pm_portfolio",
        portfolio_id,
        source_scope: "pm_internal_flat_cash_only",
        return_basis: "net_of_costs",
        capital_basis: "opening_cash_total_usd",
        annual_risk_free_rate,
        annualisation: Some(PortfolioRiskAnnualisation {
            calendar_days_per_year: 365.2425,
            interval_milliseconds: core.interval_ms,
            periods_per_year: RISK_METRIC_SECONDS_PER_YEAR * 1000.0 / core.interval_ms as f64,
            serial_correlation: "Newey-West HAC, Bartlett weights, min(30, floor(sqrt(n))) lags",
        }),
        annualised_sharpe: core.annualised_sharpe,
        sortino: core.sortino,
        calmar: core.calmar,
        maximum_drawdown: Some(core.maximum_drawdown),
        annualised_volatility: core.annualised_volatility,
        annualised_downside_deviation: Some(core.annualised_downside_deviation),
        confidence: core.confidence,
        confidence_unavailable_reason: (core.sample_count < 30)
            .then_some("fewer than 30 complete observations"),
        rolling,
    }
}

fn observation_days(rows: &[PortfolioRiskObservation]) -> f64 {
    match (rows.first(), rows.last()) {
        (Some(first), Some(last)) if last.end_ms > first.start_ms => {
            (last.end_ms - first.start_ms) as f64 / MILLIS_PER_DAY as f64
        }
        _ => 0.0,
    }
}

fn calculate_portfolio_risk_core(
    rows: &[PortfolioRiskObservation],
    annual_risk_free_rate: f64,
    confidence_level: f64,
) -> Option<PortfolioRiskCore> {
    let first = rows.first()?;
    let last = rows.last()?;
    if rows.iter().any(|row| {
        !row.net_return.is_finite()
            || row.net_return <= -1.0
            || !row.attributed_capital_usd.is_finite()
            || row.attributed_capital_usd <= 0.0
    }) {
        return None;
    }
    let interval_ms = first.end_ms.checked_sub(first.start_ms)?;
    if interval_ms == 0 {
        return None;
    }
    let periods_per_year = RISK_METRIC_SECONDS_PER_YEAR * 1000.0 / interval_ms as f64;
    let rf_period = (1.0 + annual_risk_free_rate).powf(1.0 / periods_per_year) - 1.0;
    if !periods_per_year.is_finite() || !rf_period.is_finite() {
        return None;
    }
    let excess = rows
        .iter()
        .map(|row| row.net_return - rf_period)
        .collect::<Vec<_>>();
    let mean_excess = excess.iter().sum::<f64>() / excess.len() as f64;
    let hac_variance = newey_west_variance(&excess, None)?;
    let annualised_volatility = if hac_variance > 0.0 {
        Some((hac_variance * periods_per_year).sqrt())
    } else {
        None
    };
    let annualised_sharpe =
        (hac_variance > 0.0).then(|| mean_excess * (periods_per_year / hac_variance).sqrt());

    let downside = excess
        .iter()
        .map(|value| value.min(0.0))
        .collect::<Vec<_>>();
    let downside_variance = newey_west_variance(&downside, Some(0.0))?;
    let annualised_downside_deviation = (downside_variance * periods_per_year).sqrt();
    let sortino = (annualised_downside_deviation > 0.0)
        .then(|| mean_excess * periods_per_year / annualised_downside_deviation);

    let mut wealth = 1.0_f64;
    let mut peak = 1.0_f64;
    let mut maximum_drawdown: f64 = 0.0;
    for row in rows {
        wealth *= 1.0 + row.net_return;
        if !wealth.is_finite() {
            return None;
        }
        peak = peak.max(wealth);
        maximum_drawdown = maximum_drawdown.max((peak - wealth) / peak);
    }
    let duration_ms = last.end_ms.checked_sub(first.start_ms)?;
    let years = duration_ms as f64 / (RISK_METRIC_SECONDS_PER_YEAR * 1000.0);
    let cagr = if years > 0.0 && wealth > 0.0 {
        Some((wealth.ln() / years).exp() - 1.0)
    } else {
        None
    };
    let calmar = cagr
        .filter(|_| maximum_drawdown > 0.0)
        .map(|value| value / maximum_drawdown);

    let confidence = if rows.len() >= 30 && hac_variance >= 0.0 {
        let quantile = 0.5 + confidence_level / 2.0;
        let z = inverse_standard_normal_cdf(quantile)?;
        let annualised_mean = mean_excess * periods_per_year;
        let standard_error = (hac_variance / rows.len() as f64).sqrt() * periods_per_year;
        Some(PortfolioRiskConfidence {
            level: confidence_level,
            method: "Newey-West HAC normal interval for annualised excess arithmetic return",
            annualised_excess_return_low: annualised_mean - z * standard_error,
            annualised_excess_return_high: annualised_mean + z * standard_error,
        })
    } else {
        None
    };

    let candidate = PortfolioRiskCore {
        sample_count: rows.len(),
        observation_duration_days: duration_ms as f64 / MILLIS_PER_DAY as f64,
        interval_ms,
        annualised_sharpe,
        sortino,
        calmar,
        maximum_drawdown,
        annualised_volatility,
        annualised_downside_deviation,
        confidence,
    };
    if [
        candidate.observation_duration_days,
        candidate.maximum_drawdown,
        candidate.annualised_downside_deviation,
    ]
    .into_iter()
    .chain(candidate.annualised_sharpe)
    .chain(candidate.sortino)
    .chain(candidate.calmar)
    .chain(candidate.annualised_volatility)
    .chain(
        candidate
            .confidence
            .as_ref()
            .map(|ci| ci.annualised_excess_return_low),
    )
    .chain(
        candidate
            .confidence
            .as_ref()
            .map(|ci| ci.annualised_excess_return_high),
    )
    .any(|value| !value.is_finite())
    {
        None
    } else {
        Some(candidate)
    }
}

fn newey_west_variance(values: &[f64], center: Option<f64>) -> Option<f64> {
    if values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    if values.len() < 2 {
        return Some(0.0);
    }
    let mean = center.unwrap_or_else(|| values.iter().sum::<f64>() / values.len() as f64);
    let residuals = values.iter().map(|value| value - mean).collect::<Vec<_>>();
    let n = values.len();
    let gamma_zero = residuals.iter().map(|value| value * value).sum::<f64>() / n as f64;
    let lags = 30usize.min((n as f64).sqrt().floor() as usize);
    let mut variance = gamma_zero;
    for lag in 1..=lags {
        let covariance = residuals
            .iter()
            .enumerate()
            .skip(lag)
            .map(|(index, value)| value * residuals[index - lag])
            .sum::<f64>()
            / n as f64;
        let weight = 1.0 - lag as f64 / (lags + 1) as f64;
        variance += 2.0 * weight * covariance;
    }
    if !variance.is_finite() {
        return None;
    }
    Some(variance.max(0.0))
}

// Acklam's rational approximation to the inverse standard normal CDF. Its
// accuracy is more than sufficient for the confidence interval's descriptive
// precision and avoids introducing a statistics dependency into PM.
fn inverse_standard_normal_cdf(probability: f64) -> Option<f64> {
    if !(0.0..1.0).contains(&probability) || !probability.is_finite() {
        return None;
    }
    const A: [f64; 6] = [
        -3.969683028665376e1,
        2.209460984245205e2,
        -2.759285104469687e2,
        1.383577518672690e2,
        -3.066479806614716e1,
        2.506628277459239,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e1,
        1.615858368580409e2,
        -1.556989798598866e2,
        6.680131188771972e1,
        -1.328068155288572e1,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-3,
        -3.223964580411365e-1,
        -2.400758277161838,
        -2.549732539343734,
        4.374664141464968,
        2.938163982698783,
    ];
    const D: [f64; 4] = [
        7.784695709041462e-3,
        3.224671290700398e-1,
        2.445134137142996,
        3.754408661907416,
    ];
    const LOW: f64 = 0.02425;
    const HIGH: f64 = 1.0 - LOW;
    let x = if probability < LOW {
        let q = (-2.0 * probability.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if probability <= HIGH {
        let q = probability - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - probability).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };
    x.is_finite().then_some(x)
}

#[cfg(test)]
mod portfolio_risk_metrics_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn risk_projection_skips_large_nested_evidence_payloads() {
        let nested_positions = "x".repeat(1_000_000);
        let payload = format!(
            "{{\"schema_version\":1,\"evidence_id\":\"e\",\"portfolio_id\":\"p\",\
             \"execution_mode\":\"paper\",\"interval_start_utc_ms\":1,\
             \"interval_end_utc_ms\":2,\"baseline_source\":null,\
             \"baseline_evidence_id\":null,\"is_baseline\":false,\
             \"opening_cash_total_usd\":1000.0,\"complete\":true,\
             \"portfolio_return_complete\":true,\
             \"flat_cash_period_return_pct\":0.1,\
             \"portfolio_return_scope\":\"pm_internal_flat_cash_only\",\
             \"positions\":[\"{nested_positions}\"],\
             \"action_scoped_portfolio_evidence\":{{\"large\":\"{nested_positions}\"}}}}"
        );

        let interval: PortfolioRiskIntervalV1 = serde_json::from_str(&payload).unwrap();
        assert_eq!(interval.evidence_id, "e");
        assert_eq!(interval.flat_cash_period_return_pct, Some(0.1));
        assert!(std::mem::size_of_val(&interval) < 256);
    }

    fn interval(
        start: Option<u64>,
        end: u64,
        return_pct: Option<f64>,
    ) -> PortfolioRiskIntervalV1 {
        serde_json::from_value(json!({
            "schema_version": 1,
            "evidence_id": format!("interval-{start:?}-{end}"),
            "portfolio_id": "paper-portfolio-1",
            "execution_mode": "paper",
            "interval_start_utc_ms": start,
            "interval_end_utc_ms": end,
            "ledger_epoch": "test-epoch",
            "fill_cursor_start": 1,
            "fill_cursor_end": 1,
            "topup_cursor_start": 1,
            "topup_cursor_end": 1,
            "baseline_source": null,
            "opening_cash_total_usd": 1000.0,
            "known_symbols": [],
            "positions": [],
            "explicit_flat_symbols": [],
            "all_symbols_covered": true,
            "cashflow_since_origin_by_currency": {},
            "cash_balances_by_currency": {},
            "cash_movements_by_currency": {},
            "known_fee_fills": 0,
            "unknown_fee_fills": 0,
            "provenance": [],
            "heartbeat_at_utc_ms": end,
            "heartbeat_source": "test",
            "heartbeat_gap": false,
            "valuation_status": "complete",
            "market_mark_at_utc_ms": end,
            "coverage_gap": false,
            "truncated": false,
            "complete": true,
            "completeness_reasons": [],
            "is_baseline": false,
            "portfolio_return_complete": true,
            "flat_cash_period_return_pct": return_pct,
            "portfolio_return_scope": "pm_internal_flat_cash_only"
        }))
        .unwrap()
    }

    fn daily_series(n: usize) -> Vec<PortfolioRiskIntervalV1> {
        anchor_series(
            (0..n)
                .map(|index| {
                    let start = index as u64 * MILLIS_PER_DAY;
                    let return_pct = if index % 2 == 0 { 0.10 } else { -0.05 };
                    interval(Some(start), start + MILLIS_PER_DAY, Some(return_pct))
                })
                .collect(),
            0,
        )
    }

    fn anchor_series(
        mut rows: Vec<PortfolioRiskIntervalV1>,
        at_ms: u64,
    ) -> Vec<PortfolioRiskIntervalV1> {
        let anchor = baseline(at_ms);
        let anchor_id = anchor.evidence_id.clone();
        for row in &mut rows {
            row.baseline_evidence_id = Some(anchor_id.clone());
        }
        let mut result = vec![anchor];
        result.extend(rows);
        result
    }

    fn baseline(at_ms: u64) -> PortfolioRiskIntervalV1 {
        let mut row = interval(Some(at_ms), at_ms, None);
        row.is_baseline = true;
        row.complete = true;
        row.portfolio_return_complete = false;
        row.baseline_source = Some("position_manager_account_fill_topup_ledger_v1".to_owned());
        row.baseline_evidence_id = Some(row.evidence_id.clone());
        row
    }

    #[test]
    fn computes_fee_aware_return_metrics_without_invented_population_attribution() {
        let rows = anchor_series(
            vec![
                interval(Some(0), MILLIS_PER_DAY, Some(10.0)),
                interval(Some(MILLIS_PER_DAY), 2 * MILLIS_PER_DAY, Some(-5.0)),
            ],
            0,
        );
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "available");
        assert_eq!(result.sample_count, 2);
        assert_eq!(result.population, "pm_portfolio");
        assert_eq!(result.source_scope, "pm_internal_flat_cash_only");
        assert_eq!(result.capital_basis, "opening_cash_total_usd");
        assert_eq!(result.return_basis, "net_of_costs");
        assert_eq!(result.portfolio_id.as_deref(), Some("paper-portfolio-1"));
        assert!((result.maximum_drawdown.unwrap() - 0.05).abs() < 1e-12);
        let periods_per_year = 365.2425_f64;
        assert!(
            (result.annualised_volatility.unwrap() - (0.0028125 * periods_per_year).sqrt()).abs()
                < 1e-12
        );
        assert!(
            (result.annualised_downside_deviation.unwrap() - (0.00125 * periods_per_year).sqrt())
                .abs()
                < 1e-12
        );
        let expected_sharpe = 0.025 * (periods_per_year / 0.0028125).sqrt();
        assert!((result.annualised_sharpe.unwrap() - expected_sharpe).abs() < 1e-12);
        let expected_sortino = 0.025 * periods_per_year / (0.00125 * periods_per_year).sqrt();
        assert!((result.sortino.unwrap() - expected_sortino).abs() < 1e-12);
        let expected_cagr = 1.045_f64.powf(periods_per_year / 2.0) - 1.0;
        assert!((result.calmar.unwrap() - expected_cagr / 0.05).abs() < 1e-6);
        assert!(result.confidence.is_none());
        assert!(result.rolling.is_empty());
        assert!(result.annualisation.is_some());
    }

    #[test]
    fn withholds_baseline_incomplete_missing_time_and_missing_capital_rows() {
        let rows = vec![baseline(0)];
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );

        let mut rows = daily_series(2);
        rows[1].portfolio_return_complete = false;
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );

        let mut rows = daily_series(2);
        rows[1].interval_start_utc_ms = None;
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );

        let mut rows = daily_series(2);
        rows[1].opening_cash_total_usd = None;
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );
    }

    #[test]
    fn recovery_baseline_excludes_prior_incomplete_segment_and_uses_complete_suffix() {
        let mut prior = anchor_series(vec![interval(Some(0), MILLIS_PER_DAY, Some(1.0))], 0);
        prior[1].complete = false;
        prior[1].portfolio_return_complete = false;
        let mut recovered = anchor_series(
            vec![
                interval(Some(3 * MILLIS_PER_DAY), 4 * MILLIS_PER_DAY, Some(0.5)),
                interval(Some(4 * MILLIS_PER_DAY), 5 * MILLIS_PER_DAY, Some(-0.25)),
            ],
            3 * MILLIS_PER_DAY,
        );
        recovered[0].baseline_source =
            Some("position_manager_recovered_flat_cash_checkpoint_v1".to_owned());
        let rows = prior.into_iter().chain(recovered).collect::<Vec<_>>();

        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "available");
        assert_eq!(result.sample_count, 2);
    }

    #[test]
    fn latest_of_multiple_baselines_is_selected_and_bad_old_history_is_excluded() {
        let mut old_segment = anchor_series(vec![interval(Some(0), MILLIS_PER_DAY, Some(1.0))], 0);
        old_segment[1].complete = false;
        old_segment[1].portfolio_return_complete = false;
        let latest_segment = anchor_series(
            vec![
                interval(Some(3 * MILLIS_PER_DAY), 4 * MILLIS_PER_DAY, Some(-0.5)),
                interval(Some(4 * MILLIS_PER_DAY), 5 * MILLIS_PER_DAY, Some(0.25)),
            ],
            3 * MILLIS_PER_DAY,
        );
        let rows = old_segment
            .into_iter()
            .chain(latest_segment)
            .collect::<Vec<_>>();

        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "available");
        assert_eq!(result.sample_count, 2);
    }

    #[test]
    fn no_return_rows_after_latest_baseline_are_withheld() {
        let rows = vec![baseline(0)];
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "withheld");
        assert!(result
            .reason
            .as_deref()
            .unwrap()
            .contains("no return intervals"));
    }

    #[test]
    fn post_anchor_baseline_identity_mismatch_withholds_without_skipping() {
        let mut rows = daily_series(2);
        rows[1].baseline_evidence_id = Some("other-anchor".to_owned());
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "withheld");
        assert!(result
            .reason
            .as_deref()
            .unwrap()
            .contains("does not reference"));
    }

    #[test]
    fn withholds_gaps_irregular_cadence_and_unsupported_return_scope() {
        let mut rows = daily_series(3);
        rows[3].interval_start_utc_ms = Some(2 * MILLIS_PER_DAY + 1);
        rows[3].interval_end_utc_ms += 1;
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );

        let mut rows = daily_series(3);
        rows[2].portfolio_return_scope = "all_trading_activity".to_owned();
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );
    }

    #[test]
    fn zero_volatility_withholds_undefined_ratios_but_keeps_drawdown() {
        let rows = anchor_series(
            vec![
                interval(Some(0), MILLIS_PER_DAY, Some(0.0)),
                interval(Some(MILLIS_PER_DAY), 2 * MILLIS_PER_DAY, Some(0.0)),
            ],
            0,
        );
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "available");
        assert_eq!(result.annualised_sharpe, None);
        assert_eq!(result.sortino, None);
        assert_eq!(result.calmar, None);
        assert_eq!(result.maximum_drawdown, Some(0.0));
        assert_eq!(result.annualised_volatility, None);
        assert_eq!(result.annualised_downside_deviation, Some(0.0));
    }

    #[test]
    fn rolling_windows_require_exact_boundary_coverage_and_confidence_has_minimum_n() {
        let rows = daily_series(91);
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[7, 30, 90]);
        assert_eq!(result.status, "available");
        assert_eq!(
            result.confidence.as_ref().map(|value| value.level),
            Some(0.95)
        );
        assert!(result
            .confidence
            .as_ref()
            .unwrap()
            .annualised_excess_return_low
            .is_finite());
        for days in [7, 30, 90] {
            let rolling = result.rolling.get(&days).unwrap();
            assert_eq!(rolling.status, "available");
            assert_eq!(rolling.sample_count, days as usize);
        }

        let rows = daily_series(29);
        let result = calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]);
        assert_eq!(result.status, "available");
        assert!(result.confidence.is_none());
    }

    #[test]
    fn rejects_invalid_confidence_and_cross_portfolio_attribution() {
        let rows = daily_series(2);
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 1.0, &[]).status,
            "withheld"
        );
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.0, &[]).status,
            "withheld"
        );

        let mut rows = daily_series(2);
        rows[2].portfolio_id = "different-paper-portfolio".to_owned();
        assert_eq!(
            calculate_pm_portfolio_risk_metrics(&rows, 0.0, 0.95, &[]).status,
            "withheld"
        );
    }
}
