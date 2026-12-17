import { BehaviorSubject, type Subscription } from 'rxjs';
import {
  type AutoTraderOutcome,
  type AutoTraderOutcomesModel,
  type ExecutableThresholdCrossing,
} from './AutoTraderOutcomesModel';

export type ExcursionView =
  | 'overview'
  | 'continuation'
  | 'transitions'
  | 'sensitivity';
export type ExcursionSource = 'all' | 'autotrader' | 'scouts';
export type ExcursionRange = '30d' | '90d' | 'all';
export const EXCURSION_EVIDENCE_NOTICE =
  'Surfaced records are non-empirical; do not use them for natural-lifecycle, profitability, Learning, or promotion claims.';

export function excursionPanelStatus(
  view: ExcursionView,
  recordCount: number,
  completeExcursionCount: number,
  postExitCount: number,
) {
  switch (view) {
    case 'continuation':
      return postExitCount > 0
        ? `${postExitCount} records include post-exit observations; horizon coverage and cohort outcomes are not provided.`
        : 'Unavailable: no post-exit observation evidence is available.';
    case 'transitions':
      return 'Unavailable: original-cohort terminal transition counts and complete-window denominators are not provided.';
    case 'sensitivity':
      return 'Unavailable: no independently validated policy sensitivity results are provided.';
    case 'overview':
      return recordCount === 0
        ? 'No records match the selected filters.'
        : `${completeExcursionCount} records include complete authoritative excursion-event coverage.`;
  }
}

export type ExcursionTrade = {
  id: string;
  trade: AutoTraderOutcome;
  stopLossLabel: string;
  takeProfitLabel: string;
  exitReasonLabel: string;
  timelineLabel: string;
  grossMfePercent?: number;
  grossMaePercent?: number;
  thresholdCrossings: ExecutableThresholdCrossing[];
  thresholdCrossingEvidenceStatus?: string;
  excursionEvidenceComplete: boolean;
  initialRiskEligible: boolean;
  originalRiskQuote?: number;
  postExitAvailable: boolean;
  profileProvenanceAvailable: boolean;
};

function protectionLabel(
  trade: AutoTraderOutcome,
  threshold: number | undefined,
): string {
  // This exact AutoTrader strategy contract is confirmed as signal-managed
  // with both hard barriers disabled. Do not display its inactive fallback
  // percentages as active stops or targets.
  if (
    trade.strategy === 'risk-adjusted-monthly-momentum' &&
    trade.exitControlMode === 'signal_managed'
  )
    return 'None · signal-managed; no hard barrier';
  return typeof threshold === 'number' && Number.isFinite(threshold)
    ? `${threshold.toFixed(3)}%`
    : 'Unavailable from source evidence';
}

function exitReasonLabel(trade: AutoTraderOutcome): string {
  if (trade.status !== 'Closed' || trade.closedAt === undefined)
    return 'Pending · position open';
  return trade.exitReason || 'Unavailable from source evidence';
}

function tradeTimelineLabel(trade: AutoTraderOutcome): string {
  const recorded = [
    trade.exitParameterProvenance?.selected_at_ms
      ? `Selected ${new Date(trade.exitParameterProvenance.selected_at_ms).toLocaleString()}`
      : undefined,
    trade.currentPmBarrier
      ? `PM barrier ${trade.currentPmBarrier.status ?? 'present'}`
      : undefined,
    trade.profitProtection?.triggered
      ? 'Profit protection triggered'
      : undefined,
    trade.closedAt
      ? `Closed ${new Date(trade.closedAt).toLocaleString()}`
      : undefined,
  ].filter((value): value is string => Boolean(value));
  if (recorded.length > 0) return recorded.join(' → ');
  if (
    trade.strategy === 'risk-adjusted-monthly-momentum' &&
    trade.exitControlMode === 'signal_managed' &&
    trade.status !== 'Closed'
  )
    return 'Signal-managed exit · no hard barrier · position open';
  return 'Unavailable from source evidence';
}

export type AutoTraderExcursionsState = {
  active: boolean;
  nowMs: number;
  loading: boolean;
  error?: string;
  view: ExcursionView;
  source: ExcursionSource;
  range: ExcursionRange;
  strategy: string;
  strategyOptions: string[];
  trades: ExcursionTrade[];
  selectedTradeId?: string;
  sourceCount: number;
  completeExcursionCount: number;
  incompleteExcursionCount: number;
};

/** Model-owned filtering and selection for the read-only excursion research view. */
export class AutoTraderExcursionsModel {
  readonly state$ = new BehaviorSubject<AutoTraderExcursionsState>({
    active: false,
    nowMs: Date.now(),
    loading: true,
    view: 'overview',
    source: 'all',
    range: '30d',
    strategy: 'all',
    strategyOptions: [],
    trades: [],
    sourceCount: 0,
    completeExcursionCount: 0,
    incompleteExcursionCount: 0,
  });
  private subscription?: Subscription;
  private sourceRows: AutoTraderOutcome[] = [];
  private sourceLoading = true;
  private sourceError?: string;
  private readonly outcomes: AutoTraderOutcomesModel;
  private readonly now: () => number;
  private freshnessTimer?: ReturnType<typeof setInterval>;

  constructor(outcomes: AutoTraderOutcomesModel, now: () => number = Date.now) {
    this.outcomes = outcomes;
    this.now = now;
    this.state$.next({ ...this.state$.value, nowMs: now() });
  }

  start() {
    if (this.subscription) return;
    this.outcomes.start();
    this.subscription = this.outcomes.state$.subscribe((state) => {
      this.sourceLoading = state.loading;
      this.sourceError =
        state.error ===
        'AutoTrader positions or closed trade audit are unavailable.'
          ? state.error
          : state.operationalSummary?.stale
            ? (state.operationalSummary.error ?? state.error)
            : undefined;
      this.sourceRows = [...state.rows, ...state.closedLedgerRows];
      this.project();
    });
    this.state$.next({ ...this.state$.value, active: true });
    this.freshnessTimer = setInterval(() => this.refreshClock(), 5_000);
  }

  stop() {
    if (!this.subscription && !this.state$.value.active) return;
    this.subscription?.unsubscribe();
    this.subscription = undefined;
    if (this.freshnessTimer) clearInterval(this.freshnessTimer);
    this.freshnessTimer = undefined;
    this.outcomes.stop();
    this.state$.next({
      ...this.state$.value,
      active: false,
    });
  }

  refreshClock(nowMs = this.now()) {
    this.state$.next({ ...this.state$.value, nowMs });
    this.project();
  }

  setView(view: ExcursionView) {
    this.state$.next({ ...this.state$.value, view });
  }

  setSource(source: ExcursionSource) {
    this.state$.next({
      ...this.state$.value,
      source,
      selectedTradeId: undefined,
    });
    this.project();
  }

  setRange(range: ExcursionRange) {
    this.state$.next({
      ...this.state$.value,
      range,
      selectedTradeId: undefined,
    });
    this.project();
  }

  setStrategy(strategy: string) {
    this.state$.next({
      ...this.state$.value,
      strategy,
      selectedTradeId: undefined,
    });
    this.project();
  }

  selectTrade(id?: string) {
    const current = this.state$.value;
    const exists =
      id === undefined || current.trades.some((row) => row.id === id);
    if (!exists) return;
    this.state$.next({ ...current, selectedTradeId: id });
  }

  private project() {
    const state = this.state$.value;
    const nowMs = state.nowMs;
    const since =
      state.range === 'all'
        ? undefined
        : nowMs - (state.range === '30d' ? 30 : 90) * 86_400_000;
    const unique = new Map<string, AutoTraderOutcome>();
    for (const row of this.sourceRows)
      unique.set(row.tradeId ?? row.rowId, row);
    const sourceAndRange = [...unique.values()].filter((row) => {
      const isScout = row.scout || row.source === 'scout';
      return (
        (state.source === 'all' ||
          (state.source === 'scouts' ? isScout : !isScout)) &&
        (since === undefined ||
          row.closedAt === undefined ||
          row.closedAt >= since)
      );
    });
    const strategyOptions = [
      ...new Set(sourceAndRange.map((row) => row.strategy).filter(Boolean)),
    ].sort((left, right) => left.localeCompare(right));
    const selected = sourceAndRange.filter(
      (row) => state.strategy === 'all' || row.strategy === state.strategy,
    );
    const trades = selected.map((trade) => ({
      id: trade.tradeId ?? trade.rowId,
      trade,
      stopLossLabel: protectionLabel(
        trade,
        trade.selectedStopLossPercent ?? trade.stopLossPercent,
      ),
      takeProfitLabel: protectionLabel(
        trade,
        trade.selectedTakeProfitPercent ?? trade.takeProfitPercent,
      ),
      exitReasonLabel: exitReasonLabel(trade),
      timelineLabel: tradeTimelineLabel(trade),
      grossMfePercent:
        trade.grossMfePercent ??
        trade.executablePricePathEvidence?.grossExecutableMfePercent ??
        undefined,
      grossMaePercent:
        trade.grossMaePercent ??
        trade.executablePricePathEvidence?.grossExecutableMaePercent ??
        undefined,
      thresholdCrossings: [
        ...(trade.executablePricePathEvidence?.thresholdCrossings ?? []),
      ].sort((left, right) => left.timestampMs - right.timestampMs),
      thresholdCrossingEvidenceStatus:
        trade.executablePricePathEvidence?.thresholdCrossingEvidenceStatus,
      initialRiskEligible:
        trade.initialRiskEvidence?.eligibleForRMultiple === true,
      originalRiskQuote: trade.initialRiskEvidence?.eligibleForRMultiple
        ? trade.initialRiskEvidence.quoteAmount
        : undefined,
      postExitAvailable: trade.postExitObservedAt !== undefined,
      profileProvenanceAvailable: Boolean(
        trade.exitProfileId && trade.exitProfileVersion !== undefined,
      ),
      excursionEvidenceComplete:
        trade.lifetimeExcursionEvidence?.eventMetricsComplete === true ||
        trade.lifetimeExcursionEvidence?.complete === true,
    }));
    const selectedTradeId = trades.some(
      (row) => row.id === state.selectedTradeId,
    )
      ? state.selectedTradeId
      : undefined;
    this.state$.next({
      ...state,
      nowMs,
      loading: this.sourceLoading,
      error: this.sourceError,
      strategyOptions,
      trades,
      selectedTradeId,
      sourceCount: selected.length,
      completeExcursionCount: trades.filter(
        (row) => row.excursionEvidenceComplete,
      ).length,
      incompleteExcursionCount: trades.filter(
        (row) => !row.excursionEvidenceComplete,
      ).length,
    });
  }
}
