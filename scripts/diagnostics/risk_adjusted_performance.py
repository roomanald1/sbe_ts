"""Risk-adjusted metrics for complete, fixed-cadence net valuation returns.

Input returns are simple interval returns after all attributable costs and
divided by the documented capital base for that interval. This module refuses
to turn trade outcomes or incomplete/irregular valuations into a time series.
"""

from __future__ import annotations

import math

SECONDS_PER_YEAR = 365.2425 * 24 * 60 * 60
GROUP_DIMENSIONS = (
    "population", "portfolio", "exchange", "strategy", "symbol",
    "profile_version", "direction", "horizon", "entry_mode",
)
REQUIRED = (
    "interval_start_ms", "interval_end_ms", "net_return",
    "attributed_capital", "complete", "population", "capital_basis",
    "currency", "return_basis", "authoritative",
)


def _withheld(reason: str, *, count: int = 0, duration_days: float = 0.0):
    return {
        "status": "withheld", "reason": reason, "sample_count": count,
        "observation_duration_days": duration_days,
    }


def _pm_finite_number(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    try:
        number = float(value)
    except (OverflowError, ValueError):
        return None
    return number if math.isfinite(number) else None


def adapt_pm_portfolio_intervals(
    intervals,
    *,
    capital_basis,
    return_basis,
    population=None,
):
    """Map PM's v1 flat-cash interval DTOs to the calculator's strict rows.

    Population is fixed to ``pm_portfolio`` from the PM endpoint/scope. The DTO
    does not identify AutoTrader vs Scout ownership, so a caller cannot relabel
    it. PM's execution mode is not an exchange or strategy identity. The latest
    source-authored baseline starts the selected accounting segment; every
    interval after it is retained, including incomplete rows, so the calculator
    rejects gaps instead of silently selecting a subset.
    """
    rows = list(intervals)
    if population is not None:
        raise ValueError(
            "PM intervals do not support caller-supplied population attribution"
        )
    if capital_basis != "opening_cash_total_usd":
        raise ValueError("unsupported PM capital basis")
    if return_basis != "net_of_costs":
        raise ValueError("unsupported PM return basis")

    # A PM baseline is an accounting boundary, not a return observation. Use
    # the latest source-authored boundary (the API preserves append order),
    # discard only history before it, and retain every later row so gaps and
    # incomplete observations still fail closed in the calculator.
    baseline_indexes = [
        index
        for index, source in enumerate(rows)
        if isinstance(source, dict) and source.get("is_baseline") is True
    ]
    if not baseline_indexes:
        raise ValueError("PM interval history has no source-authored baseline")
    baseline_index = baseline_indexes[-1]
    baseline = rows[baseline_index]
    baseline_id = baseline.get("evidence_id")
    baseline_start = baseline.get("interval_start_utc_ms")
    baseline_end = baseline.get("interval_end_utc_ms")
    if (
        type(baseline.get("schema_version")) is not int
        or baseline.get("schema_version") != 1
        or baseline.get("execution_mode") != "paper"
        or baseline.get("portfolio_return_scope") != "pm_internal_flat_cash_only"
        or not isinstance(baseline.get("portfolio_id"), str)
        or not baseline["portfolio_id"].strip()
        or not isinstance(baseline.get("baseline_source"), str)
        or not baseline["baseline_source"].strip()
        or baseline.get("complete") is not True
        or not isinstance(baseline_id, str)
        or not baseline_id.strip()
        or baseline.get("baseline_evidence_id") != baseline_id
        or not isinstance(baseline_start, int)
        or isinstance(baseline_start, bool)
        or not isinstance(baseline_end, int)
        or isinstance(baseline_end, bool)
        or baseline_start != baseline_end
        or baseline.get("portfolio_return_complete") is not False
    ):
        raise ValueError("latest PM baseline is not a valid non-return anchor")
    suffix = rows[baseline_index + 1 :]
    if not suffix:
        raise ValueError("no return intervals follow the latest PM baseline")

    adapted = []
    for index, source in enumerate(suffix):
        if not isinstance(source, dict):
            raise ValueError(f"PM interval {index} is not an object")
        if "population" in source:
            raise ValueError(
                f"PM interval {index} does not expose population attribution"
            )
        if type(source.get("schema_version")) is not int or source["schema_version"] != 1:
            raise ValueError(f"PM interval {index} has unsupported schema identity")
        if source.get("execution_mode") != "paper":
            raise ValueError(f"PM interval {index} has unsupported execution identity")
        portfolio = source.get("portfolio_id")
        if not isinstance(portfolio, str) or not portfolio.strip():
            raise ValueError(f"PM interval {index} is missing portfolio identity")
        if source.get("portfolio_return_scope") != "pm_internal_flat_cash_only":
            raise ValueError(f"PM interval {index} has unsupported return scope")

        start = source.get("interval_start_utc_ms")
        end = source.get("interval_end_utc_ms")
        start = start if isinstance(start, int) and not isinstance(start, bool) else None
        end = end if isinstance(end, int) and not isinstance(end, bool) else None
        percent = _pm_finite_number(source.get("flat_cash_period_return_pct"))
        if percent is not None:
            percent /= 100.0
        capital = _pm_finite_number(source.get("opening_cash_total_usd"))
        suffix_contiguous = (
            start is not None
            and end is not None
            and (index > 0 or start == baseline_end)
        )

        adapted.append(
            {
                "interval_start_ms": start,
                "interval_end_ms": end,
                "net_return": percent,
                "attributed_capital": capital,
                "complete": (
                    source.get("complete") is True
                    and source.get("portfolio_return_complete") is True
                    and source.get("is_baseline") is False
                    and source.get("baseline_evidence_id") == baseline_id
                    and source.get("portfolio_id") == baseline["portfolio_id"]
                    and suffix_contiguous
                    and percent is not None
                    and capital is not None
                ),
                "population": "pm_portfolio",
                "portfolio": portfolio,
                "capital_basis": capital_basis,
                "currency": "USD",
                "return_basis": return_basis,
                # This denotes the authoritative PM interval source, not
                # independent execution-ledger reconciliation.
                "authoritative": True,
                "evidence_id": source.get("evidence_id"),
            }
        )

    return sorted(
        adapted,
        key=lambda row: (
            row["interval_start_ms"] is None,
            row["interval_start_ms"] if row["interval_start_ms"] is not None else 0,
        ),
    )


def calculate_pm_portfolio_risk_metrics(
    intervals,
    *,
    capital_basis,
    return_basis,
    population=None,
    annual_risk_free_rate=0.0,
    rolling_days=(7, 30, 90),
    confidence_level=0.95,
):
    """Calculate a portfolio-only PM series; unsupported contracts are withheld."""
    source_rows = list(intervals)
    try:
        rows = adapt_pm_portfolio_intervals(
            source_rows,
            capital_basis=capital_basis,
            return_basis=return_basis,
            population=population,
        )
    except ValueError as error:
        return _withheld(str(error), count=len(source_rows))
    return calculate_risk_metrics(
        rows,
        annual_risk_free_rate=annual_risk_free_rate,
        rolling_days=rolling_days,
        confidence_level=confidence_level,
        # PM has portfolio identity only. Do not infer exchange, strategy,
        # symbol, profile, direction, horizon or entry mode.
        group_by=("population", "portfolio"),
    )


def calculate_risk_metrics(
    rows,
    *,
    annual_risk_free_rate=0.0,
    rolling_days=(7, 30, 90),
    confidence_level=0.95,
    group_by=None,
):
    """Calculate metrics only for one complete, regular, attributable series.

    Annualisation uses 365.2425 calendar days divided by the observed fixed
    interval. Volatility and Sharpe use a Newey-West long-run variance with
    Bartlett weights and at most min(30, floor(sqrt(n))) lags. The confidence
    interval is a normal approximation for annualised excess arithmetic return
    using that HAC variance; it is withheld below 30 observations. Ratios are
    descriptive and do not constitute promotion criteria.
    """
    rows = list(rows)
    if not rows:
        return _withheld("no valuation intervals")
    if group_by is None:
        group_by = GROUP_DIMENSIONS
    elif not isinstance(group_by, (list, tuple)):
        return _withheld("group_by must be a sequence of supported dimensions", count=len(rows))
    else:
        group_by = tuple(group_by)
    if not group_by or "population" not in group_by:
        return _withheld("group_by must include population", count=len(rows))
    if any(not isinstance(dimension, str) for dimension in group_by):
        return _withheld("group_by dimensions must be strings", count=len(rows))
    unsupported = set(group_by) - set(GROUP_DIMENSIONS)
    if unsupported:
        return _withheld(
            f"unsupported grouping dimensions: {', '.join(sorted(unsupported))}",
            count=len(rows),
        )
    if len(set(group_by)) != len(group_by):
        return _withheld("group_by contains duplicate dimensions", count=len(rows))
    try:
        confidence_level = float(confidence_level)
    except (TypeError, ValueError, OverflowError):
        return _withheld("invalid confidence level", count=len(rows))
    confidence_quantile = 0.5 + confidence_level / 2
    if (
        not math.isfinite(confidence_level)
        or not 0 < confidence_level < 1
        or not 0.5 < confidence_quantile < 1
    ):
        return _withheld("invalid confidence level", count=len(rows))
    try:
        rolling_days = tuple(rolling_days)
    except TypeError:
        return _withheld("invalid rolling window set", count=len(rows))
    if (
        any(isinstance(days, bool) or not isinstance(days, int) or days <= 0 for days in rolling_days)
        or len(set(rolling_days)) != len(rolling_days)
    ):
        return _withheld("invalid rolling window set", count=len(rows))
    for i, row in enumerate(rows):
        missing = [key for key in REQUIRED if key not in row or row[key] is None]
        if missing:
            return _withheld(f"row {i} missing required fields: {', '.join(missing)}", count=len(rows))
    if any(not row["complete"] for row in rows):
        return _withheld("one or more valuation intervals are incomplete", count=len(rows))
    if any(row["authoritative"] is not True for row in rows):
        return _withheld("return series is not marked authoritative", count=len(rows))
    if {row["return_basis"] for row in rows} != {"net_of_costs"}:
        return _withheld("return series is not consistently net of costs", count=len(rows))
    populations = {row["population"] for row in rows}
    if len(populations) != 1:
        return _withheld("different source populations cannot be combined", count=len(rows))
    if populations - {"autotrader", "scout", "pm_portfolio"}:
        return _withheld("unsupported or unspecified population", count=len(rows))
    for dimension in group_by:
        values = [row.get(dimension) for row in rows]

        def valid_group_value(value):
            if (
                dimension == "profile_version"
                and isinstance(value, int)
                and not isinstance(value, bool)
            ):
                return value >= 0
            return isinstance(value, str) and bool(value.strip())

        if any(not valid_group_value(value) for value in values):
            return _withheld(
                f"grouping dimension {dimension} is missing or invalid", count=len(rows)
            )
        if any(value != values[0] for value in values[1:]):
            return _withheld(
                f"grouping dimension {dimension} varies within one sampled series",
                count=len(rows),
            )

    ordered = sorted(rows, key=lambda row: row["interval_start_ms"])
    try:
        returns = [float(row["net_return"]) for row in ordered]
        capital = [float(row["attributed_capital"]) for row in ordered]
        starts = [int(row["interval_start_ms"]) for row in ordered]
        ends = [int(row["interval_end_ms"]) for row in ordered]
        risk_free = float(annual_risk_free_rate)
    except (TypeError, ValueError, OverflowError):
        return _withheld("invalid numeric or timestamp value", count=len(rows))
    if not math.isfinite(risk_free) or risk_free <= -1:
        return _withheld("invalid annual risk-free rate", count=len(rows))
    if any(not math.isfinite(value) for value in returns + capital):
        return _withheld("non-finite return or capital value", count=len(rows))
    if any(value <= 0 for value in capital):
        return _withheld("capital attribution must be positive for every interval", count=len(rows))
    if any(end <= start for start, end in zip(starts, ends)):
        return _withheld("invalid interval bounds", count=len(rows))
    durations = [end - start for start, end in zip(starts, ends)]
    cadence = durations[0]
    if any(duration != cadence for duration in durations):
        return _withheld("irregular valuation interval duration", count=len(rows))
    if any(left_end != right_start for left_end, right_start in zip(ends, starts[1:])):
        return _withheld("missing, overlapping, or discontinuous valuation intervals", count=len(rows))
    if len({(row.get("currency"), row.get("capital_basis")) for row in ordered}) != 1:
        return _withheld("currency or capital attribution basis changed", count=len(rows))
    if any(value <= -1 for value in returns):
        return _withheld("net return at or below -100% is invalid", count=len(rows))

    n = len(returns)
    duration_days = (ends[-1] - starts[0]) / 86_400_000
    if n < 2:
        return _withheld(
            "at least two complete intervals are required",
            count=n,
            duration_days=duration_days,
        )
    periods_per_year = SECONDS_PER_YEAR * 1000 / cadence
    rf_period = (1.0 + risk_free) ** (1.0 / periods_per_year) - 1.0
    excess = [value - rf_period for value in returns]
    mean_excess = sum(excess) / n
    hac_var = _newey_west_variance(excess)
    annual_vol = math.sqrt(hac_var * periods_per_year) if hac_var > 0 else None
    sharpe = (mean_excess * math.sqrt(periods_per_year / hac_var)
              if hac_var > 0 else None)

    downside = [min(value, 0.0) for value in excess]
    downside_var = _newey_west_variance(downside, center=0.0)
    downside_dev = math.sqrt(downside_var * periods_per_year) if downside_var > 0 else 0.0
    sortino = mean_excess * periods_per_year / downside_dev if downside_dev > 0 else None

    wealth = 1.0
    peak = 1.0
    max_drawdown = 0.0
    for value in returns:
        wealth *= 1.0 + value
        peak = max(peak, wealth)
        max_drawdown = max(max_drawdown, (peak - wealth) / peak)
    years = (ends[-1] - starts[0]) / (SECONDS_PER_YEAR * 1000)
    cagr = wealth ** (1.0 / years) - 1.0 if years > 0 and wealth > 0 else None
    calmar = cagr / max_drawdown if cagr is not None and max_drawdown > 0 else None

    confidence = None
    if n >= 30 and hac_var >= 0:
        from statistics import NormalDist
        z = NormalDist().inv_cdf(confidence_quantile)
        annual_mean = mean_excess * periods_per_year
        standard_error = math.sqrt(hac_var / n) * periods_per_year
        confidence = {
            "level": confidence_level,
            "method": "Newey-West HAC normal interval for annualised excess arithmetic return",
            "annualised_excess_return_low": annual_mean - z * standard_error,
            "annualised_excess_return_high": annual_mean + z * standard_error,
        }

    result = {
        "status": "available" if n >= 2 else "insufficient_evidence",
        "sample_count": n,
        "observation_duration_days": duration_days,
        "evidence_coverage": 1.0,
        "net_return_basis": "interval net return / attributed capital; costs already included",
        "capital_attribution": ordered[0].get("capital_basis", "unspecified"),
        "annual_risk_free_rate": risk_free,
        "annualisation": {
            "calendar_days_per_year": 365.2425,
            "interval_seconds": cadence / 1000,
            "periods_per_year": periods_per_year,
            "serial_correlation": "Newey-West HAC, Bartlett weights, min(30, floor(sqrt(n))) lags",
        },
        "annualised_sharpe": sharpe,
        "sortino": sortino,
        "calmar": calmar,
        "maximum_drawdown": max_drawdown,
        "annualised_volatility": annual_vol,
        "annualised_downside_deviation": downside_dev,
        "confidence": confidence,
        "confidence_unavailable_reason": None if confidence else "fewer than 30 complete observations",
        "withheld_metrics": [
            name for name, value in (("sharpe", sharpe), ("sortino", sortino), ("calmar", calmar))
            if value is None
        ],
        "grouping": {
            key: ordered[0].get(key)
            if all(row.get(key) == ordered[0].get(key) for row in ordered)
            else None
            for key in GROUP_DIMENSIONS
        },
        "mixed_group_dimensions": [
            key
            for key in GROUP_DIMENSIONS
            if any(row.get(key) != ordered[0].get(key) for row in ordered)
        ],
    }
    result["rolling"] = {
        days: _rolling_metrics(ordered, days, annual_risk_free_rate, group_by)
        for days in rolling_days
    }
    if n < 2:
        result["status"] = "insufficient_evidence"
        result["reason"] = "at least two complete intervals are required"
    return result


def aggregate_series(rows, group_by):
    """Group one input population without combining AutoTrader and Scout."""
    rows = list(rows)
    if "population" not in group_by:
        raise ValueError("group_by must include population")
    unsupported = set(group_by) - set(GROUP_DIMENSIONS)
    if unsupported:
        raise ValueError(f"unsupported grouping dimensions: {sorted(unsupported)}")
    groups = {}
    for row in rows:
        missing = [key for key in group_by if row.get(key) is None]
        if missing:
            raise ValueError(f"row missing grouping dimensions: {', '.join(missing)}")
        key = tuple(row[key] for key in group_by)
        groups.setdefault(key, []).append(row)
    return [
        {
            "group": dict(zip(group_by, key)),
            **calculate_risk_metrics(group_rows, group_by=group_by),
        }
        for key, group_rows in sorted(groups.items(), key=lambda item: tuple(map(str, item[0])))
    ]


def _newey_west_variance(values, center=None):
    n = len(values)
    if n < 2:
        return 0.0
    mean = sum(values) / n if center is None else center
    residuals = [value - mean for value in values]
    gamma0 = sum(value * value for value in residuals) / n
    lags = min(30, int(math.sqrt(n)))
    variance = gamma0
    for lag in range(1, lags + 1):
        covariance = sum(residuals[i] * residuals[i - lag] for i in range(lag, n)) / n
        variance += 2.0 * (1.0 - lag / (lags + 1)) * covariance
    return max(variance, 0.0)


def _rolling_metrics(rows, days, annual_risk_free_rate, group_by):
    end = rows[-1]["interval_end_ms"]
    start = end - days * 86_400_000
    selected = [row for row in rows if row["interval_start_ms"] >= start]
    if not selected or selected[0]["interval_start_ms"] != start or selected[-1]["interval_end_ms"] != end:
        return _withheld("window lacks complete boundary-aligned valuation coverage")
    metrics = calculate_risk_metrics(
        selected,
        annual_risk_free_rate=annual_risk_free_rate,
        rolling_days=(),
        group_by=group_by,
    )
    return metrics
