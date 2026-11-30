import { useEffect, useMemo, useState } from 'react';
import { AgGridReact } from 'ag-grid-react';
import {
  ClientSideRowModelModule,
  ModuleRegistry,
  themeQuartz,
  type ColDef,
  type ICellRendererParams,
} from 'ag-grid-community';
import {
  AutoTraderLearningWidgetModel,
  LEARNING_DECISION_LOOKBACKS,
  LEARNING_DECISION_WINDOW_MS,
} from '../models/AutoTraderLearningWidgetModel';
import type {
  LearningRow,
  LearningDecision,
  TradeEffectivenessRow,
  EvidenceCoverageCohort,
  EvidenceRequestCoverage,
  EvidenceRequestsResponse,
} from '../models/AutoTraderLearningWidgetModel';
import { AutoTraderLearningDecisionDetails } from './AutoTraderLearningDecisionDetails';
import { useBehaviorSnapshot } from '@workspace/ui-platform';

ModuleRegistry.registerModules([ClientSideRowModelModule]);
const learningGridTheme = themeQuartz.withParams({
  accentColor: '#8296ad',
  backgroundColor: '#0d0f12',
  borderColor: '#242a31',
  foregroundColor: '#e7e7e7',
  headerBackgroundColor: '#11151a',
  headerTextColor: '#a0a6ad',
  rowHoverColor: '#141b24',
});

const signedPercentPoints = (value: number | null) =>
  value == null ? '—' : `${value > 0 ? '+' : ''}${value.toFixed(3)} pp`;

function evidenceRequestStatusLabel(status: string | undefined) {
  const labels: Record<string, string> = {
    pending: 'Queued',
    running: 'Collecting',
    dispatched: 'Awaiting Scout outcome',
    capacity_blocked: 'Capacity blocked',
    waiting_for_market: 'Waiting for market data',
    completed: 'Request complete',
    failed: 'Failed or waiting to retry',
  };
  return status
    ? (labels[status] ?? status.replaceAll('_', ' '))
    : 'Unavailable';
}

function evidenceFreshnessLabel(status: string | null) {
  if (status === 'missing') return 'Missing';
  if (status === 'stale') return 'Stale';
  if (status === 'fresh') return 'Fresh';
  return 'Unavailable';
}

function evidenceTimestamp(value: number | null | undefined) {
  return typeof value === 'number' && value > 0
    ? new Date(value).toLocaleString()
    : 'Unavailable';
}

function relatedEvidenceRequest(
  cohort: EvidenceCoverageCohort,
  requests: EvidenceRequestCoverage[],
) {
  return requests.find(
    ({ request }) =>
      request.symbol === cohort.symbol &&
      request.strategy === cohort.strategy &&
      request.profile_id === cohort.profile_id &&
      (cohort.regime == null || request.regime === cohort.regime) &&
      (cohort.horizon == null || request.horizon === cohort.horizon),
  );
}

export function EvidenceCoveragePanel({
  response,
  error,
}: {
  response: EvidenceRequestsResponse | null;
  error?: string;
}) {
  return (
    <section
      className="auto-trader-evidence-coverage"
      aria-label="Evidence coverage"
    >
      <div className="auto-trader-evidence-coverage-heading">
        <div>
          <strong>Evidence coverage and acquisition</strong>
          <small>
            Learning-owned Scout requests; coverage freshness is measured at the
            symbol, strategy, and profile level.
          </small>
        </div>
        {response && (
          <small>As of {evidenceTimestamp(response.as_of_ms)}</small>
        )}
      </div>
      {error && (
        <p className="auto-trader-learning-error" role="alert">
          Evidence coverage unavailable: {error}
        </p>
      )}
      {!response ? (
        <p>
          {error
            ? 'Coverage state could not be loaded.'
            : 'Loading evidence coverage…'}
        </p>
      ) : (
        <>
          <div className="auto-trader-evidence-coverage-subheading">
            <strong>Active profile coverage</strong>
            <small>
              {Math.min(response.coverage_cohorts.length, 100).toLocaleString()}
              {' / '}
              {response.total_coverage_cohorts.toLocaleString()} cohorts shown
              {response.omitted_coverage_cohorts > 0
                ? ` · ${response.omitted_coverage_cohorts.toLocaleString()} omitted by Learning`
                : ''}
            </small>
          </div>
          {response.coverage_cohorts.length === 0 ? (
            <p>
              No profile coverage snapshot is available. Completeness cannot be
              inferred from an empty list.
            </p>
          ) : (
            <div className="auto-trader-evidence-request-list">
              {response.coverage_cohorts.slice(0, 100).map((cohort) => {
                const request = relatedEvidenceRequest(
                  cohort,
                  response.requests,
                );
                return (
                  <article
                    className="auto-trader-evidence-request"
                    key={`${cohort.symbol}:${cohort.strategy}:${cohort.profile_id}`}
                  >
                    <header>
                      <div>
                        <strong>
                          {cohort.symbol} · {cohort.strategy}
                        </strong>
                        <small className="auto-trader-evidence-profile">
                          Profile {cohort.profile_id}
                        </small>
                      </div>
                      <span
                        className={`auto-trader-evidence-state auto-trader-evidence-state--${cohort.coverage_status ?? 'unavailable'}`}
                      >
                        {evidenceFreshnessLabel(cohort.coverage_status)}
                      </span>
                    </header>
                    <dl>
                      <div>
                        <dt>Gap</dt>
                        <dd>{cohort.gap_reason ?? 'Unavailable'}</dd>
                      </div>
                      <div>
                        <dt>Current samples</dt>
                        <dd>
                          {cohort.sample_count == null
                            ? 'Unavailable'
                            : cohort.sample_count.toLocaleString()}
                        </dd>
                      </div>
                      <div>
                        <dt>Effective samples</dt>
                        <dd>
                          {cohort.effective_sample_size == null
                            ? 'Unavailable'
                            : cohort.effective_sample_size.toFixed(2)}
                        </dd>
                      </div>
                      <div>
                        <dt>Last sample</dt>
                        <dd>
                          {evidenceTimestamp(cohort.last_sample_timestamp_ms)}
                        </dd>
                      </div>
                      <div>
                        <dt>Acquisition state</dt>
                        <dd>
                          {request
                            ? evidenceRequestStatusLabel(request.request.status)
                            : response.omitted_count > 0
                              ? 'Unavailable in returned request page'
                              : 'No request recorded'}
                        </dd>
                      </div>
                      <div>
                        <dt>Coverage context</dt>
                        <dd>
                          {cohort.regime == null && cohort.horizon == null
                            ? 'Aggregate profile'
                            : `${cohort.regime ?? 'Unknown regime'} · ${cohort.horizon ?? 'Default horizon'}`}
                        </dd>
                      </div>
                      <div>
                        <dt>Last progress</dt>
                        <dd>
                          {request
                            ? evidenceTimestamp(request.request.updated_at_ms)
                            : 'Unavailable'}
                        </dd>
                      </div>
                      <div>
                        <dt>Next attempt</dt>
                        <dd>
                          {request &&
                          request.request.next_attempt_at_ms > request.as_of_ms
                            ? evidenceTimestamp(
                                request.request.next_attempt_at_ms,
                              )
                            : request
                              ? 'Not scheduled'
                              : 'Unavailable'}
                        </dd>
                      </div>
                    </dl>
                    {(cohort.gap_reason || request?.request.reason) && (
                      <p className="auto-trader-evidence-request-reason">
                        {request?.request.reason ?? cohort.gap_reason}
                      </p>
                    )}
                    <small>
                      {cohort.regime_horizon_coverage === 'unavailable'
                        ? 'Regime and horizon are not independently measured in this coverage row.'
                        : `Coverage scope: ${cohort.coverage_scope}`}
                    </small>
                  </article>
                );
              })}
            </div>
          )}
          <div className="auto-trader-evidence-coverage-subheading">
            <strong>Recent acquisition requests</strong>
            <small>
              {response.total_count.toLocaleString()} requests ·{' '}
              {response.requests.length.toLocaleString()} shown
            </small>
          </div>
          {response.requests.length === 0 ? (
            <p>No Scout acquisition requests are recorded yet.</p>
          ) : (
            <div className="auto-trader-evidence-request-list">
              {response.requests.slice(0, 100).map((item) => (
                <article
                  className="auto-trader-evidence-request auto-trader-evidence-request--compact"
                  key={`${item.request.symbol}:${item.request.strategy}:${item.request.profile_id}:${item.request.regime}:${item.request.horizon}:${item.request.created_at_ms}`}
                >
                  <header>
                    <strong>
                      {item.request.symbol} · {item.request.strategy} ·{' '}
                      {item.request.regime} · {item.request.horizon}
                    </strong>
                    <span
                      className={`auto-trader-evidence-state auto-trader-evidence-state--${item.request.status}`}
                    >
                      {evidenceRequestStatusLabel(item.request.status)}
                    </span>
                  </header>
                  <small>
                    Profile {item.request.profile_id} ·{' '}
                    {item.request.attempts.toLocaleString()} attempts · last
                    progress {evidenceTimestamp(item.request.updated_at_ms)}
                  </small>
                  {item.request.reason && (
                    <small className="auto-trader-evidence-request-reason">
                      {item.request.reason}
                    </small>
                  )}
                </article>
              ))}
            </div>
          )}
        </>
      )}
      {response && response.omitted_count > 0 && (
        <p className="auto-trader-evidence-coverage-omitted">
          {response.omitted_count.toLocaleString()} older requests omitted from
          this view.
        </p>
      )}
      <small className="auto-trader-evidence-coverage-limitation">
        Required sample windows, confidence, worker heartbeat, and per-regime or
        per-horizon coverage are unavailable when Learning has not published
        those measurements.
      </small>
    </section>
  );
}

const tradeEffectivenessColumns: ColDef<TradeEffectivenessRow>[] = [
  { field: 'strategy', headerName: 'Strategy', pinned: 'left', width: 180 },
  { field: 'activeSamples', headerName: 'Current profile n', width: 105 },
  {
    field: 'activePositiveRate',
    headerName: 'Current win rate',
    width: 115,
    valueFormatter: ({ value }) =>
      Number.isFinite(value) ? `${(value * 100).toFixed(0)}%` : '—',
  },
  {
    field: 'activeAverage',
    headerName: 'Current avg net',
    width: 120,
    valueFormatter: ({ value }) => signedPercentPoints(value ?? null),
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
  { field: 'otherSamples', headerName: 'Other profile n', width: 105 },
  {
    field: 'otherPositiveRate',
    headerName: 'Other win rate',
    width: 105,
    valueFormatter: ({ value }) =>
      Number.isFinite(value) ? `${(value * 100).toFixed(0)}%` : '—',
  },
  {
    field: 'otherAverage',
    headerName: 'Other avg net',
    width: 115,
    valueFormatter: ({ value }) => signedPercentPoints(value ?? null),
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
  {
    field: 'averageDifference',
    headerName: 'Current − other',
    headerTooltip:
      'Difference between realized average net returns for trades using currently active profile parameters and trades using other parameter profiles in the last seven days. Descriptive only; it is not a causal or risk-adjusted estimate.',
    width: 125,
    valueFormatter: ({ value }) => signedPercentPoints(value ?? null),
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
];

const columns: ColDef<LearningRow>[] = [
  { field: 'symbol', headerName: 'Symbol', pinned: 'left', width: 105 },
  { field: 'strategy', headerName: 'Strategy', width: 130 },
  { field: 'parameter', headerName: 'Parameter', width: 145 },
  {
    field: 'base',
    headerName: 'Configured/default',
    headerTooltip:
      'Configured override or strategy default. Paired tests compare against the baseline arm used for each scout, which is not necessarily this value.',
    width: 95,
    valueFormatter: ({ value, data }) =>
      value == null ? '—' : value.toFixed(3) + ' ' + (data?.unit ?? ''),
  },
  {
    field: 'candidate',
    headerName: 'Tested value',
    width: 105,
    valueFormatter: ({ value, data }) =>
      value == null ? '—' : value.toFixed(3) + ' ' + (data?.unit ?? ''),
  },
  {
    field: 'pairedDelta',
    colId: 'pairedDelta',
    headerName: 'Δ change',
    headerTooltip:
      'Mean tested value minus paired-control value. Green is an increase; red is a decrease. If the control was not retained, the asterisk marks an estimate against Configured/default.',
    width: 185,
    valueFormatter: ({ value, data }) => {
      if (!Number.isFinite(value) || !data) return '—';
      const amount = `${value > 0 ? '+' : ''}${value.toFixed(3)} ${data.unit}`;
      if (data.pairedDeltaEstimated)
        return `${amount}* · est n=${data.pairedDeltaSamples}`;
      const legacy = data.pairedUnknownSamples
        ? ` · ${data.pairedUnknownSamples} unknown`
        : '';
      return `${amount} · n=${data.pairedDeltaSamples}${legacy}`;
    },
    cellClass: ({ value }) =>
      value > 0
        ? 'learning-paired-up'
        : value < 0
          ? 'learning-paired-down'
          : 'learning-paired-neutral',
  },
  {
    field: 'averageLift',
    headerName: 'Avg paired lift',
    headerTooltip:
      'Mean paired variant-minus-baseline net return, in percentage points. A plus means better paired return, regardless of parameter direction.',
    width: 110,
    valueFormatter: ({ value }) =>
      Number.isFinite(value)
        ? (value > 0 ? '+' : '') + value.toFixed(3) + ' pp'
        : '—',
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
  {
    field: 'lower95',
    headerName: '90% one-sided bound',
    headerTooltip:
      'One-sided 90% Student-t approximation lower bound for paired net improvement.',
    width: 125,
    valueFormatter: ({ value }) =>
      Number.isFinite(value)
        ? (value > 0 ? '+' : '') + value.toFixed(3) + ' pp'
        : '—',
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
  {
    field: 'upper95',
    headerName: '90% upper bound',
    headerTooltip:
      'A negative one-sided 90% upper bound marks a candidate to avoid.',
    width: 115,
    valueFormatter: ({ value }) =>
      Number.isFinite(value)
        ? (value > 0 ? '+' : '') + value.toFixed(3) + ' pp'
        : '—',
    cellClass: ({ value }) =>
      value > 0 ? 'learning-increase' : value < 0 ? 'learning-decrease' : '',
  },
  {
    field: 'samples',
    headerName: 'Paired n',
    headerTooltip:
      'Paired scout comparisons pooled for this strategy, parameter, and candidate value.',
    width: 75,
  },
  { field: 'minimumSamples', headerName: 'Required n', width: 85 },
  {
    field: 'effective',
    headerName: 'Current active value',
    headerTooltip:
      'Current parameter value used by this strategy profile. Historical scout baselines can differ.',
    width: 110,
    valueFormatter: ({ value, data }) =>
      value == null ? '—' : value.toFixed(3) + ' ' + (data?.unit ?? ''),
  },
  {
    field: 'status',
    headerName: 'Outcome',
    width: 120,
    cellClass: ({ data }) =>
      data?.promoted
        ? 'learning-increase'
        : data?.rejected
          ? 'learning-decrease'
          : '',
  },
];

const decisionColumns: ColDef<LearningDecision>[] = [
  {
    field: 'timestamp',
    headerName: 'Time',
    width: 175,
    valueFormatter: ({ value }) =>
      value ? new Date(value).toLocaleString() : '—',
  },
  { field: 'symbol', headerName: 'Symbol', width: 115 },
  {
    colId: 'strategy',
    headerName: 'Strategy',
    width: 190,
    valueGetter: ({ data }) =>
      data?.strategy ??
      (typeof data?.strategy_decision?.strategy === 'string'
        ? data.strategy_decision.strategy
        : '—'),
  },
  { field: 'direction', headerName: 'Direction', width: 95 },
  {
    field: 'status',
    headerName: 'Stage / status',
    width: 155,
    cellClass: ({ data }) =>
      data?.status === 'selected'
        ? 'decision-status-selected'
        : data?.status === 'rejected'
          ? 'decision-status-rejected'
          : data?.status === 'skipped'
            ? 'decision-status-skipped'
            : 'decision-status-evaluated',
    valueGetter: ({ data }) => {
      if (!data) return '—';
      const selectionMode = data.entry_gate?.selection_mode;
      if (data.status === 'selected' && selectionMode === 'exploratory')
        return 'Selected · exploratory';
      if (data.status === 'selected') return 'Selected · strict';
      if (data.status === 'skipped' && data.exploratory)
        return 'Exploratory · skipped';
      if (data.stage === 'strategy:evaluation') return 'Evaluated';
      return data.status ?? '—';
    },
  },
  {
    colId: 'final_outcome',
    headerName: 'Final outcome',
    width: 150,
    valueGetter: ({ data }) => {
      if (!data) return '—';
      if (data.final_outcome?.status === 'pending')
        return 'Awaiting execution result';
      return data.final_outcome?.status ?? '—';
    },
  },
  {
    field: 'strength',
    headerName: 'Strength',
    width: 95,
    valueFormatter: ({ value }) =>
      Number.isFinite(value) ? Number(value).toFixed(4) : '—',
  },
  {
    field: 'strength_size_multiplier',
    headerName: 'Strength size ×',
    headerTooltip:
      'Signal strength multiplier applied to the order notional cap. Other risk, strategy, budget, and liquidity limits can reduce the final size further.',
    width: 115,
    valueFormatter: ({ value }) =>
      Number.isFinite(value) ? `${Number(value).toFixed(2)}×` : '—',
  },
  {
    field: 'score',
    headerName: 'Score',
    width: 95,
    valueFormatter: ({ value }) =>
      Number.isFinite(value) ? Number(value).toFixed(4) : '—',
  },
  {
    field: 'reason',
    headerName: 'Final decision context',
    minWidth: 280,
    flex: 1,
    valueGetter: ({ data }) => {
      if (!data) return '—';
      const reason =
        data.final_outcome?.reason ??
        data.reason ??
        data.entry_gate?.rejection_reasons?.join(', ');
      if (data.stage === 'strategy:evaluation' && data.strategy_decision) {
        const evaluation = data.strategy_decision;
        const primaryRule = evaluation.primary_rule;
        if (typeof primaryRule === 'string') {
          const primaryResult =
            evaluation.primary_passed === true
              ? 'passed'
              : evaluation.primary_passed === false
                ? 'not met'
                : 'unavailable';
          return `${primaryRule}: ${primaryResult}`;
        }
      }
      if (data.final_outcome?.entry && !data.final_outcome.reason)
        return `Entry recorded with status: ${data.final_outcome.status}`;
      if (
        data.status === 'selected' &&
        data.entry_gate?.selection_mode === 'exploratory' &&
        data.entry_gate.checks?.strength_pass === false
      ) {
        return `${reason ?? 'Selected for an exploratory paper entry'} · strict strength check failed; exploratory selection path used`;
      }
      return reason ?? 'No reason recorded';
    },
  },
  {
    colId: 'details',
    headerName: '',
    width: 92,
    sortable: false,
    filter: false,
    resizable: false,
    cellRenderer: (params: ICellRendererParams<LearningDecision>) => {
      const data = params.data;
      const context = params.context as {
        onDetails?: (decision: LearningDecision) => void;
      };
      return data ? (
        <button
          type="button"
          className="auto-trader-learning-details-button"
          aria-label={`Details for ${data.symbol ?? 'decision'} ${data.strategy ?? ''}`}
          onClick={() => context.onDetails?.(data)}
        >
          Details
        </button>
      ) : null;
    },
  },
];

type LearningSection = 'decisions' | 'realized' | 'scouts';

export function AutoTraderLearningWidget({
  section,
}: {
  section: LearningSection;
}) {
  const model = useMemo(() => new AutoTraderLearningWidgetModel(), []);
  const [symbolFilter, setSymbolFilter] = useState('');
  const [selectedMode, setSelectedMode] = useState<
    'all' | 'strict' | 'exploratory'
  >('all');
  const [decisionLookbackMs, setDecisionLookbackMs] = useState(
    LEARNING_DECISION_WINDOW_MS,
  );
  const [selectedDecision, setSelectedDecision] = useState<LearningDecision>();
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  const {
    source: state,
    summary: learningSummary,
    summaryError: learningSummaryError,
    rows,
    visibleRows,
    promotedOnly,
    effectiveness,
    actualTradeRows,
    profileReturnDifference,
    activeCandidates,
    rejectedCandidates,
    qualifiedCandidates,
    collectingCandidates,
    decisions,
    decisionCoverage,
    decisionError,
    evidenceRequests,
    evidenceRequestError,
  } = useBehaviorSnapshot(model.state$);
  const recentDecisionCutoff = Date.now() - decisionLookbackMs;
  const filteredDecisions = decisions
    .filter(
      (decision) =>
        (decision.timestamp ?? 0) >= recentDecisionCutoff &&
        (selectedMode === 'all' ||
          (decision.status === 'selected' &&
            (selectedMode === 'exploratory'
              ? decision.entry_gate?.selection_mode === 'exploratory'
              : decision.entry_gate?.selection_mode !== 'exploratory'))) &&
        (!symbolFilter ||
          decision.symbol
            ?.toUpperCase()
            .includes(symbolFilter.trim().toUpperCase())),
    )
    .sort((left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0));
  const sectionTitles: Record<LearningSection, string> = {
    decisions: 'Strategy evaluations and entry decisions',
    realized: 'Realized trade results',
    scouts: 'Scout parameter experiments',
  };
  return (
    <section
      className="auto-trader-strategy-parameters"
      aria-label="AutoTrader learning impact"
    >
      <strong>{sectionTitles[section]}</strong>
      {section === 'decisions' && (
        <>
          <div className="auto-trader-learning-decisions-head">
            <strong>Strategy evaluations and entry decisions</strong>
            <label>
              Symbol{' '}
              <input
                value={symbolFilter}
                onChange={(event) => setSymbolFilter(event.target.value)}
                placeholder="All symbols"
              />
            </label>
            <label>
              Look back{' '}
              <select
                aria-label="Decision history lookback"
                value={decisionLookbackMs}
                onChange={(event) => {
                  const lookbackMs = Number(event.target.value);
                  setDecisionLookbackMs(lookbackMs);
                  model.setDecisionLookback(lookbackMs);
                }}
              >
                {LEARNING_DECISION_LOOKBACKS.map((option) => (
                  <option key={option.milliseconds} value={option.milliseconds}>
                    {option.label}
                  </option>
                ))}
              </select>
            </label>
            <div
              className="auto-trader-decision-filter-group"
              role="radiogroup"
              aria-label="Decision status filter"
            >
              {(
                [
                  ['all', 'All'],
                  ['strict', 'Selected strict'],
                  ['exploratory', 'Selected exploratory'],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  role="radio"
                  aria-checked={selectedMode === mode}
                  className="auto-trader-decision-filter-button"
                  onClick={() => setSelectedMode(mode)}
                >
                  {label}
                </button>
              ))}
            </div>
            <small>
              Last{' '}
              {LEARNING_DECISION_LOOKBACKS.find(
                (option) => option.milliseconds === decisionLookbackMs,
              )?.label.toLowerCase()}{' '}
              · {filteredDecisions.length} evaluations and decisions · newest
              500 audit rows per stage · open a row's details to inspect
              recorded evidence
            </small>
          </div>
          {decisionError && (
            <p className="auto-trader-learning-error" role="alert">
              {decisions.length > 0
                ? 'Some decision history is unavailable:'
                : 'Decision history unavailable:'}{' '}
              {decisionError}
            </p>
          )}
          {decisionCoverage.stalled && (
            <div className="auto-trader-audit-alert" role="status">
              <strong>
                {decisionCoverage.latestAuditAt > 0
                  ? `No new entry decisions have been recorded since ${new Date(decisionCoverage.latestAuditAt).toLocaleString()}.`
                  : 'No entry decisions have been recorded in the recent history window.'}
              </strong>
              <span>
                AutoTrader is still evaluating signals. Latest strategy
                blockers:{' '}
                {decisionCoverage.blockers
                  .slice(0, 5)
                  .map(
                    (blocker) =>
                      `${blocker.strategy} (${blocker.symbol}): ${blocker.reason}`,
                  )
                  .join(' · ')}
              </span>
            </div>
          )}
          {!decisionError && decisions.length === 0 ? (
            <p>Loading recent strategy decisions…</p>
          ) : (
            <div className="data-grid-wrap auto-trader-learning-grid auto-trader-decision-grid">
              <AgGridReact<LearningDecision>
                rowData={filteredDecisions}
                columnDefs={decisionColumns}
                context={{ onDetails: setSelectedDecision }}
                getRowId={({ data }) =>
                  `${data.decision_id ?? ''}:${data.timestamp ?? 0}:${data.status ?? ''}`
                }
                defaultColDef={{
                  sortable: true,
                  resizable: true,
                  filter: true,
                  minWidth: 70,
                }}
                theme={learningGridTheme}
                domLayout="normal"
                rowHeight={30}
                headerHeight={28}
              />
            </div>
          )}
          {selectedDecision && (
            <AutoTraderLearningDecisionDetails
              decision={selectedDecision}
              onClose={() => setSelectedDecision(undefined)}
            />
          )}
        </>
      )}
      {section === 'realized' && (
        <>
          <p>
            This compares actual closed-trade returns from the currently active
            learned parameter profiles with actual trades taken under other
            parameter profiles over the last seven days. It answers whether live
            realized results are moving in the right direction; the comparison
            is descriptive, not a controlled causal test.
          </p>
          <div
            className="auto-trader-learning-overview"
            aria-label="Realized trade performance over the last seven days"
          >
            <div>
              <span>Current learned profile · actual trades</span>
              <strong>
                {learningSummary == null
                  ? '—'
                  : `${effectiveness.activeProfileTrades.toLocaleString()} trades`}
              </strong>
              <small>
                {effectiveness.activeProfilePositiveRate == null
                  ? '—'
                  : `${(effectiveness.activeProfilePositiveRate * 100).toFixed(0)}% positive`}
                {' · mean net '}
                {signedPercentPoints(effectiveness.activeProfileReturn)}
              </small>
            </div>
            <div>
              <span>Other parameter profiles · actual trades</span>
              <strong>
                {learningSummary == null
                  ? '—'
                  : `${effectiveness.otherProfileTrades.toLocaleString()} trades`}
              </strong>
              <small>
                {effectiveness.otherProfilePositiveRate == null
                  ? '—'
                  : `${(effectiveness.otherProfilePositiveRate * 100).toFixed(0)}% positive`}
                {' · mean net '}
                {signedPercentPoints(effectiveness.otherProfileReturn)}
              </small>
            </div>
            <div>
              <span>Active profile minus other profiles</span>
              <strong>{signedPercentPoints(profileReturnDifference)}</strong>
              <small>
                {effectiveness.activeProfileTrades === 0 ||
                effectiveness.otherProfileTrades === 0
                  ? 'Need trades in both groups to compare'
                  : 'Difference in mean realized net return'}
              </small>
            </div>
            <div>
              <span>Actual trade coverage · 7d</span>
              <strong>
                {learningSummary == null
                  ? '—'
                  : `${effectiveness.closedTrades.toLocaleString()} trades`}
              </strong>
              <small>Across active and other parameter profiles</small>
            </div>
          </div>
          <p className="auto-trader-learning-caveat">
            {!effectiveness.activeProfileTrades ||
            !effectiveness.otherProfileTrades
              ? 'There is not enough realized-trade evidence in both groups to judge effectiveness yet.'
              : 'This is an observed comparison, not proof that Learning caused the difference. Trade count, market conditions, and risk-adjusted return matter; Scout simulations are excluded from these realized results.'}
          </p>
          {learningSummaryError && (
            <p className="auto-trader-learning-error" role="alert">
              Learning summary unavailable: {learningSummaryError}
            </p>
          )}
          {learningSummary == null ? (
            <p>
              {learningSummaryError
                ? 'Actual trade results could not be loaded.'
                : 'Loading actual trade results…'}
            </p>
          ) : actualTradeRows.length === 0 ? (
            <p>
              No closed-trade results are available for the last seven days.
            </p>
          ) : (
            <div className="data-grid-wrap auto-trader-learning-grid">
              <AgGridReact<TradeEffectivenessRow>
                rowData={actualTradeRows}
                columnDefs={tradeEffectivenessColumns}
                getRowId={({ data }) => data.strategy}
                defaultColDef={{
                  sortable: true,
                  resizable: true,
                  filter: true,
                  minWidth: 65,
                }}
                theme={learningGridTheme}
                domLayout="normal"
                rowHeight={30}
                headerHeight={28}
              />
            </div>
          )}
        </>
      )}
      {section === 'scouts' && (
        <>
          <EvidenceCoveragePanel
            response={evidenceRequests}
            error={evidenceRequestError}
          />
          <section
            className="auto-trader-learning-experiments"
            aria-label="Scout simulated evidence"
          >
            <p>
              Paired scout results show whether each tested parameter value beat
              its baseline in simulation. “Qualified” means the configured
              sample minimum and positive one-sided 90% Student-t lower bound
              are met; “Active” means the current profile uses that candidate.
              “Avoid” means the upper bound is below zero. These results guide
              profile selection but are not realized trading performance.
            </p>
            <div className="auto-trader-learning-overview">
              <div>
                <span>Paired Scout evidence · 7d</span>
                <strong>
                  {learningSummary == null
                    ? '—'
                    : `${effectiveness.pairedSamples.toLocaleString()} samples`}
                </strong>
                <small>
                  Mean variant-vs-control lift{' '}
                  {signedPercentPoints(effectiveness.pairedLift)}
                </small>
              </div>
              <div>
                <span>Parameter decisions</span>
                <strong>
                  {activeCandidates} active · {rejectedCandidates} avoided
                </strong>
                <small>
                  {qualifiedCandidates} qualified, not active ·{' '}
                  {collectingCandidates} still collecting evidence
                </small>
              </div>
              <div>
                <span>Scout outcomes · 7d</span>
                <strong>
                  {learningSummary == null
                    ? '—'
                    : `${effectiveness.scoutOutcomes.toLocaleString()} observations`}
                </strong>
                <small>
                  Mean counterfactual return{' '}
                  {signedPercentPoints(effectiveness.scoutReturn)}
                </small>
              </div>
            </div>
            {rows.length === 0 ? (
              <p>
                {state.loading
                  ? 'Loading scout parameter results…'
                  : 'No paired scout parameter results are available yet.'}
              </p>
            ) : (
              <>
                <button
                  className="auto-trader-learning-filter"
                  type="button"
                  aria-pressed={promotedOnly}
                  onClick={() => model.setPromotedOnly(!promotedOnly)}
                >
                  {promotedOnly ? 'Show all tests' : 'Active only'}
                </button>
                {visibleRows.length === 0 ? (
                  <p>No parameter variants are active yet.</p>
                ) : (
                  <div className="data-grid-wrap auto-trader-learning-grid">
                    <AgGridReact<LearningRow>
                      rowData={visibleRows}
                      columnDefs={columns}
                      getRowId={({ data }) => data.id}
                      defaultColDef={{
                        sortable: true,
                        resizable: true,
                        filter: true,
                        minWidth: 65,
                      }}
                      theme={learningGridTheme}
                      domLayout="normal"
                      rowHeight={30}
                      headerHeight={28}
                    />
                  </div>
                )}
              </>
            )}
          </section>
        </>
      )}
    </section>
  );
}
