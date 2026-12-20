import { BehaviorSubject } from 'rxjs';
import { uiReadRpc } from '../ui_read_api';

export type AutoTraderScoutPosition = {
  decisionId: string;
  symbol: string;
  strategy: string;
  profileSymbol?: string;
  strategyParameters?: Record<string, unknown>;
  source: 'Scout';
  scoutLevelPercent?: number;
  scoutParameterKey?: string;
  scoutParameterValue?: number;
  scoutParameterEntryEligible?: boolean;
  comparisonRole?: 'baseline' | 'variant';
  pairedDeltaPercent?: number;
  pairedDeltaTone?: 'is-positive' | 'is-negative' | 'is-flat';
  exitScenario: 'strategy' | 'tight' | 'wide';
  direction: 'bullish' | 'bearish' | 'unknown';
  strength: number;
  openedAt: number;
  durationLabel?: string;
  durationMs?: number;
  closedAt?: number;
  entryPrice?: number;
  entryBid?: number;
  entryAsk?: number;
  markPrice?: number;
  takerFeeRate: number;
  status: 'Open' | 'Won' | 'Lost' | 'Flat' | 'Outcome unavailable';
  netReturnPercent?: number;
  openNetReturnPercent?: number;
  displayNetReturnPercent?: number;
  netReturnLabel?: string;
  netVsBreakevenLeft?: number;
  netVsBreakevenWidth?: number;
  netVsBreakevenTone?: 'is-positive' | 'is-negative' | 'is-flat';
  netReturnEstimated?: boolean;
  returnBasis?: 'strategy exit' | 'ticker estimate';
  simulated?: boolean;
  horizonMarkouts?: Record<
    string,
    {
      horizonSeconds?: number;
      netReturnPercent?: number | null;
      grossReturnPercent?: number | null;
      executionCostPercent?: number | null;
      bestFavorablePercent?: number | null;
      worstAdversePercent?: number | null;
      timeToPositiveNetSeconds?: number | null;
      postExitNetReturnPercent?: number | null;
      observedAt?: number | null;
      takerFeeRate?: number | null;
      scoutPathEvidence?: ScoutPathEvidence;
      executablePathComparisonEligible?: boolean;
      executableMaximumFavorableExcursionPercent?: number | null;
      executableMaximumAdverseExcursionPercent?: number | null;
    }
  >;
};

export type ScoutPathEvidence = {
  schema_version?: number;
  status?: string;
  reason?: string | null;
  source?: string | null;
  completeness_basis?: string | null;
  completeness_reason?: string | null;
  per_symbol_freshness_guaranteed?: boolean;
  observation_only?: boolean;
  direction?: string | null;
  executable_side?: string | null;
  entry_quote_timestamp?: number | null;
  first_source_event_timestamp?: number | null;
  last_source_event_timestamp?: number | null;
  evaluated_timestamp?: number | null;
  source_freshness_ms?: number | null;
  sample_count?: number | null;
  maximum_gap_ms?: number | null;
  source_timestamps_monotonic?: boolean;
  maximum_favorable_excursion_percent?: number | null;
  maximum_adverse_excursion_percent?: number | null;
};

export type ScoutLearningSummary = {
  kind: 'Scout summary' | 'Parameter probe' | 'Breakout distance';
  symbol: string;
  strategy: string;
  scenario: 'strategy' | 'tight' | 'wide';
  parameter?: string;
  value?: number;
  entryEligible?: boolean;
  level?: number;
  count: number;
  wins: number;
  winRatePercent?: number;
  winRateColor?: string;
  average?: number;
  averageTone?: 'is-positive' | 'is-negative' | 'is-flat';
  pairedDeltaAverage?: number;
  pairedDeltaTone?: 'is-positive' | 'is-negative' | 'is-flat';
};

type ScoutCounts = {
  total: number;
  open: number;
  resolved: number;
  wins: number;
  losses: number;
  flats: number;
  unavailable: number;
};
export type ScoutSourceFilter = 'live' | 'all';
export type ScoutStatusFilter = 'all' | 'open' | 'closed';
export type ScoutWorkerCoverage = {
  complete: boolean;
  status: string;
  targetWorkers?: number;
  respondedWorkers?: number;
  failedWorkers?: number;
};
export type ScoutWorkerError = {
  strategy: string;
  status: number;
  error: string;
};
export type ScoutWorkerTiming = {
  strategy: string;
  elapsedMs: number;
};
type ScoutOutcomesResponse = {
  rows: AutoTraderScoutPosition[];
  summary: { all: ScoutCounts; live: ScoutCounts };
  openByStrategy?: Array<{ strategy: string; count: number }>;
  learningRows: ScoutLearningSummary[];
  symbols: string[];
  learningSymbol: string | null;
  learningOutcomes: Array<{
    strategy: string;
    count: number;
    positive: number;
    returnTotal: number;
  }>;
  updatedAt: number;
  source: ScoutSourceFilter;
  status: ScoutStatusFilter;
  page: number;
  pageNumber: number;
  pageSize: number;
  pageCount: number;
  totalRows: number;
  hasPrevious: boolean;
  hasNext: boolean;
  sortBy: string;
  sortDirection: 'asc' | 'desc';
  coverage?: ScoutWorkerCoverage;
  workerErrors?: ScoutWorkerError[];
  workerTimings?: ScoutWorkerTiming[];
};

type ScoutComparisonOutcome = {
  stage?: string;
  scout_comparison_id?: string;
  scout_comparison_role?: 'baseline' | 'variant';
  scout_net_return_percent?: number;
  paired_delta_percent?: number;
};

export function pairedScoutDeltas(
  outcomes: ScoutComparisonOutcome[],
): Map<string, number> {
  const returns = new Map<string, { baseline?: number; variant?: number }>();
  const deltas = new Map<string, number>();
  for (const outcome of outcomes) {
    const id = outcome.scout_comparison_id;
    if (outcome.stage !== 'scout-outcome' || !id) continue;
    if (
      typeof outcome.paired_delta_percent === 'number' &&
      Number.isFinite(outcome.paired_delta_percent)
    ) {
      deltas.set(id, outcome.paired_delta_percent);
    }
    if (
      (outcome.scout_comparison_role !== 'baseline' &&
        outcome.scout_comparison_role !== 'variant') ||
      typeof outcome.scout_net_return_percent !== 'number' ||
      !Number.isFinite(outcome.scout_net_return_percent)
    )
      continue;
    const pair = returns.get(id) ?? {};
    pair[outcome.scout_comparison_role] = outcome.scout_net_return_percent;
    returns.set(id, pair);
  }
  for (const [id, pair] of returns) {
    if (
      !deltas.has(id) &&
      typeof pair.baseline === 'number' &&
      typeof pair.variant === 'number'
    ) {
      deltas.set(id, pair.variant - pair.baseline);
    }
  }
  return deltas;
}

export class AutoTraderScoutModel {
  readonly state$ = new BehaviorSubject<
    ScoutOutcomesResponse & { loading: boolean; error?: string }
  >({
    rows: [],
    summary: {
      all: {
        total: 0,
        open: 0,
        resolved: 0,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
      live: {
        total: 0,
        open: 0,
        resolved: 0,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
    },
    openByStrategy: [],
    learningRows: [],
    symbols: [],
    learningSymbol: null,
    learningOutcomes: [],
    updatedAt: 0,
    source: 'live',
    status: 'all',
    page: 0,
    pageNumber: 1,
    pageSize: 50,
    pageCount: 0,
    totalRows: 0,
    hasPrevious: false,
    hasNext: false,
    workerTimings: [],
    sortBy: 'openedAt',
    sortDirection: 'desc',
    loading: true,
  });
  private timer?: ReturnType<typeof setTimeout>;
  private refreshing = false;
  private consumers = 0;
  private retryDelayMs = 2_000;
  private requestId = 0;
  private filterRevision = 0;
  private refreshPending = false;

  start() {
    this.consumers += 1;
    if (this.consumers > 1) return;
    this.retryDelayMs = 2_000;
    void this.refreshAndSchedule();
  }

  stop() {
    this.consumers = Math.max(0, this.consumers - 1);
    if (this.consumers > 0) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    this.refreshPending = false;
  }

  retry() {
    if (this.refreshing) return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    this.retryDelayMs = 2_000;
    void this.refreshAndSchedule();
  }

  setFilters(filters: {
    source?: ScoutSourceFilter;
    status?: ScoutStatusFilter;
    page?: number;
    learningSymbol?: string;
    sortBy?: string;
    sortDirection?: 'asc' | 'desc';
  }) {
    const current = this.state$.value;
    const next = {
      source: filters.source ?? current.source,
      status: filters.status ?? current.status,
      page: filters.page ?? 0,
      learningSymbol: filters.learningSymbol ?? current.learningSymbol ?? 'all',
      sortBy: filters.sortBy ?? current.sortBy,
      sortDirection: filters.sortDirection ?? current.sortDirection,
    };
    if (
      next.source === current.source &&
      next.status === current.status &&
      next.page === current.page &&
      next.learningSymbol === (current.learningSymbol ?? 'all') &&
      next.sortBy === current.sortBy &&
      next.sortDirection === current.sortDirection
    )
      return;
    this.filterRevision += 1;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    if (
      next.sortBy !== current.sortBy ||
      next.sortDirection !== current.sortDirection
    )
      next.page = 0;
    this.state$.next({
      ...current,
      ...next,
      rows: [],
      pageCount: 0,
      totalRows: 0,
      hasPrevious: false,
      hasNext: false,
      coverage: undefined,
      workerErrors: [],
      workerTimings: [],
      loading: true,
      error: undefined,
    });
    void this.refreshAndSchedule();
  }

  private async refreshAndSchedule(): Promise<void> {
    if (this.refreshing) {
      // RSocket request-response cannot be aborted by the view's AbortController.
      // Coalesce filter changes and issue one follow-up query after the current
      // worker fanout completes instead of leaving orphaned fanouts in flight.
      this.refreshPending = true;
      return;
    }
    await this.refresh();
    if (this.consumers === 0) return;
    if (this.refreshPending) {
      this.refreshPending = false;
      return this.refreshAndSchedule();
    }
    const failed = Boolean(this.state$.value.error);
    const delay = failed ? this.retryDelayMs : 60_000;
    this.retryDelayMs = failed
      ? Math.min(30_000, this.retryDelayMs * 2)
      : 2_000;
    if (this.timer) clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.refreshAndSchedule(), delay);
  }

  private async refresh() {
    const requestId = ++this.requestId;
    const filterRevision = this.filterRevision;
    this.refreshing = true;
    this.state$.next({ ...this.state$.value, loading: true, error: undefined });
    let resolvedPageRetry:
      | {
          resolvedCount: number;
          summary?: ScoutOutcomesResponse['summary'];
          coverage?: ScoutWorkerCoverage;
          workerErrors?: ScoutWorkerError[];
          workerTimings?: ScoutWorkerTiming[];
        }
      | undefined;
    let responseData: ScoutOutcomesResponse | undefined;
    try {
      const filters = this.state$.value;
      const query = new URLSearchParams({
        // This widget reports persisted Scout outcome history, not only today's
        // rows. The API already bounds the returned page and worker fanout.
        since_ms: '0',
        source: filters.source,
        status: filters.status,
        page: String(filters.page),
        page_size: String(filters.pageSize),
        learning_symbol: filters.learningSymbol ?? 'all',
        sort_by: filters.sortBy,
        sort_direction: filters.sortDirection,
      });
      let response = await uiReadRpc(
        '/scout/outcomes?' + query.toString(),
        20_000,
      );
      let data = (await response.json()) as ScoutOutcomesResponse;
      responseData = data;
      const selectedSummary = data.summary?.[filters.source];
      const resolvedCount =
        (selectedSummary?.resolved ?? 0) + (selectedSummary?.unavailable ?? 0);
      const hasResolvedOutcomes = resolvedCount > 0;
      const returnedResolvedRows = data.rows?.some(
        (row) => row.status !== 'Open',
      );
      if (
        response.ok &&
        filters.status === 'closed' &&
        hasResolvedOutcomes &&
        !returnedResolvedRows &&
        data.totalRows > 0
      ) {
        resolvedPageRetry = {
          resolvedCount,
          summary: data.summary,
          coverage: data.coverage,
          workerErrors: data.workerErrors,
          workerTimings: data.workerTimings,
        };
        // Some cached/legacy worker pages can contain the open population even
        // when the request asks for closed rows. Ask the existing endpoint to
        // order status groups first so resolved rows are visible without
        // changing the selected filter or expanding the page size.
        query.set('sort_by', 'status');
        query.set('sort_direction', 'desc');
        response = await uiReadRpc(
          '/scout/outcomes?' + query.toString(),
          20_000,
        );
        data = (await response.json()) as ScoutOutcomesResponse;
        responseData = data;
      }
      if (!response.ok) {
        const failedWorkers = data.workerErrors
          ?.map((worker) => worker.strategy)
          .join(', ');
        throw new Error(
          failedWorkers
            ? `Scout outcome workers timed out: ${failedWorkers}`
            : 'Scout outcome data unavailable',
        );
      }
      if (
        resolvedPageRetry &&
        !data.rows?.some((row) => row.status !== 'Open')
      ) {
        throw new Error(
          `Scout page retry returned no resolved rows although the summary reports ${resolvedPageRetry.resolvedCount} resolved outcomes`,
        );
      }
      if (
        requestId !== this.requestId ||
        filterRevision !== this.filterRevision
      )
        return;
      this.state$.next({
        ...data,
        source: filters.source,
        status: filters.status,
        workerTimings: data.workerTimings ?? [],
        loading: false,
        error: undefined,
      });
    } catch (error) {
      if (
        requestId === this.requestId &&
        filterRevision === this.filterRevision
      ) {
        const retryContext = resolvedPageRetry;
        const responseCoverage =
          responseData?.coverage ?? retryContext?.coverage;
        const coverage = retryContext
          ? {
              ...(responseCoverage ?? {
                complete: false,
                status: 'incomplete',
              }),
              complete: false,
              status: 'incomplete',
            }
          : responseCoverage;
        const message =
          error instanceof Error
            ? error.message
            : 'Could not load scout outcomes';
        const retryError = retryContext
          ? `Resolved Scout rows unavailable after a bounded retry (${retryContext.resolvedCount} reported): ${message}`
          : message;
        this.state$.next({
          ...this.state$.value,
          summary:
            responseData?.summary ??
            retryContext?.summary ??
            this.state$.value.summary,
          coverage: coverage ?? this.state$.value.coverage,
          workerErrors:
            responseData?.workerErrors ??
            retryContext?.workerErrors ??
            this.state$.value.workerErrors,
          workerTimings:
            responseData?.workerTimings ??
            retryContext?.workerTimings ??
            this.state$.value.workerTimings,
          loading: false,
          error: retryError,
        });
      }
    } finally {
      if (requestId === this.requestId) {
        this.refreshing = false;
      }
    }
  }
}

export const autoTraderScoutModel = new AutoTraderScoutModel();
