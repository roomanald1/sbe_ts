import { useEffect, useMemo, useState } from 'react';
import {
  CompactTable,
  OperatorMetricStrip,
  OperatorTabBar,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import {
  LearningEvidenceWidgetModel,
  type LearningEvidenceWidgetView,
  type LearningEvidenceWidgetState,
  type LearningEvidenceTab,
  type LearningControlChange,
} from '../models/LearningEvidenceWidgetModel';
import {
  sharedAutoTraderSettingsModel,
  type AutoTraderState,
} from '../models/AutoTraderModel';
import { TradeCandleInspector } from './TradeCandleInspector';
import './learning_promotion.css';

function numberOrUnavailable(value: number | null | undefined, digits = 0) {
  return value == null
    ? 'Unavailable'
    : value.toLocaleString(undefined, {
        maximumFractionDigits: digits,
        minimumFractionDigits: digits,
      });
}

function timeOrUnavailable(value: number | null) {
  return value == null || value <= 0
    ? 'Unavailable'
    : new Date(value).toLocaleString();
}

function requestStatus(status: string) {
  const labels: Record<string, string> = {
    pending: 'Queued',
    running: 'Active',
    dispatched: 'Dispatched; worker completion not reported',
    capacity_blocked: 'Capacity blocked',
    waiting_for_market: 'Waiting for market conditions',
    completed: 'Completed; evidence acceptance is separate',
    failed: 'Failed',
    other_reported_state: 'Other reported state',
  };
  return labels[status] ?? status.replaceAll('_', ' ');
}

function compactLearningTab(tab: LearningEvidenceTab): LearningEvidenceTab {
  return tab === 'promotion' ? 'promotion' : 'evidence';
}

export function LearningEvidenceWidget() {
  const model = useMemo(() => new LearningEvidenceWidgetModel(), []);
  const controlModel = sharedAutoTraderSettingsModel;
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  useEffect(() => {
    controlModel.start();
    return () => controlModel.stop();
  }, [controlModel]);
  const state = useBehaviorSnapshot(model.state$);
  const controlState = useBehaviorSnapshot(controlModel.state$);
  return (
    <LearningEvidenceView
      state={state}
      view={state.view}
      controlState={controlState}
      onRequestControlChange={(change) => {
        model.setPendingControlChange(null);
        void controlModel.setLearningControl(
          change.learningEnabled ?? controlState.learningEnabled,
          change.observationOnly ?? controlState.learningObservationOnly,
          controlState.promotionApprovalMode,
        );
      }}
      onSetPendingControlChange={(change) =>
        model.setPendingControlChange(change)
      }
      onSelectTab={(tab) => model.setTab(tab)}
      onSetFilters={(filters) => model.setFilters(filters)}
      onRefresh={() => void model.refresh()}
    />
  );
}

export function LearningEvidenceView({
  view,
  state,
  tab: tabOverride,
  onSelectTab,
  onSetFilters,
  onRefresh,
  controlState,
  onRequestControlChange,
  onSetPendingControlChange,
}: {
  view: LearningEvidenceWidgetView;
  state?: LearningEvidenceWidgetState;
  tab?: LearningEvidenceTab;
  onSelectTab?: (tab: LearningEvidenceTab) => void;
  onSetFilters?: (
    filters: Partial<LearningEvidenceWidgetState['filters']>,
  ) => void;
  onRefresh?: () => void;
  controlState?: AutoTraderState;
  onRequestControlChange?: (change: LearningControlChange) => void;
  onSetPendingControlChange?: (change: LearningControlChange | null) => void;
}) {
  const [candleCohortId, setCandleCohortId] = useState<string>();
  const pendingControlChange = state?.pendingControlChange ?? null;
  const requestedTab = state?.tab ?? tabOverride ?? 'evidence';
  const tab = compactLearningTab(requestedTab);
  const cohorts = state?.visibleCohorts ?? view.cohorts;
  const requests = state?.visibleRequests ?? view.requests;
  const scoutEvidence = state?.visibleScoutEvidence ?? view.scoutEvidence;
  const actualTradeEvidence =
    state?.visibleActualTradeEvidence ?? view.actualTradeEvidence;
  const profileLinkedTradeSamples =
    actualTradeEvidence?.reduce(
      (total, row) => total + row.activeSamples + row.otherSamples,
      0,
    ) ?? null;
  const gapReasons = state?.visibleGapReasons ?? null;
  const candleCohort =
    cohorts?.find((cohort) => cohort.id === candleCohortId) ?? null;
  const tabs: Array<{ id: LearningEvidenceTab; label: string }> = [
    { id: 'evidence', label: 'Evidence' },
    { id: 'promotion', label: 'Promotion' },
  ];
  const metrics = [
    {
      label: 'Profiles',
      value: numberOrUnavailable(view.profilesMonitored),
    },
    {
      label: 'Profile-linked trade samples',
      value: numberOrUnavailable(profileLinkedTradeSamples),
    },
    {
      label: 'Reported coverage gap rows',
      value: numberOrUnavailable(view.evidenceGaps),
      tone:
        view.evidenceGaps == null || (view.omittedCohorts ?? 0) > 0
          ? ('neutral' as const)
          : view.evidenceGaps > 0
            ? ('warning' as const)
            : ('positive' as const),
      detail:
        (view.omittedCohorts ?? 0) > 0
          ? 'Returned cohort rows only; some coverage rows were omitted.'
          : 'Count of returned coverage cohort rows with a reported gap.',
    },
  ];
  const sourceDescription = 'Source-backed Learning evidence only.';

  return (
    <section
      className="learning-evidence-widget operator-panel"
      aria-label="Learning and evidence acquisition"
    >
      <header className="learning-evidence-widget-heading">
        <div>
          <h2>Learning</h2>
          <p>Runtime controls, evidence coverage and promotion readiness</p>
        </div>
      </header>
      <div className="learning-evidence-toolbar">
        <span
          className={
            'learning-evidence-data-state' + (state?.stale ? ' is-warning' : '')
          }
          role={state?.stale ? 'status' : undefined}
        >
          {state?.stale
            ? 'Stale evidence'
            : state
              ? 'Data ' + state.dataStatus
              : 'Source-backed evidence'}
        </span>
        <span className="learning-evidence-profile-count">
          {numberOrUnavailable(view.profilesMonitored)} profiles ·{' '}
          {numberOrUnavailable(view.strategiesMonitored)} strategies
        </span>
        {state && (
          <div className="learning-evidence-filters">
            <label>
              Symbol
              <select
                aria-label="Filter Learning evidence by symbol"
                value={state.filters.symbol}
                onChange={(event) =>
                  onSetFilters?.({ symbol: event.target.value })
                }
              >
                <option value="">All symbols</option>
                {state.symbols.map((symbol) => (
                  <option key={symbol} value={symbol}>
                    {symbol}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Strategy
              <select
                aria-label="Filter Learning evidence by strategy"
                value={state.filters.strategy}
                onChange={(event) =>
                  onSetFilters?.({ strategy: event.target.value })
                }
              >
                <option value="">All strategies</option>
                {state.strategies.map((strategy) => (
                  <option key={strategy} value={strategy}>
                    {strategy}
                  </option>
                ))}
              </select>
            </label>
          </div>
        )}
        {state && (
          <>
            <button
              type="button"
              onClick={onRefresh}
              disabled={!onRefresh || state.refreshing}
            >
              {state.refreshing ? 'Refreshing…' : 'Refresh'}
            </button>
            <small>
              {state.lastRefreshAttemptAt == null
                ? 'Refresh time unavailable'
                : 'Updated ' + timeOrUnavailable(state.lastRefreshAttemptAt)}
            </small>
          </>
        )}
      </div>
      <section
        className="learning-control-panel"
        aria-label="Learning controls"
      >
        <div className="learning-control-heading">
          <div>
            <h3>Learning control</h3>
            <p>
              Paper research only · changing Learning state does not change
              existing positions or their exits.
            </p>
          </div>
          <span className="learning-control-badge">PAPER ONLY</span>
        </div>
        {!controlState?.learningControlAvailable ? (
          <p role="status">
            Learning control state unavailable. No default state is inferred;
            controls stay disabled until all backend control fields are
            reported.
          </p>
        ) : (
          <>
            <dl className="learning-control-state">
              <div>
                <dt>Backend-reported Learning</dt>
                <dd>{controlState.learningEnabled ? 'Enabled' : 'Disabled'}</dd>
              </div>
              <div>
                <dt>Policy application</dt>
                <dd>
                  {controlState.learningObservationOnly
                    ? 'Observation only'
                    : 'Active application'}
                </dd>
              </div>
              <div>
                <dt>Promotion approval</dt>
                <dd>
                  {controlState.promotionApprovalMode === 'manual'
                    ? 'Manual'
                    : 'Automatic · backend-reported'}
                </dd>
              </div>
            </dl>
            <p className="learning-control-limitation">
              The API reports current settings only; requested, acknowledged,
              and effective transitions are not separate evidence here.
              Promotion changes remain in the existing AutoTrader settings.
            </p>
            {controlState.error && <p role="alert">{controlState.error}</p>}
            <div className="learning-control-actions">
              <button
                type="button"
                disabled={controlState.loading || controlState.busy}
                onClick={() =>
                  onSetPendingControlChange?.({
                    learningEnabled: !controlState.learningEnabled,
                  })
                }
              >
                {controlState.learningEnabled
                  ? 'Disable Learning'
                  : 'Enable Learning'}
              </button>
              <button
                type="button"
                disabled={controlState.loading || controlState.busy}
                onClick={() =>
                  onSetPendingControlChange?.({
                    observationOnly: !controlState.learningObservationOnly,
                  })
                }
              >
                {controlState.learningObservationOnly
                  ? 'Review active-application change'
                  : 'Return to observation only'}
              </button>
            </div>
          </>
        )}
        {pendingControlChange && controlState?.learningControlAvailable && (
          <div
            className="learning-control-confirmation"
            role="dialog"
            aria-label="Confirm Learning control change"
            aria-describedby="learning-control-confirmation-description"
          >
            <strong>
              {pendingControlChange.learningEnabled !== undefined
                ? pendingControlChange.learningEnabled
                  ? 'Enable Learning?'
                  : 'Disable Learning?'
                : pendingControlChange.observationOnly
                  ? 'Return Learning to observation only?'
                  : 'Allow active policy application?'}
            </strong>
            <p id="learning-control-confirmation-description">
              {pendingControlChange.observationOnly === false
                ? `This permits active policy application. Confirm only if that change is intended; ${controlState.promotionApprovalMode === 'automatic' ? 'current automatic promotion approval remains enabled' : 'manual promotion approval remains selected'}, and this action does not change it.`
                : `This updates the existing backend Learning control. It does not change execution mode or existing positions; ${controlState.promotionApprovalMode === 'automatic' ? 'current automatic promotion approval remains enabled' : 'manual promotion approval remains selected'}, and this action does not change it.`}
            </p>
            <button
              type="button"
              disabled={controlState.busy}
              onClick={() => {
                onRequestControlChange?.(pendingControlChange);
              }}
            >
              Confirm change
            </button>
            <button
              type="button"
              disabled={controlState.busy}
              onClick={() => onSetPendingControlChange?.(null)}
            >
              Cancel
            </button>
          </div>
        )}
      </section>

      <OperatorMetricStrip
        label="Learning evidence summary"
        metrics={metrics}
      />

      <OperatorTabBar
        label="Learning evidence views"
        selectedId={tab}
        onSelect={(id) => onSelectTab?.(id as LearningEvidenceTab)}
        tabs={tabs}
      />

      {(view.profileError ||
        view.coverageError ||
        view.learningSummaryError ||
        state?.refreshError) && (
        <div className="learning-evidence-errors" role="alert">
          {view.profileError && (
            <span>Profiles unavailable · {view.profileError}</span>
          )}
          {view.coverageError && (
            <span>Evidence coverage unavailable · {view.coverageError}</span>
          )}
          {view.learningSummaryError && (
            <span>
              Learning summary unavailable · {view.learningSummaryError}
            </span>
          )}
          {state?.refreshError && (
            <span>Refresh failed · {state.refreshError}</span>
          )}
        </div>
      )}

      {tab === 'evidence' && (
        <div className="learning-evidence-tab">
          <div className="learning-evidence-section-heading">
            <strong>Evidence coverage by profile</strong>
            <span>
              {view.cohortTotal == null
                ? 'Coverage history unavailable'
                : numberOrUnavailable(cohorts?.length ?? 0) +
                  ' shown · ' +
                  numberOrUnavailable(view.cohortTotal) +
                  ' total' +
                  ((view.omittedCohorts ?? 0) > 0
                    ? ' · ' +
                      numberOrUnavailable(view.omittedCohorts) +
                      ' omitted'
                    : '')}
            </span>
          </div>
          {cohorts == null ? (
            <p className="learning-evidence-message" role="status">
              Coverage is unavailable. Sample counts and eligibility are not
              assumed to be zero.
            </p>
          ) : cohorts.length === 0 ? (
            <p className="learning-evidence-message" role="status">
              No coverage cohorts were returned. Completeness cannot be inferred
              from an empty page.
            </p>
          ) : (
            <CompactTable label="Learning evidence coverage by profile">
              <thead>
                <tr>
                  <th>Symbol · strategy · profile</th>
                  <th>Raw N</th>
                  <th>Effective N</th>
                  <th>Coverage</th>
                  <th>Last sample</th>
                  <th>Market context</th>
                  <th>24h gain</th>
                  <th>Blocker</th>
                </tr>
              </thead>
              <tbody>
                {cohorts.slice(0, 100).map((cohort) => (
                  <tr key={cohort.id}>
                    <td
                      title={
                        cohort.symbol +
                        ' · ' +
                        cohort.strategy +
                        ' · ' +
                        cohort.profile
                      }
                    >
                      <strong>
                        {cohort.symbol} · {cohort.strategy}
                      </strong>
                      <small>Profile {cohort.profile}</small>
                      <details className="learning-evidence-row-details">
                        <summary>Details</summary>
                        <dl>
                          <div>
                            <dt>Regime · horizon</dt>
                            <dd>
                              {cohort.regime ?? 'Unavailable'} ·{' '}
                              {cohort.horizon ?? 'Unavailable'}
                            </dd>
                          </div>
                          <div>
                            <dt>Coverage scope</dt>
                            <dd>{cohort.coverageScope || 'Unavailable'}</dd>
                          </div>
                          <div>
                            <dt>Sample age</dt>
                            <dd>
                              {cohort.sampleAgeMs == null
                                ? 'Unavailable'
                                : numberOrUnavailable(
                                    cohort.sampleAgeMs / 1000,
                                  ) + ' s'}
                            </dd>
                          </div>
                        </dl>
                      </details>
                    </td>
                    <td>{numberOrUnavailable(cohort.rawSamples)}</td>
                    <td>{numberOrUnavailable(cohort.effectiveSamples, 2)}</td>
                    <td data-status={cohort.freshness ?? 'unavailable'}>
                      {cohort.freshness ?? 'Unavailable'}
                    </td>
                    <td>{timeOrUnavailable(cohort.lastSampleAt)}</td>
                    <td>
                      <button
                        type="button"
                        aria-label={`Inspect market candles for ${cohort.symbol} learning sample`}
                        aria-pressed={candleCohortId === cohort.id}
                        onClick={() =>
                          setCandleCohortId((current) =>
                            current === cohort.id ? undefined : cohort.id,
                          )
                        }
                      >
                        Inspect sample-time candles
                      </button>
                    </td>
                    <td>Unavailable</td>
                    <td
                      className="learning-evidence-blocker"
                      title={cohort.gapReason ?? 'Gap reason unavailable'}
                    >
                      {cohort.gapReason ?? 'Unavailable'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </CompactTable>
          )}
          {candleCohort && (
            <TradeCandleInspector
              sourceLabel="Learning cohort sample"
              timestampLabel="Last sample timestamp"
              timeViewLabel="Sample-time"
              outcome={{
                rowId: candleCohort.id,
                symbol: candleCohort.symbol,
                decisionAt: candleCohort.lastSampleAt,
              }}
            />
          )}

          <div className="learning-evidence-lower-grid">
            <section aria-label="Reported acquisition blockers">
              <header>
                <strong>Reported acquisition blockers</strong>
                <span>Counts are cohort rows</span>
              </header>
              {gapReasons == null ? (
                <p>Reason counts unavailable.</p>
              ) : gapReasons.length === 0 ? (
                <p>No explicit gap reasons reported.</p>
              ) : (
                <ul>
                  {gapReasons.slice(0, 6).map((item) => (
                    <li key={item.reason} title={item.reason}>
                      <span>{item.reason}</span>
                      <strong>{item.cohortRows.toLocaleString()}</strong>
                    </li>
                  ))}
                </ul>
              )}
            </section>
            <section aria-label="Learning acquisition coverage">
              <header>
                <strong>Acquisition coverage</strong>
                <span>Returned source fields</span>
              </header>
              <dl>
                <div>
                  <dt>Explicit coverage gaps</dt>
                  <dd>{numberOrUnavailable(view.evidenceGaps)}</dd>
                </div>
                <div>
                  <dt>Evidence requests</dt>
                  <dd>{numberOrUnavailable(view.requestTotal)}</dd>
                </div>
                <div>
                  <dt>Omitted requests</dt>
                  <dd>{numberOrUnavailable(view.omittedRequests)}</dd>
                </div>
                <div>
                  <dt>Accepted independent gain</dt>
                  <dd>Unavailable</dd>
                </div>
              </dl>
            </section>
          </div>
          <p className="learning-evidence-limitation">{sourceDescription}</p>
        </div>
      )}

      {tab === 'activity' && (
        <div className="learning-evidence-tab">
          <div className="learning-evidence-section-heading">
            <strong>Evidence acquisition requests</strong>
            <span>
              {view.requestTotal == null
                ? 'Request totals unavailable'
                : numberOrUnavailable(view.requestTotal) +
                  ' total · ' +
                  numberOrUnavailable(view.omittedRequests) +
                  ' omitted'}
            </span>
          </div>
          {view.requestStates == null ? (
            <p className="learning-evidence-message">
              Request state is unavailable; no state counts are inferred.
            </p>
          ) : (
            <CompactTable label="Evidence request counts by reported state">
              <thead>
                <tr>
                  <th>Reported state</th>
                  <th>Requests</th>
                </tr>
              </thead>
              <tbody>
                {view.requestStates.map((item) => (
                  <tr key={item.status}>
                    <td>{requestStatus(item.status)}</td>
                    <td>{item.count.toLocaleString()}</td>
                  </tr>
                ))}
              </tbody>
            </CompactTable>
          )}
          {requests == null ? (
            <p className="learning-evidence-message">
              Request details unavailable.
            </p>
          ) : requests.length === 0 ? (
            <p className="learning-evidence-message">
              No request details returned. This does not establish that no
              evidence gaps exist.
            </p>
          ) : (
            <CompactTable label="Learning evidence acquisition request details">
              <thead>
                <tr>
                  <th>Symbol · strategy · profile</th>
                  <th>Status</th>
                  <th>Attempts</th>
                  <th>Updated</th>
                  <th>Reason</th>
                </tr>
              </thead>
              <tbody>
                {requests.slice(0, 100).map((request) => (
                  <tr key={request.id}>
                    <td>
                      <strong>
                        {request.symbol} · {request.strategy}
                      </strong>
                      <small>
                        {request.profile} · {request.regime} · {request.horizon}
                      </small>
                    </td>
                    <td>{requestStatus(request.status)}</td>
                    <td>{numberOrUnavailable(request.attempts)}</td>
                    <td>{timeOrUnavailable(request.updatedAt)}</td>
                    <td className="learning-evidence-blocker">
                      {request.reason ?? 'Unavailable'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </CompactTable>
          )}
        </div>
      )}

      {tab === 'history' && (
        <div className="learning-evidence-tab">
          <div className="learning-evidence-section-heading">
            <strong>Research and actual trading outcomes</strong>
            <span>Separate source populations</span>
          </div>
          {scoutEvidence == null ? (
            <p className="learning-evidence-message">
              Scout outcome summary unavailable.
            </p>
          ) : scoutEvidence.length === 0 ? (
            <p className="learning-evidence-message">
              No Scout outcome summary was returned.
            </p>
          ) : (
            <>
              <CompactTable label="Scout research outcomes reported to Learning">
                <thead>
                  <tr>
                    <th>Strategy</th>
                    <th>Reported outcomes</th>
                    <th>Positive rate</th>
                    <th>Mean return</th>
                    <th>Independent acceptance</th>
                  </tr>
                </thead>
                <tbody>
                  {scoutEvidence.map((row) => (
                    <tr key={row.strategy}>
                      <td>{row.strategy}</td>
                      <td>{row.samples.toLocaleString()}</td>
                      <td>
                        {row.positiveRate == null
                          ? 'Unavailable'
                          : (row.positiveRate * 100).toFixed(1) + '%'}
                      </td>
                      <td>
                        {row.averageReturnPercent == null
                          ? 'Unavailable'
                          : row.averageReturnPercent.toFixed(3) + '%'}
                      </td>
                      <td>Unavailable · source aggregate is not acceptance</td>
                    </tr>
                  ))}
                </tbody>
              </CompactTable>
              <p className="learning-evidence-limitation">
                Scout totals are source-reported counts with no common interval;
                they are not accepted independent gain.
              </p>
            </>
          )}
          {actualTradeEvidence == null ? (
            <p className="learning-evidence-message">
              Profile-linked actual-trade summary unavailable.
            </p>
          ) : actualTradeEvidence.length === 0 ? (
            <p className="learning-evidence-message">
              No profile-linked actual-trade summary was returned.
            </p>
          ) : (
            <>
              <CompactTable label="Profile-linked actual trade outcome summaries">
                <thead>
                  <tr>
                    <th>Strategy</th>
                    <th>Active-profile N</th>
                    <th>Active-profile mean</th>
                    <th>Other-profile N</th>
                    <th>Other-profile mean</th>
                    <th>Independent reconciliation</th>
                  </tr>
                </thead>
                <tbody>
                  {actualTradeEvidence.map((row) => (
                    <tr key={row.strategy}>
                      <td>{row.strategy}</td>
                      <td>{row.activeSamples.toLocaleString()}</td>
                      <td>
                        {row.activeAverageReturnPercent == null
                          ? 'Unavailable'
                          : row.activeAverageReturnPercent.toFixed(3) + '%'}
                      </td>
                      <td>{row.otherSamples.toLocaleString()}</td>
                      <td>
                        {row.otherAverageReturnPercent == null
                          ? 'Unavailable'
                          : row.otherAverageReturnPercent.toFixed(3) + '%'}
                      </td>
                      <td>Unavailable in summary contract</td>
                    </tr>
                  ))}
                </tbody>
              </CompactTable>
              <p className="learning-evidence-limitation">
                These are Learning-reported aggregates, not independently
                reconciled event-level profitability. They do not carry
                individual trade or Scout outcome IDs/timestamps; sample-time
                candle context is available only on the profile-cohort rows.
              </p>
            </>
          )}
        </div>
      )}

      {tab === 'promotion' && (
        <section
          className="learning-promotion-progress"
          aria-label="Learning promotion progress"
        >
          <header className="learning-promotion-progress-heading">
            <div>
              <h3>Promotion lifecycle</h3>
              <p>
                Existing APIs expose Learning settings and evidence coverage,
                but not versioned promotion gate events. No readiness, approval,
                or activation is inferred.
              </p>
            </div>
            <span className="learning-promotion-progress-badge">
              Progress unavailable
            </span>
          </header>
          <ol className="learning-promotion-flow">
            <li
              data-state={
                controlState?.learningControlAvailable
                  ? 'reported'
                  : 'unavailable'
              }
            >
              <span className="learning-promotion-step">1</span>
              <div>
                <h4>Observation</h4>
                <strong>
                  {!controlState?.learningControlAvailable
                    ? 'Unavailable'
                    : !controlState.learningEnabled
                      ? 'Learning disabled'
                      : controlState.learningObservationOnly
                        ? 'Observation only'
                        : 'Active application configured'}
                </strong>
                <p>
                  {controlState?.learningControlAvailable
                    ? 'Current Learning settings reported by the backend; this is not a promotion event.'
                    : 'Learning control fields are not available.'}
                </p>
              </div>
            </li>
            <li data-state={view.cohorts == null ? 'unavailable' : 'evidence'}>
              <span className="learning-promotion-step">2</span>
              <div>
                <h4>Evaluation</h4>
                <strong>
                  {view.cohorts == null
                    ? 'Evaluation evidence unavailable'
                    : 'Coverage evidence reported'}
                </strong>
                <p>
                  {view.cohorts == null
                    ? 'No cohort count, gate result, or progress target is assumed.'
                    : `${numberOrUnavailable(view.cohorts.length)} returned coverage cohorts · ${numberOrUnavailable(view.evidenceGaps)} reported gap rows${(view.omittedCohorts ?? 0) > 0 ? ` · ${view.omittedCohorts} cohorts omitted` : ''}. Promotion thresholds and pass/fail results are not exposed.`}
                </p>
                <button
                  type="button"
                  className="learning-promotion-evidence-link"
                  onClick={() => onSelectTab?.('evidence')}
                >
                  Review evidence and blockers
                </button>
              </div>
            </li>
            <li data-state="unavailable">
              <span className="learning-promotion-step">3</span>
              <div>
                <h4>Promotion request</h4>
                <strong>Unavailable</strong>
                <p>
                  No per-profile promotion request records are exposed. Evidence
                  acquisition requests are a separate population.
                </p>
              </div>
            </li>
            <li
              data-state={
                controlState?.learningControlAvailable
                  ? 'configured'
                  : 'unavailable'
              }
            >
              <span className="learning-promotion-step">4</span>
              <div>
                <h4>Approval</h4>
                <strong>
                  {controlState?.learningControlAvailable
                    ? `${controlState.promotionApprovalMode === 'manual' ? 'Manual' : 'Automatic'} approval mode configured`
                    : 'Approval mode unavailable'}
                </strong>
                <p>
                  Per-promotion decision, approver, and approval timestamp are
                  not reported by the current contract.
                </p>
              </div>
            </li>
            <li data-state="unavailable">
              <span className="learning-promotion-step">5</span>
              <div>
                <h4>Activation</h4>
                <strong>Promotion activation unavailable</strong>
                <p>
                  The Learning setting does not identify an activated profile
                  version or effective promotion outcome.
                </p>
              </div>
            </li>
          </ol>
          <section
            className="learning-promotion-blockers"
            aria-label="Reported promotion evidence blockers"
          >
            <h4>Reported evidence blockers</h4>
            {view.cohorts == null && view.decisionBlockers.length === 0 ? (
              <p role="status">
                Blocker details unavailable; no blockers are inferred.
              </p>
            ) : (
              <ul>
                {view.decisionBlockers.slice(0, 5).map((blocker, index) => (
                  <li key={`${blocker.symbol}:${blocker.strategy}:${index}`}>
                    <strong>
                      {blocker.symbol} · {blocker.strategy}
                    </strong>
                    <span>{blocker.reason}</span>
                  </li>
                ))}
                {(view.cohorts ?? [])
                  .filter((cohort) => cohort.gapReason)
                  .slice(0, Math.max(0, 5 - view.decisionBlockers.length))
                  .map((cohort) => (
                    <li key={cohort.id}>
                      <strong>
                        {cohort.symbol} · {cohort.strategy}
                      </strong>
                      <span>{cohort.gapReason}</span>
                    </li>
                  ))}
                {view.decisionBlockers.length === 0 &&
                  !view.cohorts?.some((cohort) => cohort.gapReason) && (
                    <li className="learning-promotion-no-blockers">
                      <span>No explicit evidence blocker was returned.</span>
                      <small>
                        This does not mean a profile is eligible or approved.
                      </small>
                    </li>
                  )}
              </ul>
            )}
          </section>
        </section>
      )}
    </section>
  );
}
