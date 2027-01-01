import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import type { PortfolioReconciliationState } from '../models/PortfolioReconciliationWidgetModel';

let viteServer: ViteDevServer;
let Panel: typeof import('./PortfolioReconciliationWidget').PortfolioReconciliationPanel;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/PortfolioReconciliationWidget.tsx',
  );
  Panel = module.PortfolioReconciliationPanel as typeof Panel;
});

after(async () => {
  await viteServer?.close();
});

describe('PortfolioReconciliationPanel', () => {
  it('renders durable PM observations as a connected line with only a current marker', () => {
    const firstAt = 1_800_000_000_000;
    const state: PortfolioReconciliationState = {
      loading: false,
      stale: false,
      dataStatus: 'available',
      tab: 'summary',
      intervalFilter: 'all',
      snapshot: {
        captured_at_ms: firstAt + 30_000,
        account: { equity_available: true, equity: 10_004 },
      },
      intervalCoverage: 'pm_internal_complete',
      intervals: [0, 1, 2].map((index) => ({
        raw: { evidence_id: `durable-${index}` },
        evidenceId: `durable-${index}`,
        startMs: firstAt + index * 10_000,
        endMs: firstAt + (index + 1) * 10_000,
        completeness: 'complete' as const,
        independentStatus: 'not_evaluated' as const,
        rawEquityUsd: 10_000 + index * 2,
        returnPercent: 0.02,
        netPnlUsd: 2,
        reasons: [],
      })),
      truncated: false,
      allocation: null,
      refreshedAtMs: firstAt + 30_000,
    };

    const html = renderToStaticMarkup(createElement(Panel, { state }));
    const linePoints = html.match(/<polyline[^>]*points="([^"]+)"/)?.[1];
    assert.ok(linePoints);
    assert.equal(linePoints.trim().split(/\s+/).length, 3);
    assert.equal((html.match(/<circle\b/g) ?? []).length, 1);
    assert.match(html, /persisted across browser and service restarts/);
  });

  it('renders unavailable values, cash zero, and independent evidence limitations honestly', () => {
    const state: PortfolioReconciliationState = {
      loading: false,
      stale: false,
      dataStatus: 'available',
      tab: 'summary',
      intervalFilter: 'all',
      snapshot: {
        snapshot_id: 'snapshot-1',
        captured_at_ms: 1_800_000_000_000,
        account: {
          currency: 'EUR',
          cash: 0,
          equity_available: false,
          fees_paid: 0,
          realized_pnl: 0,
        },
        realized_pnl: {
          realized_pnl_all_time_usd: -0.12,
        },
        positions: { positions: [{ symbol: 'BTC-USDT', quantity: 1 }] },
        ledger_coverage: {
          trade_rows: 2,
          unknown_fee_fills: 1,
          ledger_evidence_epoch: 'pm-ledger-evidence:v1:epoch-1',
          ledger_evidence_epoch_status: 'initialized_empty',
          independent_execution_ledger_reconciled: false,
        },
      },
      intervalCoverage: 'no_durable_checkpoint',
      intervals: [],
      truncated: false,
      allocation: null,
      refreshedAtMs: 1_800_000_000_000,
    };
    const html = renderToStaticMarkup(createElement(Panel, { state }));
    assert.match(html, /Cash/);
    assert.match(html, /€0\.00/);
    assert.match(html, /Equity[\s\S]*?Unavailable/);
    assert.match(html, /1 of 2 trade rows have unknown fees/);
    assert.match(
      html,
      /1 open position lacks a current complete mark\/FX valuation/,
    );
    assert.match(html, /Independent reconciliation[\s\S]*?Not reconciled/);
    assert.match(html, /No interval evidence/);
    assert.match(html, /Fees paid are already reflected/);
    assert.match(html, /Net realised[\s\S]*?-\$0\.120/);
    assert.match(html, /Reconciliation/);
  });

  it('renders PM-only risk metrics with assumptions, coverage, rolling values and attribution limits', () => {
    const state: PortfolioReconciliationState = {
      loading: false,
      stale: false,
      dataStatus: 'available',
      tab: 'summary',
      intervalFilter: 'all',
      snapshot: null,
      intervalCoverage: 'pm_internal_complete',
      intervals: [],
      truncated: false,
      allocation: null,
      refreshedAtMs: 1_800_000_000_000,
      riskMetrics: {
        status: 'available',
        annualised_sharpe: 1.25,
        sortino: 1.5,
        calmar: 0.75,
        maximum_drawdown: 0.1,
        annualised_volatility: 0.2,
        annualised_downside_deviation: 0.08,
        annual_risk_free_rate: 0,
        observation_duration_days: 40,
        sample_count: 40,
        source_interval_count: 41,
        source_history_truncated: false,
        source_scope: 'pm_internal_flat_cash_only',
        capital_basis: 'opening_cash_total_usd',
        annualisation: {
          calendar_days_per_year: 365.2425,
          interval_milliseconds: 86_400_000,
          serial_correlation: 'newey_west_bartlett',
        },
        confidence: {
          level: 0.95,
          method: 'normal_approximation_hac',
          annualised_excess_return_low: -0.05,
          annualised_excess_return_high: 0.15,
        },
        rolling: {
          7: { status: 'available', annualised_sharpe: 0.8, sample_count: 7 },
        },
      },
    };
    const html = renderToStaticMarkup(createElement(Panel, { state }));
    assert.match(html, /Risk-adjusted performance/);
    assert.match(html, /Annualised Sharpe[\s\S]*?1\.250/);
    assert.match(html, /Maximum drawdown[\s\S]*?10\.00%/);
    assert.match(html, /40 periods · 41 source intervals/);
    assert.match(html, /40\.00 observed days · full persisted source history/);
    assert.match(html, /Scope: pm_internal_flat_cash_only/);
    assert.match(html, /independent reconciliation is not asserted/);
    assert.match(html, /No strategy, Scout, exchange or symbol attribution/);
    assert.match(html, /365\.2425 calendar days\/year/);
    assert.match(html, /95\.0% normal_approximation_hac/);
    assert.match(html, /annualised excess return -5\.00% to 15\.00%/);
    assert.match(html, /Rolling 7\/30\/90-day metrics/);
  });

  it('shows complete returns only when the PM interval declares return completeness', () => {
    const state: PortfolioReconciliationState = {
      loading: false,
      stale: false,
      dataStatus: 'available',
      tab: 'intervals',
      intervalFilter: 'all',
      snapshot: {
        captured_at_ms: 1_800_000_000_100,
        account: { equity_available: true, equity: 9_985.43 },
      },
      intervalCoverage: 'pm_internal_complete',
      intervals: [1, 2].map((index) => ({
        raw: { evidence_id: `complete-${index}` },
        evidenceId: `complete-${index}`,
        endMs: 1_800_000_000_000 + index,
        completeness: 'complete' as const,
        independentStatus: 'not_evaluated' as const,
        rawEquityUsd: 1_000 + index * 2.5,
        returnPercent: 0.25,
        netPnlUsd: 2.5,
        reasons: [],
      })),
      truncated: false,
      allocation: null,
      refreshedAtMs: 1_800_000_000_000,
    };
    const html = renderToStaticMarkup(createElement(Panel, { state }));
    assert.match(html, /complete-1/);
    assert.match(html, /Raw portfolio equity in USD/);
    assert.match(html, /Portfolio equity in USD/);
    assert.match(html, /current account snapshot \$9,985\.43/);
    assert.match(html, /No missing history is interpolated/);
    assert.match(html, /0\.2500%/);
    assert.match(
      html,
      /Independent comparison requires authoritative execution/,
    );
  });

  it('renders per-currency opening cash, separate contributions, and sourced opening/closing FX', () => {
    const state: PortfolioReconciliationState = {
      loading: false,
      stale: false,
      dataStatus: 'available',
      tab: 'balances',
      intervalFilter: 'all',
      snapshot: null,
      intervalCoverage: 'complete',
      intervals: [
        {
          raw: {
            opening_cash_balances_by_currency: { EUR: 10 },
            external_contributions_by_currency: { EUR: 2 },
            cash_balances_by_currency: { EUR: 12 },
            opening_cash_value_usd_by_currency: { EUR: 11 },
            closing_cash_value_usd_by_currency: { EUR: 13.2 },
            opening_fx_rates_usd_by_currency: { EUR: 1.1 },
            opening_fx_rates_updated_at_by_currency: {
              EUR: 1_800_000_000_000,
            },
            closing_fx_rates_usd_by_currency: { EUR: 1.1 },
            closing_fx_rates_updated_at_by_currency: {
              EUR: 1_800_000_000_000,
            },
            external_contribution_events: [{ contribution_id: 'topup-1' }],
            cash_movements_by_currency: { EUR: 2 },
          },
          evidenceId: 'interval-balance-1',
          endMs: 1_800_000_001_000,
          completeness: 'complete',
          independentStatus: 'not_evaluated',
          returnPercent: 0.1,
          netPnlUsd: 1,
          reasons: [],
        },
      ],
      truncated: false,
      allocation: null,
      refreshedAtMs: 1_800_000_001_000,
    };
    const html = renderToStaticMarkup(createElement(Panel, { state }));
    assert.match(html, /Opening cash/);
    assert.match(html, /External contributions/);
    assert.match(html, /Closing cash/);
    assert.match(html, /Opening USD value/);
    assert.match(html, /Closing USD value/);
    assert.match(html, /Opening FX rate/);
    assert.match(html, /Opening FX as of/);
    assert.match(html, /Closing FX rate/);
    assert.match(html, /FX age at interval end/);
    assert.match(html, /Contribution events[\s\S]*?1/);
  });
});
