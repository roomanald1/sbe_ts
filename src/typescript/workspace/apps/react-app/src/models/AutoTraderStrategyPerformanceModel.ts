import { BehaviorSubject, Subscription } from 'rxjs';
import type {
  AutoTraderModel,
  AutoTraderStrategyProfile,
} from './AutoTraderModel';
import type { AutoTraderOutcomesModel } from './AutoTraderOutcomesModel';
import type { AutoTraderScoutModel } from './AutoTraderScoutModel';
import type { AutoTraderOutcome } from './AutoTraderOutcomesModel';

/**
 * Describes the source coverage exposed by the canonical outcomes model.
 * It deliberately does not calculate financial performance or infer that an
 * audited outcome has passed independent reconciliation.
 */
export type StrategyOutcomeEvidenceSummary = {
  auditClosedRows: number;
  strictRows: number;
  exploratoryRows: number;
  scoutRows: number;
  paperCarryRows: number;
  unknownSourceRows: number;
  independentReconciliation: 'not-provided-by-outcomes-contract';
};

export function summarizeStrategyOutcomeEvidence(
  rows: readonly AutoTraderOutcome[],
): StrategyOutcomeEvidenceSummary {
  const summary: StrategyOutcomeEvidenceSummary = {
    auditClosedRows: 0,
    strictRows: 0,
    exploratoryRows: 0,
    scoutRows: 0,
    paperCarryRows: 0,
    unknownSourceRows: 0,
    independentReconciliation: 'not-provided-by-outcomes-contract',
  };
  for (const row of rows) {
    if (row.status !== 'Closed') continue;
    summary.auditClosedRows += 1;
    switch (row.source) {
      case 'strict':
        summary.strictRows += 1;
        break;
      case 'exploratory':
        summary.exploratoryRows += 1;
        break;
      case 'scout':
        summary.scoutRows += 1;
        break;
      case 'paper-carry':
        summary.paperCarryRows += 1;
        break;
      case 'unknown':
        summary.unknownSourceRows += 1;
        break;
    }
  }
  return summary;
}

export type WalkForwardProfileRow = {
  id: string;
  symbol: string;
  strategy: string;
  samples: number | null;
  winRate: number | null;
  averageNet: number | null;
  expectancyCiLowPercent: number | null;
  expectancyCiHighPercent: number | null;
  effectiveSamples: number | null;
  windows: number | null;
  maxDrawdown: number | null;
  meanDownside: number | null;
  lastSampleTimestampMs: number | null;
};

/**
 * Keeps walk-forward values source-backed and gives the table an independently
 * testable row projection. Missing profile evidence remains unavailable.
 */
export function projectWalkForwardProfileRows(
  profiles: readonly AutoTraderStrategyProfile[],
): WalkForwardProfileRow[] {
  return profiles.map((profile) => {
    const evidence = profile.walk_forward_evidence;
    return {
      id: `${profile.symbol}:${profile.strategy}`,
      symbol: profile.symbol,
      strategy: profile.strategy,
      samples: evidence?.sampleCount ?? null,
      winRate: evidence?.positiveNetRate ?? null,
      averageNet: evidence?.averageNetReturnPercent ?? null,
      expectancyCiLowPercent: evidence?.expectancyCiLowPercent ?? null,
      expectancyCiHighPercent: evidence?.expectancyCiHighPercent ?? null,
      effectiveSamples: evidence?.effectiveSampleSize ?? null,
      windows: evidence?.windowCount ?? null,
      maxDrawdown: evidence?.maxDrawdownPercent ?? null,
      meanDownside: evidence?.downsideLossPercent ?? null,
      lastSampleTimestampMs: evidence?.lastSampleTimestampMs ?? null,
    };
  });
}

export type StrategyPerformanceColumnGroup =
  | 'performance'
  | 'entryEvidence'
  | 'sample'
  | 'status'
  | 'profile'
  | 'learning';

export type StrategyPerformanceView =
  | 'performance'
  | 'heatmap'
  | 'history'
  | 'detail'
  | 'trades';
export type StrategyPerformanceSource = 'autotrader' | 'scouts';
export type StrategyPerformanceTimeRange =
  | '7d'
  | '30d'
  | '90d'
  | 'ytd'
  | 'custom'
  | 'all';
export type StrategyPerformanceCustomRange = {
  from: string;
  through: string;
};

export type StrategyPerformanceOutcomeWindow = {
  rows: AutoTraderOutcome[];
  missingCloseTimestampRows: number;
};

export const STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS = {
  rawScoutOutcomes:
    'Raw Scout observations are research outcomes, not AutoTrader trade records.',
  closedAuditRows:
    'Audit records count lifecycle rows; they do not establish independent closed trades.',
  reconciledNetPnl:
    'Missing an independent closed-trade reconciliation bound to exact entry and exit fills and fee schedules.',
  winRate:
    'Missing reconciled net outcome classifications; a closed audit status alone is not a win or loss.',
  profitFactor:
    'Missing complete reconciled net profit and loss totals with execution costs.',
  expectancyR:
    'Missing reconciled net outcomes and a source-backed initial risk denominator for each trade.',
  effectiveSampleSize:
    'Missing a source-bound independence and correlation validation certificate.',
  acceptedScoutGain:
    'Accepted Scout gains are not exposed by the current Scout outcomes summary.',
  scoutEffectiveSampleSize:
    'The Scout summary exposes raw counts, not independent effective sample size.',
  paperNetPnl:
    'Scout observations are simulations, not Paper executed and reconciled trades.',
} as const;

export function projectStrategyPerformanceOutcomeWindow(
  rows: readonly AutoTraderOutcome[],
  timeRange: StrategyPerformanceTimeRange,
  windowEndMs: number,
  customRange: StrategyPerformanceCustomRange = { from: '', through: '' },
): StrategyPerformanceOutcomeWindow {
  const closedRows = rows.filter((row) => row.status === 'Closed');
  let missingCloseTimestampRows = 0;
  const customStartMs = parseUtcDateInput(customRange.from);
  const customThroughMs = parseUtcDateInput(customRange.through);
  const validCustomRange =
    customStartMs !== undefined &&
    customThroughMs !== undefined &&
    customStartMs <= customThroughMs;
  const customEndMs =
    validCustomRange && customThroughMs !== undefined
      ? customThroughMs + 86_400_000 - 1
      : undefined;
  const ytdStartMs = Date.UTC(new Date(windowEndMs).getUTCFullYear(), 0, 1);
  const boundedRows = closedRows.filter((row) => {
    const closedAt = row.closedAt;
    if (
      typeof closedAt !== 'number' ||
      !Number.isFinite(closedAt) ||
      closedAt <= 0
    ) {
      missingCloseTimestampRows += 1;
      return timeRange === 'all';
    }
    if (timeRange === 'all') return true;
    if (timeRange === 'custom') {
      return (
        validCustomRange &&
        customStartMs !== undefined &&
        customEndMs !== undefined &&
        closedAt >= customStartMs &&
        closedAt <= Math.min(customEndMs, windowEndMs)
      );
    }
    if (timeRange === 'ytd')
      return closedAt >= ytdStartMs && closedAt <= windowEndMs;
    const durationMs =
      timeRange === '7d'
        ? 7 * 86_400_000
        : timeRange === '30d'
          ? 30 * 86_400_000
          : 90 * 86_400_000;
    return closedAt >= windowEndMs - durationMs && closedAt <= windowEndMs;
  });
  return { rows: boundedRows, missingCloseTimestampRows };
}

function parseUtcDateInput(value: string): number | undefined {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return undefined;
  const timestamp = Date.parse(`${value}T00:00:00.000Z`);
  if (!Number.isFinite(timestamp)) return undefined;
  return new Date(timestamp).toISOString().slice(0, 10) === value
    ? timestamp
    : undefined;
}

export type ScoutOutcomeCountRow = {
  strategy: string;
  outcomes: number;
  positiveOutcomes: number;
};

export function projectScoutOutcomeCounts(
  rows: readonly { strategy: string; count: number; positive: number }[],
): ScoutOutcomeCountRow[] {
  return rows
    .filter((row) => Number.isFinite(row.count) && row.count >= 0)
    .map((row) => ({
      strategy: row.strategy,
      outcomes: row.count,
      positiveOutcomes: Number.isFinite(row.positive) ? row.positive : 0,
    }))
    .sort((a, b) => a.strategy.localeCompare(b.strategy));
}

export type StrategyOutcomeCoverageRow = {
  strategy: string;
  symbol: string;
  closedAuditRows: number;
  strictRows: number;
  exploratoryRows: number;
  scoutRows: number;
  carryRows: number;
  unknownRows: number;
  latestClosedAt: number | null;
};

export type AuditPerformanceMetrics = {
  outcomeCount: number;
  missingNetPnlCount: number;
  netPnlUsd: number | null;
  wins: number;
  losses: number;
  breakeven: number;
  decisiveCount: number;
  winRate: number | null;
  profitFactor: number | null;
  payoff: number | null;
  averageR: number | null;
  riskSampleCount: number;
};

/** Descriptive metrics from audit-derived net outcomes; these are not an
 * independent reconciliation or a promotion-quality performance certificate. */
export function projectAuditPerformanceMetrics(
  rows: readonly AutoTraderOutcome[],
): AuditPerformanceMetrics {
  const closed = rows.filter((row) => row.status === 'Closed');
  const values = closed
    .map((row) => row.netPnlUsd)
    .filter(
      (value): value is number =>
        typeof value === 'number' && Number.isFinite(value),
    );
  const wins = values.filter((value) => value > 0);
  const losses = values.filter((value) => value < 0);
  const breakeven = values.length - wins.length - losses.length;
  const decisiveCount = wins.length + losses.length;
  const grossProfit = wins.reduce((sum, value) => sum + value, 0);
  const grossLoss = -losses.reduce((sum, value) => sum + value, 0);
  const rValues = closed.flatMap((row) => {
    const risk = row.initialRiskEvidence;
    if (
      typeof row.netPnlUsd !== 'number' ||
      !Number.isFinite(row.netPnlUsd) ||
      risk?.eligibleForRMultiple !== true ||
      typeof risk.quoteAmount !== 'number' ||
      !Number.isFinite(risk.quoteAmount) ||
      risk.quoteAmount <= 0 ||
      !risk.quoteCurrency ||
      risk.quoteCurrency.toUpperCase() !==
        row.pnlQuoteCurrency?.toUpperCase() ||
      typeof row.quoteUsdRate !== 'number' ||
      !Number.isFinite(row.quoteUsdRate) ||
      row.quoteUsdRate <= 0
    )
      return [];
    const riskUsd = risk.quoteAmount * row.quoteUsdRate;
    return Number.isFinite(riskUsd) && riskUsd > 0
      ? [row.netPnlUsd / riskUsd]
      : [];
  });
  return {
    outcomeCount: values.length,
    missingNetPnlCount: closed.length - values.length,
    netPnlUsd: values.length
      ? values.reduce((sum, value) => sum + value, 0)
      : null,
    wins: wins.length,
    losses: losses.length,
    breakeven,
    decisiveCount,
    winRate: decisiveCount ? wins.length / decisiveCount : null,
    profitFactor: grossLoss > 0 ? grossProfit / grossLoss : null,
    payoff:
      losses.length > 0 && wins.length === 0
        ? 0
        : wins.length > 0 && losses.length > 0
          ? grossProfit / wins.length / (grossLoss / losses.length)
          : null,
    averageR: rValues.length
      ? rValues.reduce((sum, value) => sum + value, 0) / rValues.length
      : null,
    riskSampleCount: rValues.length,
  };
}

export function projectAuditPerformanceByStrategy(
  rows: readonly AutoTraderOutcome[],
  strategyUniverse: readonly string[] = [],
): Array<{
  strategy: string;
  closedAuditRows: number;
  metrics: AuditPerformanceMetrics;
}> {
  const grouped = new Map<string, AutoTraderOutcome[]>();
  for (const row of rows) {
    if (row.status !== 'Closed') continue;
    const strategy = row.strategy || 'Unattributed';
    const cohort = grouped.get(strategy) ?? [];
    cohort.push(row);
    grouped.set(strategy, cohort);
  }
  return [...new Set([...strategyUniverse, ...grouped.keys()])]
    .map((strategy) => {
      const cohort = grouped.get(strategy) ?? [];
      return {
        strategy,
        closedAuditRows: cohort.length,
        metrics: projectAuditPerformanceMetrics(cohort),
      };
    })
    .sort((a, b) => a.strategy.localeCompare(b.strategy));
}

export type ClosedLedgerPerformanceRow = {
  strategy: string;
  closedRows: number;
  missingNetPnlRows: number;
  netPnlUsd: number | null;
};

/** Projects strategy P&L from canonical closed ledger rows, not lifecycle audit
 * rows. A partial sum is intentionally unavailable when any trade lacks net P&L. */
export function projectClosedLedgerPerformanceByStrategy(
  rows: readonly AutoTraderOutcome[],
  strategyUniverse: readonly string[] = [],
): ClosedLedgerPerformanceRow[] {
  const grouped = new Map<string, AutoTraderOutcome[]>();
  for (const row of rows) {
    // The closed-ledger response includes one canonical summary row plus its
    // component fill rows. Fill rows are useful for drill-down, but do not
    // represent independent closed trades and intentionally have no net P&L.
    if (row.status !== 'Closed' || row.rowId.startsWith('ledger-trade:'))
      continue;
    const strategy = row.strategy || 'Unattributed';
    const cohort = grouped.get(strategy) ?? [];
    cohort.push(row);
    grouped.set(strategy, cohort);
  }
  return [...new Set([...strategyUniverse, ...grouped.keys()])]
    .map((strategy) => {
      const cohort = grouped.get(strategy) ?? [];
      const values = cohort
        .map((row) => row.netPnlUsd)
        .filter(
          (value): value is number =>
            typeof value === 'number' && Number.isFinite(value),
        );
      const missingNetPnlRows = cohort.length - values.length;
      return {
        strategy,
        closedRows: cohort.length,
        missingNetPnlRows,
        netPnlUsd:
          cohort.length > 0 && missingNetPnlRows === 0
            ? values.reduce((sum, value) => sum + value, 0)
            : null,
      };
    })
    .sort((a, b) => a.strategy.localeCompare(b.strategy));
}

export type StrategyCoverageHeatmap = {
  symbols: string[];
  rows: Array<{
    strategy: string;
    cells: Array<{
      symbol: string;
      closedAuditRows: number;
      intensity: number;
    }>;
  }>;
};

export type StrategyOutcomeHistoryRow = {
  rowId: string;
  symbol: string;
  strategy: string;
  source: string;
  closedAt: number | null;
  entryProfileId: string | null;
  entryProfileVersion: number | null;
};

/** Groups audit-derived outcomes by strategy and symbol without interpreting
 * their financial fields as independently reconciled performance. */
export function projectStrategyOutcomeCoverage(
  rows: readonly AutoTraderOutcome[],
): StrategyOutcomeCoverageRow[] {
  const grouped = new Map<string, StrategyOutcomeCoverageRow>();
  for (const row of rows) {
    if (row.status !== 'Closed') continue;
    const strategy = row.strategy || 'Unattributed';
    const symbol = row.symbol || 'Unattributed';
    const key = `${strategy}\u0000${symbol}`;
    const result = grouped.get(key) ?? {
      strategy,
      symbol,
      closedAuditRows: 0,
      strictRows: 0,
      exploratoryRows: 0,
      scoutRows: 0,
      carryRows: 0,
      unknownRows: 0,
      latestClosedAt: null,
    };
    result.closedAuditRows += 1;
    switch (row.source) {
      case 'strict':
        result.strictRows += 1;
        break;
      case 'exploratory':
        result.exploratoryRows += 1;
        break;
      case 'scout':
        result.scoutRows += 1;
        break;
      case 'paper-carry':
        result.carryRows += 1;
        break;
      default:
        result.unknownRows += 1;
    }
    if (typeof row.closedAt === 'number' && Number.isFinite(row.closedAt)) {
      result.latestClosedAt = Math.max(
        result.latestClosedAt ?? 0,
        row.closedAt,
      );
    }
    grouped.set(key, result);
  }
  return [...grouped.values()].sort(
    (a, b) =>
      a.strategy.localeCompare(b.strategy) || a.symbol.localeCompare(b.symbol),
  );
}

export function isValidatedWalkForwardProfile(
  evidence: AutoTraderStrategyProfile['walk_forward_evidence'],
): boolean | null {
  if (!evidence) return null;
  if (evidence.finalHoldoutStatus !== 'validated') return false;
  if (
    evidence.historyCoverage !== 'complete' ||
    evidence.costCoverage !== 'complete' ||
    evidence.searchFamilyCoverage !== 'complete' ||
    (evidence.oosFoldCount ?? 0) <= 0 ||
    evidence.effectiveSampleSize === undefined ||
    evidence.effectiveSampleSize === null ||
    evidence.effectiveSampleSize <= 0
  )
    return false;
  return true;
}

export function projectStrategyCoverageByStrategy(
  rows: readonly StrategyOutcomeCoverageRow[],
): Array<{ strategy: string; closedAuditRows: number }> {
  const counts = new Map<string, number>();
  for (const row of rows)
    counts.set(
      row.strategy,
      (counts.get(row.strategy) ?? 0) + row.closedAuditRows,
    );
  return [...counts]
    .map(([strategy, closedAuditRows]) => ({ strategy, closedAuditRows }))
    .sort((a, b) => a.strategy.localeCompare(b.strategy));
}

export function projectStrategyCoverageHeatmap(
  rows: readonly StrategyOutcomeCoverageRow[],
): StrategyCoverageHeatmap {
  const symbols = [...new Set(rows.map((row) => row.symbol))].sort();
  const strategies = [...new Set(rows.map((row) => row.strategy))].sort();
  const counts = new Map(
    rows.map((row) => [
      `${row.strategy}\u0000${row.symbol}`,
      row.closedAuditRows,
    ]),
  );
  const maximum = Math.max(0, ...rows.map((row) => row.closedAuditRows));
  return {
    symbols,
    rows: strategies.map((strategy) => ({
      strategy,
      cells: symbols.map((symbol) => {
        const closedAuditRows = counts.get(`${strategy}\u0000${symbol}`) ?? 0;
        return {
          symbol,
          closedAuditRows,
          intensity:
            maximum === 0 || closedAuditRows === 0
              ? 0
              : Math.max(1, Math.ceil((closedAuditRows / maximum) * 5)),
        };
      }),
    })),
  };
}

export function projectStrategyOutcomeHistory(
  rows: readonly AutoTraderOutcome[],
  limit = 50,
): StrategyOutcomeHistoryRow[] {
  return rows
    .filter((row) => row.status === 'Closed')
    .slice()
    .sort((a, b) => (b.closedAt ?? 0) - (a.closedAt ?? 0))
    .slice(0, Math.max(0, limit))
    .map((row) => ({
      rowId: row.rowId,
      symbol: row.symbol,
      strategy: row.strategy,
      source: row.source,
      closedAt:
        typeof row.closedAt === 'number' && Number.isFinite(row.closedAt)
          ? row.closedAt
          : null,
      entryProfileId: row.entryProfileId ?? null,
      entryProfileVersion: row.entryProfileVersion ?? null,
    }));
}

export const STRATEGY_PERFORMANCE_COLUMN_GROUPS: Array<{
  id: StrategyPerformanceColumnGroup;
  children: string[];
}> = [
  { id: 'performance', children: ['todayRealizedUsd'] },
  {
    id: 'entryEvidence',
    children: [
      'entryAverageNetReturn',
      'entryPositiveRate',
      'entrySampleCount',
      'entryRiskMultiplier',
      'entryWhyNoEntry',
    ],
  },
  {
    id: 'sample',
    children: [
      'trades',
      'strictTrades',
      'exploratoryTrades',
      'scoutTrades',
      'paperCarryTrades',
      'unknownSourceTrades',
    ],
  },
  { id: 'status', children: ['enabled', 'scoutEnabled'] },
  { id: 'profile', children: ['medianHoldingMs'] },
  {
    id: 'learning',
    children: [
      'learningAverageNet',
      'learningSamples',
      'feedbackMultiplier',
      'effectiveSizeMultiplier',
      'scoutOutcomeAverageNet',
      'pairedScoutAverageLift',
      'pairedScoutSamples',
    ],
  },
];
export type StrategyPerformanceColumnVisibility = Record<
  StrategyPerformanceColumnGroup,
  boolean
>;

type OutcomesState = AutoTraderOutcomesModel['state$']['value'];
type SettingsState = AutoTraderModel['state$']['value'];
type ScoutState = AutoTraderScoutModel['state$']['value'];
type LifecycleSource<T> = {
  state$: BehaviorSubject<T>;
  start: () => void;
  stop: () => void;
};

export type StrategyPerformanceSources = {
  outcomes: LifecycleSource<OutcomesState>;
  settings: LifecycleSource<SettingsState>;
  scout: LifecycleSource<ScoutState>;
  refresh?: () => void | Promise<unknown>;
};

export type StrategyPerformanceStorage = Pick<Storage, 'getItem' | 'setItem'>;

export type AutoTraderStrategyPerformanceState = {
  active: boolean;
  outcomes: OutcomesState;
  settings: SettingsState;
  scout: ScoutState;
  hideDisabledStrategies: boolean;
  visibleColumnGroups: StrategyPerformanceColumnVisibility;
  expandedEntryStrategies: Set<string>;
  gridColumnStateJson: string | null;
  view: StrategyPerformanceView;
  sourceView: StrategyPerformanceSource;
  selectedStrategy: string | null;
  tradeLedgerPage: number;
  performanceTimeRange: StrategyPerformanceTimeRange;
  performanceCustomRange: StrategyPerformanceCustomRange;
  performanceWindowEndMs: number;
  performanceRows: AutoTraderOutcome[];
  performanceRowsMissingCloseTimestamp: number;
  error?: string;
};

const DEFAULT_COLUMNS: StrategyPerformanceColumnVisibility = {
  performance: true,
  entryEvidence: true,
  sample: true,
  status: true,
  profile: true,
  learning: true,
};
const LEGACY_HIDE_DISABLED_KEY = 'autotrader-hide-disabled-strategies-v1';
const LEGACY_COLUMNS_KEY = 'autotrader-strategy-column-groups-v1';

function browserStorage(): StrategyPerformanceStorage | undefined {
  try {
    return typeof localStorage === 'undefined' ? undefined : localStorage;
  } catch {
    return undefined;
  }
}

export class AutoTraderStrategyPerformanceModel {
  readonly state$: BehaviorSubject<AutoTraderStrategyPerformanceState>;
  private subscriptions = new Subscription();
  private readonly storage?: StrategyPerformanceStorage;
  private started = false;
  private disposed = false;
  private readonly sourceConsumers: LifecycleSource<unknown>[];
  private readonly hideDisabledKey: string;
  private readonly columnsKey: string;
  private readonly gridStateKey: string;
  private readonly sources: StrategyPerformanceSources;
  private readonly now: () => number;

  constructor(
    sources: StrategyPerformanceSources,
    instanceId: string,
    storage: StrategyPerformanceStorage | undefined = browserStorage(),
    now: () => number = Date.now,
  ) {
    this.sources = sources;
    const scope = encodeURIComponent(instanceId || 'default');
    this.hideDisabledKey = `autotrader-strategy-performance:${scope}:hide-disabled-v1`;
    this.columnsKey = `autotrader-strategy-performance:${scope}:columns-v1`;
    this.gridStateKey = `autotrader-strategy-performance:${scope}:grid-state-v1`;
    this.storage = storage;
    this.now = now;
    const performanceWindowEndMs = now();
    const performanceWindow = projectStrategyPerformanceOutcomeWindow(
      sources.outcomes.state$.value.rows,
      '7d',
      performanceWindowEndMs,
    );
    this.sourceConsumers = [
      sources.outcomes as LifecycleSource<unknown>,
      sources.settings as LifecycleSource<unknown>,
      sources.scout as LifecycleSource<unknown>,
    ];
    this.state$ = new BehaviorSubject<AutoTraderStrategyPerformanceState>({
      active: false,
      outcomes: sources.outcomes.state$.value,
      settings: sources.settings.state$.value,
      scout: sources.scout.state$.value,
      hideDisabledStrategies: this.readHideDisabled(),
      visibleColumnGroups: this.readColumnGroups(),
      expandedEntryStrategies: new Set(),
      gridColumnStateJson: this.readGridState(),
      view: 'performance',
      sourceView: 'autotrader',
      selectedStrategy: null,
      tradeLedgerPage: 0,
      performanceTimeRange: '7d',
      performanceCustomRange: { from: '', through: '' },
      performanceWindowEndMs,
      performanceRows: performanceWindow.rows,
      performanceRowsMissingCloseTimestamp:
        performanceWindow.missingCloseTimestampRows,
    });
  }

  start(): void {
    if (this.disposed || this.started) return;
    this.started = true;
    this.subscriptions.add(
      this.sources.outcomes.state$.subscribe((outcomes) => {
        const window = projectStrategyPerformanceOutcomeWindow(
          outcomes.rows,
          this.state$.value.performanceTimeRange,
          this.state$.value.performanceWindowEndMs,
          this.state$.value.performanceCustomRange,
        );
        this.patch({
          outcomes,
          performanceRows: window.rows,
          performanceRowsMissingCloseTimestamp:
            window.missingCloseTimestampRows,
        });
      }),
    );
    this.subscriptions.add(
      this.sources.settings.state$.subscribe((settings) =>
        this.patch({ settings }),
      ),
    );
    this.subscriptions.add(
      this.sources.scout.state$.subscribe((scout) => this.patch({ scout })),
    );
    try {
      for (const source of this.sourceConsumers) source.start();
      this.patch({ active: true, error: undefined });
    } catch (error) {
      this.subscriptions.unsubscribe();
      this.subscriptions = new Subscription();
      this.started = false;
      for (const source of this.sourceConsumers) source.stop();
      this.patch({
        active: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }

  stop(): void {
    if (!this.started) return;
    this.started = false;
    this.subscriptions.unsubscribe();
    this.subscriptions = new Subscription();
    for (const source of this.sourceConsumers) source.stop();
    this.patch({ active: false });
  }

  dispose(): void {
    if (this.disposed) return;
    this.stop();
    this.disposed = true;
    this.state$.complete();
  }

  async refresh(): Promise<void> {
    if (!this.started || this.disposed) return;
    this.patch({ error: undefined });
    try {
      await this.sources.refresh?.();
    } catch (error) {
      this.patch({
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }

  setHideDisabledStrategies(value: boolean): void {
    if (this.disposed || this.state$.value.hideDisabledStrategies === value)
      return;
    this.persist(this.hideDisabledKey, String(value));
    this.patch({ hideDisabledStrategies: value });
  }

  setView(view: StrategyPerformanceView): void {
    if (this.disposed || this.state$.value.view === view) return;
    this.patch({ view });
  }

  openStrategyDetail(strategy: string): void {
    if (this.disposed || !strategy.trim()) return;
    this.patch({
      selectedStrategy: strategy,
      sourceView: 'autotrader',
      view: 'detail',
      tradeLedgerPage: 0,
    });
  }

  openStrategyTrades(): void {
    const selectedStrategy = this.state$.value.selectedStrategy;
    if (this.disposed || !selectedStrategy) return;
    this.patch({ view: 'trades', tradeLedgerPage: 0 });
  }

  returnToStrategyDetail(): void {
    if (this.disposed) return;
    this.patch({
      view: this.state$.value.selectedStrategy ? 'detail' : 'performance',
    });
  }

  returnToCatalogue(): void {
    if (this.disposed) return;
    this.patch({
      view: 'performance',
      selectedStrategy: null,
      tradeLedgerPage: 0,
    });
  }

  setTradeLedgerPage(page: number): void {
    if (this.disposed || !Number.isInteger(page) || page < 0) return;
    this.patch({ tradeLedgerPage: page });
  }

  setSourceView(sourceView: StrategyPerformanceSource): void {
    if (this.disposed || this.state$.value.sourceView === sourceView) return;
    this.patch({ sourceView });
  }

  setPerformanceTimeRange(timeRange: StrategyPerformanceTimeRange): void {
    if (this.disposed || this.state$.value.performanceTimeRange === timeRange)
      return;
    const performanceWindowEndMs = this.now();
    const window = projectStrategyPerformanceOutcomeWindow(
      this.state$.value.outcomes.rows,
      timeRange,
      performanceWindowEndMs,
      this.state$.value.performanceCustomRange,
    );
    this.patch({
      performanceTimeRange: timeRange,
      performanceWindowEndMs,
      performanceRows: window.rows,
      performanceRowsMissingCloseTimestamp: window.missingCloseTimestampRows,
    });
  }

  setPerformanceCustomRange(customRange: StrategyPerformanceCustomRange): void {
    if (this.disposed) return;
    const normalized = {
      from:
        parseUtcDateInput(customRange.from) === undefined
          ? ''
          : customRange.from,
      through:
        parseUtcDateInput(customRange.through) === undefined
          ? ''
          : customRange.through,
    };
    const performanceWindowEndMs = this.now();
    const window = projectStrategyPerformanceOutcomeWindow(
      this.state$.value.outcomes.rows,
      this.state$.value.performanceTimeRange,
      performanceWindowEndMs,
      normalized,
    );
    this.patch({
      performanceCustomRange: normalized,
      performanceWindowEndMs,
      performanceRows: window.rows,
      performanceRowsMissingCloseTimestamp: window.missingCloseTimestampRows,
    });
  }

  setColumnGroupVisible(
    group: StrategyPerformanceColumnGroup,
    visible: boolean,
  ): void {
    if (
      this.disposed ||
      this.state$.value.visibleColumnGroups[group] === visible
    )
      return;
    const next = { ...this.state$.value.visibleColumnGroups, [group]: visible };
    this.persist(this.columnsKey, JSON.stringify(next));
    this.patch({ visibleColumnGroups: next });
  }

  toggleExpandedEntryStrategy(strategy: string): void {
    if (this.disposed) return;
    const next = new Set(this.state$.value.expandedEntryStrategies);
    if (next.has(strategy)) next.delete(strategy);
    else next.add(strategy);
    this.patch({ expandedEntryStrategies: next });
  }

  saveGridColumnState(serialized: string): void {
    if (this.disposed) return;
    this.persist(this.gridStateKey, serialized);
    this.patch({ gridColumnStateJson: serialized });
  }

  private patch(values: Partial<AutoTraderStrategyPerformanceState>): void {
    if (this.disposed) return;
    this.state$.next({ ...this.state$.value, ...values });
  }

  private readHideDisabled(): boolean {
    try {
      const stored =
        this.storage?.getItem(this.hideDisabledKey) ??
        this.storage?.getItem(LEGACY_HIDE_DISABLED_KEY);
      return stored === 'true';
    } catch {
      return false;
    }
  }

  private readColumnGroups(): StrategyPerformanceColumnVisibility {
    try {
      const stored =
        this.storage?.getItem(this.columnsKey) ??
        this.storage?.getItem(LEGACY_COLUMNS_KEY);
      if (!stored) return { ...DEFAULT_COLUMNS };
      const value: unknown = JSON.parse(stored);
      if (!value || typeof value !== 'object' || Array.isArray(value))
        return { ...DEFAULT_COLUMNS };
      const columns = value as Partial<StrategyPerformanceColumnVisibility>;
      return Object.fromEntries(
        STRATEGY_PERFORMANCE_COLUMN_GROUPS.map(({ id }) => [
          id,
          typeof columns[id] === 'boolean' ? columns[id] : true,
        ]),
      ) as StrategyPerformanceColumnVisibility;
    } catch {
      return { ...DEFAULT_COLUMNS };
    }
  }

  private readGridState(): string | null {
    try {
      return (
        this.storage?.getItem(this.gridStateKey) ??
        this.storage?.getItem('autotrader-strategy-grid-state-v1') ??
        null
      );
    } catch {
      return null;
    }
  }

  private persist(key: string, value: string): void {
    try {
      this.storage?.setItem(key, value);
    } catch (error) {
      this.patch({
        error:
          error instanceof Error
            ? error.message
            : 'View settings could not be saved.',
      });
    }
  }
}
