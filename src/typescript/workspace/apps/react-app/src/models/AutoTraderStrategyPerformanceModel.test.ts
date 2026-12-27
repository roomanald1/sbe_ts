import assert from 'node:assert/strict';
import test from 'node:test';
import { BehaviorSubject } from 'rxjs';
import {
  AutoTraderStrategyPerformanceModel,
  isValidatedWalkForwardProfile,
  projectWalkForwardProfileRows,
  projectStrategyCoverageByStrategy,
  projectStrategyCoverageHeatmap,
  projectStrategyOutcomeCoverage,
  projectStrategyOutcomeHistory,
  projectAuditPerformanceMetrics,
  projectAuditPerformanceByStrategy,
  projectClosedLedgerPerformanceByStrategy,
  projectScoutOutcomeCounts,
  projectStrategyPerformanceOutcomeWindow,
  STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS,
  type StrategyPerformanceSources,
  type StrategyPerformanceStorage,
  summarizeStrategyOutcomeEvidence,
} from './AutoTraderStrategyPerformanceModel';
import type { AutoTraderOutcome } from './AutoTraderOutcomesModel';

const outcome = (
  source: AutoTraderOutcome['source'],
  status: AutoTraderOutcome['status'] = 'Closed',
): AutoTraderOutcome => ({ source, status }) as AutoTraderOutcome;

const closedAuditOutcome = (
  rowId: string,
  closedAt?: number,
  status: AutoTraderOutcome['status'] = 'Closed',
) => ({ rowId, status, closedAt, source: 'unknown' }) as AutoTraderOutcome;

test('summarizes only closed audited rows and keeps source cohorts separate', () => {
  const summary = summarizeStrategyOutcomeEvidence([
    outcome('strict'),
    outcome('exploratory'),
    outcome('scout'),
    outcome('paper-carry'),
    outcome('unknown'),
    outcome('strict', 'Open'),
  ]);

  assert.deepEqual(summary, {
    auditClosedRows: 5,
    strictRows: 1,
    exploratoryRows: 1,
    scoutRows: 1,
    paperCarryRows: 1,
    unknownSourceRows: 1,
    independentReconciliation: 'not-provided-by-outcomes-contract',
  });
});

test('empty outcomes remain zero evidence and never imply reconciliation', () => {
  assert.deepEqual(summarizeStrategyOutcomeEvidence([]), {
    auditClosedRows: 0,
    strictRows: 0,
    exploratoryRows: 0,
    scoutRows: 0,
    paperCarryRows: 0,
    unknownSourceRows: 0,
    independentReconciliation: 'not-provided-by-outcomes-contract',
  });
});

test('audit performance uses only finite net outcomes and keeps missing evidence visible', () => {
  const rows = [
    {
      ...closedAuditOutcome('win'),
      strategy: 'momentum',
      netPnlUsd: 12,
      pnlQuoteCurrency: 'USD',
      quoteUsdRate: 1,
      initialRiskEvidence: {
        eligibleForRMultiple: true,
        quoteAmount: 20,
        quoteCurrency: 'USD',
      },
    },
    {
      ...closedAuditOutcome('loss'),
      strategy: 'momentum',
      netPnlUsd: -4,
      pnlQuoteCurrency: 'USD',
      quoteUsdRate: 1,
      initialRiskEvidence: {
        eligibleForRMultiple: true,
        quoteAmount: 20,
        quoteCurrency: 'USD',
      },
    },
    { ...closedAuditOutcome('flat'), strategy: 'momentum', netPnlUsd: 0 },
    { ...closedAuditOutcome('missing'), strategy: 'momentum' },
    {
      ...closedAuditOutcome('open', undefined, 'Open'),
      strategy: 'momentum',
      netPnlUsd: 99,
    },
  ] as AutoTraderOutcome[];
  const metrics = projectAuditPerformanceMetrics(rows);
  assert.deepEqual(
    { ...metrics, averageR: null },
    {
      outcomeCount: 3,
      missingNetPnlCount: 1,
      netPnlUsd: 8,
      wins: 1,
      losses: 1,
      breakeven: 1,
      decisiveCount: 2,
      winRate: 1 / 2,
      profitFactor: 3,
      payoff: 3,
      averageR: null,
      riskSampleCount: 2,
    },
  );
  assert.ok(Math.abs((metrics.averageR ?? 0) - 0.2) < 1e-12);
  assert.deepEqual(
    projectAuditPerformanceByStrategy(rows).map((row) => ({
      strategy: row.strategy,
      closedAuditRows: row.closedAuditRows,
      netPnlUsd: row.metrics.netPnlUsd,
    })),
    [{ strategy: 'momentum', closedAuditRows: 4, netPnlUsd: 8 }],
  );
});

test('loss-only cohorts report zero win rate and zero payoff instead of a blank', () => {
  const metrics = projectAuditPerformanceMetrics([
    { ...closedAuditOutcome('loss-a'), netPnlUsd: -2 },
    { ...closedAuditOutcome('loss-b'), netPnlUsd: -1 },
  ] as AutoTraderOutcome[]);
  assert.equal(metrics.winRate, 0);
  assert.equal(metrics.profitFactor, 0);
  assert.equal(metrics.payoff, 0);
});

test('closed ledger performance sums only canonical summary rows and keeps missing P&L unknown', () => {
  const rows = [
    {
      ...closedAuditOutcome('summary-a'),
      strategy: 'momentum',
      netPnlUsd: 4.25,
    },
    {
      ...closedAuditOutcome('ledger-trade:fill-a'),
      strategy: 'momentum',
      netPnlUsd: null,
    },
    {
      ...closedAuditOutcome('summary-b'),
      strategy: 'mean-reversion',
      netPnlUsd: null,
    },
  ] as AutoTraderOutcome[];

  assert.deepEqual(
    projectClosedLedgerPerformanceByStrategy(rows, ['momentum', 'carry']).map(
      ({ strategy, closedRows, missingNetPnlRows, netPnlUsd }) => ({
        strategy,
        closedRows,
        missingNetPnlRows,
        netPnlUsd,
      }),
    ),
    [
      {
        strategy: 'carry',
        closedRows: 0,
        missingNetPnlRows: 0,
        netPnlUsd: null,
      },
      {
        strategy: 'mean-reversion',
        closedRows: 1,
        missingNetPnlRows: 1,
        netPnlUsd: null,
      },
      {
        strategy: 'momentum',
        closedRows: 1,
        missingNetPnlRows: 0,
        netPnlUsd: 4.25,
      },
    ],
  );
});

test('unavailable financial metrics name their missing authoritative evidence', () => {
  assert.match(
    STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.reconciledNetPnl,
    /independent closed-trade reconciliation.*entry and exit fills and fee schedules/,
  );
  assert.match(
    STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.winRate,
    /reconciled net outcome classifications/,
  );
  assert.match(
    STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.profitFactor,
    /reconciled net profit and loss totals with execution costs/,
  );
  assert.match(
    STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.expectancyR,
    /source-backed initial risk denominator/,
  );
  assert.match(
    STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.effectiveSampleSize,
    /independence and correlation validation certificate/,
  );
});

test('performance time windows use close timestamps and expose omitted timestamp rows', () => {
  const now = 1_800_000_000_000;
  const rows = [
    closedAuditOutcome('recent', now - 24 * 60 * 60 * 1_000),
    closedAuditOutcome('old', now - 8 * 24 * 60 * 60 * 1_000),
    closedAuditOutcome('unknown-time'),
    closedAuditOutcome('open', now - 1_000, 'Open'),
  ];
  const week = projectStrategyPerformanceOutcomeWindow(rows, '7d', now);
  assert.deepEqual(
    week.rows.map(({ rowId }) => rowId),
    ['recent'],
  );
  assert.equal(week.missingCloseTimestampRows, 1);
  const all = projectStrategyPerformanceOutcomeWindow(rows, 'all', now);
  assert.deepEqual(
    all.rows.map(({ rowId }) => rowId),
    ['recent', 'old', 'unknown-time'],
  );
  assert.equal(all.missingCloseTimestampRows, 1);
});

test('90 day, UTC year-to-date and custom date windows use closed-trade close times', () => {
  const now = Date.UTC(2026, 5, 15, 12);
  const rows = [
    closedAuditOutcome('today', Date.UTC(2026, 5, 15, 11)),
    closedAuditOutcome('year-start', Date.UTC(2026, 0, 1)),
    closedAuditOutcome('prior-year', Date.UTC(2025, 11, 31, 23, 59)),
    closedAuditOutcome('outside-custom', Date.UTC(2026, 4, 31, 23, 59)),
    closedAuditOutcome('ninety-day-boundary', now - 90 * 86_400_000),
    closedAuditOutcome('before-ninety-day-boundary', now - 90 * 86_400_000 - 1),
    closedAuditOutcome('future', now + 1),
    closedAuditOutcome('open', Date.UTC(2026, 5, 14), 'Open'),
  ];

  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, '90d', now).rows.map(
      ({ rowId }) => rowId,
    ),
    ['today', 'outside-custom', 'ninety-day-boundary'],
  );
  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, 'ytd', now).rows.map(
      ({ rowId }) => rowId,
    ),
    [
      'today',
      'year-start',
      'outside-custom',
      'ninety-day-boundary',
      'before-ninety-day-boundary',
    ],
  );
  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, 'custom', now, {
      from: '2026-06-01',
      through: '2026-06-15',
    }).rows.map(({ rowId }) => rowId),
    ['today'],
  );
  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, 'custom', now, {
      from: '2026-06-16',
      through: '2026-06-15',
    }).rows,
    [],
  );
  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, 'custom', now, {
      from: '2026-06-16',
      through: '2026-06-30',
    }).rows,
    [],
  );
  assert.deepEqual(
    projectStrategyPerformanceOutcomeWindow(rows, 'custom', now).rows,
    [],
  );
});

test('coverage projection groups only closed audit rows and preserves source classification', () => {
  const rows = [
    {
      ...outcome('strict'),
      rowId: 'strict',
      strategy: 'momentum',
      symbol: 'BTC-USDT',
      closedAt: 10,
    },
    {
      ...outcome('exploratory'),
      rowId: 'explore',
      strategy: 'momentum',
      symbol: 'BTC-USDT',
      closedAt: 20,
    },
    {
      ...outcome('scout'),
      rowId: 'scout',
      strategy: 'flow',
      symbol: 'ETH-USDT',
      closedAt: 15,
    },
    {
      ...outcome('strict', 'Open'),
      rowId: 'open',
      strategy: 'momentum',
      symbol: 'BTC-USDT',
      closedAt: 30,
    },
  ] as AutoTraderOutcome[];
  assert.deepEqual(projectStrategyOutcomeCoverage(rows), [
    {
      strategy: 'flow',
      symbol: 'ETH-USDT',
      closedAuditRows: 1,
      strictRows: 0,
      exploratoryRows: 0,
      scoutRows: 1,
      carryRows: 0,
      unknownRows: 0,
      latestClosedAt: 15,
    },
    {
      strategy: 'momentum',
      symbol: 'BTC-USDT',
      closedAuditRows: 2,
      strictRows: 1,
      exploratoryRows: 1,
      scoutRows: 0,
      carryRows: 0,
      unknownRows: 0,
      latestClosedAt: 20,
    },
  ]);
  const coverage = projectStrategyOutcomeCoverage(rows);
  assert.deepEqual(projectStrategyCoverageByStrategy(coverage), [
    { strategy: 'flow', closedAuditRows: 1 },
    { strategy: 'momentum', closedAuditRows: 2 },
  ]);
  assert.deepEqual(projectStrategyCoverageHeatmap(coverage), {
    symbols: ['BTC-USDT', 'ETH-USDT'],
    rows: [
      {
        strategy: 'flow',
        cells: [
          { symbol: 'BTC-USDT', closedAuditRows: 0, intensity: 0 },
          { symbol: 'ETH-USDT', closedAuditRows: 1, intensity: 3 },
        ],
      },
      {
        strategy: 'momentum',
        cells: [
          { symbol: 'BTC-USDT', closedAuditRows: 2, intensity: 5 },
          { symbol: 'ETH-USDT', closedAuditRows: 0, intensity: 0 },
        ],
      },
    ],
  });
  assert.deepEqual(
    projectStrategyOutcomeHistory(rows, 1).map((row) => row.rowId),
    [rows[1].rowId],
  );
});

test('walk-forward validation does not promote incomplete or missing evidence', () => {
  assert.equal(isValidatedWalkForwardProfile(undefined), null);
  assert.equal(
    isValidatedWalkForwardProfile({
      sampleCount: 100,
      lastSampleTimestampMs: 10,
      finalHoldoutStatus: 'validated',
      historyCoverage: 'complete',
      costCoverage: 'complete',
      searchFamilyCoverage: 'complete',
      oosFoldCount: 3,
      effectiveSampleSize: 20,
    }),
    true,
  );
  assert.equal(
    isValidatedWalkForwardProfile({
      sampleCount: 100,
      lastSampleTimestampMs: 10,
      finalHoldoutStatus: 'validated',
      historyCoverage: 'complete',
      costCoverage: 'partial',
      searchFamilyCoverage: 'complete',
      oosFoldCount: 3,
      effectiveSampleSize: 20,
    }),
    false,
  );
});

test('Scout evidence remains separated as raw counts with no inferred gains', () => {
  assert.deepEqual(
    projectScoutOutcomeCounts([
      { strategy: 'zeta', count: 3, positive: 1 },
      { strategy: 'alpha', count: 2, positive: 2 },
      { strategy: 'invalid', count: Number.NaN, positive: 4 },
    ]),
    [
      { strategy: 'alpha', outcomes: 2, positiveOutcomes: 2 },
      { strategy: 'zeta', outcomes: 3, positiveOutcomes: 1 },
    ],
  );
});

test('projects walk-forward rows from declared profile evidence and preserves missing values', () => {
  const rows = projectWalkForwardProfileRows([
    {
      symbol: 'BTC-USDT',
      strategy: 'live-momentum',
      learning_samples: 0,
      realized_pnl: 0,
      parameters: [],
      walk_forward_evidence: {
        sampleCount: 37,
        positiveNetRate: 0.6,
        averageNetReturnPercent: 0.12,
        expectancyCiLowPercent: 0.04,
        expectancyCiHighPercent: 0.18,
        effectiveSampleSize: 24.5,
        windowCount: 8,
        maxDrawdownPercent: -2.1,
        downsideLossPercent: -0.4,
        lastSampleTimestampMs: 1_800_000_000_000,
      },
    },
    {
      symbol: 'ETH-USDT',
      strategy: 'live-momentum',
      learning_samples: 0,
      realized_pnl: 0,
      parameters: [],
      walk_forward_evidence: null,
    },
  ]);

  assert.equal(rows[0].samples, 37);
  assert.equal(rows[0].winRate, 0.6);
  assert.equal(rows[0].averageNet, 0.12);
  assert.equal(rows[0].expectancyCiLowPercent, 0.04);
  assert.equal(rows[1].samples, null);
  assert.equal(rows[1].winRate, null);
});

type FakeSource<T> = {
  state$: BehaviorSubject<T>;
  starts: number;
  stops: number;
  refreshes: number;
  start: () => void;
  stop: () => void;
  refresh: () => Promise<void>;
  retry: () => void;
};

function source<T>(initial: T): FakeSource<T> {
  return {
    state$: new BehaviorSubject(initial),
    starts: 0,
    stops: 0,
    refreshes: 0,
    start() {
      this.starts += 1;
    },
    stop() {
      this.stops += 1;
    },
    async refresh() {
      this.refreshes += 1;
    },
    retry() {
      this.refreshes += 1;
    },
  };
}

function memoryStorage(): StrategyPerformanceStorage & {
  values: Map<string, string>;
} {
  const values = new Map<string, string>();
  return {
    values,
    getItem(key) {
      return values.get(key) ?? null;
    },
    setItem(key, value) {
      values.set(key, value);
    },
  };
}

function createModel(
  instance: string,
  storage: StrategyPerformanceStorage = memoryStorage(),
  now: () => number = Date.now,
) {
  const sources = {
    outcomes: source({ loading: true, rows: [] as unknown[] }),
    settings: source({ strategies: [] as unknown[] }),
    scout: source({ loading: true, learningOutcomes: [] as unknown[] }),
  };
  const performanceSources: StrategyPerformanceSources = {
    ...sources,
    refresh: async () => {
      await Promise.all([
        sources.outcomes.refresh(),
        sources.settings.refresh(),
      ]);
      sources.scout.retry();
    },
  } as unknown as StrategyPerformanceSources;
  const model = new AutoTraderStrategyPerformanceModel(
    performanceSources,
    instance,
    storage,
    now,
  );
  return { model, sources, storage };
}

test('model lifecycle owns source consumers, subscribes once, and restarts cleanly', () => {
  const { model, sources } = createModel('widget-a');
  assert.equal(model.state$.value.active, false);
  model.start();
  model.start();
  assert.deepEqual(
    Object.values(sources).map(({ starts }) => starts),
    [1, 1, 1],
  );
  sources.outcomes.state$.next({ loading: false, rows: ['new'] });
  assert.deepEqual(model.state$.value.outcomes.rows, ['new']);

  model.stop();
  model.stop();
  assert.equal(model.state$.value.active, false);
  assert.deepEqual(
    Object.values(sources).map(({ stops }) => stops),
    [1, 1, 1],
  );
  sources.outcomes.state$.next({ loading: false, rows: ['after-stop'] });
  assert.deepEqual(model.state$.value.outcomes.rows, ['new']);

  model.start();
  sources.outcomes.state$.next({ loading: false, rows: ['after-restart'] });
  assert.deepEqual(model.state$.value.outcomes.rows, ['after-restart']);
  assert.equal(sources.outcomes.starts, 2);
  model.dispose();
  assert.equal(sources.outcomes.stops, 2);
  assert.equal(model.state$.isStopped, true);
});

test('refresh command delegates to authoritative source models only while active', async () => {
  const { model, sources } = createModel('refresh');
  await model.refresh();
  assert.equal(sources.outcomes.refreshes, 0);
  model.start();
  await model.refresh();
  assert.deepEqual(
    Object.values(sources).map(({ refreshes }) => refreshes),
    [1, 1, 1],
  );
  model.stop();
  model.dispose();
});

test('filter and column settings persist independently per widget instance', () => {
  const storage = memoryStorage();
  const first = createModel('first', storage);
  const second = createModel('second', storage);
  first.model.setHideDisabledStrategies(true);
  first.model.setColumnGroupVisible('learning', false);
  assert.equal(first.model.state$.value.hideDisabledStrategies, true);
  assert.equal(first.model.state$.value.visibleColumnGroups.learning, false);
  assert.equal(second.model.state$.value.hideDisabledStrategies, false);
  assert.equal(second.model.state$.value.visibleColumnGroups.learning, true);

  const restored = createModel('first', storage);
  assert.equal(restored.model.state$.value.hideDisabledStrategies, true);
  assert.equal(restored.model.state$.value.visibleColumnGroups.learning, false);
  first.model.dispose();
  second.model.dispose();
  restored.model.dispose();
});

test('view tab selection belongs to the model lifecycle', () => {
  const { model } = createModel('view-state');
  assert.equal(model.state$.value.view, 'performance');
  model.setView('heatmap');
  assert.equal(model.state$.value.view, 'heatmap');
  model.setView('history');
  assert.equal(model.state$.value.view, 'history');
  model.setSourceView('scouts');
  assert.equal(model.state$.value.sourceView, 'scouts');
  model.dispose();
});

test('strategy detail and trade-ledger navigation stays isolated per widget', () => {
  const first = createModel('drilldown-first');
  const second = createModel('drilldown-second');
  first.model.openStrategyDetail('live-momentum');
  assert.equal(first.model.state$.value.view, 'detail');
  assert.equal(first.model.state$.value.selectedStrategy, 'live-momentum');
  assert.equal(second.model.state$.value.view, 'performance');
  assert.equal(second.model.state$.value.selectedStrategy, null);

  first.model.openStrategyTrades();
  assert.equal(first.model.state$.value.view, 'trades');
  first.model.setTradeLedgerPage(2);
  assert.equal(first.model.state$.value.tradeLedgerPage, 2);
  first.model.returnToStrategyDetail();
  assert.equal(first.model.state$.value.view, 'detail');
  assert.equal(first.model.state$.value.selectedStrategy, 'live-momentum');
  first.model.returnToCatalogue();
  assert.equal(first.model.state$.value.view, 'performance');
  assert.equal(first.model.state$.value.selectedStrategy, null);
  assert.equal(first.model.state$.value.tradeLedgerPage, 0);
  first.model.dispose();
  second.model.dispose();
});

test('performance period selection and filtered rows are per widget model', () => {
  const now = 1_800_000_000_000;
  const first = createModel('range-first', memoryStorage(), () => now);
  const second = createModel('range-second', memoryStorage(), () => now);
  first.sources.outcomes.state$.next({
    loading: false,
    rows: [
      closedAuditOutcome('recent', now - 24 * 60 * 60 * 1_000),
      closedAuditOutcome('old', now - 20 * 24 * 60 * 60 * 1_000),
      closedAuditOutcome('no-close-time'),
    ],
  });
  first.model.start();
  first.model.setPerformanceTimeRange('30d');
  assert.equal(first.model.state$.value.performanceTimeRange, '30d');
  assert.deepEqual(
    first.model.state$.value.performanceRows.map(({ rowId }) => rowId),
    ['recent', 'old'],
  );
  assert.equal(
    first.model.state$.value.performanceRowsMissingCloseTimestamp,
    1,
  );
  first.model.setPerformanceTimeRange('custom');
  assert.deepEqual(first.model.state$.value.performanceRows, []);
  const todayUtc = new Date(now).toISOString().slice(0, 10);
  const yesterdayUtc = new Date(now - 86_400_000).toISOString().slice(0, 10);
  first.model.setPerformanceCustomRange({
    from: yesterdayUtc,
    through: todayUtc,
  });
  assert.deepEqual(
    first.model.state$.value.performanceRows.map(({ rowId }) => rowId),
    ['recent'],
  );
  assert.deepEqual(second.model.state$.value.performanceCustomRange, {
    from: '',
    through: '',
  });
  assert.equal(second.model.state$.value.performanceTimeRange, '7d');
  assert.deepEqual(second.model.state$.value.performanceRows, []);
  first.model.dispose();
  second.model.dispose();
});

test('storage failures leave the view usable and expose the persistence error', () => {
  const storage: StrategyPerformanceStorage = {
    getItem: () => {
      throw new Error('read denied');
    },
    setItem: () => {
      throw new Error('write denied');
    },
  };
  const { model } = createModel('storage-error', storage);
  model.setHideDisabledStrategies(true);
  assert.equal(model.state$.value.hideDisabledStrategies, true);
  assert.equal(model.state$.value.error, 'write denied');
  model.dispose();
});
