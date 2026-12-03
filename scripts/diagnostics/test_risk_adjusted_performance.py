import math
import unittest

from risk_adjusted_performance import (
    adapt_pm_portfolio_intervals,
    aggregate_series,
    calculate_pm_portfolio_risk_metrics,
    calculate_risk_metrics,
)


DAY = 86_400_000


def series(returns, *, cadence=DAY, start=0, capital=1000, **overrides):
    rows = []
    for i, value in enumerate(returns):
        row = {
            "interval_start_ms": start + i * cadence,
            "interval_end_ms": start + (i + 1) * cadence,
            "net_return": value,
            "return_basis": "net_of_costs",
            "authoritative": True,
            "attributed_capital": capital if not isinstance(capital, list) else capital[i],
            "capital_basis": "time_weighted_opening_equity_usd",
            "currency": "USD",
            "complete": True,
            "population": "autotrader",
            "portfolio": "paper-main",
            "exchange": "paper",
            "strategy": "strategy-a",
            "symbol": "BTC-USDT",
            "profile_version": "profile-a:v1",
            "direction": "long",
            "horizon": "intraday",
            "entry_mode": "strict",
        }
        row.update({key: val[i] if isinstance(val, list) else val for key, val in overrides.items()})
        rows.append(row)
    return rows


def pm_intervals(returns, *, cadence=DAY, start=0, capital=1000, recovery=False):
    baseline = pm_baseline(start, capital=capital, recovery=recovery)
    baseline_id = baseline["evidence_id"]
    return [baseline] + [
        {
            "schema_version": 1,
            "evidence_id": f"pm-evidence-{index}-{start}",
            "baseline_evidence_id": baseline_id,
            "portfolio_id": "paper-default",
            "execution_mode": "paper",
            "interval_start_utc_ms": start + index * cadence,
            "interval_end_utc_ms": start + (index + 1) * cadence,
            "is_baseline": False,
            "complete": True,
            "portfolio_return_complete": True,
            "portfolio_return_scope": "pm_internal_flat_cash_only",
            "opening_cash_total_usd": capital,
            "flat_cash_period_net_pnl_usd": capital * returns[index] / 100,
            "flat_cash_period_return_pct": returns[index],
        }
        for index in range(len(returns))
    ]


def pm_baseline(start, *, capital=1000, evidence_id=None, recovery=False):
    evidence_id = evidence_id or f"pm-baseline-{start}"
    return {
        "schema_version": 1,
        "evidence_id": evidence_id,
        "baseline_evidence_id": evidence_id,
        "baseline_source": (
            "position_manager_recovered_flat_cash_checkpoint_v1"
            if recovery
            else "position_manager_account_fill_topup_ledger_v1"
        ),
        "baseline_reason": (
            "recovered_after_incomplete_interval_at_source_complete_flat_boundary"
            if recovery
            else "explicit_opening_baseline"
        ),
        "gap_before_baseline": recovery,
        "portfolio_id": "paper-default",
        "execution_mode": "paper",
        "interval_start_utc_ms": start,
        "interval_end_utc_ms": start,
        "is_baseline": True,
        "complete": True,
        "portfolio_return_complete": False,
        "portfolio_return_scope": "pm_internal_flat_cash_only",
        "opening_cash_total_usd": capital,
        "flat_cash_period_return_pct": None,
    }


class RiskAdjustedPerformanceTests(unittest.TestCase):
    def test_fixed_interval_metrics_have_expected_drawdown_and_annualisation(self):
        result = calculate_risk_metrics(series([0.01, -0.02, 0.01, 0.01]))
        self.assertEqual(result["status"], "available")
        self.assertAlmostEqual(result["maximum_drawdown"], 0.02)
        self.assertAlmostEqual(result["annualisation"]["periods_per_year"], 365.2425)
        self.assertIsNotNone(result["annualised_volatility"])
        self.assertIsNotNone(result["annualised_sharpe"])
        self.assertIsNotNone(result["sortino"])
        self.assertIsNotNone(result["calmar"])
        self.assertEqual(result["sample_count"], 4)
        self.assertEqual(result["evidence_coverage"], 1.0)

    def test_metrics_use_documented_net_returns_and_risk_free_rate(self):
        result = calculate_risk_metrics(
            series([0.01, -0.01]), annual_risk_free_rate=0.0
        )
        # HAC long-run variance for two alternating observations is 0.00005.
        expected_volatility = (0.00005 * 365.2425) ** 0.5
        self.assertAlmostEqual(result["annualised_volatility"], expected_volatility)
        self.assertAlmostEqual(result["annualised_sharpe"], 0.0)
        self.assertAlmostEqual(result["maximum_drawdown"], (1.01 - 0.9999) / 1.01)
        risk_free = calculate_risk_metrics(
            series([0.001, 0.001, 0.001]), annual_risk_free_rate=0.0365
        )
        self.assertEqual(risk_free["annual_risk_free_rate"], 0.0365)
        self.assertEqual(risk_free["net_return_basis"].split(";")[0], "interval net return / attributed capital")

    def test_missing_and_incomplete_intervals_are_withheld_without_zero_fill(self):
        missing = series([0.01, 0.01, 0.01])
        missing[1]["interval_start_ms"] += 1
        missing[1]["interval_end_ms"] += 1
        result = calculate_risk_metrics(missing)
        self.assertEqual(result["status"], "withheld")
        self.assertIn("discontinuous", result["reason"])
        incomplete = series([0.01, 0.0, 0.01])
        incomplete[1]["complete"] = False
        result = calculate_risk_metrics(incomplete)
        self.assertEqual(result["status"], "withheld")
        self.assertIn("incomplete", result["reason"])

    def test_non_authoritative_or_gross_return_series_is_withheld(self):
        rows = series([0.01, -0.01])
        rows[0]["authoritative"] = False
        self.assertIn("not marked authoritative", calculate_risk_metrics(rows)["reason"])
        rows = series([0.01, -0.01])
        rows[1]["return_basis"] = "gross"
        self.assertIn("net of costs", calculate_risk_metrics(rows)["reason"])

    def test_irregular_sampling_is_rejected(self):
        rows = series([0.01, -0.01, 0.02])
        rows[1]["interval_end_ms"] += 1000
        rows[2]["interval_start_ms"] += 1000
        rows[2]["interval_end_ms"] += 1000
        result = calculate_risk_metrics(rows)
        self.assertEqual(result["status"], "withheld")
        self.assertIn("irregular", result["reason"])

    def test_non_daily_annualisation_uses_observed_cadence(self):
        result = calculate_risk_metrics(series([0.001] * 4, cadence=DAY // 4))
        self.assertAlmostEqual(result["annualisation"]["periods_per_year"], 4 * 365.2425)

    def test_zero_volatility_withholds_undefined_ratios(self):
        result = calculate_risk_metrics(series([0.0] * 4))
        self.assertIsNone(result["annualised_sharpe"])
        self.assertIsNone(result["sortino"])
        self.assertIsNone(result["annualised_volatility"])
        self.assertIn("sharpe", result["withheld_metrics"])

    def test_capital_attribution_basis_and_values_are_required(self):
        rows = series([0.01, -0.005, 0.002], capital=[1000, 1200, 900])
        result = calculate_risk_metrics(rows)
        self.assertEqual(result["status"], "available")
        self.assertEqual(result["capital_attribution"], "time_weighted_opening_equity_usd")
        rows[1]["attributed_capital"] = 0
        self.assertIn("capital attribution", calculate_risk_metrics(rows)["reason"])
        rows = series([0.01, -0.005])
        rows[0].pop("capital_basis")
        self.assertIn("capital_basis", calculate_risk_metrics(rows)["reason"])

    def test_scout_and_autotrader_never_combine(self):
        rows = series([0.01, -0.01])
        rows += series([0.02, -0.02], start=2 * DAY, population="scout")
        result = calculate_risk_metrics(rows)
        self.assertEqual(result["status"], "withheld")
        groups = aggregate_series(rows, ["population", "strategy"])
        self.assertEqual({g["group"]["population"] for g in groups}, {"autotrader", "scout"})

    def test_confidence_is_reported_only_with_supported_sample_count(self):
        short = calculate_risk_metrics(series([0.001, -0.001, 0.002]))
        self.assertIsNone(short["confidence"])
        long = calculate_risk_metrics(series([0.001 if i % 2 else -0.0005 for i in range(40)]))
        self.assertEqual(long["confidence"]["level"], 0.95)
        self.assertIn("HAC", long["confidence"]["method"])

    def test_unsupported_confidence_and_rolling_windows_are_withheld(self):
        for confidence in (
            0.0,
            1.0,
            -0.1,
            float("nan"),
            float("inf"),
            math.nextafter(1.0, 0.0),
            1e-20,
            "unknown",
        ):
            result = calculate_risk_metrics(
                series([0.01, -0.01]), confidence_level=confidence
            )
            self.assertEqual(result["status"], "withheld")
            self.assertIn("confidence", result["reason"])
        for windows in ((0,), (-7,), (7, 7), (7.5,), "7"):
            result = calculate_risk_metrics(series([0.01, -0.01]), rolling_days=windows)
            self.assertEqual(result["status"], "withheld")
            self.assertIn("rolling", result["reason"])

    def test_mixed_group_identity_requires_explicit_aggregation_and_is_not_misattributed(self):
        rows = series([0.01, -0.005])
        rows[1]["strategy"] = "strategy-b"
        direct = calculate_risk_metrics(rows)
        self.assertEqual(direct["status"], "withheld")
        self.assertIn("strategy varies", direct["reason"])

        grouped = aggregate_series(rows, ["population"])
        self.assertEqual(len(grouped), 1)
        result = grouped[0]
        self.assertEqual(result["status"], "available")
        self.assertEqual(result["group"], {"population": "autotrader"})
        self.assertIsNone(result["grouping"]["strategy"])
        self.assertIn("strategy", result["mixed_group_dimensions"])

        numeric_profile = calculate_risk_metrics(
            series([0.01, -0.005], profile_version=7)
        )
        self.assertEqual(numeric_profile["status"], "available")

    def test_rolling_windows_withhold_when_window_coverage_is_missing(self):
        result = calculate_risk_metrics(series([0.001] * 10))
        self.assertEqual(result["rolling"][7]["status"], "available")
        self.assertEqual(result["rolling"][30]["status"], "withheld")
        self.assertEqual(result["rolling"][90]["status"], "withheld")

    def test_pm_flat_cash_intervals_map_percentage_and_portfolio_identity_without_inference(self):
        source = pm_intervals([1.0, -2.0, 1.0])
        adapted = adapt_pm_portfolio_intervals(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(len(adapted), len(source) - 1)
        self.assertEqual([row["interval_start_ms"] for row in adapted], [0, DAY, 2 * DAY])
        self.assertEqual([row["net_return"] for row in adapted], [0.01, -0.02, 0.01])
        self.assertEqual([row["attributed_capital"] for row in adapted], [1000.0] * 3)
        self.assertTrue(all(row["complete"] for row in adapted))
        self.assertEqual({row["portfolio"] for row in adapted}, {"paper-default"})
        self.assertTrue(all(row["currency"] == "USD" for row in adapted))
        self.assertTrue(all(row["authoritative"] for row in adapted))
        self.assertTrue(all("strategy" not in row and "exchange" not in row for row in adapted))

        result = calculate_pm_portfolio_risk_metrics(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "available")
        self.assertEqual(result["sample_count"], 3)
        self.assertAlmostEqual(result["maximum_drawdown"], 0.02)
        self.assertEqual(result["grouping"]["population"], "pm_portfolio")
        self.assertEqual(result["grouping"]["portfolio"], "paper-default")
        self.assertIsNone(result["grouping"]["strategy"])
        self.assertIsNone(result["grouping"]["exchange"])

    def test_pm_adapter_preserves_incomplete_and_missing_intervals_for_withholding(self):
        incomplete = pm_intervals([1.0, 2.0])
        incomplete[2]["portfolio_return_complete"] = False
        adapted_incomplete = adapt_pm_portfolio_intervals(
            incomplete,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(len(adapted_incomplete), 2)
        self.assertFalse(adapted_incomplete[1]["complete"])
        result = calculate_pm_portfolio_risk_metrics(
            incomplete,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("incomplete", result["reason"])

        missing = pm_intervals([1.0, 2.0])
        missing[2]["interval_start_utc_ms"] = None
        adapted_missing = adapt_pm_portfolio_intervals(
            missing,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(len(adapted_missing), 2)
        self.assertIsNone(adapted_missing[1]["interval_start_ms"])
        result = calculate_pm_portfolio_risk_metrics(
            missing,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("missing required fields", result["reason"])

    def test_pm_recovery_baseline_starts_new_series_after_historical_gap(self):
        history = pm_intervals([1.0], start=0)
        history[1]["complete"] = False
        history[1]["portfolio_return_complete"] = False
        recovered = pm_intervals([0.5, -0.25], start=2 * DAY, recovery=True)
        source = history + recovered

        adapted = adapt_pm_portfolio_intervals(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(len(adapted), 2)
        self.assertEqual([row["interval_start_ms"] for row in adapted], [2 * DAY, 3 * DAY])
        result = calculate_pm_portfolio_risk_metrics(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "available")
        self.assertEqual(result["sample_count"], 2)

    def test_pm_bad_post_anchor_rows_withhold_without_skipping(self):
        incomplete = pm_intervals([1.0, 2.0])
        incomplete[1]["complete"] = False
        incomplete[1]["portfolio_return_complete"] = False

        missing = pm_intervals([1.0, 2.0])
        missing[1]["interval_start_utc_ms"] = None

        wrong_anchor = pm_intervals([1.0, 2.0])
        wrong_anchor[1]["baseline_evidence_id"] = "another-baseline"

        for source in (incomplete, missing, wrong_anchor):
            result = calculate_pm_portfolio_risk_metrics(
                source,
                capital_basis="opening_cash_total_usd",
                return_basis="net_of_costs",
                rolling_days=(),
            )
            self.assertEqual(result["status"], "withheld")

    def test_pm_no_suffix_after_anchor_is_withheld(self):
        result = calculate_pm_portfolio_risk_metrics(
            [pm_baseline(0)],
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("no return intervals", result["reason"])

    def test_pm_latest_of_multiple_baselines_is_the_only_reporting_boundary(self):
        older = pm_intervals([1.0], start=0)
        older[1]["complete"] = False
        older[1]["portfolio_return_complete"] = False
        latest = pm_intervals([-0.5, 0.25], start=3 * DAY)
        source = older + latest

        adapted = adapt_pm_portfolio_intervals(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(len(adapted), 2)
        self.assertEqual([row["interval_start_ms"] for row in adapted], [3 * DAY, 4 * DAY])
        result = calculate_pm_portfolio_risk_metrics(
            source,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "available")
        self.assertEqual(result["sample_count"], 2)

    def test_pm_adapter_withholds_unsupported_population_identity_and_bases(self):
        source = pm_intervals([1.0, -1.0])
        for population in ("autotrader", "scout"):
            result = calculate_pm_portfolio_risk_metrics(
                source,
                population=population,
                capital_basis="opening_cash_total_usd",
                return_basis="net_of_costs",
            )
            self.assertEqual(result["status"], "withheld")
            self.assertIn("caller-supplied population attribution", result["reason"])

        attributed_dto = pm_intervals([1.0, -1.0])
        attributed_dto[1]["population"] = "autotrader"
        result = calculate_pm_portfolio_risk_metrics(
            attributed_dto,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("does not expose population attribution", result["reason"])

        for kwargs, expected in (
            ({"capital_basis": "closing_cash_total_usd"}, "unsupported PM capital basis"),
            ({"return_basis": "gross"}, "unsupported PM return basis"),
        ):
            parameters = {
                "capital_basis": "opening_cash_total_usd",
                "return_basis": "net_of_costs",
                **kwargs,
            }
            result = calculate_pm_portfolio_risk_metrics(source, **parameters)
            self.assertEqual(result["status"], "withheld")
            self.assertIn(expected, result["reason"])

        missing_identity = pm_intervals([1.0, -1.0])
        missing_identity[1]["portfolio_id"] = None
        result = calculate_pm_portfolio_risk_metrics(
            missing_identity,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("missing portfolio identity", result["reason"])

        invalid_schema = pm_intervals([1.0, -1.0])
        invalid_schema[1]["schema_version"] = True
        result = calculate_pm_portfolio_risk_metrics(
            invalid_schema,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("unsupported schema identity", result["reason"])

        unsupported_scope = pm_intervals([1.0, -1.0])
        unsupported_scope[1]["portfolio_return_scope"] = "strategy_trade_returns"
        result = calculate_pm_portfolio_risk_metrics(
            unsupported_scope,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("unsupported return scope", result["reason"])

    def test_pm_adapter_withholds_zero_or_invalid_capital_and_bad_cadence(self):
        zero_capital = pm_intervals([1.0, -1.0])
        zero_capital[1]["opening_cash_total_usd"] = 0
        result = calculate_pm_portfolio_risk_metrics(
            zero_capital,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("capital attribution", result["reason"])

        invalid_capital = pm_intervals([1.0, -1.0])
        invalid_capital[1]["opening_cash_total_usd"] = math.nan
        result = calculate_pm_portfolio_risk_metrics(
            invalid_capital,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("missing required fields", result["reason"])

        irregular = pm_intervals([1.0, -1.0, 0.5])
        irregular[1]["interval_end_utc_ms"] += 1_000
        result = calculate_pm_portfolio_risk_metrics(
            irregular,
            capital_basis="opening_cash_total_usd",
            return_basis="net_of_costs",
            rolling_days=(),
        )
        self.assertEqual(result["status"], "withheld")
        self.assertIn("irregular valuation interval duration", result["reason"])


if __name__ == "__main__":
    unittest.main()
