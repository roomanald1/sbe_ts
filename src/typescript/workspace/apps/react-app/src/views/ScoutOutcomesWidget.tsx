import { useEffect, useMemo, useState } from 'react';
import {
  CompactTable,
  OperatorMetricStrip,
  OperatorTabBar,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import {
  AutoTraderScoutModel,
  type AutoTraderScoutPosition,
  type ScoutSourceFilter,
  type ScoutStatusFilter,
} from '../models/AutoTraderScoutModel';
import '../styles/scout_candidate_funnel.css';

type ScoutState = AutoTraderScoutModel['state$']['value'];

function number(value: number | null | undefined, suffix = ''): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? `${value.toFixed(2)}${suffix}`
    : 'Unavailable';
}

function time(value?: number): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? new Date(value).toLocaleString()
    : 'Unavailable';
}

function rowReturn(row: AutoTraderScoutPosition): string {
  const value =
    row.displayNetReturnPercent ??
    row.netReturnPercent ??
    row.openNetReturnPercent;
  return number(value, '%');
}

export function ScoutOutcomesWidget() {
  const model = useMemo(() => new AutoTraderScoutModel(), []);
  const state = useBehaviorSnapshot(model.state$);
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  return <ScoutOutcomesPanel model={model} state={state} />;
}

export function ScoutOutcomesPanel({
  model,
  state,
}: {
  model: AutoTraderScoutModel;
  state: ScoutState;
}) {
  const [selectedId, setSelectedId] = useState<string>();
  const [view, setView] = useState<'overview' | 'rejections' | 'candidate'>(
    'overview',
  );
  const selected = state.rows.find((row) => row.decisionId === selectedId);
  const counts = state.summary?.[state.source];
  const statusText = state.loading
    ? 'Loading Scout outcome rows…'
    : state.error
      ? `Scout outcome data unavailable: ${state.error}`
      : state.updatedAt
        ? `Outcome rows updated ${time(state.updatedAt)}`
        : 'Scout outcome data has not been loaded';

  return (
    <section
      className="operator-panel scout-outcomes"
      aria-label="Scout outcomes"
    >
      <div className="operator-panel__body">
        <header>
          <h2>Scout outcomes</h2>
          <p className="scout-outcomes__subtitle">
            Evaluated candidate outcomes and causal evidence
          </p>
          <p className="muted" role="status">
            {statusText}
          </p>
        </header>
        <OperatorTabBar
          label="Scout funnel views"
          selectedId={view}
          onSelect={(id) => setView(id as typeof view)}
          tabs={[
            { id: 'overview', label: 'Funnel overview' },
            { id: 'rejections', label: 'Rejection explorer' },
            {
              id: 'candidate',
              label: 'Candidate inspector',
              disabled: !selected,
            },
          ]}
        />
        <div className="execution-quality-toolbar">
          <label>
            Source
            <select
              aria-label="Scout outcome source"
              value={state.source}
              onChange={(event) =>
                model.setFilters({
                  source: event.target.value as ScoutSourceFilter,
                  page: 0,
                })
              }
            >
              <option value="live">Live</option>
              <option value="all">All</option>
            </select>
          </label>
          <label>
            Status
            <select
              aria-label="Scout outcome status"
              value={state.status}
              onChange={(event) =>
                model.setFilters({
                  status: event.target.value as ScoutStatusFilter,
                  page: 0,
                })
              }
            >
              <option value="all">All outcomes</option>
              <option value="open">Open</option>
              <option value="closed">Closed</option>
            </select>
          </label>
          <label>
            Symbol
            <select
              aria-label="Scout outcome symbol"
              value={state.learningSymbol ?? 'all'}
              onChange={(event) =>
                model.setFilters({
                  learningSymbol: event.target.value,
                  page: 0,
                })
              }
            >
              <option value="all">All symbols</option>
              {state.symbols.map((symbol) => (
                <option key={symbol} value={symbol}>
                  {symbol}
                </option>
              ))}
            </select>
          </label>
          <span>
            {state.loading
              ? 'Page loading'
              : `${state.totalRows} outcome rows · page ${state.pageNumber} of ${Math.max(1, state.pageCount)}`}
          </span>
        </div>

        {view === 'overview' && (
          <OperatorMetricStrip
            label="Scout outcome-row summary"
            metrics={
              counts && state.updatedAt > 0
                ? [
                    {
                      label: 'Outcome rows',
                      value: counts.total.toLocaleString(),
                      detail: `${state.source} source`,
                    },
                    {
                      label: 'Open rows',
                      value: counts.open.toLocaleString(),
                      detail: 'Reported outcomes',
                    },
                    {
                      label: 'Resolved rows',
                      value: counts.resolved.toLocaleString(),
                      detail: `${counts.wins} wins · ${counts.losses} losses · ${counts.flats} flat`,
                    },
                    {
                      label: 'Unavailable outcomes',
                      value: counts.unavailable.toLocaleString(),
                      detail: 'Insufficient outcome evidence',
                      tone: counts.unavailable ? 'warning' : undefined,
                    },
                  ]
                : []
            }
          />
        )}

        {view === 'overview' && (
          <section
            className="scout-funnel__stages"
            aria-label="Scout candidate funnel stages"
          >
            <div className="scout-funnel__section-heading">
              <div>
                <h3>Candidate journey</h3>
                <p>
                  Counts are shown only for populations exposed by this
                  response.
                </p>
              </div>
              <span
                className="scout-funnel__coverage"
                data-state={
                  state.loading
                    ? 'loading'
                    : state.error
                      ? 'unavailable'
                      : state.coverage?.complete
                        ? 'complete'
                        : state.coverage
                          ? 'partial'
                          : 'unknown'
                }
              >
                {state.loading
                  ? 'Loading coverage'
                  : state.error
                    ? 'Outcome data unavailable'
                    : state.coverage?.complete
                      ? 'Worker coverage complete'
                      : state.coverage
                        ? 'Worker coverage partial'
                        : 'Worker coverage unknown'}
              </span>
            </div>
            <ol className="scout-funnel__stage-list">
              <li>
                <span>Unique candidates</span>
                <strong>Unavailable</strong>
                <small>
                  No unique candidate population is provided by the outcomes
                  response.
                </small>
              </li>
              <li>
                <span>Evaluated candidates</span>
                <strong>Unavailable</strong>
                <small>
                  Repeated Scout evaluations cannot be deduplicated here.
                </small>
              </li>
              <li>
                <span>Passed candidate gates</span>
                <strong>Unavailable</strong>
                <small>
                  Candidate eligibility and gate results are not included.
                </small>
              </li>
              <li>
                <span>Complete candidate evidence</span>
                <strong>Unavailable</strong>
                <small>
                  Candidate-level evidence completeness is not included.
                </small>
              </li>
              <li className="is-reported">
                <span>Reported outcome rows</span>
                <strong>
                  {counts && state.updatedAt > 0
                    ? counts.total.toLocaleString()
                    : 'Unavailable'}
                </strong>
                <small>
                  {state.coverage?.complete
                    ? 'Retained outcome history; complete worker response.'
                    : state.coverage
                      ? 'Retained outcome history; partial worker response, not a candidate total.'
                      : 'Retained outcome history; worker completeness unknown.'}
                </small>
              </li>
            </ol>
            <p className="scout-funnel__semantic-note" role="note">
              Candidate-stage conversion rates are unavailable: candidate
              identities and linked stage cohorts are not supplied. Outcome rows
              are a separate population.
            </p>
          </section>
        )}

        {view === 'rejections' && (
          <ScoutRejectionExplorer
            totalRows={counts?.total}
            coverageStatus={state.coverage?.status}
          />
        )}

        <div className="scout-funnel__coverage-note" role="note">
          {state.coverage ? (
            <>
              Worker response: {state.coverage.status} ·{' '}
              {state.coverage.respondedWorkers ?? 'Unavailable'} /{' '}
              {state.coverage.targetWorkers ?? 'Unavailable'} workers responded
              {state.coverage.failedWorkers
                ? ` · ${state.coverage.failedWorkers} failed`
                : ''}
              .
            </>
          ) : state.updatedAt > 0 && !state.loading ? (
            'Worker completeness unavailable.'
          ) : null}
        </div>
        {state.workerErrors?.length ? (
          <details className="scout-funnel__worker-details">
            <summary>Worker diagnostics · {state.workerErrors.length}</summary>
            <ul aria-label="Scout worker errors">
              {state.workerErrors.map((worker) => (
                <li key={`${worker.strategy}-${worker.status}`}>
                  {worker.strategy}: {worker.error} (status {worker.status})
                </li>
              ))}
            </ul>
          </details>
        ) : null}

        {state.error && (
          <button type="button" onClick={() => model.retry()}>
            Retry Scout outcomes
          </button>
        )}
        {view === 'overview' &&
          !state.loading &&
          !state.error &&
          state.rows.length === 0 && (
            <p role="status">
              No Scout outcome rows are available for these filters.
            </p>
          )}
        {view === 'overview' && (
          <>
            <CompactTable label="Scout outcome rows">
              <thead>
                <tr>
                  <th>Symbol / strategy</th>
                  <th>Scenario</th>
                  <th>Direction</th>
                  <th>Status</th>
                  <th>Net return</th>
                  <th>Opened</th>
                  <th>Closed</th>
                  <th>Evidence</th>
                </tr>
              </thead>
              <tbody>
                {state.rows.map((row) => (
                  <tr key={row.decisionId}>
                    <td>
                      {row.symbol} · {row.strategy}
                    </td>
                    <td>{row.exitScenario}</td>
                    <td>{row.direction}</td>
                    <td>{row.status}</td>
                    <td>
                      {row.status === 'Outcome unavailable'
                        ? 'Unavailable'
                        : rowReturn(row)}
                      {row.netReturnEstimated ? ' (estimated)' : ''}
                    </td>
                    <td>{time(row.openedAt)}</td>
                    <td>{time(row.closedAt)}</td>
                    <td>
                      <button
                        type="button"
                        aria-label={`Inspect ${row.symbol} outcome evidence`}
                        onClick={() => {
                          setSelectedId(row.decisionId);
                          setView('candidate');
                        }}
                      >
                        Inspect →
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </CompactTable>

            <p className="scout-funnel__sample-note" role="note">
              Outcome pages include up to 100 rows per worker before global
              paging; summary counts cover the full retained Scout history.
              Outcome rows are not unique candidate or evaluation counts.
            </p>
            <nav
              className="scout-outcomes__pagination"
              aria-label="Scout outcome pages"
            >
              <button
                type="button"
                disabled={!state.hasPrevious || state.loading}
                onClick={() =>
                  model.setFilters({ page: Math.max(0, state.page - 1) })
                }
              >
                Previous
              </button>
              <span>Page {state.pageNumber}</span>
              <button
                type="button"
                disabled={!state.hasNext || state.loading}
                onClick={() => model.setFilters({ page: state.page + 1 })}
              >
                Next
              </button>
            </nav>
          </>
        )}
        {view === 'candidate' && (
          <section
            className="scout-funnel__candidate-view"
            aria-label="Candidate and outcome inspector"
          >
            <nav
              className="scout-funnel__back-nav"
              aria-label="Scout candidate navigation"
            >
              <button type="button" onClick={() => setView('overview')}>
                Back to filtered outcomes
              </button>
              <span>Candidate inspector</span>
            </nav>
            {selected ? (
              <>
                <ScoutOutcomeEvidence row={selected} />
                <p className="scout-funnel__semantic-note" role="note">
                  This record is an outcome row, not a canonical candidate
                  evaluation. Candidate gate trace, primary rejection rule and
                  linked Learning profile are unavailable in the current
                  response.
                </p>
              </>
            ) : (
              <p role="status">
                No selected outcome row is present on the current filtered page.
                Return to the filtered outcome list and select a row to inspect
                its recorded evidence.
              </p>
            )}
          </section>
        )}
      </div>
    </section>
  );
}

export function ScoutRejectionExplorer({
  totalRows,
  coverageStatus,
}: {
  totalRows?: number;
  coverageStatus?: string;
}) {
  return (
    <section className="scout-funnel__unavailable" role="status">
      <h3>Candidate rejection reasons unavailable</h3>
      <p>
        This Scout outcomes response includes resolved/open outcome rows and
        aggregate Learning observations, but not candidate rejection categories,
        exact rules, or candidate-to-rejection links. No rejection counts,
        shares, or rule-level results are inferred.
      </p>
      <p>
        Current outcome summary: {totalRows?.toLocaleString() ?? 'Unavailable'}{' '}
        reported rows; worker coverage {coverageStatus ?? 'unavailable'}.
      </p>
    </section>
  );
}

export function ScoutOutcomeEvidence({
  row,
}: {
  row: AutoTraderScoutPosition;
}) {
  const marks = Object.entries(row.horizonMarkouts ?? {});
  return (
    <section
      className="scout-outcomes__evidence"
      role="region"
      aria-label={`${row.symbol} Scout outcome evidence`}
    >
      <h3>{row.symbol} · recorded outcome evidence</h3>
      <p>
        Decision ID: {row.decisionId} · source: {row.source} · return basis:{' '}
        {row.returnBasis ?? 'Unavailable'} · simulated:{' '}
        {row.simulated === undefined
          ? 'Unavailable'
          : row.simulated
            ? 'Yes'
            : 'No'}
      </p>
      <p>
        Entry: {number(row.entryPrice)} · mark: {number(row.markPrice)} · taker
        fee rate: {number(row.takerFeeRate)}
      </p>
      {marks.length ? (
        <CompactTable label="Scout horizon markouts">
          <thead>
            <tr>
              <th>Horizon</th>
              <th>Net return</th>
              <th>Favorable</th>
              <th>Adverse</th>
              <th>Path evidence</th>
            </tr>
          </thead>
          <tbody>
            {marks.map(([horizon, mark]) => (
              <tr key={horizon}>
                <td>{horizon}</td>
                <td>{number(mark.netReturnPercent, '%')}</td>
                <td>{number(mark.bestFavorablePercent, '%')}</td>
                <td>{number(mark.worstAdversePercent, '%')}</td>
                <td>{mark.scoutPathEvidence?.status ?? 'Unavailable'}</td>
              </tr>
            ))}
          </tbody>
        </CompactTable>
      ) : (
        <p>Horizon markout evidence unavailable.</p>
      )}
    </section>
  );
}
