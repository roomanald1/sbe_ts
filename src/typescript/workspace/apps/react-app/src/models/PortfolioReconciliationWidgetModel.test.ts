import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  financialSnapshotValue,
  PortfolioReconciliationWidgetModel,
  projectPortfolioIntervals,
  visiblePortfolioIntervals,
} from './PortfolioReconciliationWidgetModel';
import { setUiReadRequesterForTests } from '../ui_read_api';

function response(value: unknown, status = 200): Response {
  return new Response(JSON.stringify(value), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

describe('PortfolioReconciliationWidgetModel', () => {
  it('sends persisted portfolio risk reads to the UI Read Service', async () => {
    const originalFetch = globalThis.fetch;
    const positionPaths: string[] = [];
    const uiReadPaths: string[] = [];
    globalThis.fetch = (async (input) => {
      const path = String(input);
      positionPaths.push(path);
      if (path.includes('financial-snapshot'))
        return response({ account: { cash: 0 } });
      return response({
        coverage: 'no_durable_checkpoint',
        truncated: false,
        intervals: [],
      });
    }) as typeof fetch;
    setUiReadRequesterForTests(async (url) => {
      uiReadPaths.push(url);
      return response({
        schema_version: 1,
        metrics: { sharpe_ratio: null },
        source_interval_count: 0,
        source_history_truncated: false,
        independent_reconciliation: 'unavailable',
      });
    });
    try {
      const model = new PortfolioReconciliationWidgetModel();
      await model.refresh();
      assert.deepEqual(uiReadPaths, [
        '/api/ui/v1/position-management/portfolio-risk-metrics',
      ]);
      assert.equal(
        positionPaths.some((path) =>
          path.startsWith('/api/ui/v1/position-management/'),
        ),
        false,
      );
      assert.equal(model.state$.value.riskMetrics?.sharpe_ratio, null);
      model.stop();
    } finally {
      globalThis.fetch = originalFetch;
      setUiReadRequesterForTests();
    }
  });

  it('preserves explicit zero and does not turn absent snapshot fields into zero', async () => {
    const requestedPaths: string[] = [];
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      requestedPaths.push(path);
      return path.includes('financial-snapshot')
        ? response({ account: { cash: 0, fees_paid: 0 }, captured_at_ms: 5 })
        : response({
            coverage: 'no_durable_checkpoint',
            truncated: false,
            intervals: [],
          });
    });
    await model.refresh();
    assert.ok(requestedPaths.includes('/positions/financial-snapshot'));
    assert.ok(
      requestedPaths.includes(
        '/positions/portfolio-evidence/intervals?latest=true&limit=250',
      ),
    );
    assert.ok(
      requestedPaths.includes(
        '/api/ui/v1/position-management/portfolio-risk-metrics',
      ),
    );
    assert.ok(
      !requestedPaths.includes('/positions/portfolio-evidence/risk-metrics'),
    );
    assert.equal(
      financialSnapshotValue(model.state$.value.snapshot, 'account', 'cash'),
      0,
    );
    assert.equal(
      financialSnapshotValue(model.state$.value.snapshot, 'account', 'equity'),
      undefined,
    );
    assert.equal(model.state$.value.intervalCoverage, 'no_durable_checkpoint');
    model.stop();
  });

  it('reloads durable interval history without treating transient snapshots as equity history', async () => {
    let capturedAtMs = 10;
    const fetcher = async (path: string) =>
      path.includes('financial-snapshot')
        ? response({
            captured_at_ms: capturedAtMs,
            ledger_snapshot_key: `pm-ledger-v1:${capturedAtMs}`,
            account: { equity_available: true, equity: 10_000 - capturedAtMs },
          })
        : response({
            coverage: 'pm_internal_complete',
            truncated: false,
            intervals: [
              {
                evidence_id: 'durable-interval-1',
                interval_end_utc_ms: 5,
                interval_start_utc_ms: 0,
                complete: true,
                open_position_valuation_complete: true,
                all_symbols_covered: true,
                closing_cash_total_usd: 10_000,
                position_valuations: [],
              },
            ],
          });

    const beforeRestart = new PortfolioReconciliationWidgetModel(fetcher);
    await beforeRestart.refresh();
    beforeRestart.stop();

    capturedAtMs = 20;
    const afterRestart = new PortfolioReconciliationWidgetModel(fetcher);
    await afterRestart.refresh();
    assert.equal(
      afterRestart.state$.value.intervals[0]?.evidenceId,
      'durable-interval-1',
    );
    assert.equal(
      financialSnapshotValue(
        afterRestart.state$.value.snapshot,
        'account',
        'equity',
      ),
      9_980,
    );
    assert.equal('equitySnapshots' in afterRestart.state$.value, false);
    afterRestart.stop();
  });

  it('follows interval cursors until complete history is returned', async () => {
    const requestedPaths: string[] = [];
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      requestedPaths.push(path);
      if (path.includes('financial-snapshot'))
        return response({ account: { cash: 1 } });
      if (path.includes('after_cursor=300'))
        return response({
          coverage: 'truncated',
          truncated: true,
          next_cursor: 200,
          intervals: [{ evidence_id: 'second' }],
        });
      if (path.includes('after_cursor=200'))
        return response({
          coverage: 'pm_internal_complete',
          truncated: false,
          next_cursor: 100,
          intervals: [{ evidence_id: 'third' }],
        });
      return response({
        coverage: 'truncated',
        truncated: true,
        next_cursor: 300,
        intervals: [{ evidence_id: 'first' }],
      });
    });
    await model.refresh();
    assert.equal(requestedPaths.length, 5);
    assert.ok(
      requestedPaths.includes(
        '/positions/portfolio-evidence/intervals?latest=true&limit=250&after_cursor=300',
      ),
    );
    assert.ok(
      requestedPaths.includes(
        '/positions/portfolio-evidence/intervals?latest=true&limit=250&after_cursor=200',
      ),
    );
    assert.deepEqual(
      model.state$.value.intervals.map(({ evidenceId }) => evidenceId),
      ['first', 'second', 'third'],
    );
    assert.equal(model.state$.value.intervalCoverage, 'pm_internal_complete');
    assert.equal(model.state$.value.truncated, false);
    assert.equal(model.state$.value.dataStatus, 'available');
    model.stop();
  });

  it('keeps authoritative PM risk metrics and source assumptions separate', async () => {
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      if (path.includes('financial-snapshot'))
        return response({ account: { cash: 1000 } });
      if (path.includes('/intervals'))
        return response({
          coverage: 'pm_internal_complete',
          truncated: false,
          intervals: [],
        });
      return response({
        schema_version: 1,
        source_interval_count: 5,
        source_history_truncated: false,
        independent_reconciliation: 'not_asserted_by_pm_interval_contract',
        metrics: {
          status: 'available',
          annualised_sharpe: 1.25,
          sample_count: 5,
          population: 'pm_portfolio',
          source_scope: 'pm_internal_flat_cash_only',
        },
      });
    });
    await model.refresh();
    assert.equal(model.state$.value.riskMetrics?.annualised_sharpe, 1.25);
    assert.equal(model.state$.value.riskMetrics?.population, 'pm_portfolio');
    assert.equal(
      model.state$.value.riskMetrics?.independent_reconciliation,
      'not_asserted_by_pm_interval_contract',
    );
    assert.equal(model.state$.value.riskMetricsError, undefined);
    model.stop();
  });

  it('retains accumulated intervals and partial status when a continuation fails', async () => {
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      if (path.includes('financial-snapshot'))
        return response({ account: { cash: 1 } });
      if (path.includes('after_cursor=250')) return response({}, 503);
      return response({
        coverage: 'truncated',
        truncated: true,
        next_cursor: 250,
        intervals: [{ evidence_id: 'first' }],
      });
    });
    await model.refresh();
    assert.deepEqual(
      model.state$.value.intervals.map(({ evidenceId }) => evidenceId),
      ['first'],
    );
    assert.equal(model.state$.value.truncated, true);
    assert.equal(model.state$.value.dataStatus, 'partial');
    assert.match(model.state$.value.intervalError ?? '', /503/);
    model.stop();
  });

  it('keeps PM completeness separate from independent reconciliation and contribution-adjusted returns', () => {
    const result = projectPortfolioIntervals({
      coverage: 'pm_internal_complete',
      truncated: false,
      intervals: [
        {
          evidence_id: 'interval-1',
          interval_end_utc_ms: 10,
          complete: true,
          valuation_status: 'complete',
          open_position_valuation_complete: true,
          all_symbols_covered: true,
          closing_cash_total_usd: 10_000,
          position_valuations: [],
          portfolio_return_complete: true,
          flat_cash_period_return_pct: 0,
          flat_cash_period_net_pnl_usd: 0,
          independent_execution_ledger_reconciled: false,
          quantitative_eligibility:
            'blocked_pending_independent_reconciliation',
          external_contribution_events: [{ contribution_id: 'capital-1' }],
        },
      ],
    });
    assert.equal(result.intervals[0].completeness, 'complete');
    assert.equal(result.intervals[0].independentStatus, 'not_evaluated');
    assert.equal(result.intervals[0].returnPercent, 0);
    assert.equal(result.intervals[0].netPnlUsd, 0);
    assert.equal(result.intervals[0].rawEquityUsd, 10_000);
    assert.equal(result.intervals[0].evidenceId, 'interval-1');
  });

  it('does not infer returns for incomplete intervals or treat match probes as evidence rows', () => {
    const result = projectPortfolioIntervals({
      coverage: 'incomplete_or_unknown',
      intervals: [
        {
          evidence_id: 'interval-incomplete',
          complete: false,
          open_position_valuation_complete: false,
          all_symbols_covered: false,
          closing_cash_total_usd: 10_000,
          position_valuations: [],
          portfolio_return_complete: false,
          flat_cash_period_return_pct: 4.2,
          flat_cash_period_net_pnl_usd: 8,
          completeness_reasons: ['missing_external_evidence'],
          provenance: ['PM ledger interval'],
        },
      ],
    });
    assert.equal(result.intervals[0].returnPercent, null);
    assert.equal(result.intervals[0].netPnlUsd, null);
    assert.equal(result.intervals[0].rawEquityUsd, null);
    assert.equal(result.intervals[0].independentStatus, 'unavailable');
    assert.equal(result.intervals.length, 1);
    assert.equal(result.intervals[0].raw.execution_origin, undefined);
  });

  it('exposes an unavailable legacy interval contract instead of fabricating empty coverage', () => {
    assert.deepEqual(projectPortfolioIntervals({ intervals: null }), {
      coverage: null,
      intervals: [],
      truncated: null,
    });
  });

  it('owns per-instance interval navigation and status filtering', () => {
    const model = new PortfolioReconciliationWidgetModel(async () =>
      response({}),
    );
    const other = new PortfolioReconciliationWidgetModel(async () =>
      response({}),
    );
    model.state$.next({
      ...model.state$.value,
      intervals: [
        {
          raw: {},
          evidenceId: 'complete',
          endMs: 1,
          completeness: 'complete',
          independentStatus: 'complete',
          returnPercent: 0,
          netPnlUsd: 0,
          reasons: [],
        },
        {
          raw: {},
          evidenceId: 'incomplete',
          endMs: 2,
          completeness: 'incomplete',
          independentStatus: 'unavailable',
          returnPercent: null,
          netPnlUsd: null,
          reasons: ['missing source'],
        },
      ],
    });
    model.setTab('balances');
    assert.equal(model.state$.value.tab, 'balances');
    model.setTab('intervals');
    model.setIntervalFilter('complete');
    assert.equal(model.state$.value.tab, 'intervals');
    assert.equal(
      visiblePortfolioIntervals(model.state$.value)
        .map(({ evidenceId }) => evidenceId)
        .join(','),
      'complete',
    );
    assert.equal(other.state$.value.tab, 'summary');
    assert.equal(other.state$.value.intervalFilter, 'all');
    model.stop();
    other.stop();
  });

  it('keeps the last authoritative snapshot visible as stale when refresh fails', async () => {
    let fail = false;
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      if (fail) return response({}, 503);
      return path.includes('financial-snapshot')
        ? response({ account: { cash: 7 } })
        : response({ coverage: 'partial', intervals: [], truncated: false });
    });
    await model.refresh();
    assert.equal(model.state$.value.dataStatus, 'available');
    fail = true;
    await model.refresh();
    assert.equal(
      model.state$.value.snapshot?.account &&
        (model.state$.value.snapshot.account as { cash: number }).cash,
      7,
    );
    assert.equal(model.state$.value.stale, true);
    assert.equal(model.state$.value.dataStatus, 'partial');
    assert.match(
      model.state$.value.error ?? '',
      /Financial snapshot unavailable/,
    );
    model.stop();
  });

  it('keeps the account snapshot and marks partial coverage when interval retrieval fails', async () => {
    const model = new PortfolioReconciliationWidgetModel(async (path) => {
      if (path.includes('financial-snapshot'))
        return response({ account: { cash: 12 } });
      throw new Error('interval source disconnected');
    });
    await model.refresh();
    assert.equal(
      (model.state$.value.snapshot?.account as { cash: number }).cash,
      12,
    );
    assert.equal(model.state$.value.dataStatus, 'partial');
    assert.match(
      model.state$.value.intervalError ?? '',
      /interval source disconnected/,
    );
    model.stop();
  });

  it('fences a late response after widget disposal', async () => {
    let resolveSnapshot!: (value: Response) => void;
    const model = new PortfolioReconciliationWidgetModel((path) =>
      path.includes('financial-snapshot')
        ? new Promise((resolve) => {
            resolveSnapshot = resolve;
          })
        : Promise.resolve(response({ coverage: 'partial', intervals: [] })),
    );
    const refresh = model.refresh();
    model.stop();
    resolveSnapshot(response({ account: { cash: 999 } }));
    await refresh;
    assert.equal(model.state$.value.snapshot, null);
    assert.equal(model.state$.value.dataStatus, 'inactive');
  });
});
