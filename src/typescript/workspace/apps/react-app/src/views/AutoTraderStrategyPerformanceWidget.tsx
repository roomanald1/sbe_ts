import { useEffect, useMemo, useRef, useState } from 'react';
import { AgGridReact } from 'ag-grid-react';
import {
  ClientSideRowModelModule,
  ModuleRegistry,
  themeQuartz,
  type ColDef,
  type ColGroupDef,
  type GridApi,
  type ICellRendererParams,
} from 'ag-grid-community';
import {
  AutoTraderOutcomesModel,
  type AutoTraderOutcome,
  type StrictEntryGateSummary,
} from '../models/AutoTraderOutcomesModel';
import { autoTraderScoutModel } from '../models/AutoTraderScoutModel';
import {
  CompactTable,
  OperatorMetricStrip,
  OperatorStatus,
  OperatorTabBar,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import {
  AutoTraderStrategyPerformanceModel,
  STRATEGY_PERFORMANCE_COLUMN_GROUPS,
  projectAuditPerformanceByStrategy,
  projectClosedLedgerPerformanceByStrategy,
  projectStrategyPerformanceOutcomeWindow,
  projectStrategyCoverageHeatmap,
  projectStrategyOutcomeCoverage,
  projectStrategyOutcomeHistory,
  projectScoutOutcomeCounts,
  summarizeStrategyOutcomeEvidence,
  STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS,
} from '../models/AutoTraderStrategyPerformanceModel';
import {
  sharedAutoTraderSettingsModel,
  type AutoTraderStrategyProfile,
  type Strategy,
} from '../models/AutoTraderModel';
import { scoutableStrategies } from './AutoTraderStrategyParameters';
import { QeprCandidateCatalogPanel } from './QeprCandidateCatalogPanel';
import { strategyLabel } from './AutoTraderOrderGrid';
import '../styles/strategy_performance_drilldown.css';
import '../styles/strategy_catalogue.css';

ModuleRegistry.registerModules([ClientSideRowModelModule]);
export const STRATEGY_DETAIL_TABS = [
  { id: 'overview', label: 'Overview' },
  { id: 'trades', label: 'Trade history' },
  { id: 'evidence', label: 'Evidence' },
] as const;

const theme = themeQuartz.withParams({
  accentColor: 'var(--ink)',
  backgroundColor: 'var(--surface-deep)',
  borderColor: 'var(--muted)',
  foregroundColor: 'var(--ink)',
  headerBackgroundColor: 'var(--surface-inset)',
  headerTextColor: 'var(--ink)',
  rowHoverColor: 'var(--paper)',
});
const strategyGridDefaultColDef: ColDef<StrategyWinRateRow> = {
  sortable: true,
  resizable: true,
  flex: 0,
  minWidth: 48,
};
const strategyGridGetRowId = ({ data }: { data: StrategyWinRateRow }) =>
  data.rowId;
const performanceTimeRangeLabel = (
  range: AutoTraderStrategyPerformanceModel['state$']['value']['performanceTimeRange'],
) =>
  range === '7d'
    ? 'last 7 days'
    : range === '30d'
      ? 'last 30 days'
      : range === '90d'
        ? 'last 90 days'
        : range === 'ytd'
          ? 'year to date (UTC)'
          : range === 'custom'
            ? 'custom UTC dates'
            : 'all returned rows';
const pct = (v: unknown) =>
  typeof v === 'number' && Number.isFinite(v) ? v.toFixed(3) + '%' : '—';
const reasonAge = (timestamp: number | undefined) => {
  if (!timestamp || !Number.isFinite(timestamp)) return 'time unavailable';
  const ageSeconds = Math.max(0, Math.floor((Date.now() - timestamp) / 1000));
  if (ageSeconds < 60) return 'just now';
  if (ageSeconds < 3600) return Math.floor(ageSeconds / 60) + 'm ago';
  if (ageSeconds < 86400) return Math.floor(ageSeconds / 3600) + 'h ago';
  return 'stale · ' + Math.floor(ageSeconds / 86400) + 'd ago';
};

export function StrategyBlockerExplanation({
  runStatus,
  runSymbol,
  runReason,
  runReasonAt,
}: Pick<
  StrategyWinRateRow,
  'runStatus' | 'runSymbol' | 'runReason' | 'runReasonAt'
>) {
  if (runStatus !== 'Blocked') return null;
  const recordedAt =
    typeof runReasonAt === 'number' && Number.isFinite(runReasonAt)
      ? new Date(runReasonAt)
      : null;
  const recordedIso =
    recordedAt && !Number.isNaN(recordedAt.valueOf())
      ? recordedAt.toISOString()
      : undefined;
  return (
    <div className="v36-strategy-catalogue__blocker-reason">
      <strong>Latest blocker</strong>
      <p>
        {runSymbol ? `${runSymbol} · ` : ''}
        {runReason.trim() ||
          'No blocker detail was returned in the latest status.'}
      </p>
      {recordedIso ? (
        <time
          dateTime={recordedIso}
          title={`Recorded ${new Date(recordedIso).toLocaleString()}`}
        >
          Recorded {reasonAge(runReasonAt)}
        </time>
      ) : (
        <small>Blocker time unavailable</small>
      )}
    </div>
  );
}

const entryEvaluationReason = (
  evaluation:
    | {
        reason?: string;
        timestamp?: number;
        decision: {
          btc_gate_required?: boolean;
          btc_gate_passed?: boolean | null;
          btc_window_days?: number | null;
          primary_passed?: boolean;
          primary_rule?: string;
          primary_metric_value?: number | null;
          primary_metric_unit?: string | null;
          primary_level?: number | null;
          primary_distance_percent?: number | null;
          secondary_passed?: boolean | null;
          secondary_rule?: string | null;
          secondary_distance_percent?: number | null;
        };
      }
    | undefined,
  fallbackReason?: string,
) => {
  if (!evaluation) return fallbackReason ?? 'No blocker recorded';
  const withAge = (reason: string) =>
    `${reason} · ${reasonAge(evaluation.timestamp)}`;
  if (evaluation.reason?.trim()) return withAge(evaluation.reason);
  const decision = evaluation.decision;
  if (decision.btc_gate_required && decision.btc_gate_passed === false)
    return withAge(
      `BTC trend gate not passed${decision.btc_window_days ? ` (SMA${decision.btc_window_days})` : ''}`,
    );
  if (decision.primary_passed === false && decision.primary_rule) {
    const isRelativeStrength = /return vs eligible assets/i.test(
      decision.primary_rule,
    );
    const observed =
      typeof decision.primary_metric_value === 'number'
        ? `observed ${decision.primary_metric_value.toFixed(2)}${decision.primary_metric_unit ? ` ${decision.primary_metric_unit}` : ''}`
        : 'observed value unavailable';
    const required =
      typeof decision.primary_level === 'number'
        ? isRelativeStrength
          ? `; leader return ${decision.primary_level.toFixed(2)}${decision.primary_metric_unit ? ` ${decision.primary_metric_unit}` : ''}`
          : `; required ${decision.primary_level.toFixed(2)}${decision.primary_metric_unit ? ` ${decision.primary_metric_unit}` : ''}`
        : '';
    const distance =
      typeof decision.primary_distance_percent === 'number'
        ? isRelativeStrength
          ? `; gap ${decision.primary_distance_percent.toFixed(2)} pp`
          : `; distance ${decision.primary_distance_percent.toFixed(2)}%`
        : '';
    return withAge(
      `${decision.primary_rule} not met (${observed}${required}${distance})`,
    );
  }
  if (decision.secondary_passed === false)
    return withAge(
      `${decision.secondary_rule ?? 'Secondary rule'} not met${typeof decision.secondary_distance_percent === 'number' ? ` (distance ${decision.secondary_distance_percent.toFixed(2)}%)` : ''}`,
    );
  return withAge('No rejection recorded in the latest symbol evaluation');
};
const usd = new Intl.NumberFormat(undefined, {
  style: 'currency',
  currency: 'USD',
  minimumFractionDigits: 3,
  maximumFractionDigits: 3,
});
const signedUsd = (value: number) =>
  `${value > 0 ? '+' : ''}${usd.format(value)}`;
const outcomeTone = (value: number | null) =>
  value === null || value === 0
    ? 'neutral'
    : value > 0
      ? 'positive'
      : 'negative';
const signed = {
  'pnl-positive': (p: { value: unknown }) =>
    typeof p.value === 'number' && p.value > 0,
  'pnl-negative': (p: { value: unknown }) =>
    typeof p.value === 'number' && p.value < 0,
};
const sharedOutcomesModel = new AutoTraderOutcomesModel();
const median = (values: number[]) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2;
};
const durationLabel = (value: unknown) => {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0)
    return '—';
  const totalMinutes = Math.floor(value / 60_000);
  const days = Math.floor(totalMinutes / 1_440);
  const hours = Math.floor((totalMinutes % 1_440) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) return days + 'd ' + hours + 'h';
  if (hours > 0) return hours + 'h ' + minutes + 'm';
  if (totalMinutes > 0) return totalMinutes + 'm';
  return Math.floor(value / 1_000) + 's';
};
type StrategyWinRateRow = {
  rowId: string;
  strategy: string;
  enabled?: boolean;
  scoutEnabled?: boolean;
  scoutable?: boolean;
  runStatus: string;
  runSymbol?: string;
  runReason: string;
  runReasonAt?: number;
  trades: number;
  strictTrades: number;
  exploratoryTrades: number;
  scoutTrades: number;
  paperCarryTrades: number;
  unknownSourceTrades: number;
  todayRealizedUsd?: number;
  medianHoldingMs?: number;
  averageHoldingMs?: number;
  periodStart: number;
  periodEnd: number;
  learningSamples?: number;
  learningPositiveRate?: number;
  learningAverageNet?: number;
  effectiveSizeMultiplier?: number;
  feedbackMultiplier?: number;
  scoutOutcomeSamples?: number;
  scoutOutcomeAverageNet?: number;
  pairedScoutSamples?: number;
  pairedScoutAverageLift?: number;
  strictEntryGate?: StrictEntryGateSummary;
  strictBaseStrengthFloor?: number;
  strictGateApplies?: boolean;
  rowType?: 'strategy' | 'symbol';
  symbol?: string;
  entryAverageNetReturn?: number | null;
  entryPositiveRate?: number | null;
  entrySampleCount?: number;
  entryRiskMultiplier?: number;
  entryRiskContext?: string;
  entryWhyNoEntry?: string;
};
const allStrategies: Strategy[] = [
  'live-momentum',
  'live-trade-flow',
  'live-order-book',
  'live-vwap-dislocation',
  'live-absorption-pressure',
  'live-range-mean-reversion',
  'donchian-55-btc200',
  'donchian-20-sma200',
  'donchian-20-btc200',
  'donchian-10-btc200',
  'donchian-20-btc200-hold3',
  'risk-adjusted-trend-portfolio',
  'trend-sleeves-btc200',
  'trend-50-200',
  'relative-strength-90-sma200',
  'risk-adjusted-monthly-momentum',
  'rsi2-oversold-rebound',
  'dated-futures-carry',
];
const strategyCellTints = {
  status: 'rgba(148, 157, 170, 0.06)',
  learning: 'rgba(74, 127, 151, 0.075)',
  sample: 'rgba(161, 139, 75, 0.075)',
  performance: 'rgba(77, 132, 91, 0.075)',
  profile: 'rgba(125, 100, 157, 0.075)',
  gate: 'rgba(178, 118, 72, 0.075)',
} as const;
const colorStrategyColumns = (
  columns: ColDef<StrategyWinRateRow>[],
  group: keyof typeof strategyCellTints,
) =>
  columns.map((column, index) => ({
    ...column,
    maxWidth: undefined,
    headerClass: [
      'strategy-column-' + group + '-header',
      index === 0 && 'strategy-group-start',
      index === columns.length - 1 && 'strategy-group-end',
    ]
      .filter(Boolean)
      .join(' '),
    cellClass: [
      'strategy-column-' + group + '-cell',
      index === 0 && 'strategy-group-start',
      index === columns.length - 1 && 'strategy-group-end',
    ]
      .filter(Boolean)
      .join(' '),
    cellStyle: { backgroundColor: strategyCellTints[group] },
  }));
const STRATEGY_COLUMN_GROUPS = STRATEGY_PERFORMANCE_COLUMN_GROUPS.map(
  (group) => ({
    ...group,
    label: (
      {
        performance: 'Performance',
        entryEvidence: 'Entry evidence',
        sample: 'Fully closed trades',
        status: 'Strategy status',
        profile: 'Trade profile',
        learning: 'Learning',
      } as const
    )[group.id],
  }),
);
export function AutoTraderStrategyPerformanceWidget({
  widgetId = 'auto-trader-strategy-performance',
}: {
  widgetId?: string;
}) {
  const model = useMemo(
    () =>
      new AutoTraderStrategyPerformanceModel(
        {
          outcomes: {
            state$: sharedOutcomesModel.state$,
            start: () => sharedOutcomesModel.start(),
            stop: () => sharedOutcomesModel.stop(),
          },
          settings: sharedAutoTraderSettingsModel,
          scout: autoTraderScoutModel,
          refresh: async () => {
            await Promise.all([
              sharedOutcomesModel.refreshNow(),
              sharedAutoTraderSettingsModel.refresh(),
            ]);
            autoTraderScoutModel.retry();
          },
        },
        widgetId,
      ),
    [widgetId],
  );
  const viewState = useBehaviorSnapshot(model.state$);
  const state = viewState.outcomes;
  const settings = viewState.settings;
  const scoutState = viewState.scout;
  const expandedEntryStrategies = viewState.expandedEntryStrategies;
  const settingsModel = sharedAutoTraderSettingsModel;
  const strategyGridApi = useRef<GridApi<StrategyWinRateRow> | null>(null);
  const saveStrategyGridState = (api: GridApi<StrategyWinRateRow>) => {
    model.saveGridColumnState(JSON.stringify(api.getColumnState()));
  };
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  const hideDisabledStrategies = viewState.hideDisabledStrategies;
  const visibleColumnGroups = viewState.visibleColumnGroups;
  const updateColumnGroupVisibility = (
    id: (typeof STRATEGY_COLUMN_GROUPS)[number]['id'],
    visible: boolean,
  ) => {
    model.setColumnGroupVisible(id, visible);
    strategyGridApi.current?.setColumnsVisible(
      STRATEGY_COLUMN_GROUPS.find((group) => group.id === id)?.children ?? [],
      visible,
    );
  };
  useEffect(() => {
    const api = strategyGridApi.current;
    if (!api) return;
    for (const group of STRATEGY_COLUMN_GROUPS) {
      api.setColumnsVisible(group.children, visibleColumnGroups[group.id]);
    }
  }, [visibleColumnGroups]);
  const updateHideDisabledStrategies = (value: boolean) => {
    model.setHideDisabledStrategies(value);
  };
  const rows = state.rows;
  const closedRows = viewState.performanceRows;
  const evidenceSummary = useMemo(
    () => summarizeStrategyOutcomeEvidence(closedRows),
    [closedRows],
  );
  const coverageRows = useMemo(
    () => projectStrategyOutcomeCoverage(closedRows),
    [closedRows],
  );
  const auditPerformanceByStrategy = useMemo(
    () => projectAuditPerformanceByStrategy(closedRows, allStrategies),
    [closedRows],
  );
  const closedLedgerWindow = useMemo(
    () =>
      projectStrategyPerformanceOutcomeWindow(
        state.closedLedgerRows,
        viewState.performanceTimeRange,
        viewState.performanceWindowEndMs,
        viewState.performanceCustomRange,
      ).rows,
    [
      state.closedLedgerRows,
      viewState.performanceCustomRange,
      viewState.performanceTimeRange,
      viewState.performanceWindowEndMs,
    ],
  );
  const closedLedgerPerformanceByStrategy = useMemo(
    () =>
      projectClosedLedgerPerformanceByStrategy(
        closedLedgerWindow,
        allStrategies,
      ),
    [allStrategies, closedLedgerWindow],
  );
  const selectedStrategy = viewState.selectedStrategy;
  const selectedStrategyRows = useMemo(
    () =>
      selectedStrategy
        ? closedRows.filter((row) => row.strategy === selectedStrategy)
        : [],
    [closedRows, selectedStrategy],
  );
  const selectedStrategyMetrics = auditPerformanceByStrategy.find(
    (row) => row.strategy === selectedStrategy,
  )?.metrics;
  const selectedStrategyProfile = selectedStrategyRows.find(
    (row) => row.entryProfileId,
  );
  const selectedStrategyMarkets = [
    ...new Set(selectedStrategyRows.map((row) => row.symbol).filter(Boolean)),
  ];
  const tradePageSize = 25;
  const tradePageCount = Math.max(
    1,
    Math.ceil(selectedStrategyRows.length / tradePageSize),
  );
  const tradePage = Math.min(viewState.tradeLedgerPage, tradePageCount - 1);
  const visibleTradeRows = selectedStrategyRows.slice(
    tradePage * tradePageSize,
    (tradePage + 1) * tradePageSize,
  );
  const reportedFees = selectedStrategyRows.flatMap((row) =>
    typeof row.feesUsd === 'number' && Number.isFinite(row.feesUsd)
      ? [row.feesUsd]
      : [],
  );
  const reportedFeesUsd =
    reportedFees.length > 0
      ? reportedFees.reduce((total, fee) => total + fee, 0)
      : null;
  const datedNetOutcomeRows = selectedStrategyRows
    .filter(
      (row) =>
        typeof row.closedAt === 'number' &&
        Number.isFinite(row.closedAt) &&
        typeof row.netPnlUsd === 'number' &&
        Number.isFinite(row.netPnlUsd),
    )
    .slice()
    .sort((a, b) => a.closedAt! - b.closedAt!)
    .slice(-12);
  const maxAbsNetOutcome = Math.max(
    0,
    ...datedNetOutcomeRows.map((row) => Math.abs(row.netPnlUsd!)),
  );
  const coverageHeatmap = useMemo(
    () => projectStrategyCoverageHeatmap(coverageRows),
    [coverageRows],
  );
  const closedHistory = useMemo(
    () => projectStrategyOutcomeHistory(closedRows),
    [closedRows],
  );
  const scoutEvidenceRows = useMemo(
    () => projectScoutOutcomeCounts(scoutState.learningOutcomes),
    [scoutState.learningOutcomes],
  );
  const scoutOutcomeCount = scoutEvidenceRows.reduce(
    (total, row) => total + row.outcomes,
    0,
  );
  const scoutPositiveCount = scoutEvidenceRows.reduce(
    (total, row) => total + row.positiveOutcomes,
    0,
  );
  const openRows = useMemo(
    () => rows.filter((row) => row.status === 'Open'),
    [rows],
  );
  const scoutLearningByStrategy = useMemo(() => {
    const cohorts = new Map<
      string,
      { positive: number; count: number; returnTotal: number }
    >();
    for (const outcome of scoutState.learningOutcomes) {
      cohorts.set(outcome.strategy, {
        positive: outcome.positive,
        count: outcome.count,
        returnTotal: outcome.returnTotal,
      });
    }
    return new Map(
      [...cohorts].map(([strategy, cohort]) => [
        strategy,
        {
          count: cohort.count,
          positive: cohort.positive,
          positiveRate: cohort.positive / cohort.count,
          returnTotal: cohort.returnTotal,
        },
      ]),
    );
  }, [scoutState.learningOutcomes]);
  const strategyWinRates = useMemo<StrategyWinRateRow[]>(() => {
    const grouped = new Map<string, AutoTraderOutcome[]>();
    for (const row of closedRows) {
      grouped.set(row.strategy, [...(grouped.get(row.strategy) ?? []), row]);
    }
    const strategyNames = [
      ...new Set([
        ...allStrategies,
        ...grouped.keys(),
        ...Object.keys(state.todayStrategyRealizedUsd ?? {}),
        ...Object.keys(state.strategyLearning),
        ...scoutLearningByStrategy.keys(),
      ]),
    ];
    return strategyNames
      .map((strategy) => {
        const trades = grouped.get(strategy) ?? [];
        const enabled = settings.loading
          ? undefined
          : settings.strategies.includes(strategy as Strategy);
        const scoutEnabled = settings.scoutStrategies.includes(
          strategy as Strategy,
        );
        const scoutable = scoutableStrategies.some(
          (item) => item.strategy === strategy,
        );
        const latestBlocker = state.latestStrategyBlockers.find(
          (item) => item.strategy === strategy,
        );
        const openPosition =
          state.openStrategyPositions.find(
            (position) => position.strategy === strategy,
          ) ?? openRows.find((position) => position.strategy === strategy);
        const orders = state.strategyOrders
          .filter((order) => order.strategy === strategy)
          .sort((a, b) => b.timestamp - a.timestamp);
        const workingOrder = orders.find(
          (order) =>
            order.purpose !== 'stop-loss' &&
            [
              'submitting',
              'accepted',
              'resting',
              'partially_filled',
              'armed',
            ].includes(order.status ?? ''),
        );
        let runStatus: string;
        if (strategy === 'unattributed') {
          runStatus = 'Ledger adjustment';
        } else if (!state.autoTraderStatusAvailable) {
          runStatus = 'Unavailable';
        } else if (!enabled) {
          runStatus = 'Disabled';
        } else if (!state.autoTraderEnabled) {
          runStatus = 'Paused';
        } else if (
          strategy === 'dated-futures-carry' &&
          state.datedCarryDiagnostics
        ) {
          const carry = state.datedCarryDiagnostics;
          const carryPositions = (carry.positions ?? []).filter(
            (position) =>
              !['settled', 'closed', 'complete'].includes(
                position.status.toLowerCase(),
              ),
          );
          const eligibleCarry = (carry.candidates ?? []).filter(
            (candidate) => candidate.eligible,
          );
          const checkedAt = carry.checked_at_ms
            ? new Date(carry.checked_at_ms).toLocaleString()
            : undefined;
          if (carry.last_error) {
            runStatus = 'Scan error';
          } else if (carryPositions.length > 0) {
            runStatus = 'Position open';
          } else if (!checkedAt) {
            runStatus = 'Waiting for scan';
          } else if (eligibleCarry.length > 0) {
            runStatus = 'Signal active';
          } else {
            runStatus = 'No qualifying signal';
          }
        } else if (latestBlocker) {
          runStatus = 'Blocked';
        } else if (openPosition) {
          runStatus = 'Position open';
        } else if (workingOrder) {
          runStatus = 'Order working';
        } else {
          runStatus = 'No recent blocker';
        }
        const runSymbol = latestBlocker?.symbol;
        const runReason = latestBlocker?.reason ?? '';
        const runReasonAt = latestBlocker?.timestamp_ms;
        const sourceCounts = {
          strict: 0,
          exploratory: 0,
          scout: 0,
          paperCarry: 0,
          unknown: 0,
        };
        for (const trade of trades) {
          if (trade.source === 'strict') sourceCounts.strict += 1;
          else if (trade.source === 'exploratory')
            sourceCounts.exploratory += 1;
          else if (trade.source === 'scout') sourceCounts.scout += 1;
          else if (trade.source === 'paper-carry') sourceCounts.paperCarry += 1;
          else sourceCounts.unknown += 1;
        }
        const holdingTimes = trades
          .map((row) => (row.closedAt ?? 0) - row.openedAt)
          .filter((value) => Number.isFinite(value) && value >= 0);
        const closedTimes = trades
          .map((row) => row.closedAt ?? row.openedAt)
          .filter((value) => value > 0 && Number.isFinite(value));
        const firstClosed = closedTimes.length ? Math.min(...closedTimes) : 0;
        const lastClosed = closedTimes.length ? Math.max(...closedTimes) : 0;
        const learning = state.learningSummary[strategy];
        return {
          rowId: `strategy:${strategy}`,
          strategy,
          trades: trades.length,
          strictTrades: sourceCounts.strict,
          exploratoryTrades: sourceCounts.exploratory,
          scoutTrades: sourceCounts.scout,
          paperCarryTrades: sourceCounts.paperCarry,
          unknownSourceTrades: sourceCounts.unknown,
          enabled,
          runStatus,
          runSymbol,
          runReason,
          runReasonAt,
          todayRealizedUsd:
            state.todayStrategyRealizedUsd?.[strategy] ??
            (state.todayStrategyRealizedUsd ? 0 : undefined),
          // The current outcomes contract does not expose independent
          // reconciliation or canonical strategy-level performance aggregates.
          // Do not derive profitability, returns, win rates, or cost ratios here.
          medianHoldingMs: holdingTimes.length
            ? median(holdingTimes)
            : undefined,
          averageHoldingMs: holdingTimes.length
            ? holdingTimes.reduce((sum, value) => sum + value, 0) /
              holdingTimes.length
            : undefined,
          periodStart: firstClosed,
          periodEnd: lastClosed,
          learningSamples: learning?.learning_samples,
          learningPositiveRate: learning?.positive_rate,
          learningAverageNet: learning?.average_net_return_percent,
          effectiveSizeMultiplier:
            state.strategyLearning[strategy]?.learning_multiplier,
          feedbackMultiplier:
            state.strategyLearning[strategy]?.learning_feedback_multiplier,
          scoutOutcomeSamples: learning?.scout_outcome_samples,
          scoutOutcomeAverageNet: learning?.scout_average_net_return_percent,
          pairedScoutSamples: learning?.paired_scout_samples,
          pairedScoutAverageLift: learning?.average_paired_scout_lift_percent,
          strictEntryGate: state.strictEntryGates[strategy],
          strictBaseStrengthFloor: state.strictBaseStrengthFloor,
          strictGateApplies: strategy.startsWith('live-'),
          scoutEnabled,
          scoutable,
        };
      })
      .sort((a, b) => a.strategy.localeCompare(b.strategy));
  }, [
    closedRows,
    state.learningSummary,
    state.strategyLearning,
    state.enabledStrategies,
    state.autoTraderEnabled,
    state.strategyDiagnostics,
    state.latestStrategyBlockers,
    state.latestStrategyEvaluations,
    state.strategyOrders,
    state.strictEntryGates,
    state.strictBaseStrengthFloor,
    state.todayStrategyRealizedUsd,
    state.openStrategyPositions,
    state.autoTraderStatusAvailable,
    state.datedCarryDiagnostics,
    openRows,
    scoutLearningByStrategy,
    settings.scoutStrategies,
    settings.strategies,
    settings.loading,
  ]);
  const visibleStrategyWinRates = useMemo(
    () =>
      hideDisabledStrategies
        ? strategyWinRates.filter((row) => row.enabled !== false)
        : strategyWinRates,
    [strategyWinRates, hideDisabledStrategies],
  );
  const selectedStrategyStatus = strategyWinRates.find(
    (row) => row.strategy === selectedStrategy,
  );
  const [selectedStrategySection, setSelectedStrategySection] = useState<
    'overview' | 'trades' | 'evidence'
  >('overview');
  const catalogueHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const selectedStrategyHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const catalogueScrollTopRef = useRef(0);
  const catalogueRestorePendingRef = useRef(false);
  const hasSelectedStrategyPage = Boolean(
    selectedStrategy &&
      viewState.sourceView === 'autotrader' &&
      (viewState.view === 'detail' || viewState.view === 'trades'),
  );
  useEffect(() => {
    if (hasSelectedStrategyPage) {
      requestAnimationFrame(() => selectedStrategyHeadingRef.current?.focus());
      return;
    }
    if (!catalogueRestorePendingRef.current) return;
    catalogueRestorePendingRef.current = false;
    requestAnimationFrame(() => {
      const heading = catalogueHeadingRef.current;
      const catalogueScroller = heading?.closest(
        '.v35-strategy-performance',
      ) as HTMLElement | null;
      if (catalogueScroller) {
        catalogueScroller.scrollTop = catalogueScrollTopRef.current;
      } else {
        window.scrollTo({ top: catalogueScrollTopRef.current });
      }
      heading?.focus({ preventScroll: true });
    });
  }, [hasSelectedStrategyPage]);
  const [catalogueQuery, setCatalogueQuery] = useState('');
  const [catalogueStatus, setCatalogueStatus] = useState<
    'all' | 'enabled' | 'disabled' | 'unavailable'
  >('all');
  const [catalogueMarket, setCatalogueMarket] = useState('all');
  const catalogueMarkets = useMemo(
    () =>
      [
        ...new Set(closedLedgerWindow.map((row) => row.symbol).filter(Boolean)),
      ].sort(),
    [closedLedgerWindow],
  );
  const catalogueStatusByStrategy = useMemo(
    () => new Map(strategyWinRates.map((row) => [row.strategy, row])),
    [strategyWinRates],
  );
  const catalogueRows = useMemo(() => {
    const query = catalogueQuery.trim().toLocaleLowerCase();
    return closedLedgerPerformanceByStrategy.filter(({ strategy }) => {
      const label = strategyLabel(strategy as Strategy).toLocaleLowerCase();
      const row = catalogueStatusByStrategy.get(strategy);
      if (
        query &&
        !label.includes(query) &&
        !strategy.toLocaleLowerCase().includes(query)
      )
        return false;
      if (catalogueStatus === 'enabled' && row?.enabled !== true) return false;
      if (catalogueStatus === 'disabled' && row?.enabled !== false)
        return false;
      if (catalogueStatus === 'unavailable' && row?.enabled !== undefined)
        return false;
      if (
        catalogueMarket !== 'all' &&
        !closedLedgerWindow.some(
          (outcome) =>
            outcome.strategy === strategy && outcome.symbol === catalogueMarket,
        )
      )
        return false;
      return true;
    });
  }, [
    closedLedgerPerformanceByStrategy,
    closedLedgerWindow,
    catalogueMarket,
    catalogueQuery,
    catalogueStatus,
    catalogueStatusByStrategy,
  ]);
  const entryReturnProfiles =
    settings.decisionParameters?.strategy_profiles ?? [];
  const entryReturnProfilesByStrategy = useMemo(() => {
    const groups = new Map<string, AutoTraderStrategyProfile[]>();
    const dailySymbols = new Set([
      'BTC-USDT',
      'ETH-USDT',
      'BNB-USDT',
      'XRP-USDT',
      'SOL-USDT',
      'ADA-USDT',
      'DOGE-USDT',
    ]);
    const portfolioSymbols = new Set([
      ...dailySymbols,
      'LTC-USDT',
      'TRX-USDT',
      'LINK-USDT',
      'AVAX-USDT',
    ]);
    const allowedSymbols = new Set(portfolioSymbols);
    for (const profile of entryReturnProfiles) {
      // Learning retains profiles beyond a strategy's evaluation universe.
      // Keep the expanded rows aligned with the symbol sets each strategy uses.
      const symbols =
        profile.strategy === 'trend-sleeves-btc200'
          ? new Set(['BTC-USDT', 'ETH-USDT', 'BNB-USDT'])
          : profile.strategy === 'risk-adjusted-trend-portfolio'
            ? portfolioSymbols
            : profile.strategy === 'dated-futures-carry'
              ? new Set(['BTC-USDT', 'ETH-USDT'])
              : [
                    'donchian-55-btc200',
                    'donchian-20-sma200',
                    'donchian-20-btc200',
                    'donchian-10-btc200',
                    'donchian-20-btc200-hold3',
                    'trend-50-200',
                    'relative-strength-90-sma200',
                    'risk-adjusted-monthly-momentum',
                    'rsi2-oversold-rebound',
                  ].includes(profile.strategy)
                ? dailySymbols
                : allowedSymbols;
      if (!symbols.has(profile.symbol)) continue;
      groups.set(profile.strategy, [
        ...(groups.get(profile.strategy) ?? []),
        profile,
      ]);
    }
    return groups;
  }, [entryReturnProfiles]);
  const latestProbeRiskByStrategySymbol = useMemo(() => {
    const latest = new Map<
      string,
      {
        openedAt: number;
        scale: number;
        sampleCount: number;
        direction?: string;
        regime?: string;
        regimeScoped: boolean;
      }
    >();
    for (const row of [...state.rows, ...state.closedLedgerRows]) {
      const risk = row.explorationRisk;
      if (row.source !== 'exploratory' || !risk || !Number.isFinite(risk.scale))
        continue;
      const key = `${row.strategy}:${row.symbol}`;
      const prior = latest.get(key);
      if (!prior || row.openedAt >= prior.openedAt)
        latest.set(key, {
          openedAt: row.openedAt,
          scale: risk.scale,
          sampleCount: risk.sampleCount,
          direction: risk.direction ?? row.direction,
          regime: risk.marketRegime,
          regimeScoped: risk.regimeScoped,
        });
    }
    return latest;
  }, [state.rows, state.closedLedgerRows]);
  // Keep column definitions stable across live settings and evidence updates.
  // AG Grid can otherwise reapply definition widths and visibly resize columns.
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const entryProfilesByStrategyRef = useRef(entryReturnProfilesByStrategy);
  entryProfilesByStrategyRef.current = entryReturnProfilesByStrategy;
  const expandedEntryStrategiesRef = useRef(expandedEntryStrategies);
  expandedEntryStrategiesRef.current = expandedEntryStrategies;
  const computedStrategyGridRows = useMemo(
    () =>
      visibleStrategyWinRates.flatMap((row) => {
        const profiles = entryReturnProfilesByStrategy.get(row.strategy) ?? [];
        const evidenceProfiles = profiles.flatMap((profile) => {
          const evidence = profile.walk_forward_evidence;
          const samples = evidence?.sampleCount;
          return evidence && typeof samples === 'number' && samples > 0
            ? [{ evidence, samples }]
            : [];
        });
        const evidenceSampleCount = evidenceProfiles.reduce(
          (sum, item) => sum + item.samples,
          0,
        );
        const probeRisks = profiles.flatMap((profile) => {
          const risk = latestProbeRiskByStrategySymbol.get(
            `${row.strategy}:${profile.symbol}`,
          );
          return risk ? [risk] : [];
        });
        const master = {
          ...row,
          rowId: `strategy:${row.strategy}`,
          rowType: 'strategy' as const,
          entryAverageNetReturn:
            evidenceSampleCount > 0 &&
            evidenceProfiles.every(
              ({ evidence }) =>
                typeof evidence.averageNetReturnPercent === 'number',
            )
              ? evidenceProfiles.reduce(
                  (sum, { evidence, samples }) =>
                    sum + evidence.averageNetReturnPercent! * samples,
                  0,
                ) / evidenceSampleCount
              : undefined,
          entryPositiveRate:
            evidenceSampleCount > 0 &&
            evidenceProfiles.every(
              ({ evidence }) => typeof evidence.positiveNetRate === 'number',
            )
              ? evidenceProfiles.reduce(
                  (sum, { evidence, samples }) =>
                    sum + evidence.positiveNetRate! * samples,
                  0,
                ) / evidenceSampleCount
              : undefined,
          entrySampleCount: evidenceSampleCount || undefined,
          entryRiskMultiplier: probeRisks.length
            ? probeRisks.reduce((sum, value) => sum + value.scale, 0) /
              probeRisks.length
            : undefined,
          entryRiskContext: probeRisks.length
            ? `Average across ${probeRisks.length} symbols with a recent exploratory entry.`
            : undefined,
        };
        if (!expandedEntryStrategies.has(row.strategy) || profiles.length === 0)
          return [master];
        return [
          master,
          ...profiles.map((profile) => {
            const evaluation =
              state.latestStrategyEvaluationsByPosition[
                `${row.strategy}:${profile.symbol}`
              ];
            const strategyBlocker = settings.latestStrategyBlockers.find(
              (blocker) =>
                blocker.strategy === row.strategy &&
                blocker.symbol === profile.symbol,
            );
            const workerResult = settings.latestSymbolEntryResults
              .filter(
                (result) =>
                  result.strategy === row.strategy &&
                  result.symbol === profile.symbol,
              )
              .sort(
                (left, right) =>
                  (right.timestamp_ms ?? 0) - (left.timestamp_ms ?? 0),
              )[0];
            const symbolBlockers = settings.symbolGateHits
              .filter((hit) => hit.symbol === profile.symbol)
              .sort((a, b) => (b.last_seen_ms ?? 0) - (a.last_seen_ms ?? 0))
              .slice(0, 1);
            const workerReason = workerResult
              ? workerResult.reason ||
                (workerResult.decision
                  ? `Strategy: ${workerResult.decision}`
                  : 'No worker decision or skip report received for this symbol')
              : undefined;
            const workerDiagnosticAge =
              workerResult &&
              (workerResult.decision === undefined ||
                workerResult.decision === null) &&
              workerResult.timestamp_ms !== undefined &&
              workerResult.timestamp_ms !== null
                ? reasonAge(workerResult.timestamp_ms)
                : undefined;
            const fallbackReason = workerDiagnosticAge
              ? `${workerReason} · ${workerDiagnosticAge}`
              : strategyBlocker
                ? `${strategyBlocker.reason} · ${reasonAge(strategyBlocker.timestamp_ms)}`
                : symbolBlockers.length
                  ? symbolBlockers
                      .map((hit) => `${hit.direction}: ${hit.last_detail}`)
                      .join('; ')
                  : workerResult
                    ? workerResult.timestamp_ms
                      ? `${workerReason} · ${reasonAge(workerResult.timestamp_ms)}`
                      : workerReason
                    : 'No worker decision or skip report received for this symbol';
            const probeRisk = latestProbeRiskByStrategySymbol.get(
              `${row.strategy}:${profile.symbol}`,
            );
            return {
              rowId: `symbol:${row.strategy}:${profile.symbol}`,
              rowType: 'symbol' as const,
              strategy: row.strategy,
              symbol: profile.symbol,
              entryAverageNetReturn:
                profile.walk_forward_evidence?.averageNetReturnPercent,
              entryPositiveRate: profile.walk_forward_evidence?.positiveNetRate,
              entrySampleCount: profile.walk_forward_evidence?.sampleCount,
              entryRiskMultiplier: probeRisk?.scale,
              entryRiskContext: probeRisk
                ? `Latest probe: ${probeRisk.direction ?? 'direction unavailable'} · ${probeRisk.regime ?? 'regime unavailable'} regime · n=${probeRisk.sampleCount}${probeRisk.regimeScoped ? ' (regime scoped)' : ' (symbol fallback)'}.`
                : undefined,
              entryWhyNoEntry: workerDiagnosticAge
                ? fallbackReason
                : entryEvaluationReason(evaluation, fallbackReason),
            } as StrategyWinRateRow;
          }),
        ];
      }),
    [
      visibleStrategyWinRates,
      entryReturnProfilesByStrategy,
      latestProbeRiskByStrategySymbol,
      expandedEntryStrategies,
      state.latestStrategyEvaluationsByPosition,
      settings.latestStrategyBlockers,
      settings.latestSymbolEntryResults,
      settings.symbolGateHits,
    ],
  );
  // Preserve object identity for rows whose values did not change. AG Grid
  // uses getRowId plus row object identity to reconcile immutable rowData;
  // recreating every object here makes frequent snapshots look like updates
  // to the whole grid and can disrupt expanded rows.
  const previousStrategyRows = useRef(new Map<string, StrategyWinRateRow>());
  const strategyGridRows = useMemo(() => {
    const previous = previousStrategyRows.current;
    const next = new Map<string, StrategyWinRateRow>();
    const rows = computedStrategyGridRows.map((row) => {
      const prior = previous.get(row.rowId);
      const unchanged =
        prior &&
        Object.keys(row).length === Object.keys(prior).length &&
        Object.keys(row).every(
          (key) =>
            row[key as keyof StrategyWinRateRow] ===
            prior[key as keyof StrategyWinRateRow],
        );
      const stableRow = unchanged ? prior : row;
      next.set(row.rowId, stableRow);
      return stableRow;
    });
    previousStrategyRows.current = next;
    return rows;
  }, [computedStrategyGridRows]);
  const entryEvidenceGroup: ColGroupDef<StrategyWinRateRow> = {
    headerName: 'Entry evidence · strategy aggregate / per symbol',
    headerClass: 'strategy-group-learning',
    children: [
      {
        colId: 'entryAverageNetReturn',
        headerName: 'Net avg',
        headerTooltip:
          'Strategy rows show the sample-weighted aggregate across symbol profiles. Expanded symbol rows show Scout walk-forward average net return for that symbol and active parameter profile.',
        field: 'entryAverageNetReturn',
        cellClassRules: signed,
        valueFormatter: ({ value }) => pct(value),
        width: 72,
        minWidth: 72,
        maxWidth: 82,
        flex: 0,
      },
      {
        colId: 'entryPositiveRate',
        headerName: 'Positive%',
        headerTooltip:
          'Sample-weighted positive net rate across symbol profiles on strategy rows; per-symbol rate on expanded rows.',
        field: 'entryPositiveRate',
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? (value * 100).toFixed(1) + '%'
            : '—',
        width: 78,
        minWidth: 72,
        maxWidth: 86,
        flex: 0,
      },
      {
        colId: 'entrySampleCount',
        headerName: 'Samples',
        headerTooltip:
          'Total walk-forward samples across symbol profiles on strategy rows; per-symbol count on expanded rows.',
        field: 'entrySampleCount',
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? value.toLocaleString()
            : '—',
        width: 62,
        minWidth: 58,
        maxWidth: 68,
        flex: 0,
      },
      {
        colId: 'entryRiskMultiplier',
        headerName: 'Probe ×',
        headerTooltip:
          'Latest contextual exploratory size multiplier. Symbol rows show that strategy-symbol’s latest probe; strategy rows average the latest multiplier for each visible symbol. Strict entries remain governed by Scout evidence.',
        field: 'entryRiskMultiplier',
        tooltipField: 'entryRiskContext',
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? value.toFixed(2) + '×'
            : '—',
        width: 72,
        minWidth: 66,
        maxWidth: 78,
        flex: 0,
      },
      {
        colId: 'entryWhyNoEntry',
        headerName: 'Why no entry?',
        headerTooltip:
          'Latest blocker for this symbol. Uses its walk-forward evidence when no evaluation is recorded.',
        field: 'entryWhyNoEntry',
        tooltipField: 'entryWhyNoEntry',
        width: 300,
        minWidth: 240,
        flex: 0,
      },
    ],
  };
  const strategyColumns = useMemo<
    (ColDef<StrategyWinRateRow> | ColGroupDef<StrategyWinRateRow>)[]
  >(
    () => [
      {
        field: 'strategy',
        headerName: 'Strategy',
        valueGetter: ({ data }) => {
          if (!data) return '';
          if (data.rowType === 'symbol') return '↳ ' + (data.symbol ?? '');
          const hasEvidence = Boolean(
            entryProfilesByStrategyRef.current.get(data.strategy)?.length,
          );
          const expander = hasEvidence
            ? expandedEntryStrategiesRef.current.has(data.strategy)
              ? '▾ '
              : '▸ '
            : '';
          return expander + strategyLabel(data.strategy);
        },
        cellRenderer: ({ data }: ICellRendererParams<StrategyWinRateRow>) => {
          if (!data) return null;
          if (data.rowType === 'symbol') {
            return (
              <span className="auto-trader-entry-evidence-symbol-label">
                ↳ {data.symbol}
              </span>
            );
          }
          const label = strategyLabel(data.strategy);
          if (!entryProfilesByStrategyRef.current.get(data.strategy)?.length)
            return (
              <span className="auto-trader-strategy-label">
                <span aria-hidden="true" />
                {label}
              </span>
            );
          const expanded = expandedEntryStrategiesRef.current.has(
            data.strategy,
          );
          return (
            <button
              type="button"
              className="auto-trader-entry-evidence-expander-button"
              aria-expanded={expanded}
              aria-label={`${expanded ? 'Collapse' : 'Expand'} ${label} symbol entry evidence`}
            >
              <span aria-hidden="true">{expanded ? '▾' : '▸'}</span>
              {label}
            </button>
          );
        },
        headerClass: 'strategy-column-strategy-header strategy-group-end',
        cellClass: 'strategy-column-strategy-cell strategy-group-end',
        cellStyle: { backgroundColor: 'var(--surface-inset)' },
        width: 240,
        minWidth: 170,
        flex: 0,
      },
      {
        headerName: 'Source-reported today P&L',
        headerClass: 'strategy-group-performance',
        children: colorStrategyColumns(
          [
            {
              field: 'todayRealizedUsd',
              headerName: 'Today P&L',
              headerTooltip:
                'Today’s realized P&L for this strategy. Includes partial exits from positions that are still open; excludes unrealized P&L. Converted using the latest quote currency rates.',
              cellClassRules: signed,
              valueFormatter: ({ value }) =>
                typeof value === 'number' && Number.isFinite(value)
                  ? usd.format(value)
                  : '—',
              width: 78,
              minWidth: 78,
              maxWidth: 86,
              flex: 0,
            },
          ],
          'performance',
        ),
      },
      entryEvidenceGroup,
      {
        headerName: 'Closed audit outcome rows by source',
        headerClass: 'strategy-group-sample',
        children: colorStrategyColumns(
          [
            {
              field: 'trades',
              headerName: 'Trades',
              headerTooltip:
                'Raw count of fully closed outcomes in the AutoTrader audit-derived outcomes model. These rows are not independently reconciled performance samples.',
              width: 58,
              minWidth: 58,
              maxWidth: 64,
              flex: 0,
            },
            ...(
              [
                ['strictTrades', 'Strict'],
                ['exploratoryTrades', 'Exploratory'],
                ['scoutTrades', 'Scout'],
                ['paperCarryTrades', 'Carry'],
                ['unknownSourceTrades', 'Unknown'],
              ] as const
            ).map(([field, headerName]) => ({
              field,
              headerName,
              headerTooltip: `Raw closed outcome rows classified as ${headerName.toLowerCase()} by the existing outcomes source contract.`,
              width: 76,
              minWidth: 68,
              maxWidth: 84,
              flex: 0,
            })),
          ],
          'sample',
        ),
      },
      {
        headerName: 'Strategy status',
        headerClass: 'strategy-group-status',
        children: colorStrategyColumns(
          [
            {
              field: 'enabled',
              headerName: 'On',
              cellRenderer: ({ data }: { data?: StrategyWinRateRow }) =>
                data ? (
                  <input
                    type="checkbox"
                    aria-label={'Enable ' + strategyLabel(data.strategy)}
                    checked={data.enabled === true}
                    disabled={
                      settingsRef.current.loading || settingsRef.current.busy
                    }
                    onClick={(event) => event.stopPropagation()}
                    onChange={(event) => {
                      const currentSettings = settingsRef.current;
                      const strategies = event.target.checked
                        ? [
                            ...currentSettings.strategies,
                            data.strategy as Strategy,
                          ]
                        : currentSettings.strategies.filter(
                            (item) => item !== data.strategy,
                          );
                      settingsModel.setStrategies(strategies);
                      void settingsModel.saveLimits();
                    }}
                  />
                ) : null,
              width: 42,
              minWidth: 42,
              maxWidth: 48,
              flex: 0,
            },
            {
              field: 'scoutEnabled',
              headerName: 'Scout',
              headerTooltip:
                'Evaluate this strategy through Scout samples. Scout selection is independent of trading enablement.',
              cellRenderer: ({ data }: { data?: StrategyWinRateRow }) =>
                data ? (
                  <input
                    type="checkbox"
                    aria-label={
                      'Enable Scout for ' + strategyLabel(data.strategy)
                    }
                    checked={data.scoutEnabled === true}
                    disabled={
                      !data.scoutable ||
                      settingsRef.current.loading ||
                      settingsRef.current.busy
                    }
                    onClick={(event) => event.stopPropagation()}
                    onChange={(event) => {
                      const currentSettings = settingsRef.current;
                      const strategies = event.target.checked
                        ? [
                            ...currentSettings.scoutStrategies,
                            data.strategy as Strategy,
                          ]
                        : currentSettings.scoutStrategies.filter(
                            (item) => item !== data.strategy,
                          );
                      settingsModel.setScoutStrategies(strategies);
                      void settingsModel.saveLimits();
                    }}
                  />
                ) : null,
              width: 52,
              minWidth: 52,
              maxWidth: 58,
              flex: 0,
            },
          ],
          'status',
        ),
      },
      {
        headerName: 'Trade profile',
        headerClass: 'strategy-group-profile',
        children: colorStrategyColumns(
          [
            {
              field: 'medianHoldingMs',
              headerName: 'Hold M/A',
              headerTooltip:
                'Median and average time from entry to final exit.',
              valueFormatter: ({ value, data }) =>
                typeof value === 'number' &&
                typeof data?.averageHoldingMs === 'number'
                  ? durationLabel(value) +
                    ' / ' +
                    durationLabel(data.averageHoldingMs)
                  : '—',
              width: 82,
              minWidth: 82,
              maxWidth: 92,
              flex: 0,
            },
          ],
          'profile',
        ),
      },
      {
        headerName: 'Learning evidence · separate from paper outcomes',
        headerClass: 'strategy-group-learning',
        children: colorStrategyColumns(
          [
            {
              field: 'learningAverageNet',
              headerName: 'Trade net',
              headerTooltip:
                'Average net return from closed trades received by Learning in the last 7 days, pooled across symbols. Scout counterfactuals are reported separately.',
              cellClassRules: signed,
              valueFormatter: ({ value }) => pct(value),
              width: 72,
              minWidth: 72,
              maxWidth: 82,
              flex: 0,
            },
            {
              field: 'learningSamples',
              headerName: 'Trade n',
              headerTooltip:
                'Closed trade outcomes received by Learning in the last 7 days, pooled across symbols.',
              valueFormatter: ({ value }) =>
                typeof value === 'number' && Number.isFinite(value)
                  ? value.toLocaleString()
                  : '—',
              width: 60,
              minWidth: 60,
              maxWidth: 68,
              flex: 0,
            },
            {
              field: 'feedbackMultiplier',
              headerName: 'Feedback ×',
              headerTooltip:
                'Learning feedback multiplier from closed trade outcomes. Zero means new live entries are paused unless market-specific Scout evidence supports a capped probe.',
              valueFormatter: ({ value }) =>
                typeof value === 'number' && Number.isFinite(value)
                  ? '×' + value.toFixed(2)
                  : '—',
              width: 78,
              minWidth: 74,
              maxWidth: 84,
              flex: 0,
            },
            {
              field: 'effectiveSizeMultiplier',
              headerName: 'Size ×',
              headerTooltip:
                'Multiplier currently applied to this strategy’s effective budget. During recovery, a positive market-specific Scout profile may receive a capped probe size.',
              valueFormatter: ({ value }) =>
                typeof value === 'number' && Number.isFinite(value)
                  ? '×' + value.toFixed(2)
                  : '—',
              width: 70,
              minWidth: 66,
              maxWidth: 76,
              flex: 0,
            },
            {
              field: 'scoutOutcomeAverageNet',
              headerName: 'Scout net',
              headerTooltip:
                'Average Scout outcome return for today, including paired parameter comparisons. Paired comparison returns are also summarized separately.',
              cellClassRules: signed,
              valueFormatter: ({ value }) => pct(value),
              width: 72,
              minWidth: 72,
              maxWidth: 82,
              flex: 0,
            },
            {
              field: 'pairedScoutAverageLift',
              headerName: 'Paired lift',
              headerTooltip:
                'Average Scout variant-minus-baseline net return for paired parameter comparisons today.',
              cellClassRules: signed,
              valueFormatter: ({ value }) => pct(value),
              width: 76,
              minWidth: 76,
              maxWidth: 86,
              flex: 0,
            },
            {
              field: 'pairedScoutSamples',
              headerName: 'Pairs n',
              headerTooltip:
                'Paired Scout parameter comparison outcomes today, pooled across symbols.',
              valueFormatter: ({ value }) =>
                typeof value === 'number' && Number.isFinite(value)
                  ? value.toLocaleString()
                  : '—',
              width: 60,
              minWidth: 60,
              maxWidth: 68,
              flex: 0,
            },
          ],
          'learning',
        ),
      },
    ],
    [settingsModel],
  );
  return (
    <section
      className="feed-section auto-trader-outcomes-embedded v35-operator-card v35-strategy-performance"
      aria-label="Strategy performance"
    >
      {!hasSelectedStrategyPage && (
        <div className="v35-strategy-performance__heading">
          <div>
            <h2>Strategy performance</h2>
            <p>Closed-trade evidence and strategy-level drill-down</p>
          </div>
          <OperatorStatus tone={state.loading ? 'warning' : 'neutral'}>
            {state.loading
              ? 'Refreshing outcomes'
              : viewState.sourceView === 'scouts'
                ? `${scoutOutcomeCount.toLocaleString()} raw Scout outcomes`
                : `${closedRows.length} returned closed audit rows · Strict closed rows ${evidenceSummary.strictRows.toLocaleString()} · Exploratory closed rows ${evidenceSummary.exploratoryRows.toLocaleString()} · ${performanceTimeRangeLabel(viewState.performanceTimeRange)}`}
          </OperatorStatus>
        </div>
      )}
      {!hasSelectedStrategyPage && <QeprCandidateCatalogPanel />}
      {hasSelectedStrategyPage ? (
        <section
          className="v36-strategy-detail-nav"
          aria-label="Selected strategy navigation"
        >
          <button
            className="v36-strategy-detail-nav__back"
            type="button"
            onClick={() => {
              catalogueRestorePendingRef.current = true;
              model.returnToCatalogue();
              setSelectedStrategySection('overview');
            }}
          >
            ← Back to all strategies
          </button>
          <nav
            className="v36-strategy-detail-nav__breadcrumb"
            aria-label="Strategy location"
          >
            <span>Strategy catalogue</span>
            <span aria-hidden="true">/</span>
            <span aria-current="page">
              {strategyLabel(selectedStrategy as Strategy)}
            </span>
          </nav>
          <h2
            className="v36-strategy-detail-nav__title"
            ref={selectedStrategyHeadingRef}
            tabIndex={-1}
          >
            {strategyLabel(selectedStrategy as Strategy)}
          </h2>
          <OperatorTabBar
            label={`${strategyLabel(selectedStrategy as Strategy)} sections`}
            selectedId={selectedStrategySection}
            onSelect={(id) => {
              if (id === 'trades') {
                model.openStrategyTrades();
                setSelectedStrategySection('trades');
              } else {
                model.setView('detail');
                setSelectedStrategySection(
                  id as typeof selectedStrategySection,
                );
              }
            }}
            tabs={STRATEGY_DETAIL_TABS.map((tab) => ({ ...tab }))}
          />
          <nav
            className="v36-strategy-detail-nav__global"
            aria-label="Other strategy views"
          >
            <span>All strategies</span>
            <button type="button" onClick={() => model.setView('heatmap')}>
              Coverage
            </button>
            <button type="button" onClick={() => model.setView('history')}>
              Recent history
            </button>
          </nav>
        </section>
      ) : (
        <OperatorTabBar
          label="Strategy performance views"
          selectedId={viewState.view}
          onSelect={(id) => {
            model.setView(id as typeof viewState.view);
            if (id === 'performance') model.returnToCatalogue();
          }}
          tabs={[
            { id: 'performance', label: 'Strategy catalogue' },
            { id: 'heatmap', label: 'Coverage' },
            { id: 'history', label: 'Recent history' },
          ]}
        />
      )}
      {viewState.sourceView === 'autotrader' && (
        <div
          className="v35-strategy-performance__controls"
          role="group"
          aria-label="Strategy performance filters"
        >
          <label>
            Period
            <select
              aria-label="Strategy performance period"
              value={viewState.performanceTimeRange}
              onChange={(event) =>
                model.setPerformanceTimeRange(
                  event.target.value as typeof viewState.performanceTimeRange,
                )
              }
            >
              <option value="7d">Last 7 days</option>
              <option value="30d">Last 30 days</option>
              <option value="90d">Last 90 days</option>
              <option value="ytd">Year to date (UTC)</option>
              <option value="custom">Custom dates (UTC)</option>
              <option value="all">All returned rows</option>
            </select>
          </label>
          {viewState.performanceTimeRange === 'custom' && (
            <>
              <label>
                From (UTC)
                <input
                  type="date"
                  aria-label="Strategy performance custom start date UTC"
                  value={viewState.performanceCustomRange.from}
                  onChange={(event) =>
                    model.setPerformanceCustomRange({
                      ...viewState.performanceCustomRange,
                      from: event.target.value,
                    })
                  }
                />
              </label>
              <label>
                Through (UTC)
                <input
                  type="date"
                  aria-label="Strategy performance custom end date UTC"
                  value={viewState.performanceCustomRange.through}
                  onChange={(event) =>
                    model.setPerformanceCustomRange({
                      ...viewState.performanceCustomRange,
                      through: event.target.value,
                    })
                  }
                />
              </label>
              {(!viewState.performanceCustomRange.from ||
                !viewState.performanceCustomRange.through) && (
                <span className="muted" role="status">
                  Choose both UTC dates; no rows are included until the range is
                  complete.
                </span>
              )}
              {viewState.performanceCustomRange.from &&
                viewState.performanceCustomRange.through &&
                viewState.performanceCustomRange.from >
                  viewState.performanceCustomRange.through && (
                  <span className="warning" role="alert">
                    Start date must not be after the end date.
                  </span>
                )}
            </>
          )}
        </div>
      )}
      {!hasSelectedStrategyPage && (
        <OperatorTabBar
          label="Performance evidence source"
          selectedId={viewState.sourceView}
          onSelect={(id) =>
            model.setSourceView(id as typeof viewState.sourceView)
          }
          tabs={[
            { id: 'autotrader', label: 'AutoTrader' },
            { id: 'scouts', label: 'Scouts' },
          ]}
        />
      )}
      {!hasSelectedStrategyPage && (
        <OperatorMetricStrip
          label="Strategy performance summary"
          metrics={
            viewState.sourceView === 'scouts'
              ? [
                  {
                    label: 'Scout outcomes',
                    value: scoutOutcomeCount.toLocaleString(),
                    detail:
                      STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.rawScoutOutcomes,
                  },
                  {
                    label: 'Positive outcomes',
                    value: scoutPositiveCount.toLocaleString(),
                    detail:
                      'Learning-reported positive observations; not accepted independent gains.',
                  },
                  {
                    label: 'Accepted gain',
                    value: 'Unavailable',
                    detail:
                      STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.acceptedScoutGain,
                  },
                  {
                    label: 'Effective N',
                    value: 'Unavailable',
                    detail:
                      STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.scoutEffectiveSampleSize,
                  },
                  {
                    label: 'Paper net P&L',
                    value: 'Not Scout evidence',
                    detail:
                      STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.paperNetPnl,
                  },
                ]
              : [
                  {
                    label: 'Configured strategies',
                    value: settings.loading
                      ? 'Unavailable'
                      : settings.strategies.length.toLocaleString(),
                    detail: settings.loading
                      ? 'Settings have not finished loading; the configured count is unknown.'
                      : 'Enabled strategy identities reported by the current settings response.',
                  },
                  {
                    label: 'Closed audit rows',
                    value: closedRows.length.toLocaleString(),
                    detail: `${performanceTimeRangeLabel(viewState.performanceTimeRange)} returned rows; this is not a complete reconciled trade count.`,
                  },
                  {
                    label: 'Reconciled net P&L',
                    value: 'Unavailable',
                    detail:
                      'The current outcomes response is audit evidence and does not provide independent canonical fill-and-fee reconciliation.',
                  },
                  {
                    label: 'Validated win rate',
                    value: 'Unavailable',
                    detail:
                      'A complete, independently validated closed-trade denominator is not supplied by the current contracts.',
                  },
                ]
          }
        />
      )}
      {viewState.view === 'performance' &&
        (viewState.sourceView === 'scouts' ? (
          <>
            <CompactTable label="Raw Scout outcome counts by strategy">
              <thead>
                <tr>
                  <th scope="col">Strategy</th>
                  <th scope="col">Raw outcomes</th>
                  <th scope="col">Positive outcomes</th>
                  <th scope="col">Net P&amp;L</th>
                  <th scope="col">Effective N</th>
                </tr>
              </thead>
              <tbody>
                {scoutEvidenceRows.map((row) => (
                  <tr key={row.strategy}>
                    <th scope="row">
                      {strategyLabel(row.strategy as Strategy)}
                    </th>
                    <td>{row.outcomes}</td>
                    <td>{row.positiveOutcomes}</td>
                    <td>Unavailable · Scout evidence</td>
                    <td>Unavailable</td>
                  </tr>
                ))}
                {scoutEvidenceRows.length === 0 && (
                  <tr>
                    <td colSpan={5}>No Scout outcome rows returned.</td>
                  </tr>
                )}
              </tbody>
            </CompactTable>
            <p className="auto-trader-strategy-winrate-note">
              Scout observations are separate research evidence, not executed
              AutoTrader trades. Raw counts do not represent accepted
              independent gains, effective sample size or promotion eligibility.
              The Learning summary has no event-time filter, so these counts
              remain aggregate.
            </p>
          </>
        ) : (
          <>
            <h2
              className="v36-strategy-catalogue__heading"
              ref={catalogueHeadingRef}
              tabIndex={-1}
            >
              Strategy catalogue
            </h2>
            <div
              className="v36-strategy-catalogue__filters"
              aria-label="Strategy catalogue filters"
            >
              <label>
                Search strategies
                <input
                  type="search"
                  aria-label="Search strategies"
                  placeholder="Name or strategy ID"
                  value={catalogueQuery}
                  onChange={(event) => setCatalogueQuery(event.target.value)}
                />
              </label>
              <label>
                Status
                <select
                  aria-label="Strategy catalogue status"
                  value={catalogueStatus}
                  onChange={(event) =>
                    setCatalogueStatus(
                      event.target.value as typeof catalogueStatus,
                    )
                  }
                >
                  <option value="all">All statuses</option>
                  <option value="enabled">Enabled</option>
                  <option value="disabled">Disabled</option>
                  <option value="unavailable">Unavailable</option>
                </select>
              </label>
              <label>
                Market
                <select
                  aria-label="Strategy catalogue market"
                  value={catalogueMarket}
                  onChange={(event) => setCatalogueMarket(event.target.value)}
                >
                  <option value="all">All markets</option>
                  {catalogueMarkets.map((symbol) => (
                    <option value={symbol} key={symbol}>
                      {symbol}
                    </option>
                  ))}
                </select>
              </label>
              <span
                className="v36-strategy-catalogue__result-count"
                role="status"
              >
                {catalogueRows.length} strategies
              </span>
            </div>
            <CompactTable label="Strategy catalogue and closed ledger performance">
              <thead>
                <tr>
                  <th scope="col">Strategy</th>
                  <th scope="col">Status</th>
                  <th scope="col">Closed ledger rows</th>
                  <th scope="col">Closed net P&amp;L</th>
                </tr>
              </thead>
              <tbody>
                {catalogueRows.map(({ strategy, closedRows, netPnlUsd }) => (
                  <tr key={strategy}>
                    <th scope="row">
                      <span className="v36-strategy-catalogue__strategy-name">
                        {strategyLabel(strategy as Strategy)}
                      </span>
                      <button
                        type="button"
                        onClick={(event) => {
                          const catalogueScroller =
                            catalogueHeadingRef.current?.closest(
                              '.v35-strategy-performance',
                            ) as HTMLElement | null;
                          catalogueScrollTopRef.current =
                            catalogueScroller?.scrollTop ?? window.scrollY;
                          setSelectedStrategySection('overview');
                          model.openStrategyDetail(strategy);
                          event.currentTarget.blur();
                        }}
                        aria-label={`View ${strategyLabel(strategy as Strategy)} strategy details`}
                        className="v36-strategy-catalogue__detail-button"
                      >
                        Open detail →
                      </button>
                    </th>
                    <td>
                      <span
                        className="v36-strategy-catalogue__status"
                        data-enabled={
                          catalogueStatusByStrategy.get(strategy)?.enabled ??
                          'unknown'
                        }
                      >
                        {catalogueStatusByStrategy.get(strategy)?.enabled ===
                        true
                          ? 'Enabled'
                          : catalogueStatusByStrategy.get(strategy)?.enabled ===
                              false
                            ? 'Disabled'
                            : 'Unavailable'}
                      </span>
                      <span className="v36-strategy-catalogue__run-state">
                        {catalogueStatusByStrategy.get(strategy)?.runStatus ??
                          'Status unavailable'}
                      </span>
                      <StrategyBlockerExplanation
                        runStatus={
                          catalogueStatusByStrategy.get(strategy)?.runStatus ??
                          'Status unavailable'
                        }
                        runSymbol={
                          catalogueStatusByStrategy.get(strategy)?.runSymbol
                        }
                        runReason={
                          catalogueStatusByStrategy.get(strategy)?.runReason ??
                          ''
                        }
                        runReasonAt={
                          catalogueStatusByStrategy.get(strategy)?.runReasonAt
                        }
                      />
                    </td>
                    <td>{closedRows.toLocaleString()}</td>
                    <td data-tone={outcomeTone(netPnlUsd)}>
                      {netPnlUsd === null
                        ? 'Unavailable'
                        : signedUsd(netPnlUsd)}
                    </td>
                  </tr>
                ))}
                {catalogueRows.length === 0 && (
                  <tr>
                    <td colSpan={4}>
                      {state.loading
                        ? 'Loading strategy catalogue…'
                        : catalogueMarket !== 'all'
                          ? `No returned closed outcome rows for ${catalogueMarket} in this period.`
                          : 'No strategies match these filters.'}
                    </td>
                  </tr>
                )}
              </tbody>
            </CompactTable>
            <details className="v36-strategy-catalogue__coverage">
              <summary>Period coverage and metric limitations</summary>
              <p role="status">
                Counts include returned closed audit rows with close timestamps
                in the selected range ending{' '}
                {new Date(viewState.performanceWindowEndMs).toLocaleString()}.{' '}
                Custom dates are inclusive UTC days; future timestamps are
                excluded as of that sample time.{' '}
                {viewState.performanceRowsMissingCloseTimestamp.toLocaleString()}{' '}
                returned closed row(s) without a usable close timestamp{' '}
                {viewState.performanceTimeRange === 'all'
                  ? 'are included in All returned rows.'
                  : 'are omitted from the bounded range.'}{' '}
                Outcome snapshot completeness is not provided.
              </p>
              <p>
                Audit net P&amp;L is descriptive finite audit evidence, not an
                independent fill-and-fee reconciliation. Validated win rate,
                profit factor, effective sample size, drawdown and strategy
                ranking remain unavailable without complete authoritative
                denominators.
              </p>
            </details>
          </>
        ))}
      {viewState.view === 'heatmap' &&
        (viewState.sourceView === 'scouts' ? (
          <p className="auto-trader-strategy-winrate-note">
            Symbol-level Scout outcome coverage is unavailable in the current
            Learning summary contract.
          </p>
        ) : (
          <div>
            <p className="auto-trader-strategy-winrate-note">
              Closed audit-row coverage only. Cell intensity represents returned
              row count; it does not represent financial performance,
              eligibility or independent sample size.
            </p>
            <CompactTable label="Closed audit row coverage heatmap by strategy and symbol">
              <thead>
                <tr>
                  <th scope="col">Strategy</th>
                  {coverageHeatmap.symbols.map((symbol) => (
                    <th scope="col" key={symbol}>
                      {symbol}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {coverageHeatmap.rows.map((row) => (
                  <tr key={row.strategy}>
                    <th scope="row">
                      {strategyLabel(row.strategy as Strategy)}
                    </th>
                    {row.cells.map((cell) => (
                      <td key={cell.symbol} data-intensity={cell.intensity}>
                        {cell.closedAuditRows || '—'}
                      </td>
                    ))}
                  </tr>
                ))}
                {coverageHeatmap.rows.length === 0 && (
                  <tr>
                    <td
                      colSpan={Math.max(1, coverageHeatmap.symbols.length + 1)}
                    >
                      No closed audit coverage.
                    </td>
                  </tr>
                )}
              </tbody>
            </CompactTable>
          </div>
        ))}
      {viewState.view === 'history' &&
        (viewState.sourceView === 'scouts' ? (
          <div className="v35-strategy-performance__history">
            <button type="button" onClick={() => model.setView('performance')}>
              Back to performance
            </button>
            <p className="auto-trader-strategy-winrate-note">
              Row-level Scout history is unavailable in the current aggregate
              Learning summary contract.
            </p>
          </div>
        ) : (
          <div className="v35-strategy-performance__history">
            <button type="button" onClick={() => model.setView('performance')}>
              Back to performance
            </button>
            <CompactTable label="Recent closed audit outcome history">
              <thead>
                <tr>
                  <th scope="col">Closed</th>
                  <th scope="col">Symbol</th>
                  <th scope="col">Strategy</th>
                  <th scope="col">Source</th>
                  <th scope="col">Profile</th>
                  <th scope="col">Financial result</th>
                </tr>
              </thead>
              <tbody>
                {closedHistory.map((row) => (
                  <tr key={row.rowId}>
                    <td>
                      {row.closedAt
                        ? new Date(row.closedAt).toLocaleString()
                        : 'Unavailable'}
                    </td>
                    <td>{row.symbol}</td>
                    <td>{strategyLabel(row.strategy as Strategy)}</td>
                    <td>{row.source}</td>
                    <td>
                      {row.entryProfileId
                        ? `${row.entryProfileId}${row.entryProfileVersion === null ? '' : ` · v${row.entryProfileVersion}`}`
                        : 'Unavailable'}
                    </td>
                    <td>Unavailable pending independent reconciliation</td>
                  </tr>
                ))}
                {closedHistory.length === 0 && (
                  <tr>
                    <td colSpan={6}>No closed audit history.</td>
                  </tr>
                )}
              </tbody>
            </CompactTable>
          </div>
        ))}
      {(viewState.view === 'detail' || viewState.view === 'trades') && (
        <section
          className="v35-strategy-performance__drilldown"
          aria-label={
            viewState.view === 'detail'
              ? 'Selected strategy detail'
              : 'Selected strategy closed trades'
          }
        >
          {!selectedStrategy ? (
            <p role="status">
              Strategy selection is unavailable. Return to the catalogue and
              choose a strategy.
            </p>
          ) : selectedStrategySection === 'overview' ? (
            <>
              <dl className="v36-strategy-detail__profile">
                <div>
                  <dt>Markets in returned outcomes</dt>
                  <dd>
                    {selectedStrategyMarkets.length === 0
                      ? 'Unavailable'
                      : selectedStrategyMarkets.length === 1
                        ? selectedStrategyMarkets[0]
                        : `${selectedStrategyMarkets.length} markets`}
                  </dd>
                </div>
                <div>
                  <dt>Configured state</dt>
                  <dd>
                    {selectedStrategyStatus?.enabled === true
                      ? 'Enabled in settings'
                      : selectedStrategyStatus?.enabled === false
                        ? 'Disabled in settings'
                        : 'Unavailable'}
                  </dd>
                </div>
                <div>
                  <dt>Current operational status</dt>
                  <dd>{selectedStrategyStatus?.runStatus ?? 'Unavailable'}</dd>
                </div>
                <div>
                  <dt>Latest entry blocker</dt>
                  <dd>
                    <StrategyBlockerExplanation
                      runStatus={
                        selectedStrategyStatus?.runStatus ?? 'Unavailable'
                      }
                      runSymbol={selectedStrategyStatus?.runSymbol}
                      runReason={selectedStrategyStatus?.runReason ?? ''}
                      runReasonAt={selectedStrategyStatus?.runReasonAt}
                    />
                    {!selectedStrategyStatus ||
                    selectedStrategyStatus.runStatus === 'Unavailable'
                      ? 'Blocker information is unavailable.'
                      : selectedStrategyStatus.runStatus !== 'Blocked'
                        ? 'No blocker is reported for the current operational status.'
                        : null}
                  </dd>
                </div>
                <div>
                  <dt>Recorded profile attribution</dt>
                  <dd>
                    {selectedStrategyProfile?.entryProfileId
                      ? `${selectedStrategyProfile.entryProfileId}${selectedStrategyProfile.entryProfileVersion == null ? '' : ` · v${selectedStrategyProfile.entryProfileVersion}`}`
                      : 'Unavailable · no returned row links a profile'}
                  </dd>
                </div>
                <div>
                  <dt>Performance period</dt>
                  <dd>
                    {performanceTimeRangeLabel(viewState.performanceTimeRange)}
                  </dd>
                </div>
                <div>
                  <dt>Open positions</dt>
                  <dd>
                    {state.autoTraderStatusAvailable
                      ? openRows
                          .filter((row) => row.strategy === selectedStrategy)
                          .length.toLocaleString()
                      : 'Unavailable'}
                  </dd>
                </div>
              </dl>
              <OperatorMetricStrip
                label="Selected strategy closed-trade evidence"
                metrics={[
                  {
                    label: 'Closed rows',
                    value: selectedStrategyRows.length.toLocaleString(),
                    detail:
                      'Returned closed AutoTrader outcome rows in the selected period.',
                  },
                  {
                    label: 'Audit net P&L',
                    value:
                      selectedStrategyMetrics?.netPnlUsd == null
                        ? 'Unavailable'
                        : signedUsd(selectedStrategyMetrics.netPnlUsd),
                    detail:
                      STRATEGY_PERFORMANCE_UNAVAILABLE_REASONS.closedAuditRows,
                  },
                  {
                    label: 'Win rate',
                    value:
                      selectedStrategyMetrics?.winRate == null
                        ? 'Unavailable'
                        : `${(selectedStrategyMetrics.winRate * 100).toFixed(1)}%`,
                    detail: 'Closed, finite, non-breakeven outcomes only.',
                  },
                  {
                    label: 'Reported fees',
                    value:
                      reportedFeesUsd == null
                        ? 'Unavailable'
                        : signedUsd(-reportedFeesUsd),
                    detail: `Sum of ${reportedFees.length} closed outcome row(s) reporting USD fees; descriptive, not independently reconciled.`,
                  },
                  {
                    label: 'Profit factor',
                    value:
                      selectedStrategyMetrics?.profitFactor == null
                        ? 'Unavailable'
                        : selectedStrategyMetrics.profitFactor.toFixed(2),
                    detail:
                      'Unavailable when the returned cohort lacks the evidence needed to calculate it.',
                  },
                ]}
              />
              <div className="v35-strategy-performance__detail-grid">
                <section aria-label="Recent closed outcome net P&L">
                  <h3>Recent closed-outcome net P&amp;L</h3>
                  {datedNetOutcomeRows.length ? (
                    <>
                      <div
                        className="strategy-outcome-bars"
                        role="img"
                        aria-label={`Net P&L per returned closed outcome for ${selectedStrategy}; descriptive rows, not a complete reconciled time series`}
                      >
                        {datedNetOutcomeRows.map((row) => (
                          <div className="strategy-outcome-bar" key={row.rowId}>
                            <span>
                              {row.symbol} ·{' '}
                              {new Date(row.closedAt!).toLocaleDateString()}
                            </span>
                            <span className="strategy-outcome-bar__track">
                              <span
                                className={
                                  'strategy-outcome-bar__fill' +
                                  (row.netPnlUsd! < 0 ? ' is-negative' : '')
                                }
                                style={{
                                  width:
                                    maxAbsNetOutcome > 0
                                      ? `${Math.max(2, (Math.abs(row.netPnlUsd!) / maxAbsNetOutcome) * 100)}%`
                                      : '0%',
                                }}
                              />
                            </span>
                            <strong>{signedUsd(row.netPnlUsd!)}</strong>
                          </div>
                        ))}
                      </div>
                      <p>
                        Returned rows with close timestamps and reported net USD
                        P&amp;L only · descriptive, not a complete or
                        independently reconciled history.
                      </p>
                    </>
                  ) : (
                    <p>
                      No dated closed outcomes with reported net USD P&amp;L are
                      available for this strategy and period.
                    </p>
                  )}
                </section>
                <section aria-label="Strategy comparison limits">
                  <h3>Evidence limits</h3>
                  <p>
                    These are returned AutoTrader outcome rows, not an
                    independent canonical fill-and-fee reconciliation. Effective
                    sample size, drawdown and strategy ranking remain
                    unavailable.
                  </p>
                </section>
              </div>
              <button
                type="button"
                onClick={() => {
                  model.openStrategyTrades();
                  setSelectedStrategySection('trades');
                }}
                disabled={selectedStrategyRows.length === 0}
              >
                View {selectedStrategyRows.length.toLocaleString()} closed trade
                rows
              </button>
            </>
          ) : selectedStrategySection === 'evidence' ? (
            <section
              className="v36-strategy-detail-evidence"
              aria-label="Selected strategy evidence"
            >
              <h3>Evidence available for this strategy</h3>
              <dl className="v36-strategy-detail-evidence__summary">
                <div>
                  <dt>Returned closed audit rows</dt>
                  <dd>{selectedStrategyRows.length.toLocaleString()}</dd>
                </div>
                <div>
                  <dt>Performance period</dt>
                  <dd>
                    {performanceTimeRangeLabel(viewState.performanceTimeRange)}
                  </dd>
                </div>
                <div>
                  <dt>Outcome completeness</dt>
                  <dd>
                    Unavailable · source contract does not report completeness
                  </dd>
                </div>
                <div>
                  <dt>Independent reconciliation</dt>
                  <dd>Unavailable · not supplied</dd>
                </div>
              </dl>
              <details className="v36-strategy-catalogue__coverage" open>
                <summary>Metric limitations</summary>
                <p>
                  Returned rows are descriptive AutoTrader audit evidence, not
                  an independently reconciled trade cohort. Validated win rate,
                  profit factor, effective sample size, drawdown and strategy
                  ranking are unavailable without complete authoritative
                  denominators.
                </p>
              </details>
            </section>
          ) : (
            <>
              <p role="status">
                Showing{' '}
                {selectedStrategyRows.length === 0
                  ? 0
                  : tradePage * tradePageSize + 1}
                –
                {Math.min(
                  (tradePage + 1) * tradePageSize,
                  selectedStrategyRows.length,
                )}{' '}
                of {selectedStrategyRows.length.toLocaleString()} returned
                closed outcome rows for the selected period. Row values are
                descriptive source data, not independent reconciliation.
              </p>
              <CompactTable label="Selected strategy closed trade ledger">
                <thead>
                  <tr>
                    <th scope="col">Closed</th>
                    <th scope="col">Trade / decision</th>
                    <th scope="col">Symbol</th>
                    <th scope="col">Side</th>
                    <th scope="col">Profile</th>
                    <th scope="col">Fees USD</th>
                    <th scope="col">Net P&amp;L USD</th>
                    <th scope="col">Reconciliation</th>
                  </tr>
                </thead>
                <tbody>
                  {visibleTradeRows.map((row) => (
                    <tr key={row.rowId}>
                      <td>
                        {typeof row.closedAt === 'number' &&
                        Number.isFinite(row.closedAt)
                          ? new Date(row.closedAt).toLocaleString()
                          : 'Unavailable'}
                      </td>
                      <td>{row.tradeId ?? row.decisionId ?? 'Unavailable'}</td>
                      <td>{row.symbol || 'Unavailable'}</td>
                      <td>{row.side || 'Unavailable'}</td>
                      <td>
                        {row.entryProfileId
                          ? `${row.entryProfileId}${row.entryProfileVersion == null ? '' : ` · v${row.entryProfileVersion}`}`
                          : 'Unavailable'}
                      </td>
                      <td>
                        {typeof row.feesUsd === 'number' &&
                        Number.isFinite(row.feesUsd)
                          ? signedUsd(-row.feesUsd)
                          : 'Unavailable'}
                      </td>
                      <td>
                        {typeof row.netPnlUsd === 'number' &&
                        Number.isFinite(row.netPnlUsd)
                          ? signedUsd(row.netPnlUsd)
                          : 'Unavailable'}
                      </td>
                      <td>
                        {row.independentReconciliation?.status ??
                          'Unavailable · not supplied'}
                      </td>
                    </tr>
                  ))}
                  {visibleTradeRows.length === 0 && (
                    <tr>
                      <td colSpan={8}>
                        No closed trade rows are available for this strategy and
                        period.
                      </td>
                    </tr>
                  )}
                </tbody>
              </CompactTable>
              <div className="v35-strategy-performance__pagination">
                <button
                  type="button"
                  disabled={tradePage <= 0}
                  onClick={() => model.setTradeLedgerPage(tradePage - 1)}
                >
                  Previous
                </button>
                <span>
                  Page {tradePage + 1} of {tradePageCount}
                </span>
                <button
                  type="button"
                  disabled={tradePage >= tradePageCount - 1}
                  onClick={() => model.setTradeLedgerPage(tradePage + 1)}
                >
                  Next
                </button>
              </div>
            </>
          )}
        </section>
      )}
      <details className="v35-strategy-performance__diagnostics" hidden>
        <summary>Entry, status and Learning diagnostics</summary>
        <div className="auto-trader-strategy-winrate-heading">
          <strong className="auto-trader-strategy-winrate-title">
            Strategy performance evidence
          </strong>
          <label>
            <input
              type="checkbox"
              checked={hideDisabledStrategies}
              onChange={(event) =>
                updateHideDisabledStrategies(event.target.checked)
              }
            />{' '}
            Hide disabled strategies
          </label>
        </div>
        <div
          className="auto-trader-strategy-column-group-controls"
          aria-label="Visible column groups"
        >
          {STRATEGY_COLUMN_GROUPS.map(({ id, label }) => (
            <label key={id}>
              <input
                type="checkbox"
                checked={visibleColumnGroups[id]}
                onChange={(event) =>
                  updateColumnGroupVisibility(id, event.target.checked)
                }
              />{' '}
              {label}
            </label>
          ))}
        </div>
        <div
          className="auto-trader-strategy-winrate-note"
          role="status"
          aria-label="Strategy performance evidence status"
        >
          <strong>
            {state.loading
              ? 'Loading audit outcome evidence.'
              : evidenceSummary.auditClosedRows === 0
                ? 'No fully closed audit outcomes are available.'
                : `${evidenceSummary.auditClosedRows} fully closed audit outcome row${evidenceSummary.auditClosedRows === 1 ? '' : 's'} available.`}
          </strong>{' '}
          Source rows: strict {evidenceSummary.strictRows}, exploratory{' '}
          {evidenceSummary.exploratoryRows}, Scout {evidenceSummary.scoutRows},
          carry {evidenceSummary.paperCarryRows}, unknown{' '}
          {evidenceSummary.unknownSourceRows}. Independent financial
          reconciliation is not exposed by the current outcomes contract, so no
          validated profitability, expectancy, effective sample size, or
          strategy ranking is reported here. Learning and Scout evidence below
          remain separate from actual paper-trade outcome rows.
        </div>
        <p className="auto-trader-strategy-winrate-note">
          “Today P&amp;L” is the source-reported AutoTrader realized-P&amp;L
          field; it is not an independently reconciled figure. Raw closed counts
          include only closed audit-derived outcomes. Strict, exploratory,
          Scout, carry, and unknown source classifications are shown separately.
        </p>
        <div className="data-grid-wrap signal-info-grid auto-trader-strategy-winrate-grid">
          <AgGridReact<StrategyWinRateRow>
            rowData={strategyGridRows}
            columnDefs={strategyColumns}
            onRowClicked={({ data }) => {
              if (!data || data.rowType === 'symbol') return;
              if (!entryReturnProfilesByStrategy.get(data.strategy)?.length)
                return;
              model.toggleExpandedEntryStrategy(data.strategy);
            }}
            postSortRows={({ nodes }) => {
              const symbolRowsByStrategy = new Map<string, typeof nodes>();
              for (const node of nodes) {
                if (node.data?.rowType !== 'symbol') continue;
                const strategyRows =
                  symbolRowsByStrategy.get(node.data.strategy) ?? [];
                strategyRows.push(node);
                symbolRowsByStrategy.set(node.data.strategy, strategyRows);
              }
              const rowsInMasterDetailOrder = nodes
                .filter((node) => node.data?.rowType !== 'symbol')
                .flatMap((node) => [
                  node,
                  ...(node.data
                    ? (symbolRowsByStrategy.get(node.data.strategy) ?? [])
                    : []),
                ]);
              nodes.splice(0, nodes.length, ...rowsInMasterDetailOrder);
            }}
            rowClassRules={{
              'auto-trader-entry-evidence-master-row': ({ data }) =>
                data?.rowType === 'strategy' &&
                Boolean(
                  entryReturnProfilesByStrategy.get(data.strategy)?.length,
                ),
              'auto-trader-entry-evidence-symbol-row': ({ data }) =>
                data?.rowType === 'symbol',
            }}
            onGridReady={({ api }) => {
              strategyGridApi.current = api;
              try {
                const saved = viewState.gridColumnStateJson;
                if (saved) {
                  const parsed = JSON.parse(saved);
                  if (Array.isArray(parsed))
                    api.applyColumnState({
                      state: parsed.map((column) => ({ ...column, flex: 0 })),
                      applyOrder: true,
                    });
                }
              } catch {
                // Ignore invalid or unavailable saved grid state.
              }
              for (const group of STRATEGY_COLUMN_GROUPS) {
                api.setColumnsVisible(
                  group.children,
                  visibleColumnGroups[group.id],
                );
              }
            }}
            onColumnResized={({ api, finished }) => {
              if (finished) saveStrategyGridState(api);
            }}
            onColumnMoved={({ api, finished }) => {
              if (finished) saveStrategyGridState(api);
            }}
            onColumnVisible={({ api }) => {
              saveStrategyGridState(api);
            }}
            onColumnPinned={({ api }) => saveStrategyGridState(api)}
            onSortChanged={({ api }) => saveStrategyGridState(api)}
            getRowId={strategyGridGetRowId}
            defaultColDef={strategyGridDefaultColDef}
            maintainColumnOrder
            theme={theme}
            domLayout="normal"
            alwaysShowVerticalScroll
            rowHeight={26}
            headerHeight={28}
          />
        </div>
        {visibleStrategyWinRates.length === 0 && !state.loading && (
          <p className="positions-empty">
            {hideDisabledStrategies
              ? 'No enabled strategies to show.'
              : 'No closed trades to calculate strategy win rates yet.'}
          </p>
        )}
      </details>
    </section>
  );
}
