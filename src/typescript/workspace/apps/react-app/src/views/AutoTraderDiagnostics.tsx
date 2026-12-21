import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AgGridReact } from 'ag-grid-react';
import {
  ClientSideRowModelModule,
  ModuleRegistry,
  themeQuartz,
  type ColDef,
  type ICellRendererParams,
} from 'ag-grid-community';
import type {
  EntryDiagnosticHistoryRetention,
  LatestEntryDiagnostic,
  StrategyDiagnostic,
  AuditQueueLossWatermark,
} from '../models/AutoTraderModel';
import {
  CompactTable,
  OperatorKeyValueList,
  OperatorMetricStrip,
  OperatorPanel,
  OperatorTabBar,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import { FeedToolbar } from './FeedToolbar';
import { TradeCandleInspector } from './TradeCandleInspector';
import {
  AutoTraderDiagnosticsModel,
  candidateBlockerLabel,
  candidateFunnelDisposition,
  candidateDetailsForReportedStage,
  candidateFunnelRecords,
  filterCandidateFunnelRecords,
  groupCandidateFunnelRecords,
  STRATEGY_REJECTION_AUDIT_LIMIT,
  STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
  type DecisionFunnelViewState,
  type FunnelCycle,
  type CandidateFunnelRecord,
  type StrategyRejectionAuditRecord,
  type StrategyRejectionAuditState,
  type StrategyRejectionAuditTab,
  type ScoutDecisionFunnelState,
  type ScoutDecisionFunnelData,
  type ActivityOrderFilter,
  type DiagnosticsRow,
  type DownstreamRuntimeSummary,
  type PersistedFunnelWindowName,
  type PersistedAutoTraderFunnelState,
  type FunnelCandidate,
  type LearningEvidenceGainState,
  type PersistedDecisionAuditLossWatermarkState,
  type DecisionExplorerState,
  filterFunnelCycles,
} from '../models/AutoTraderDiagnosticsModel';

ModuleRegistry.registerModules([ClientSideRowModelModule]);
const diagnosticsGridTheme = themeQuartz.withParams({
  accentColor: 'var(--ink)',
  backgroundColor: 'var(--surface-deep)',
  borderColor: 'var(--muted)',
  foregroundColor: 'var(--ink)',
  headerBackgroundColor: 'var(--surface-inset)',
  headerTextColor: 'var(--ink)',
  rowHoverColor: 'var(--paper)',
});
type StrategyDiagnosticRow = StrategyDiagnostic['symbols'][number];
const ENTRY_DIAGNOSTIC_STALE_AFTER_MS = 60_000;

type ScoutPartitionState = Omit<ScoutDecisionFunnelState, 'data'> & {
  data: ScoutDecisionFunnelData | null;
};

function ScoutDecisionFunnelPartitionContent({
  state,
  strategy,
  detailSource,
  page,
  onSetDetailSource,
  onSetPage,
  onRefresh,
}: {
  state: ScoutPartitionState;
  strategy: string;
  detailSource: NonNullable<DecisionFunnelViewState['scoutDetailSource']>;
  page: number;
  onSetDetailSource: (
    source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) => void;
  onSetPage: (page: number) => void;
  onRefresh: () => void;
}) {
  const data = state.data;
  const count = (value: number | null | undefined) =>
    typeof value === 'number' && Number.isFinite(value)
      ? value.toLocaleString()
      : 'Unavailable';
  const populationStatus = (population: {
    complete: boolean;
    truncated: boolean;
    malformedRecords: number;
    scannedRows: number;
    payloadBytes: number;
    oversizedRows: number;
    byteBudgetExhausted: boolean;
  }) =>
    `${population.complete ? 'complete for scanned source window' : 'lower bound / incomplete'} · ${population.scannedRows.toLocaleString()} rows scanned · ${population.payloadBytes.toLocaleString()} payload bytes · ${population.malformedRecords.toLocaleString()} malformed · ${population.oversizedRows.toLocaleString()} oversized · ${population.truncated ? 'scan cap reached' : 'row cap not reached'} · byte budget ${population.byteBudgetExhausted ? 'exhausted' : 'not exhausted'}`;
  const detailsFor = (item: Record<string, unknown>) => {
    const detailFields: Record<
      NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
      string[]
    > = {
      planner_candidates: [
        'request_id',
        'candidate_id',
        'candidate_index',
        'symbol',
        'strategy',
        'stage',
        'selection_result',
        'caller_marked_eligible',
        'selection_reasons',
        'sample_group_id',
        'source_candidate_index',
        'effective_sample_size',
        'selection_metric_value',
        'priority_rank',
        'rotation_order',
        'parameter_map',
        'parameter_map_status',
      ],
      instances: [
        'record_key',
        'decision_id',
        'symbol',
        'strategy',
        'timestamp',
        'scout_evaluated_timestamp_ms',
        'scout_net_return_percent',
      ],
      outcomes: [
        'record_key',
        'decision_id',
        'evaluated_timestamp_ms',
        'symbol',
        'strategy',
        'exit_scenario',
        'comparison_role',
        'sample_group_id',
        'net_return_percent',
      ],
    };
    return detailFields[detailSource]
      .filter((field) => field in item)
      .map((field) => [field, item[field]] as const);
  };
  const statusText =
    state.status === 'loading'
      ? 'Loading durable Scout funnel records…'
      : state.status === 'unavailable'
        ? `Scout funnel data unavailable${state.error ? ` · ${state.error}` : ''}`
        : `${state.status === 'stale' ? 'Stale source snapshot · ' : ''}Source scout_records · generated ${data ? new Date(data.generatedAtMs).toLocaleString() : 'unavailable'}${state.error ? ` · refresh failed: ${state.error}` : ''}`;

  if (!data) {
    return (
      <section aria-label="Scout durable decision funnel">
        <p role="status">{statusText}</p>
        <button type="button" onClick={onRefresh}>
          Retry Scout source
        </button>
      </section>
    );
  }
  const planner = data.populations.planner;
  const instances = data.populations.simulatedInstances;
  const outcomes = data.populations.evaluatedOutcomes;
  const pageCount = Math.max(
    1,
    Math.ceil(data.totalDetailRecords / data.pageSize),
  );
  const windowNote =
    data.window === 'latest'
      ? 'Latest means up to 10,000 planner requests and 100,000 instance/outcome records per source, independently; these are not one cohort.'
      : `Time window starts at ${data.requestedSinceMs === null ? 'unavailable' : new Date(data.requestedSinceMs).toLocaleString()}. Planner, instance and outcome rows use their own event timestamps and populations.`;
  const unavailable = [
    [
      'Market-generated signals',
      data.populations.marketGeneratedSignals.reason,
    ],
    [
      'Scout assignment events',
      'Planner selection results are candidate decisions, not a durable assignment lifecycle count.',
    ],
    [
      'Strict / exploratory / risk-capital eligible opportunities',
      'The persisted planner eligible flag does not define these opportunity or AutoTrader risk populations.',
    ],
    [
      'Physical positions and fills',
      data.populations.physicalPositionsAndFills.reason,
    ],
    [
      'Learning acceptance, exclusion and effective gain',
      data.populations.learningAcceptedExcludedAndEffectiveGain.reason,
    ],
  ] as const;
  const detailTitle =
    detailSource === 'planner_candidates'
      ? 'Planner candidate records'
      : detailSource === 'instances'
        ? 'Simulated Scout instance records'
        : 'Evaluated Scout outcome event records';

  return (
    <section aria-label="Scout durable decision funnel">
      <p role="status">{statusText}</p>
      {page !== data.page && state.status === 'loading' && (
        <p role="status">Loading detail page {page + 1}…</p>
      )}
      <p className="decision-funnel-caveat">
        {windowNote} Planner, instance and outcome populations are independent
        producer record sets; they may be non-monotonic and define no shared
        denominator. No conversion rates or cross-population joins are inferred.
        Caller-marked eligible candidates are planner rows with persisted
        eligible=true; they are not strict, exploratory or risk/capital
        eligibility.
      </p>
      <CompactTable label="Scout source-defined record populations">
        <thead>
          <tr>
            <th scope="col">Source population</th>
            <th scope="col">Records / distinct identities</th>
            <th scope="col">Coverage</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <th scope="row">Planner requests</th>
            <td>{count(planner.requests)}</td>
            <td>{populationStatus(planner)}</td>
          </tr>
          <tr>
            <th scope="row">Planner input candidate records</th>
            <td>{count(planner.inputCandidateRecords)}</td>
            <td>scout_search_ledger · source records</td>
          </tr>
          <tr>
            <th scope="row">Expanded candidate records</th>
            <td>{count(planner.expandedCandidateRecords)}</td>
            <td>Planner expansions; not unique opportunities</td>
          </tr>
          <tr>
            <th scope="row">Caller-marked eligible expanded candidates</th>
            <td>
              {count(planner.callerMarkedEligibleExpandedCandidateRecords)}
            </td>
            <td>Persisted caller eligible=true only</td>
          </tr>
          <tr>
            <th scope="row">Selected / not-selected expanded rows</th>
            <td>
              {count(planner.selectedExpandedCandidateRecords)} /{' '}
              {count(planner.notSelectedExpandedCandidateRecords)}
            </td>
            <td>
              {count(planner.selectedAuditDecisionIds)} selected audit decision
              IDs
            </td>
          </tr>
          <tr>
            <th scope="row">Simulated Scout instance records</th>
            <td>
              {count(instances.records)} /{' '}
              {count(instances.distinctDecisionIds)} distinct decision IDs
            </td>
            <td>{populationStatus(instances)}</td>
          </tr>
          <tr>
            <th scope="row">Evaluated / open simulated instances</th>
            <td>
              {count(instances.evaluatedInstanceRecords)} /{' '}
              {count(instances.stillOpenInstanceRecords)}
            </td>
            <td>Instance lifecycle projection; not physical positions</td>
          </tr>
          <tr>
            <th scope="row">Evaluated outcome event records</th>
            <td>
              {count(outcomes.records)} / {count(outcomes.distinctDecisionIds)}{' '}
              distinct decision IDs
            </td>
            <td>{populationStatus(outcomes)}</td>
          </tr>
          <tr>
            <th scope="row">Distinct outcome sample groups</th>
            <td>{count(outcomes.distinctSampleGroupIds)}</td>
            <td>Nonempty sample_group_id values only</td>
          </tr>
          {unavailable.map(([stage, reason]) => (
            <tr key={stage}>
              <th scope="row">{stage}</th>
              <td>Unavailable · no source instrumentation</td>
              <td>{reason}</td>
            </tr>
          ))}
        </tbody>
      </CompactTable>

      <h3>
        Scout worker {strategy} records by {data.groupBy}
      </h3>
      {data.groups.length ? (
        <CompactTable label={`Scout populations grouped by ${data.groupBy}`}>
          <thead>
            <tr>
              <th scope="col">Group</th>
              <th scope="col">
                Planner input / expanded / eligible / selected
              </th>
              <th scope="col">Instances / decisions / evaluated / open</th>
              <th scope="col">Outcome rows / decisions / sample groups</th>
            </tr>
          </thead>
          <tbody>
            {data.groups.map((group) => (
              <tr key={group.key}>
                <th scope="row">{group.key}</th>
                <td>
                  {count(group.planner.submittedInputCandidateRecords)} /{' '}
                  {count(group.planner.expandedCandidateRecords)} /{' '}
                  {count(group.planner.callerMarkedEligibleExpandedCandidates)}{' '}
                  / {count(group.planner.selectedExpandedCandidates)}
                </td>
                <td>
                  {count(group.instances.simulatedInstanceRecords)} /{' '}
                  {count(group.instances.distinctDecisionIds)} /{' '}
                  {count(group.instances.evaluatedInstanceRecords)} /{' '}
                  {count(group.instances.stillOpenInstanceRecords)}
                </td>
                <td>
                  {count(group.outcomes.evaluatedOutcomeRecords)} /{' '}
                  {count(group.outcomes.distinctDecisionIds)} /{' '}
                  {count(group.outcomes.distinctSampleGroupIds)}
                </td>
              </tr>
            ))}
          </tbody>
        </CompactTable>
      ) : (
        <p role="status">No group rows were returned for this source window.</p>
      )}

      <section aria-label="Scout source record drilldown">
        <div className="decision-funnel-filters">
          <label>
            Inspect source
            <select
              aria-label="Scout detail source"
              value={detailSource}
              onChange={(event) =>
                onSetDetailSource(
                  event.target.value as NonNullable<
                    DecisionFunnelViewState['scoutDetailSource']
                  >,
                )
              }
            >
              <option value="planner_candidates">Planner candidates</option>
              <option value="instances">Simulated instances</option>
              <option value="outcomes">Outcome events</option>
            </select>
          </label>
        </div>
        <h3>{detailTitle}</h3>
        <p>
          {count(data.totalDetailRecords)} source records · page {data.page + 1}{' '}
          of {pageCount} · {data.pageSize} per page
          {data.hasMore ? ' · additional records exist' : ''}
        </p>
        {data.items.length ? (
          <ul>
            {data.items.map((item, index) => {
              const recordKey = item.candidate_id
                ? `${String(item.request_id ?? 'request')}:${String(item.candidate_id)}`
                : String(item.record_key ?? item.decision_id ?? index);
              return (
                <li key={`${strategy}:${detailSource}:${recordKey}:${index}`}>
                  <strong>
                    {String(item.symbol ?? 'Symbol unavailable')} ·{' '}
                    {String(item.strategy ?? 'Strategy unavailable')} ·{' '}
                    {String(item.stage ?? item.exit_scenario ?? detailSource)}
                  </strong>
                  <span>
                    {detailsFor(item).map(([field, value]) => (
                      <span key={field}>
                        {field}:{' '}
                        {typeof value === 'object'
                          ? JSON.stringify(value)
                          : String(value)}{' '}
                        ·{' '}
                      </span>
                    ))}
                  </span>
                  <details>
                    <summary>Exact source record</summary>
                    <pre>{JSON.stringify(item, null, 2)}</pre>
                  </details>
                </li>
              );
            })}
          </ul>
        ) : (
          <p role="status">
            {data.totalDetailRecords === 0
              ? `0 ${detailSource} source records in this query window.`
              : 'No records returned on this page; source total remains shown above.'}
          </p>
        )}
        <div className="execution-quality-toolbar">
          <button
            type="button"
            disabled={data.page === 0}
            onClick={() => onSetPage(data.page - 1)}
          >
            Previous page
          </button>
          <button
            type="button"
            disabled={!data.hasMore}
            onClick={() => onSetPage(data.page + 1)}
          >
            Next page
          </button>
        </div>
      </section>
    </section>
  );
}

function ScoutDecisionFunnelContent({
  state,
  detailSource,
  page,
  selectedStrategy,
  onSetDetailSource,
  onSetPage,
  onSelectPopulation,
  onRefresh,
}: {
  state: ScoutDecisionFunnelState;
  detailSource: NonNullable<DecisionFunnelViewState['scoutDetailSource']>;
  page: number;
  selectedStrategy?: string;
  onSetDetailSource: (
    source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) => void;
  onSetPage: (page: number) => void;
  onSelectPopulation: (
    strategy: string,
    source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) => void;
  onRefresh: () => void;
}) {
  const fanout = state.data;
  if (!fanout) {
    return (
      <section aria-label="Scout durable decision funnel">
        <p role="status">
          {state.status === 'loading'
            ? 'Loading durable Scout worker records…'
            : `Scout durable source unavailable${state.error ? ` · ${state.error}` : ''}`}
        </p>
        <button type="button" onClick={onRefresh}>
          Retry Scout source
        </button>
      </section>
    );
  }
  const strategyRows = Object.entries(fanout.byStrategy);
  const windowNote =
    fanout.requested.window === 'latest'
      ? 'Latest means up to the coordinator and Strategy per-source record caps; each strategy worker window is independent and does not form one cohort.'
      : `Requested ${fanout.requested.window} source window. Each strategy worker filters using its own planner, instance and outcome timestamps.`;
  const coverage = fanout.coverage;
  const incompleteNote = coverage.incompleteStrategies.length
    ? coverage.incompleteStrategies
        .map(({ strategy, populations }) => {
          const data = fanout.byStrategy[strategy]?.data;
          const populationDetails = populations.map((name) => {
            const population =
              name === 'planner'
                ? data?.populations.planner
                : name === 'simulatedInstances'
                  ? data?.populations.simulatedInstances
                  : name === 'evaluatedOutcomes'
                    ? data?.populations.evaluatedOutcomes
                    : undefined;
            if (!population) return name;
            const reasons: string[] = [];
            if (population.truncated) {
              if (
                !population.byteBudgetExhausted &&
                population.oversizedRows === 0
              ) {
                reasons.push('bounded row or candidate cap reached');
              }
              if (population.byteBudgetExhausted) {
                reasons.push('payload byte budget exhausted');
              }
              if (population.oversizedRows > 0) {
                reasons.push(
                  `${count(population.oversizedRows)} oversized rows skipped`,
                );
              }
            }
            if (population.malformedRecords > 0) {
              reasons.push(
                `${count(population.malformedRecords)} malformed records`,
              );
            }
            return reasons.length ? `${name} (${reasons.join('; ')})` : name;
          });
          return `${strategy}: incomplete ${populationDetails.join(', ')}`;
        })
        .join(' · ')
    : 'No responding worker was marked source-incomplete.';
  return (
    <section aria-label="Scout durable decision funnel">
      <p role="status">
        {state.status === 'stale' ? 'Stale coordinator snapshot · ' : ''}
        Coordinator coverage: {count(coverage.respondedWorkers)} of{' '}
        {count(coverage.targetWorkers)} workers responded ·{' '}
        {count(coverage.failedWorkers)} failed ·{' '}
        {count(coverage.incompleteWorkers)} source-incomplete · refreshed{' '}
        {state.fetchedAtMs === null
          ? 'timestamp unavailable'
          : new Date(state.fetchedAtMs).toLocaleString()}
        {fanout.coverage.reason ? ` · ${fanout.coverage.reason}` : ''}
        {state.error ? ` · refresh failed: ${state.error}` : ''}
      </p>
      <p className="decision-funnel-caveat">
        {windowNote} Counts remain partitioned by strategy worker; no counts,
        identities, or conversion ratios are reduced across workers. Worker
        populations may be non-monotonic and are not reconciled to one common
        denominator. {incompleteNote}
      </p>
      <CompactTable label="Scout populations by strategy worker">
        <thead>
          <tr>
            <th scope="col">Strategy worker</th>
            <th scope="col">Planner inputs / expanded / eligible / selected</th>
            <th scope="col">Simulated instances / distinct IDs</th>
            <th scope="col">
              Evaluated outcomes / distinct IDs / sample groups
            </th>
            <th scope="col">Worker and source coverage</th>
          </tr>
        </thead>
        <tbody>
          {strategyRows.map(([strategy, partition]) => {
            const data = partition.data;
            const planner = data?.populations.planner;
            const instances = data?.populations.simulatedInstances;
            const outcomes = data?.populations.evaluatedOutcomes;
            return (
              <tr key={strategy}>
                <th scope="row">{strategy}</th>
                <td>
                  {planner ? (
                    <button
                      type="button"
                      aria-label={`Inspect planner candidate records for ${strategy}`}
                      aria-controls={`scout-details-${strategy}`}
                      onClick={() =>
                        onSelectPopulation(strategy, 'planner_candidates')
                      }
                    >
                      {count(planner.inputCandidateRecords)} /{' '}
                      {count(planner.expandedCandidateRecords)} /{' '}
                      {count(
                        planner.callerMarkedEligibleExpandedCandidateRecords,
                      )}{' '}
                      / {count(planner.selectedExpandedCandidateRecords)}
                    </button>
                  ) : (
                    'Unavailable · worker did not return DTO'
                  )}
                </td>
                <td>
                  {instances ? (
                    <button
                      type="button"
                      aria-label={`Inspect simulated Scout instances for ${strategy}`}
                      aria-controls={`scout-details-${strategy}`}
                      onClick={() => onSelectPopulation(strategy, 'instances')}
                    >
                      {count(instances.records)} /{' '}
                      {count(instances.distinctDecisionIds)}
                    </button>
                  ) : (
                    'Unavailable · worker did not return DTO'
                  )}
                </td>
                <td>
                  {outcomes ? (
                    <button
                      type="button"
                      aria-label={`Inspect evaluated Scout outcome events for ${strategy}`}
                      aria-controls={`scout-details-${strategy}`}
                      onClick={() => onSelectPopulation(strategy, 'outcomes')}
                    >
                      {count(outcomes.records)} /{' '}
                      {count(outcomes.distinctDecisionIds)} /{' '}
                      {count(outcomes.distinctSampleGroupIds)}
                    </button>
                  ) : (
                    'Unavailable · worker did not return DTO'
                  )}
                </td>
                <td>
                  HTTP {partition.status} ·{' '}
                  {data
                    ? [planner, instances, outcomes].every(
                        (population) => population?.complete,
                      )
                      ? 'source-complete'
                      : 'source-incomplete / lower bound'
                    : (partition.error ?? 'DTO unavailable')}
                </td>
              </tr>
            );
          })}
          {strategyRows.length === 0 && (
            <tr>
              <th scope="row">No configured worker</th>
              <td>Unavailable</td>
              <td>Unavailable</td>
              <td>Unavailable</td>
              <td>
                {fanout.coverage.reason ?? 'No worker partitions returned.'}
              </td>
            </tr>
          )}
        </tbody>
      </CompactTable>
      {fanout.workerErrors.length > 0 && (
        <CompactTable label="Scout worker request failures">
          <thead>
            <tr>
              <th scope="col">Strategy worker</th>
              <th scope="col">HTTP status</th>
              <th scope="col">Source error</th>
            </tr>
          </thead>
          <tbody>
            {fanout.workerErrors.map((error) => (
              <tr key={error.strategy}>
                <th scope="row">{error.strategy}</th>
                <td>{error.status}</td>
                <td>{error.error}</td>
              </tr>
            ))}
          </tbody>
        </CompactTable>
      )}
      {strategyRows.map(([strategy, partition], index) => (
        <details
          id={`scout-details-${strategy}`}
          key={strategy}
          open={selectedStrategy ? selectedStrategy === strategy : index === 0}
        >
          <summary>
            {strategy} · HTTP {partition.status}
            {partition.data
              ? ` · ${partition.data.totalDetailRecords.toLocaleString()} ${detailSource} records on its source`
              : ` · ${partition.error ?? 'data unavailable'}`}
          </summary>
          {partition.data ? (
            <ScoutDecisionFunnelPartitionContent
              strategy={strategy}
              state={{
                status: state.status,
                data: partition.data,
                fetchedAtMs: state.fetchedAtMs,
                error: partition.error ?? state.error,
              }}
              detailSource={detailSource}
              page={page}
              onSetDetailSource={onSetDetailSource}
              onSetPage={onSetPage}
              onRefresh={onRefresh}
            />
          ) : (
            <p role="status">
              Worker result unavailable:{' '}
              {partition.error ?? 'No response data.'}
            </p>
          )}
        </details>
      ))}
    </section>
  );
}

function count(value: number | null | undefined): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? value.toLocaleString()
    : 'Unavailable';
}
const activityOrderFilterByStage: Record<string, ActivityOrderFilter> = {
  'Signal-purpose activity order rows': 'signal',
  'Signal-purpose filled orders': 'filled',
  'Signal-purpose partial fills': 'partial',
  'Signal-purpose terminal unfilled': 'terminal_unfilled',
};
function activityOrderFilterLabel(filter: ActivityOrderFilter): string {
  switch (filter) {
    case 'signal':
      return 'all signal-purpose order rows';
    case 'filled':
      return 'fully filled signal-purpose orders';
    case 'partial':
      return 'partially filled signal-purpose orders';
    case 'terminal_unfilled':
      return 'terminal unfilled signal-purpose orders';
  }
}

export function BtcRegimeSourceLabel({
  diagnostic,
}: {
  diagnostic: StrategyDiagnostic;
}) {
  if (!diagnostic.btc_gate_required) return null;
  const sourceTime = diagnostic.btc_source_close_time_ms;
  if (typeof sourceTime !== 'number' || !Number.isFinite(sourceTime)) {
    return <span>BTC source anchor unavailable</span>;
  }
  const sourceLabel =
    diagnostic.btc_source_timeframe === 'monthly_rebalance_anchor_daily'
      ? 'prior completed monthly rebalance anchor (daily close)'
      : diagnostic.btc_source_timeframe === 'daily'
        ? 'latest completed daily close'
        : `BTC source ${diagnostic.btc_source_timeframe ?? 'timeframe unknown'}`;
  return (
    <span>
      BTC source: {sourceLabel} · {new Date(sourceTime).toISOString()}
    </span>
  );
}

function entryOutcomeLabel(outcome: LatestEntryDiagnostic['outcome']): string {
  switch (outcome) {
    case 'no_signals':
      return 'No signals received';
    case 'no_eligible_candidates':
      return 'No eligible candidates';
    case 'no_fresh_candidates':
      return 'No fresh candidates';
    case 'candidates_rejected':
      return 'Candidates rejected by entry gates';
    case 'execution_blocked':
      return 'Selected candidate blocked during execution';
    case 'global_risk_block':
      return 'Blocked by global risk limit';
    case 'order_queued':
      return 'Order queued';
    case 'order_submitted':
      return 'Order accepted by execution service';
    case 'waiting_for_strategy_signals':
      return 'Waiting for strategy signals';
    case 'cycle_error':
      return 'Entry cycle failed';
  }
}

function entryDiagnosticFreshness(
  timestampMs: number,
  nowMs: number,
): {
  label: string;
  stale: boolean;
} {
  const ageMs = nowMs - timestampMs;
  if (!Number.isFinite(timestampMs) || timestampMs <= 0 || ageMs < 0)
    return { label: 'Timestamp unavailable', stale: true };
  if (ageMs > ENTRY_DIAGNOSTIC_STALE_AFTER_MS)
    return {
      label: `Stale · last update ${Math.floor(ageMs / 1000)}s ago`,
      stale: true,
    };
  if (ageMs < 1_000) return { label: 'Updated just now', stale: false };
  return { label: `Updated ${Math.floor(ageMs / 1000)}s ago`, stale: false };
}

type GateColumnParams = ICellRendererParams<DiagnosticsRow> & {
  onToggle: (symbol: string, direction: string) => void;
};
function GateColumnCell({ data, onToggle }: GateColumnParams) {
  if (!data) return null;
  if (data.kind === 'gate')
    return <span className="auto-trader-detail-gate">{data.gate}</span>;
  return (
    <button
      className="auto-trader-detail-toggle"
      type="button"
      onClick={(event) => {
        event.stopPropagation();
        onToggle(data.symbol, data.direction);
      }}
    >
      {data.expanded
        ? 'Hide gates'
        : 'Show ' +
          data.gates.length +
          ' gate' +
          (data.gates.length === 1 ? '' : 's')}
    </button>
  );
}

function explicitEligibility(value: boolean | null | undefined): string {
  if (value === true) return 'Eligible';
  if (value === false) return 'Not eligible';
  return 'Unknown';
}

function LearningEvidenceGainPanel({
  state,
}: {
  state: LearningEvidenceGainState;
}) {
  const data = state.data;
  const count = (value: number) => value.toLocaleString();
  const delta = (value: number | null) =>
    value !== null
      ? value.toFixed(3)
      : data?.summary.independentlyAcceptedGainRecords === 0
        ? 'No accepted delta yet'
        : 'Unavailable';
  return (
    <section aria-label="Learning retained evidence-gain summary">
      <h3>Learning evidence gains · retained records</h3>
      <p className="decision-funnel-caveat">
        This is a separate Learning evidence-gain record population, not Scout
        outcome totals or a Decision Funnel stage. The summary is computed over
        the retained window, independent of the returned page.
      </p>
      {!data ? (
        <p role="status">
          Learning evidence-gain summary {state.status}
          {state.error ? ` · ${state.error}` : ''}. Counts are unavailable, not
          zero.
        </p>
      ) : (
        <>
          <p role={state.status === 'stale' ? 'alert' : 'status'}>
            {state.status === 'stale' ? 'Stale retained summary · ' : ''}
            {data.complete
              ? 'Complete for currently retained records'
              : `Partial · retention overflowed the ${count(data.retentionLimit)}-record cap`}
            {' · '}
            {count(data.recordCount)} matching retained records · as of{' '}
            {new Date(data.asOfMs).toLocaleString()}
            {' · '}latest persisted Learning event{' '}
            {data.latestPersistedEventAtMs === null
              ? 'none recorded'
              : new Date(data.latestPersistedEventAtMs).toLocaleString()}
            {state.error ? ` · refresh failed: ${state.error}` : ''}
          </p>
          <OperatorMetricStrip
            label="Learning retained evidence-gain records"
            metrics={[
              {
                label: 'Observed fresh-coverage transitions',
                value: count(data.summary.observedFreshCoverageTransitions),
              },
              {
                label: 'Known effective-sample deltas',
                value: count(data.summary.effectiveSampleDeltaKnownRecords),
              },
              {
                label: 'Observed positive gain records',
                value: count(
                  data.summary.observedPositiveEffectiveSampleGainRecords,
                ),
              },
              {
                label: 'Independently accepted gain records',
                value: count(data.summary.independentlyAcceptedGainRecords),
              },
              {
                label: 'Accepted effective-sample delta',
                value: delta(
                  data.summary.independentlyAcceptedEffectiveSampleDelta,
                ),
              },
            ]}
          />
          <p className="decision-funnel-caveat">
            Scope: {data.scope}. Accepted gain counts are Learning evidence-gain
            records that passed the source cost, reconciliation, eligibility,
            and positive-delta checks; they are not accepted ScoutOutcome event
            totals.
          </p>
          <h4>Latest Learning coverage transitions</h4>
          <p className="decision-funnel-caveat">
            Showing {data.recentRecords.length} recent records
            {data.omittedRecentRecords > 0
              ? `; ${data.omittedRecentRecords.toLocaleString()} older records omitted from this page`
              : ''}
            . Per-record details are bounded and do not change the retained
            summary above.
          </p>
          {(() => {
            const versionsByProfile = new Map<string, number[]>();
            [...data.recentRecords]
              .sort((a, b) => a.observedAtMs - b.observedAtMs)
              .forEach((record) => {
                const { requestProfileId, coverageProfileId, sourceProfileId } =
                  record;
                const version = record.requestProfileVersion;
                if (
                  !requestProfileId ||
                  coverageProfileId !== requestProfileId ||
                  sourceProfileId !== requestProfileId ||
                  version === null ||
                  record.sourceProfileVersion !== version
                ) {
                  return;
                }
                const versions = versionsByProfile.get(requestProfileId) ?? [];
                if (versions[versions.length - 1] !== version) {
                  versions.push(version);
                }
                versionsByProfile.set(requestProfileId, versions);
              });
            return (
              <>
                <h4>
                  Request-profile versions observed (not publication evidence)
                </h4>
                <p className="decision-funnel-caveat">
                  The API records source/request versions only; this sequence
                  cannot establish promotion, publication, or causal effect.
                </p>
                {versionsByProfile.size > 0 ? (
                  <ul aria-label="Observed request-profile versions">
                    {[...versionsByProfile].map(([profileId, versions]) => (
                      <li key={profileId}>
                        {profileId}:{' '}
                        {versions.map((version) => `v${version}`).join(' → ')}
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p>Unavailable</p>
                )}
              </>
            );
          })()}
          {data.recentRecords.length === 0 ? (
            <p role="status">No retained evidence-gain records in this page.</p>
          ) : (
            <ul aria-label="Recent Learning evidence-gain records">
              {data.recentRecords.map((record) => {
                const effectiveDelta =
                  record.effectiveSampleDelta === null
                    ? 'Unavailable'
                    : record.effectiveSampleDelta.toFixed(3);
                const accepted =
                  record.eligibilityStatus === 'accepted' &&
                  record.costStatus === 'complete' &&
                  record.reconciliationStatus === 'reconciled' &&
                  record.effectiveSampleDelta !== null &&
                  record.effectiveSampleDelta > 0;
                const blocked =
                  record.eligibilityStatus === 'blocked' ||
                  record.costStatus !== 'complete' ||
                  record.reconciliationStatus !== 'reconciled';
                const disposition = accepted
                  ? 'Independently accepted'
                  : blocked
                    ? 'Blocked or unreconciled'
                    : 'Observed, not independently accepted';
                const identitiesAvailable = Boolean(
                  record.requestProfileId &&
                    record.coverageProfileId &&
                    record.sourceProfileId,
                );
                const identityMatches =
                  identitiesAvailable &&
                  record.requestProfileId === record.coverageProfileId &&
                  record.requestProfileId === record.sourceProfileId;
                const profileLineage = !identitiesAvailable
                  ? 'Unavailable (legacy identity)'
                  : !identityMatches
                    ? 'Identity mismatch; version lineage unverified'
                    : record.sourceProfileVersion === null ||
                        record.requestProfileVersion === null
                      ? 'Unavailable (legacy version)'
                      : record.sourceProfileVersion ===
                          record.requestProfileVersion
                        ? `v${record.sourceProfileVersion} source/request version match`
                        : `Version mismatch (source v${record.sourceProfileVersion}; request v${record.requestProfileVersion})`;
                const reasons = [...new Set(record.blockedReasons)];
                const numberOrUnavailable = (value: number | null) =>
                  value === null ? 'Unavailable' : value.toLocaleString();
                return (
                  <li key={record.recordId}>
                    <details>
                      <summary>
                        {disposition} ·{' '}
                        {record.evidenceRequestId ?? 'request unavailable'} ·{' '}
                        {record.coverageBeforeStatus} →{' '}
                        {record.coverageAfterStatus}
                      </summary>
                      <dl>
                        <dt>Outcome / request attempt</dt>
                        <dd>
                          {record.outcomeEventId} ·{' '}
                          {numberOrUnavailable(record.evidenceRequestAttempt)}
                        </dd>
                        <dt>Evidence cohort</dt>
                        <dd>{record.evidenceCohortId ?? 'Unavailable'}</dd>
                        <dt>Observed coverage transition</dt>
                        <dd>
                          {record.newCoverageObserved
                            ? 'New coverage observed'
                            : 'No new coverage observed'}
                          {' · raw samples '}
                          {numberOrUnavailable(record.sampleCountBefore)} →{' '}
                          {numberOrUnavailable(record.sampleCountAfter)}
                        </dd>
                        <dt>Effective sample size</dt>
                        <dd>
                          {numberOrUnavailable(
                            record.effectiveSampleSizeBefore,
                          )}{' '}
                          →{' '}
                          {numberOrUnavailable(record.effectiveSampleSizeAfter)}
                          {' · effective sample delta '}
                          {effectiveDelta}
                        </dd>
                        <dt>Profile version lineage</dt>
                        <dd>
                          {profileLineage} · source{' '}
                          {record.sourceProfileId ?? 'Unavailable'} · coverage{' '}
                          {record.coverageProfileId ?? 'Unavailable'} · request{' '}
                          {record.requestProfileId ?? 'Unavailable'}
                        </dd>
                        <dt>Cost / reconciliation / eligibility</dt>
                        <dd>
                          {record.costStatus} / {record.reconciliationStatus} /{' '}
                          {record.eligibilityStatus}
                        </dd>
                        <dt>Blockers</dt>
                        <dd>
                          {reasons.length > 0
                            ? reasons.join(', ')
                            : blocked
                              ? 'No blocker reason supplied'
                              : 'None reported'}
                        </dd>
                      </dl>
                    </details>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

function DecisionAuditLossWatermarkPanel({
  watermark,
  timeRange,
  refreshError,
}: {
  watermark: AuditQueueLossWatermark | null;
  timeRange: DecisionFunnelViewState['timeRange'];
  refreshError: string | null;
}) {
  if (!watermark)
    return (
      <section aria-label="Decision audit producer-loss watermark">
        <h3>Decision audit producer loss</h3>
        <p role="status">
          Watermark unavailable; this does not establish zero omitted audit
          events or complete upstream coverage.
          {refreshError ? ` Status refresh failed: ${refreshError}` : ''}
        </p>
      </section>
    );
  const window =
    timeRange === '24h'
      ? watermark.twentyFourHours
      : timeRange === '7d'
        ? watermark.sevenDays
        : watermark.oneHour;
  const total = window.droppedEvents + window.coalescedDecisions;
  const period = timeRange === '24h' ? '24h' : timeRange === '7d' ? '7d' : '1h';
  return (
    <section aria-label="Decision audit producer-loss watermark">
      <h3>Decision audit producer loss · {period}</h3>
      <p role={refreshError || !window.complete ? 'status' : undefined}>
        {window.complete
          ? 'Exact for the timestamped decision-queue window'
          : 'Partial process-local coverage; counts are a known lower bound'}
        {' · '}observed {new Date(watermark.observedAtMs).toLocaleString()}
        {' · '}decision queue coverage from{' '}
        {new Date(window.coverageStartMs).toLocaleString()}
        {watermark.historyTruncatedThroughMs !== null
          ? ` · loss history truncated through ${new Date(watermark.historyTruncatedThroughMs).toLocaleString()}`
          : ''}
        {refreshError ? ` · latest status refresh failed: ${refreshError}` : ''}
      </p>
      <OperatorMetricStrip
        label={`Decision audit queue loss in ${period}`}
        metrics={[
          { label: 'Omitted / dropped', value: window.droppedEvents },
          { label: 'Coalesced decisions', value: window.coalescedDecisions },
          { label: 'Total omitted audit events', value: total },
        ]}
      />
      <p className="decision-funnel-caveat">
        These are timestamped source queue omissions for the current decision
        queue lifetime, not missing opportunities or market events.
        Execution-queue losses are reported separately and are excluded from
        this decision funnel measure. A process restart or bounded-history gap
        keeps coverage partial.
      </p>
    </section>
  );
}

function PersistedDecisionAuditLossWatermarkPanel({
  state,
  period,
}: {
  state: PersistedDecisionAuditLossWatermarkState;
  period: PersistedFunnelWindowName;
}) {
  const data = state.data;
  const window =
    period === '24h'
      ? data?.watermark.twentyFourHours
      : period === '7d'
        ? data?.watermark.sevenDays
        : data?.watermark.oneHour;
  const status =
    state.status === 'stale' || data?.status === 'stale'
      ? 'stale'
      : window?.complete
        ? 'complete'
        : window
          ? 'partial'
          : 'unavailable';
  const statusLabel =
    status === 'complete'
      ? 'Exact for the reported source window'
      : status === 'partial'
        ? 'Partial source coverage; reported counts are a known lower bound'
        : status === 'stale'
          ? 'Stale persisted watermark'
          : state.status === 'loading'
            ? 'Loading persisted source watermark'
            : 'No persisted watermark is available for this source window';
  const reportAge =
    data === null
      ? 'source age unavailable'
      : `${Math.floor(data.sampleAgeMs / 60_000)}m old`;
  const metrics = window
    ? [
        { label: 'Dropped decision events', value: window.droppedEvents },
        {
          label: 'Coalesced decision events',
          value: window.coalescedDecisions,
        },
        {
          label: 'Total source omissions',
          value: window.droppedEvents + window.coalescedDecisions,
        },
      ]
    : null;
  return (
    <section aria-label="AutoTrader stored decision audit loss watermark">
      <h4>AutoTrader stored watermark · {period}</h4>
      <p role={status === 'stale' ? 'alert' : 'status'}>
        {statusLabel} · {reportAge}
        {data === null
          ? ''
          : ` · stored at ${new Date(data.sourceTimestampMs).toLocaleString()}`}
        {!window
          ? ''
          : ` · source window ${new Date(window.fromMs).toLocaleString()}–${new Date(data?.watermark.observedAtMs ?? 0).toLocaleString()}`}
        {state.error ? ` · refresh failed: ${state.error}` : ''}
      </p>
      {metrics ? (
        <OperatorMetricStrip
          label={`Persisted decision-queue omissions in ${period}`}
          metrics={metrics}
        />
      ) : (
        <p role="status">
          Persisted omission counts are unavailable, not zero.
        </p>
      )}
      <p className="decision-funnel-caveat">
        This AutoTrader record covers decision-queue omissions only; it is
        separate from audit stage and opportunity counts and does not establish
        complete market-event, opportunity, or downstream persistence coverage.
      </p>
    </section>
  );
}

function PersistedAutoTraderFunnelContent({
  state,
  windowName,
  onRefresh,
  strategyRejectionAudit,
  strategyRejectionAuditExpanded = false,
  strategyRejectionAuditVisibleLimit = STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
  selectedStrategyRejectionAuditRecord = null,
  strategyRejectionAuditTab = 'checks',
  onToggleStrategyRejectionAudit,
  onLoadMoreStrategyRejectionAudit,
  onSelectStrategyRejectionAuditRecord,
  onSetStrategyRejectionAuditTab,
  onCloseStrategyRejectionAudit,
}: {
  state: PersistedAutoTraderFunnelState;
  windowName: DecisionFunnelViewState['timeRange'];
  onRefresh: () => void;
  strategyRejectionAudit?: StrategyRejectionAuditState;
  strategyRejectionAuditExpanded?: boolean;
  strategyRejectionAuditVisibleLimit?: number;
  selectedStrategyRejectionAuditRecord?: StrategyRejectionAuditRecord | null;
  strategyRejectionAuditTab?: StrategyRejectionAuditTab;
  onToggleStrategyRejectionAudit?: () => void;
  onLoadMoreStrategyRejectionAudit?: () => void;
  onSelectStrategyRejectionAuditRecord?: (recordKey: string) => void;
  onSetStrategyRejectionAuditTab?: (tab: StrategyRejectionAuditTab) => void;
  onCloseStrategyRejectionAudit?: () => void;
}) {
  const [routineDetailsOpen, setRoutineDetailsOpen] = useState(false);
  // Persisted audit currently has rolling windows, not completed-cycle history.
  // Do not substitute the live status diagnostic or a rolling window here.
  const window =
    windowName === 'latest' || windowName === 'last_cycle'
      ? undefined
      : state.data?.windows.find((row) => row.window === windowName);
  const routineWindow = state.data?.routineDiagnostics?.find(
    (row) => row.window === windowName,
  );
  const audit = strategyRejectionAudit ?? {
    status: 'unavailable' as const,
    records: [],
    fetchedAtMs: null,
    capped: false,
  };
  const currentRangeAudit = windowName === 'last_cycle' ? null : audit;
  const dialogRecords =
    currentRangeAudit?.status === 'available' ||
    currentRangeAudit?.status === 'stale'
      ? currentRangeAudit.records
      : [];
  const dialogSelectionReady =
    currentRangeAudit?.status === 'available' ||
    currentRangeAudit?.status === 'stale';
  const dialogAudit: StrategyRejectionAuditState = currentRangeAudit ?? {
    status: 'unavailable',
    records: [],
    fetchedAtMs: null,
    capped: false,
  };
  const metrics = window?.metrics;
  const formatCount = (value: number | null | undefined) => {
    return value === null || value === undefined
      ? 'Unknown'
      : value.toLocaleString();
  };
  const primaryMetrics = [
    ['Unique opportunities', metrics?.uniqueOpportunities],
    ['Evaluated decisions', metrics?.evaluatedDecisions],
    ['Order attempts', metrics?.orderAttempts],
    ['Accepted orders', metrics?.acceptedOrders],
    ['Actual fills', metrics?.actualFills],
  ] as const;
  const noDecisionsReported = metrics?.evaluatedDecisions === 0;
  const detailLabels = [
    ...primaryMetrics,
    ['Partially filled orders', metrics?.partiallyFilledOrders],
    ['Strategy rejections (separate population)', metrics?.strategyRejections],
    ['Order rejections (separate population)', metrics?.orderRejections],
  ] as const;
  const completeness = window?.completeness;
  const missingIdentityDetails = [
    ['opportunity', completeness?.missingOpportunityIdentityCount],
    ['decision', completeness?.missingDecisionIdentityCount],
    ['order', completeness?.missingOrderIdentityCount],
    ['fill', completeness?.missingFillIdentityCount],
    ['rejection', completeness?.missingRejectionIdentityCount],
  ].flatMap(([label, value]) =>
    typeof value === 'number' && value > 0
      ? [`${formatCount(value)} ${label} identities missing`]
      : [],
  );
  const incompleteCoverageExplanation =
    completeness?.status === 'partial'
      ? [
          'Counts are lower bounds for this reporting window.',
          ...missingIdentityDetails,
          completeness.sourceRecordLimitReached
            ? 'The Read Service record limit was reached; older matching events may be omitted.'
            : '',
          completeness.queueLossCount === null
            ? 'Queue-loss evidence is unavailable.'
            : completeness.queueLossCount > 0
              ? `${formatCount(completeness.queueLossCount)} audit events were dropped or coalesced.`
              : '',
          missingIdentityDetails.length === 0 &&
          !completeness.sourceRecordLimitReached &&
          completeness.queueLossCount === 0
            ? 'The Read Service marked this window incomplete but did not provide a specific cause.'
            : '',
          'This describes reporting completeness, not AutoTrader’s current safety or operating state.',
        ]
          .filter(Boolean)
          .join(' ')
      : completeness?.status === 'unknown'
        ? 'The source cannot confirm whether all records for this window are present; unknown counts are not zero.'
        : 'Counts are complete for the reported source window.';
  const strategyRejectionRate =
    completeness?.status === 'complete' &&
    typeof metrics?.evaluatedDecisions === 'number' &&
    metrics.evaluatedDecisions > 0 &&
    typeof metrics.strategyRejections === 'number'
      ? (metrics.strategyRejections / metrics.evaluatedDecisions) * 100
      : null;
  return (
    <>
      <section
        aria-label={`${windowName === 'last_cycle' ? 'Last Cycle' : windowName} AutoTrader funnel`}
      >
        {!window && (
          <>
            <div className="decision-funnel-window-heading">
              <h3>
                Decision overview{' '}
                <span>
                  · {windowName === 'last_cycle' ? 'Last Cycle' : windowName}
                </span>
              </h3>
              <span
                className="decision-funnel-coverage-badge is-unknown"
                role="status"
              >
                {state.status === 'loading' && windowName !== 'last_cycle'
                  ? 'Loading coverage'
                  : 'Coverage unavailable'}
              </span>
            </div>
            <p
              role={
                state.status === 'loading' && windowName !== 'last_cycle'
                  ? 'status'
                  : 'note'
              }
            >
              {windowName === 'last_cycle'
                ? 'No completed cycle with persisted start/end boundaries is available. Counts and cycle-scoped decisions are unknown, not zero.'
                : state.status === 'loading'
                  ? 'Loading AutoTrader funnel…'
                  : `AutoTrader funnel unavailable${state.error ? ` · ${state.error}` : ''}. Counts are unknown, not zero.`}
            </p>
            <p className="decision-funnel-coverage-note" role="note">
              {windowName === 'last_cycle'
                ? 'Last Cycle counts are unavailable because persisted cycle evidence is not present.'
                : `Counts are unavailable because persisted ${windowName} funnel evidence is not present.`}
            </p>
            <div
              className="decision-funnel-count-grid"
              aria-label={`${windowName === 'last_cycle' ? 'Last Cycle' : windowName} reported source populations`}
            >
              {[
                'Unique opportunities',
                'Evaluated decisions',
                'Order attempts',
                'Accepted orders',
                'Actual fills',
              ].map((label) => (
                <div className="decision-funnel-count-card" key={label}>
                  <span>{label}</span>
                  <strong>Unknown</strong>
                </div>
              ))}
            </div>
            <section
              className="decision-funnel-rejection-summary"
              aria-label="Rejection overview"
            >
              <div>
                <h4>Rejections</h4>
                <p>
                  Cycle rejection totals and rates are unavailable without
                  persisted cycle boundaries.
                </p>
              </div>
              <div className="decision-funnel-rejection-counts">
                <div>
                  <span>Strategy</span>
                  <strong>Unknown</strong>
                </div>
                <div>
                  <span>Order</span>
                  <strong>Unknown</strong>
                </div>
              </div>
            </section>
            <section
              className="decision-funnel-rejection-audit"
              aria-label="Durable strategy rejection audit"
            >
              <div className="decision-funnel-rejection-heading">
                <h3>Rejection reasons</h3>
                <span>Last Cycle · source boundary unavailable</span>
              </div>
              <p role="status">
                Cycle-specific rejection reasons are unavailable because
                persisted audit events do not retain cycle boundaries.
              </p>
              <details className="decision-funnel-details decision-funnel-technical-details">
                <summary>Audit coverage details</summary>
                <p role="note">
                  No rejection records are attributed to Last Cycle because no
                  completed-cycle start and end timestamps are persisted.
                </p>
              </details>
              <button type="button" disabled aria-disabled="true">
                View decisions
              </button>
            </section>
            <details className="decision-funnel-details">
              <summary>
                Coverage, identity definitions & execution detail
              </summary>
              <p>
                Last Cycle requires an authoritative completed-cycle record. The
                available persisted source provides rolling 1h, 24h and 7d
                windows only.
              </p>
            </details>
            <details className="decision-funnel-details">
              <summary>Routine diagnostics (transient) · unavailable</summary>
              <p role="note">
                No cycle-scoped routine diagnostic window is available for the
                selected completed cycle.
              </p>
            </details>
          </>
        )}
        {window && (
          <>
            <div className="decision-funnel-window-heading">
              <h3>
                Decision overview <span>· {windowName}</span>
              </h3>
              <span
                className={`decision-funnel-coverage-badge is-${window.completeness.status}`}
                role="status"
              >
                {window.completeness.status === 'complete'
                  ? 'Complete coverage'
                  : window.completeness.status === 'partial'
                    ? 'Reporting incomplete'
                    : 'Reporting status unknown'}
              </span>
            </div>
            {state.status === 'stale' && (
              <p role="alert">
                Showing retained AutoTrader counts from{' '}
                {state.fetchedAtMs === null
                  ? 'an unknown time'
                  : new Date(state.fetchedAtMs).toLocaleString()}
                ; the latest refresh failed, so the values may be stale.
              </p>
            )}
            <p className="decision-funnel-coverage-note" role="note">
              {incompleteCoverageExplanation}
            </p>
            <div
              className="decision-funnel-count-grid"
              aria-label={`${windowName} reported source populations`}
            >
              {primaryMetrics.map(([label, count]) => (
                <div className="decision-funnel-count-card" key={label}>
                  <span>{label}</span>
                  <strong>{formatCount(count)}</strong>
                </div>
              ))}
            </div>
            {noDecisionsReported && (
              <p className="decision-funnel-zero-warning" role="alert">
                No evaluated decisions were recorded in this window. This is not
                a healthy or successful funnel state.
              </p>
            )}
            <section
              className="decision-funnel-rejection-summary"
              aria-label="Rejection overview"
            >
              <div>
                <h4>Rejections</h4>
                <p>
                  Separate event populations. Strategy rejection share:{' '}
                  {strategyRejectionRate === null
                    ? 'unavailable until this window is complete'
                    : `${strategyRejectionRate.toFixed(1)}% of evaluated strategy decisions`}
                  . Order-stage rates are unavailable because stored order
                  counts are not linked as one shared cohort.
                </p>
              </div>
              <div className="decision-funnel-rejection-counts">
                <div>
                  <span>Strategy</span>
                  <strong>{formatCount(metrics?.strategyRejections)}</strong>
                </div>
                <div>
                  <span>Order</span>
                  <strong>{formatCount(metrics?.orderRejections)}</strong>
                </div>
              </div>
            </section>
            <StrategyRejectionAuditPanel
              timeRangeLabel={
                windowName === 'last_cycle' ? 'Last Cycle' : windowName
              }
              audit={strategyRejectionAudit}
              expanded={strategyRejectionAuditExpanded}
              visibleLimit={strategyRejectionAuditVisibleLimit}
              selectedRecord={selectedStrategyRejectionAuditRecord}
              selectedTab={strategyRejectionAuditTab}
              onToggle={onToggleStrategyRejectionAudit}
              onLoadMore={onLoadMoreStrategyRejectionAudit}
              onSelectRecord={onSelectStrategyRejectionAuditRecord}
              onSelectTab={onSetStrategyRejectionAuditTab}
              onClose={onCloseStrategyRejectionAudit}
              renderDialog={false}
            />
            <details className="decision-funnel-details">
              <summary>
                Coverage, identity definitions & execution detail
              </summary>
              <p role="note">
                The summary uses separate source populations. Only strategy
                rejections share the evaluated-decision identity denominator;
                order stages do not expose linked cohort identities for a rate.
                The event read cap was{' '}
                {window.completeness.sourceRecordLimitReached === undefined
                  ? 'not reported'
                  : window.completeness.sourceRecordLimitReached
                    ? 'reached'
                    : 'not reached'}
                .
              </p>
              <CompactTable
                label={`${windowName} AutoTrader causal funnel counts`}
              >
                <thead>
                  <tr>
                    <th scope="col">Population</th>
                    <th scope="col">Observed count</th>
                    <th scope="col">Identity / evidence unit</th>
                  </tr>
                </thead>
                <tbody>
                  {detailLabels.map(([label, count]) => (
                    <tr key={label}>
                      <th scope="row">{label}</th>
                      <td>{formatCount(count)}</td>
                      <td>
                        {label === 'Unique opportunities'
                          ? 'Unique versioned Strategy source opportunities'
                          : label === 'Evaluated decisions'
                            ? 'Unique AutoTrader decision identity'
                            : label === 'Order attempts'
                              ? 'Unique submitted order-attempt identity'
                              : label === 'Accepted orders'
                                ? 'Exchange-acknowledged orders'
                                : label === 'Actual fills'
                                  ? 'Unique exchange fill identity'
                                  : label === 'Partially filled orders'
                                    ? 'Distinct orders partially filled at observation time'
                                    : label ===
                                        'Strategy rejections (separate population)'
                                      ? 'Unique strategy rejection audit event IDs'
                                      : 'Orders rejected by an authoritative execution response'}
                      </td>
                    </tr>
                  ))}
                  <tr>
                    <th scope="row">Missing opportunity identity</th>
                    <td>
                      {formatCount(
                        window.completeness.missingOpportunityIdentityCount,
                      )}
                    </td>
                    <td>
                      Events that cannot be assigned to a canonical opportunity
                    </td>
                  </tr>
                  {[
                    [
                      'Missing decision identity',
                      window.completeness.missingDecisionIdentityCount,
                    ],
                    [
                      'Missing order identity',
                      window.completeness.missingOrderIdentityCount,
                    ],
                    [
                      'Missing fill identity',
                      window.completeness.missingFillIdentityCount,
                    ],
                    [
                      'Missing rejection identity',
                      window.completeness.missingRejectionIdentityCount,
                    ],
                  ].map(([label, count]) => (
                    <tr key={label as string}>
                      <th scope="row">{label}</th>
                      <td>{formatCount(count as number | null | undefined)}</td>
                      <td>
                        Stored events without the canonical ID needed for this
                        population
                      </td>
                    </tr>
                  ))}
                  <tr>
                    <th scope="row">Audit queue loss</th>
                    <td>{formatCount(window.completeness.queueLossCount)}</td>
                    <td>
                      Known dropped audit events in the observation window
                    </td>
                  </tr>
                </tbody>
              </CompactTable>
              <p role="note">
                Window (UTC): {new Date(window.windowStartMs).toISOString()} →{' '}
                {new Date(window.windowEndMs).toISOString()} ·{' '}
                {window.completeness.status}.
              </p>
            </details>
            <details
              className="decision-funnel-details"
              onToggle={(event) =>
                setRoutineDetailsOpen(event.currentTarget.open)
              }
            >
              <summary>
                Routine diagnostics (transient) ·{' '}
                {routineWindow
                  ? `${routineWindow.metrics.routineEvaluations.toLocaleString()} evaluations · ${routineWindow.completeness.status} · ${routineWindow.completeness.droppedAggregateCount.toLocaleString()} dropped`
                  : 'unavailable'}
              </summary>
              {routineDetailsOpen && routineWindow ? (
                <>
                  <p className="decision-funnel-caveat" role="note">
                    These are bounded, transient in-memory aggregates grouped by
                    symbol, strategy, phase and minute. They are not durable
                    Learning or trading-decision evidence. Coverage starts at{' '}
                    {new Date(routineWindow.coverageStartMs).toLocaleString()};
                    missing identities, aggregate-cap drops or process restart
                    gaps make the counts partial.
                  </p>
                  <CompactTable
                    label={`${windowName} routine AutoTrader diagnostics`}
                  >
                    <thead>
                      <tr>
                        <th scope="col">Aggregate</th>
                        <th scope="col">Observed count</th>
                        <th scope="col">Meaning</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr>
                        <th scope="row">Routine evaluations</th>
                        <td>
                          {routineWindow.metrics.routineEvaluations.toLocaleString()}
                          {routineWindow.completeness.status === 'partial'
                            ? ' · partial coverage'
                            : ''}
                        </td>
                        <td>
                          Repeated no-signal diagnostic evaluations; not unique
                          opportunities
                        </td>
                      </tr>
                      <tr>
                        <th scope="row">Unique opportunities</th>
                        <td>
                          {routineWindow.metrics.uniqueOpportunities === null
                            ? 'Unknown'
                            : `${routineWindow.metrics.uniqueOpportunities.toLocaleString()}${routineWindow.completeness.missingOpportunityIdentityCount + routineWindow.completeness.identityOverflowCount > 0 ? ' observed · incomplete identity' : ''}`}
                        </td>
                        <td>
                          Distinct versioned source identities observed by the
                          aggregate
                        </td>
                      </tr>
                      <tr>
                        <th scope="row">Repeated evaluations</th>
                        <td>
                          {routineWindow.metrics.repeatedEvaluations === null
                            ? 'Unknown'
                            : routineWindow.metrics.repeatedEvaluations.toLocaleString()}
                        </td>
                        <td>
                          Evaluations beyond distinct opportunity identities;
                          unknown if identity coverage is incomplete
                        </td>
                      </tr>
                      <tr>
                        <th scope="row">Durable rows suppressed at producer</th>
                        <td>
                          {routineWindow.metrics.durableRowsSuppressed.toLocaleString()}
                        </td>
                        <td>
                          Routine events aggregated before queue or SQLite
                          admission
                        </td>
                      </tr>
                      <tr>
                        <th scope="row">
                          Missing identities / identity overflow / aggregate
                          drops
                        </th>
                        <td>
                          {routineWindow.completeness.missingOpportunityIdentityCount.toLocaleString()}{' '}
                          /{' '}
                          {routineWindow.completeness.identityOverflowCount.toLocaleString()}{' '}
                          /{' '}
                          {routineWindow.completeness.droppedAggregateCount.toLocaleString()}
                        </td>
                        <td>
                          Missing or untracked identities cannot be
                          deduplicated; cap drops are not counted as zero
                        </td>
                      </tr>
                    </tbody>
                  </CompactTable>
                  {routineWindow.groups.length > 0 && (
                    <CompactTable
                      label={`${windowName} routine diagnostic groups`}
                    >
                      <thead>
                        <tr>
                          <th scope="col">Minute</th>
                          <th scope="col">Symbol</th>
                          <th scope="col">Strategy / phase</th>
                          <th scope="col">Evaluations</th>
                          <th scope="col">Unique opportunities</th>
                          <th scope="col">Repeated evaluations</th>
                        </tr>
                      </thead>
                      <tbody>
                        {routineWindow.groups.map((group) => (
                          <tr
                            key={`${group.bucketStartMs}:${group.symbol}:${group.strategy}:${group.phase}`}
                          >
                            <td>
                              {new Date(group.bucketStartMs).toLocaleString()}
                            </td>
                            <td>{group.symbol}</td>
                            <td>
                              {group.strategy} · {group.phase}
                            </td>
                            <td>{group.evaluationCount.toLocaleString()}</td>
                            <td>
                              {group.uniqueOpportunities.toLocaleString()}
                            </td>
                            <td>
                              {group.repeatedEvaluations === null
                                ? 'Unknown'
                                : group.repeatedEvaluations.toLocaleString()}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </CompactTable>
                  )}
                </>
              ) : routineDetailsOpen ? (
                <p role="status">
                  Routine no-signal aggregates are unavailable, not zero; no
                  current-process aggregate snapshot was returned.
                </p>
              ) : null}
            </details>
          </>
        )}
        <button type="button" onClick={onRefresh}>
          Refresh AutoTrader funnel
        </button>
      </section>
      {strategyRejectionAuditExpanded && (
        <StrategyRejectionAuditDialog
          timeRangeLabel={
            windowName === 'last_cycle' ? 'Last Cycle' : windowName
          }
          audit={dialogAudit}
          records={dialogRecords}
          visibleRecords={dialogRecords.slice(
            0,
            strategyRejectionAuditVisibleLimit,
          )}
          selectedRecord={
            dialogSelectionReady ? selectedStrategyRejectionAuditRecord : null
          }
          selectedTab={strategyRejectionAuditTab}
          unavailableMessage={
            windowName === 'last_cycle'
              ? 'Cycle-scoped decisions and rejection reasons are unavailable because persisted completed-cycle boundaries are not available.'
              : dialogAudit.status === 'loading'
                ? `Refreshing decision records for the selected ${windowName} window…`
                : undefined
          }
          onSelectRecord={onSelectStrategyRejectionAuditRecord}
          onSelectTab={onSetStrategyRejectionAuditTab}
          onLoadMore={onLoadMoreStrategyRejectionAudit}
          onBackToRecords={() =>
            selectedStrategyRejectionAuditRecord &&
            onSelectStrategyRejectionAuditRecord?.(
              selectedStrategyRejectionAuditRecord.recordKey,
            )
          }
          onClose={onCloseStrategyRejectionAudit ?? (() => {})}
        />
      )}
    </>
  );
}

export function drillCandidateHeatmapCell(
  cell: {
    symbol: string | null;
    strategy: string | null;
    sourceBacked: boolean;
  },
  actions: {
    onSetSymbolFilter?: (symbol: string) => void;
    onSetStrategyFilter?: (strategy: string) => void;
    onSetTab?: (tab: DecisionFunnelViewState['tab']) => void;
  },
): boolean {
  if (
    !cell.sourceBacked ||
    !cell.symbol ||
    !cell.strategy ||
    !actions.onSetSymbolFilter ||
    !actions.onSetStrategyFilter ||
    !actions.onSetTab
  )
    return false;
  actions.onSetSymbolFilter(cell.symbol);
  actions.onSetStrategyFilter(cell.strategy);
  actions.onSetTab('funnel');
  return true;
}

function DecisionFunnelPanelContent({
  cycles,
  availableFromApiCount = cycles.length,
  displayedCycleCount = cycles.length,
  nowMs = Date.now(),
  initialTab = 'funnel',
  viewState,
  onSetTab,
  onSetDimension,
  onSetEligibilityMode,
  onSetSymbolFilter,
  onSetStrategyFilter,
  onSetProfileIdFilter,
  onSetPolicyFilter,
  onSetCycleFilter,
  onSelectStageForCycle,
  onSetSourceMode,
  onSetTimeRange,
  historyRetention,
  downstreamRuntime,
  selectedActivityOrderFilter = null,
  onSelectActivityOrderFilter,
  strategyRejectionAudit,
  strategyRejectionAuditExpanded = false,
  strategyRejectionAuditVisibleLimit = STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
  selectedStrategyRejectionAuditRecord = null,
  strategyRejectionAuditTab = 'checks',
  onToggleStrategyRejectionAudit,
  onLoadMoreStrategyRejectionAudit,
  onSelectStrategyRejectionAuditRecord,
  onSetStrategyRejectionAuditTab,
  onCloseStrategyRejectionAudit,
  scoutDecisionFunnel,
  onSetScoutFunnelDetailSource,
  onSetScoutFunnelPage,
  onSelectScoutFunnelPopulation,
  onRefreshScoutFunnel,
  autoTraderStatusRefreshError = null,
  persistedAutoTraderFunnel = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  },
  learningEvidenceGains = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  },
  persistedDecisionAuditLossWatermark = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  },
  onRefreshPersistedAutoTraderFunnel,
  decisionExplorer = {
    status: 'unavailable',
    items: [],
    page: null,
    completeness: null,
    gateEvidence: null,
    selectedRowId: null,
  },
  onRefreshDecisionExplorer,
  onLoadMoreDecisionExplorer,
  onSelectDecisionExplorerRow,
  onSetCustomRange,
}: {
  cycles: readonly FunnelCycle[];
  availableFromApiCount?: number;
  displayedCycleCount?: number;
  nowMs?: number;
  initialTab?: 'funnel' | 'heatmap';
  viewState?: DecisionFunnelViewState;
  onSetTab?: (tab: DecisionFunnelViewState['tab']) => void;
  onSetDimension?: (dimension: DecisionFunnelViewState['dimension']) => void;
  onSetEligibilityMode?: (
    mode: DecisionFunnelViewState['eligibilityMode'],
  ) => void;
  onSetSymbolFilter?: (symbol: string) => void;
  onSetStrategyFilter?: (strategy: string) => void;
  onSetProfileIdFilter?: (profileId: string) => void;
  onSetPolicyFilter?: (policy: DecisionFunnelViewState['policyFilter']) => void;
  onSetCycleFilter?: (cycleId: string) => void;
  onSelectStageForCycle?: (cycleId: string, stage: string) => void;
  onSetSourceMode?: (mode: DecisionFunnelViewState['sourceMode']) => void;
  onSetTimeRange?: (range: DecisionFunnelViewState['timeRange']) => void;
  historyRetention?: EntryDiagnosticHistoryRetention | null;
  downstreamRuntime?: DownstreamRuntimeSummary;
  selectedActivityOrderFilter?: ActivityOrderFilter | null;
  onSelectActivityOrderFilter?: (filter: ActivityOrderFilter) => void;
  strategyRejectionAudit?: StrategyRejectionAuditState;
  strategyRejectionAuditExpanded?: boolean;
  strategyRejectionAuditVisibleLimit?: number;
  selectedStrategyRejectionAuditRecord?: StrategyRejectionAuditRecord | null;
  strategyRejectionAuditTab?: StrategyRejectionAuditTab;
  onToggleStrategyRejectionAudit?: () => void;
  onLoadMoreStrategyRejectionAudit?: () => void;
  onSelectStrategyRejectionAuditRecord?: (recordKey: string) => void;
  onSetStrategyRejectionAuditTab?: (tab: StrategyRejectionAuditTab) => void;
  onCloseStrategyRejectionAudit?: () => void;
  scoutDecisionFunnel?: ScoutDecisionFunnelState;
  onSetScoutFunnelDetailSource?: (
    source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) => void;
  onSetScoutFunnelPage?: (page: number) => void;
  onSelectScoutFunnelPopulation?: (
    strategy: string,
    source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) => void;
  onRefreshScoutFunnel?: () => void;
  autoTraderStatusRefreshError?: string | null;
  persistedAutoTraderFunnel?: PersistedAutoTraderFunnelState;
  learningEvidenceGains?: LearningEvidenceGainState;
  persistedDecisionAuditLossWatermark?: PersistedDecisionAuditLossWatermarkState;
  onRefreshPersistedAutoTraderFunnel?: () => void;
  decisionExplorer?: DecisionExplorerState;
  onRefreshDecisionExplorer?: (filters?: Record<string, string>) => void;
  onLoadMoreDecisionExplorer?: () => void;
  onSelectDecisionExplorerRow?: (rowId: string | null) => void;
  onSetCustomRange?: (fromMs: number, toMs: number) => void;
}) {
  const [decisionSearch, setDecisionSearch] = useState('');
  const [customFrom, setCustomFrom] = useState('');
  const [customTo, setCustomTo] = useState('');
  const [explorerFilters, setExplorerFilters] = useState({
    strategy: '',
    symbol: '',
    gate: '',
    outcome: '',
    reason: '',
  });
  const timelineBuckets = useMemo(() => {
    const grouped = new Map<number, number>();
    for (const row of decisionExplorer.items) {
      const start = Math.floor(row.timestampMs / 300_000) * 300_000;
      grouped.set(start, (grouped.get(start) ?? 0) + 1);
    }
    return [...grouped.entries()].sort(([left], [right]) => left - right);
  }, [decisionExplorer.items]);
  const recordedGateCounts = useMemo(() => {
    return (decisionExplorer.gateEvidence?.records ?? []).map(
      (record) =>
        [
          record.gateId,
          {
            passed: record.passed,
            rejected: record.failed,
            deferred: record.deferred + record.skipped,
            evaluated: record.evaluated,
            firstTerminalRejections: record.firstTerminalRejections,
            label: record.label,
            parentStage: record.parentStage,
          },
        ] as const,
    );
  }, [decisionExplorer.gateEvidence]);
  const recordedGateStages = useMemo(() => {
    const stages = new Map<string, typeof recordedGateCounts>();
    for (const gate of recordedGateCounts) {
      const gates = stages.get(gate[1].parentStage) ?? [];
      stages.set(gate[1].parentStage, [...gates, gate]);
    }
    return [...stages.entries()];
  }, [recordedGateCounts]);
  const controls: DecisionFunnelViewState = viewState ?? {
    tab: initialTab,
    dimension: 'strategy',
    eligibilityMode: 'strictEligibility',
    sourceMode: 'auto_trader',
    timeRange: 'latest',
    symbolFilter: '',
    strategyFilter: '',
    profileIdFilter: '',
    policyFilter: 'all',
    cycleFilter: 'all',
    selectedStage: null,
    scoutDetailSource: 'planner_candidates',
    scoutPage: 0,
  };
  const {
    tab,
    dimension,
    eligibilityMode,
    sourceMode,
    timeRange,
    scoutDetailSource,
    scoutPage,
    symbolFilter,
    strategyFilter,
    profileIdFilter,
    policyFilter,
    cycleFilter,
    selectedStage,
  } = controls;
  const persistedMode = sourceMode === 'auto_trader' && timeRange !== 'latest';
  const selectedPersistedWindow =
    timeRange !== 'last_cycle' && timeRange !== 'latest'
      ? (persistedAutoTraderFunnel.data?.windows.find(
          (window) => window.window === timeRange,
        ) ?? null)
      : null;
  const selectedDecisionEvent =
    decisionExplorer.items.find(
      (row) => row.rowId === decisionExplorer.selectedRowId,
    ) ?? null;
  const identityLinkedInspector = Boolean(
    selectedDecisionEvent?.event.decision_id ??
      selectedDecisionEvent?.event.decisionId ??
      selectedDecisionEvent?.event.opportunity_id ??
      selectedDecisionEvent?.event.opportunityId,
  );
  const shouldProcessCycleRows =
    sourceMode === 'auto_trader' && (!persistedMode || tab === 'heatmap');
  const orderedCycles = useMemo(
    () =>
      shouldProcessCycleRows
        ? filterFunnelCycles(
            [...cycles].sort(
              (left, right) => left.timestampMs - right.timestampMs,
            ),
            sourceMode,
            timeRange,
            nowMs,
          )
        : [],
    [cycles, sourceMode, timeRange, nowMs, shouldProcessCycleRows],
  );
  const allRecords = useMemo(
    () => candidateFunnelRecords(orderedCycles),
    [orderedCycles],
  );
  const symbols = Array.from(
    new Set(allRecords.map(({ candidate }) => candidate.symbol)),
  ).sort();
  const strategies = Array.from(
    new Set(
      allRecords
        .map(({ candidate }) => candidate.strategy)
        .filter((strategy): strategy is string => Boolean(strategy)),
    ),
  ).sort();
  const profileIds = Array.from(
    new Set(
      allRecords
        .map(({ candidate }) => candidate.profileId)
        .filter(
          (profileId): profileId is string =>
            typeof profileId === 'string' && profileId.length > 0,
        ),
    ),
  ).sort();
  const rangeCycles = orderedCycles;
  const selectedCycles =
    cycleFilter === 'all'
      ? orderedCycles
      : orderedCycles.filter((cycle) => cycle.cycleId === cycleFilter);
  const funnelCycle = selectedCycles.at(-1);
  const cumulativeCycles =
    timeRange === 'latest' && cycleFilter === 'all'
      ? [...cycles]
      : selectedCycles;
  const sumCycleCount = (
    valueFor: (cycle: FunnelCycle) => number | null | undefined,
  ): number | null => {
    if (cumulativeCycles.length === 0) return null;
    let total = 0;
    for (const cycle of cumulativeCycles) {
      const value = valueFor(cycle);
      if (
        typeof value !== 'number' ||
        !Number.isSafeInteger(value) ||
        value < 0
      )
        return null;
      total += value;
    }
    return total;
  };
  const cumulativeRawSignals = sumCycleCount((cycle) => cycle.rawSignalCount);
  const cumulativeAllowedSignals = sumCycleCount(
    (cycle) => cycle.allowedSignalCount,
  );
  const cumulativeStrategyCandidates = sumCycleCount(
    (cycle) => cycle.strategyCandidateCount,
  );
  const cumulativeFreshDirectional = sumCycleCount(
    (cycle) => cycle.freshDirectionalCandidateCount,
  );
  const cumulativeEligible = sumCycleCount(
    (cycle) => cycle.eligibleCandidateCount,
  );
  const cumulativeSelected = sumCycleCount(
    (cycle) => cycle.selectedCandidateCount,
  );
  const cumulativeOrderAttempts = sumCycleCount(
    (cycle) => cycle.orderAttemptCount,
  );
  const cumulativeSubmitted = sumCycleCount(
    (cycle) => cycle.submittedOrderCount,
  );
  const records = filterCandidateFunnelRecords(allRecords, {
    symbolFilter,
    strategyFilter,
    profileIdFilter,
    policyFilter,
  }).filter(({ cycleId }) => cycleFilter === 'all' || cycleId === cycleFilter);
  const freshness = funnelCycle
    ? entryDiagnosticFreshness(funnelCycle.timestampMs, nowMs)
    : null;
  const asOf = funnelCycle
    ? new Date(funnelCycle.timestampMs).toLocaleString()
    : 'Unavailable';
  const rangeScopeNote =
    timeRange === 'latest'
      ? cycleFilter === 'all'
        ? `Latest cycle: ${asOf}.`
        : `Selected cycle ${asOf}.`
      : `Selected ${timeRange} · ${rangeCycles.length} retained reports.`;
  const metricValue = (value: number | null | undefined) =>
    typeof value === 'number' && Number.isFinite(value)
      ? value.toLocaleString()
      : '—';
  const sourceRetentionNote = historyRetention
    ? historyRetention.basis === 'bounded_cycle_count'
      ? `bounded cycle count · maximum ${historyRetention.maximumCycles}, observed ${historyRetention.observedCycles}; no time-window guarantee`
      : `${historyRetention.basis} · ${historyRetention.observedCycles} observed cycles`
    : 'server retention metadata unavailable';
  const retentionNote = `${displayedCycleCount} cycle reports retained locally from ${availableFromApiCount} API reports; source retention ${sourceRetentionNote}`;
  const metrics =
    sourceMode === 'auto_trader'
      ? [
          {
            label: 'Raw signals',
            value: metricValue(cumulativeRawSignals),
          },
          {
            label: 'Fresh directional',
            value: metricValue(cumulativeFreshDirectional),
          },
          {
            label: 'Eligible (reported)',
            value: metricValue(cumulativeEligible),
          },
          {
            label: 'Selected',
            value: metricValue(cumulativeSelected),
          },
          {
            label: 'Submitted',
            value: metricValue(cumulativeSubmitted),
          },
        ]
      : [
          {
            label: 'Responding workers',
            value: metricValue(
              scoutDecisionFunnel?.data?.coverage.respondedWorkers,
            ),
            detail: `of ${metricValue(scoutDecisionFunnel?.data?.coverage.targetWorkers)} configured workers`,
          },
          {
            label: 'Failed workers',
            value: metricValue(
              scoutDecisionFunnel?.data?.coverage.failedWorkers,
            ),
            detail: 'Coordinator-reported request or DTO failures',
          },
          {
            label: 'Incomplete worker sources',
            value: metricValue(
              scoutDecisionFunnel?.data?.coverage.incompleteWorkers,
            ),
            detail:
              'At least one per-source population is incomplete or truncated',
          },
        ];
  const heatmapCycles =
    timeRange === 'latest' ? [...cycles] : [...orderedCycles];
  const heatmapSourceRecords =
    tab === 'heatmap' && shouldProcessCycleRows
      ? candidateFunnelRecords(heatmapCycles)
      : [];
  const heatmapRecords = filterCandidateFunnelRecords(heatmapSourceRecords, {
    // Symbol and strategy are the matrix axes. Their single-select funnel
    // filters must not collapse the heatmap to one row and column.
    symbolFilter: '',
    strategyFilter: '',
    profileIdFilter,
    policyFilter,
  }).filter(({ cycleId }) => cycleFilter === 'all' || cycleId === cycleFilter);
  const heatmapScopeNote =
    timeRange === 'latest' && cycleFilter === 'all'
      ? `All ${heatmapCycles.length} retained reports; top totals use the same scope.`
      : `Heatmap uses ${heatmapRecords.length ? new Set(heatmapRecords.map(({ cycleId }) => cycleId)).size : 0} retained cycles in the selected time and cycle scope.`;
  const candidatePairGroups = groupCandidateFunnelRecords(
    heatmapRecords,
    'symbol_strategy',
  );
  const pairGroupsByKeys = new Map(
    candidatePairGroups.map(
      (group) =>
        [JSON.stringify([group.symbol, group.strategy]), group] as const,
    ),
  );
  const pairGroupFor = (symbol: string | null, strategy: string | null) =>
    pairGroupsByKeys.get(JSON.stringify([symbol, strategy]));
  const heatmapAxis = (keys: Array<string | null>, unknownLabel: string) =>
    Array.from(new Set(keys))
      .map((key) => ({ key, label: key ?? unknownLabel }))
      .sort(
        (left, right) =>
          left.label.localeCompare(right.label) ||
          (left.key === null ? 1 : right.key === null ? -1 : 0),
      );
  const heatmapSymbols = heatmapAxis(
    candidatePairGroups.map((group) => group.symbol),
    'Unknown symbol',
  );
  const heatmapStrategies = heatmapAxis(
    candidatePairGroups.map((group) => group.strategy),
    'Unknown strategy',
  );
  const heatmapStats = (group: CandidateFunnelRecord[]) => {
    let blocked = 0;
    let notBlocked = 0;
    let unknown = 0;
    const blockerCounts = new Map<string, number>();
    for (const { candidate } of group) {
      const disposition = candidateFunnelDisposition(
        candidate,
        eligibilityMode,
      );
      if (disposition === 'blocked') {
        blocked += 1;
        const blocker = candidateBlockerLabel(candidate);
        if (blocker)
          blockerCounts.set(blocker, (blockerCounts.get(blocker) ?? 0) + 1);
      } else if (disposition === 'not_blocked') {
        notBlocked += 1;
      } else {
        unknown += 1;
      }
    }
    const classified = blocked + notBlocked;
    const dominantBlocker = [...blockerCounts.entries()].sort(
      ([left, leftCount], [right, rightCount]) =>
        rightCount - leftCount || left.localeCompare(right),
    )[0];
    const tone =
      group.length === 0
        ? 'empty'
        : classified === 0
          ? 'unknown'
          : unknown > 0
            ? 'partial'
            : blocked === classified
              ? 'blocked'
              : blocked === 0
                ? 'eligible'
                : 'mixed';
    return {
      total: group.length,
      blocked,
      notBlocked,
      unknown,
      classified,
      tone,
      label:
        group.length === 0
          ? '—'
          : classified === 0
            ? '?'
            : `${blocked}/${classified}`,
      dominantBlocker: dominantBlocker?.[0] ?? null,
      dominantBlockerCount: dominantBlocker?.[1] ?? 0,
    };
  };
  const retainedBlockageStats = heatmapStats(heatmapRecords);
  const retainedDominantBlocker =
    retainedBlockageStats.dominantBlocker ??
    (retainedBlockageStats.blocked > 0
      ? 'Blocked candidates; reason unavailable'
      : retainedBlockageStats.unknown > 0
        ? 'Blocker attribution unknown'
        : 'No blocked candidates reported');
  const failedMeasurements = new Map<string, number>();
  const reasonMentions = new Map<string, number>();
  for (const { candidate } of records) {
    for (const measurement of candidate.measurements ?? []) {
      if (measurement.passed === false) {
        const gate = measurement.gateId || 'Unknown gate';
        failedMeasurements.set(gate, (failedMeasurements.get(gate) ?? 0) + 1);
      }
    }
    for (const reason of candidate.reasons) {
      const text = reason.trim();
      if (text) reasonMentions.set(text, (reasonMentions.get(text) ?? 0) + 1);
    }
  }
  const gateRows = [
    ...Array.from(failedMeasurements, ([label, count]) => ({
      kind: 'measurement' as const,
      label: `Failed measurement · ${label}`,
      count,
    })),
    ...Array.from(reasonMentions, ([label, count]) => ({
      kind: 'reason' as const,
      label: `Reported reason · ${label}`,
      count,
    })),
  ]
    .sort(
      (left, right) =>
        right.count - left.count || left.label.localeCompare(right.label),
    )
    .slice(0, 6);
  const stageSummaryRows: Array<
    [string, number | string | null | undefined, string]
  > =
    funnelCycle && sourceMode === 'auto_trader'
      ? [
          [
            'Raw signals',
            cumulativeRawSignals,
            'Sum of producer-reported raw-signal counts across retained cycle reports.',
          ],
          [
            'Allowed signals',
            cumulativeAllowedSignals,
            'Sum of producer-reported allowed-signal counts across retained cycle reports.',
          ],
          [
            'Strategy candidates',
            cumulativeStrategyCandidates,
            'Sum of producer-reported strategy-candidate counts across retained cycle reports.',
          ],
          [
            'Fresh directional',
            cumulativeFreshDirectional,
            'Sum of producer-reported fresh directional candidate counts.',
          ],
          [
            'Eligible candidates',
            cumulativeEligible,
            'Sum of producer-reported eligible-candidate counts; unavailable if any report omitted the count.',
          ],
          [
            'Selected',
            cumulativeSelected,
            'Sum of producer-reported selected-candidate counts.',
          ],
          [
            'Order attempts',
            cumulativeOrderAttempts,
            'Sum of producer-reported entry order attempts.',
          ],
          [
            'Submitted',
            cumulativeSubmitted,
            'Sum of producer-reported submitted-order counts.',
          ],
        ]
      : [];
  const candidateDetails: FunnelCandidate[] =
    funnelCycle?.candidateDetails ?? [];
  const coverageIsComplete =
    funnelCycle?.candidateCoverage?.state === 'complete' &&
    funnelCycle.candidateCoverage.truncated === false &&
    typeof funnelCycle.candidateCoverage.observed === 'number' &&
    funnelCycle.candidateCoverage.retained ===
      funnelCycle.candidateCoverage.observed &&
    candidateDetails.length === funnelCycle.candidateCoverage.observed;
  const explicitEligibilityCount = (
    field: 'strictEligibility' | 'exploratoryEligibility',
  ) =>
    coverageIsComplete &&
    candidateDetails.every((candidate) => typeof candidate[field] === 'boolean')
      ? candidateDetails.filter((candidate) => candidate[field] === true).length
      : 'Unavailable';
  const activityOrders = downstreamRuntime?.autoTraderReturnedOrders;
  const activityOrderValue = (value: number) =>
    activityOrders?.status === 'available'
      ? value
      : activityOrders?.status === 'stale'
        ? `Stale · ${value}`
        : activityOrders?.status === 'unknown'
          ? `Freshness unknown · ${value}`
          : 'Unavailable';
  const stageRows: Array<[string, number | string | null | undefined, string]> =
    funnelCycle && sourceMode === 'auto_trader'
      ? [
          [
            'Market events',
            'Unavailable',
            'Not measured by this AutoTrader source; raw signals are not market-event totals.',
          ],
          [
            'Raw signals',
            funnelCycle.rawSignalCount,
            'Producer-reported raw signals in the latest cycle.',
          ],
          [
            'Strategy evaluations',
            'Unavailable',
            'Not measured by this AutoTrader source; emitted candidate counts are not total evaluations.',
          ],
          [
            'Allowed signals',
            funnelCycle.allowedSignalCount,
            'Producer-reported signals allowed into the strategy path.',
          ],
          [
            'Strategy candidates',
            funnelCycle.strategyCandidateCount,
            'Producer-reported candidates emitted by strategy evaluation.',
          ],
          [
            'Fresh directional',
            funnelCycle.freshDirectionalCandidateCount,
            'Producer-reported candidates passing freshness and direction checks.',
          ],
          [
            'Eligible candidates',
            funnelCycle.eligibleCandidateCount,
            `Unmeasured if omitted by the source. ${retentionNote}.`,
          ],
          [
            'Strict-eligible candidates',
            explicitEligibilityCount('strictEligibility'),
            `Explicit classifications only with complete candidate coverage (${funnelCycle.candidateCoverage?.retained ?? 0}/${funnelCycle.candidateCoverage?.observed ?? 'unknown'} retained).`,
          ],
          [
            'Exploratory-eligible candidates',
            explicitEligibilityCount('exploratoryEligibility'),
            `Explicit classifications only with complete candidate coverage (${funnelCycle.candidateCoverage?.retained ?? 0}/${funnelCycle.candidateCoverage?.observed ?? 'unknown'} retained).`,
          ],
          [
            'Risk/capital eligibility',
            'Unavailable',
            'No exact risk/capital eligibility counter is present in this source.',
          ],
          [
            'Selected',
            funnelCycle.selectedCandidateCount,
            'Producer-reported selected candidates.',
          ],
          [
            'Order attempts',
            funnelCycle.orderAttemptCount,
            'Producer-reported entry submission attempts.',
          ],
          [
            'Submitted',
            funnelCycle.submittedOrderCount,
            'Entry-cycle producer submitted-order count.',
          ],
          [
            'Signal-purpose activity order rows',
            activityOrderValue(activityOrders?.signalOrderRowCount ?? 0),
            `Activity source · ${activityOrders?.selectedRange ?? 'selected range'}; coverage unknown. Not reconciled to this cycle count.`,
          ],
          [
            'Signal-purpose filled orders',
            activityOrderValue(activityOrders?.signalFilledOrderCount ?? 0),
            'Activity rows classified as filled.',
          ],
          [
            'Signal-purpose partial fills',
            activityOrderValue(
              activityOrders?.signalPartialFillOrderCount ?? 0,
            ),
            'Activity rows classified as partially filled.',
          ],
          [
            'Signal-purpose terminal unfilled',
            activityOrderValue(
              activityOrders?.signalTerminalUnfilledOrderCount ?? 0,
            ),
            'Activity rows classified as terminal unfilled.',
          ],
          [
            'Closed outcome counters · today',
            downstreamRuntime?.autoTraderActivity.closedOutcomeCounts
              ? `${metricValue(downstreamRuntime.autoTraderActivity.closedOutcomeCounts.wins)} wins / ${metricValue(downstreamRuntime.autoTraderActivity.closedOutcomeCounts.losses)} losses / ${metricValue(downstreamRuntime.autoTraderActivity.closedOutcomeCounts.flat)} flat`
              : 'Unavailable',
            'Activity counters; not a cycle-stage denominator.',
          ],
          [
            'Reconciled trade outcomes',
            'Unavailable',
            'No authoritative reconciled outcome population is joined to this source.',
          ],
          [
            'Fill confirmation',
            funnelCycle.fillConfirmed == null
              ? 'Unavailable'
              : funnelCycle.fillConfirmed
                ? 'Confirmed'
                : 'Not confirmed',
            'Cycle-level confirmation; distinct from per-order activity counts.',
          ],
        ]
      : [];
  const stageDrilldown = selectedStage
    ? candidateDetailsForReportedStage(records, selectedStage)
    : { records: [], matchRule: '' };
  const coverage = funnelCycle?.candidateCoverage;
  const historyNote =
    historyRetention?.basis === 'bounded_cycle_count'
      ? `Totals across ${cumulativeCycles.length}/${availableFromApiCount} retained reports · cap ${historyRetention.maximumCycles} cycles; no time guarantee`
      : `Totals across ${cumulativeCycles.length}/${availableFromApiCount} retained reports · retention metadata unavailable`;
  const heatmapCell = (
    label: string,
    symbol: string | null,
    strategy: string | null,
  ) => {
    const group = pairGroupFor(symbol, strategy);
    return {
      label,
      records: group?.records ?? [],
      symbol,
      strategy,
      sourceBacked: group !== undefined,
    };
  };
  const heatmapRows: Array<{
    label: string;
    cells: Array<{
      label: string;
      records: CandidateFunnelRecord[];
      symbol: string | null;
      strategy: string | null;
      sourceBacked: boolean;
    }>;
  }> =
    dimension === 'pair'
      ? candidatePairGroups.map((group) => ({
          label: group.key,
          cells: [
            heatmapCell(
              eligibilityMode === 'strictEligibility'
                ? 'Strict'
                : 'Exploratory',
              group.symbol,
              group.strategy,
            ),
          ],
        }))
      : dimension === 'strategy'
        ? heatmapStrategies.map((strategy) => ({
            label: strategy.label,
            cells: heatmapSymbols.map((symbol) =>
              heatmapCell(symbol.label, symbol.key, strategy.key),
            ),
          }))
        : heatmapSymbols.map((symbol) => ({
            label: symbol.label,
            cells: heatmapStrategies.map((strategy) =>
              heatmapCell(strategy.label, symbol.key, strategy.key),
            ),
          }));
  const heatmapColumnHeaders =
    dimension === 'strategy'
      ? heatmapSymbols.map((symbol) => symbol.label)
      : dimension === 'symbol'
        ? heatmapStrategies.map((strategy) => strategy.label)
        : ['Eligibility'];
  const heatmapRowHeader =
    dimension === 'strategy'
      ? 'Strategy'
      : dimension === 'symbol'
        ? 'Symbol'
        : 'Symbol / strategy';
  const heatmapRowStats = new Map(
    heatmapRows.map((row) => [
      row.label,
      heatmapStats(row.cells.flatMap((cell) => cell.records)),
    ]),
  );

  return (
    <div className="operator-decision-funnel">
      <OperatorPanel
        bodyScrollable={false}
        status={
          sourceMode === 'scout' ? (
            <span
              className="operator-status"
              data-tone={
                scoutDecisionFunnel?.status === 'available' &&
                scoutDecisionFunnel.data?.coverage.complete
                  ? 'positive'
                  : 'warning'
              }
            >
              {scoutDecisionFunnel?.status === 'available'
                ? scoutDecisionFunnel.data?.coverage.complete
                  ? 'Scout source complete'
                  : 'Scout source partial'
                : scoutDecisionFunnel?.status === 'stale'
                  ? 'Scout source stale'
                  : scoutDecisionFunnel?.status === 'loading'
                    ? 'Loading Scout source'
                    : 'Scout source unavailable'}
            </span>
          ) : persistedMode ? (
            <span
              className="operator-status"
              data-tone={
                persistedAutoTraderFunnel.status === 'available' &&
                selectedPersistedWindow?.completeness.status === 'complete'
                  ? 'positive'
                  : 'warning'
              }
            >
              {persistedAutoTraderFunnel.status === 'available'
                ? selectedPersistedWindow?.completeness.status === 'partial'
                  ? 'Some AutoTrader activity is missing'
                  : selectedPersistedWindow?.completeness.status === 'complete'
                    ? 'AutoTrader activity fully reported'
                    : 'AutoTrader coverage unavailable'
                : persistedAutoTraderFunnel.status === 'stale'
                  ? 'Persisted AutoTrader source stale'
                  : persistedAutoTraderFunnel.status === 'loading'
                    ? 'Loading persisted AutoTrader source'
                    : 'Persisted AutoTrader source unavailable'}
            </span>
          ) : (
            <>
              {freshness ? (
                <span
                  className="operator-status"
                  data-tone={freshness.stale ? 'warning' : 'positive'}
                >
                  {freshness.label}
                </span>
              ) : (
                <span className="operator-status" data-tone="warning">
                  Cycle data unavailable
                </span>
              )}
              {autoTraderStatusRefreshError && (
                <span
                  className="operator-status"
                  data-tone="warning"
                  role="alert"
                  aria-label="AutoTrader status request unavailable"
                >
                  Status request unavailable · {autoTraderStatusRefreshError} ·
                  retained report is not evidence of zero activity
                </span>
              )}
            </>
          )
        }
        footer={
          <span>
            {persistedMode
              ? 'AutoTrader funnel counts use canonical opportunity, decision and execution identities. Each population is shown separately; incomplete data is labeled and no missing stage is inferred.'
              : sourceMode === 'auto_trader'
                ? 'Candidate detail rows may repeat across cycles and do not define complete signal, eligibility, fill or close denominators. Paper diagnostics only.'
                : 'Scout planner, simulated-instance and outcome populations are separate source records. They do not establish market signal, physical fill or Learning disposition counts.'}
          </span>
        }
      >
        {!persistedMode && (
          <OperatorMetricStrip
            metrics={metrics}
            label={
              sourceMode === 'auto_trader'
                ? 'Cumulative retained cycle totals'
                : 'Scout source populations'
            }
          />
        )}
        {sourceMode === 'auto_trader' && !persistedMode && (
          <p className="decision-funnel-caveat">
            Stage totals sum {cumulativeCycles.length} retained cycle reports;
            the same activity may appear more than once.
          </p>
        )}
        <div
          className="decision-funnel-filters"
          aria-label="Source and time controls"
        >
          <label>
            Mode
            <select
              aria-label="Decision funnel mode"
              value={sourceMode}
              onChange={(event) =>
                onSetSourceMode?.(
                  event.target.value as DecisionFunnelViewState['sourceMode'],
                )
              }
            >
              <option value="auto_trader">AutoTrader</option>
              <option value="scout">Scout · durable source</option>
            </select>
          </label>
          <label>
            Time range
            <select
              aria-label="Decision funnel time range"
              value={timeRange}
              onChange={(event) =>
                onSetTimeRange?.(
                  event.target.value as DecisionFunnelViewState['timeRange'],
                )
              }
            >
              {sourceMode === 'scout' && (
                <option value="latest">Latest per source</option>
              )}
              {sourceMode === 'auto_trader' && (
                <>
                  <option value="last_cycle" disabled>
                    Last Cycle · boundary unavailable
                  </option>
                  <option value="5m">5 minutes</option>
                  <option value="15m">15 minutes</option>
                  <option value="30m">30 minutes</option>
                </>
              )}
              <option value="1h">
                {sourceMode === 'scout'
                  ? '1h source window'
                  : '1h stored audit events'}
              </option>
              {sourceMode === 'auto_trader' && (
                <>
                  <option value="3h">3 hours</option>
                  <option value="6h">6 hours</option>
                  <option value="12h">12 hours</option>
                </>
              )}
              <option value="24h">
                {sourceMode === 'scout'
                  ? '24h source window'
                  : '24h stored audit events'}
              </option>
              <option value="7d">
                {sourceMode === 'scout'
                  ? '7d source window'
                  : '7d stored audit events'}
              </option>
              {sourceMode === 'auto_trader' && (
                <option value="custom">Custom interval</option>
              )}
            </select>
          </label>
          {!persistedMode && (
            <label>
              Group
              <select
                aria-label={
                  sourceMode === 'scout'
                    ? 'Group Scout records by'
                    : 'Group candidates by'
                }
                value={dimension}
                onChange={(event) =>
                  onSetDimension?.(
                    event.target.value as DecisionFunnelViewState['dimension'],
                  )
                }
              >
                <option value="strategy">Strategy</option>
                <option value="symbol">Symbol</option>
                <option value="pair">Symbol / strategy</option>
              </select>
            </label>
          )}
          {sourceMode === 'auto_trader' &&
            !persistedMode &&
            tab !== 'heatmap' && (
              <label>
                Symbol
                <select
                  aria-label="Filter by symbol"
                  value={symbolFilter}
                  onChange={(event) => onSetSymbolFilter?.(event.target.value)}
                >
                  <option value="">All recorded symbols</option>
                  {symbols.map((symbol) => (
                    <option key={symbol} value={symbol}>
                      {symbol}
                    </option>
                  ))}
                </select>
              </label>
            )}
          {sourceMode === 'auto_trader' &&
            !persistedMode &&
            tab !== 'heatmap' && (
              <label>
                Strategy
                <select
                  aria-label="Filter by strategy"
                  value={strategyFilter}
                  onChange={(event) =>
                    onSetStrategyFilter?.(event.target.value)
                  }
                >
                  <option value="">All recorded strategies</option>
                  {strategies.map((strategy) => (
                    <option key={strategy} value={strategy}>
                      {strategy}
                    </option>
                  ))}
                </select>
              </label>
            )}
          {sourceMode === 'auto_trader' && !persistedMode && (
            <label>
              Profile ID
              <select
                aria-label="Filter by profile ID"
                value={profileIdFilter}
                onChange={(event) => onSetProfileIdFilter?.(event.target.value)}
              >
                <option value="">All recorded profiles</option>
                {profileIds.map((profileId) => (
                  <option key={profileId} value={profileId}>
                    {profileId}
                  </option>
                ))}
              </select>
            </label>
          )}
          {sourceMode === 'auto_trader' && !persistedMode && (
            <label>
              Selection policy
              <select
                aria-label="Filter by selection policy"
                value={policyFilter}
                onChange={(event) =>
                  onSetPolicyFilter?.(
                    event.target
                      .value as DecisionFunnelViewState['policyFilter'],
                  )
                }
              >
                <option value="all">All policies</option>
                <option value="strict">Strict</option>
                <option value="exploratory">Exploratory</option>
                <option value="unknown">Unknown / unclassified</option>
              </select>
            </label>
          )}
        </div>
        <p className="decision-funnel-caveat decision-funnel-source-note">
          {sourceMode === 'scout'
            ? 'The typed Scout response supports symbol and strategy grouping; exchange, profile/version, direction, horizon and policy filters are unavailable from this contract.'
            : persistedMode
              ? 'AutoTrader reports canonical funnel populations and evidence completeness; unrelated cycle filters do not apply to this source.'
              : 'Exchange, profile version, direction and horizon are not present in this cycle detail source.'}
        </p>
        {sourceMode === 'auto_trader' && !persistedMode && (
          <OperatorTabBar
            tabs={[
              { id: 'funnel', label: 'Funnel' },
              { id: 'heatmap', label: 'Heatmap' },
            ]}
            selectedId={tab}
            label="Decision funnel views"
            onSelect={(id) => onSetTab?.(id as DecisionFunnelViewState['tab'])}
          />
        )}

        {tab === 'funnel' && (
          <div className="decision-funnel-content">
            {sourceMode === 'scout' ? (
              <ScoutDecisionFunnelContent
                state={
                  scoutDecisionFunnel ?? {
                    status: 'unavailable',
                    data: null,
                    fetchedAtMs: null,
                  }
                }
                detailSource={scoutDetailSource ?? 'planner_candidates'}
                page={scoutPage ?? 0}
                selectedStrategy={controls.scoutSelectedStrategy}
                onSetDetailSource={(value) =>
                  onSetScoutFunnelDetailSource?.(value)
                }
                onSetPage={(value) => onSetScoutFunnelPage?.(value)}
                onSelectPopulation={(strategy, source) =>
                  onSelectScoutFunnelPopulation?.(strategy, source)
                }
                onRefresh={() => onRefreshScoutFunnel?.()}
              />
            ) : persistedMode ? (
              <PersistedAutoTraderFunnelContent
                state={persistedAutoTraderFunnel}
                windowName={timeRange}
                onRefresh={() => onRefreshPersistedAutoTraderFunnel?.()}
                strategyRejectionAudit={strategyRejectionAudit}
                strategyRejectionAuditExpanded={strategyRejectionAuditExpanded}
                strategyRejectionAuditVisibleLimit={
                  strategyRejectionAuditVisibleLimit
                }
                selectedStrategyRejectionAuditRecord={
                  selectedStrategyRejectionAuditRecord
                }
                strategyRejectionAuditTab={strategyRejectionAuditTab}
                onToggleStrategyRejectionAudit={onToggleStrategyRejectionAudit}
                onLoadMoreStrategyRejectionAudit={
                  onLoadMoreStrategyRejectionAudit
                }
                onSelectStrategyRejectionAuditRecord={
                  onSelectStrategyRejectionAuditRecord
                }
                onSetStrategyRejectionAuditTab={onSetStrategyRejectionAuditTab}
                onCloseStrategyRejectionAudit={onCloseStrategyRejectionAudit}
              />
            ) : (
              <>
                <p className="decision-funnel-caveat">
                  {rangeScopeNote} Counts are independent stage reports; no
                  conversion is inferred.
                </p>
                {funnelCycle ? (
                  <>
                    <div className="decision-funnel-primary-blocker">
                      <strong>Most common blocker</strong>
                      <span>{retainedDominantBlocker}</span>
                    </div>
                    <CompactTable label="Cumulative decision funnel">
                      <caption>
                        {cumulativeCycles.length} retained cycle reports ·
                        counts may repeat
                      </caption>
                      <thead>
                        <tr>
                          <th scope="col">Stage</th>
                          <th scope="col">Total</th>
                        </tr>
                      </thead>
                      <tbody>
                        {stageSummaryRows.map(([stage, count, definition]) => (
                          <tr key={stage}>
                            <th scope="row" title={definition}>
                              {stage}
                            </th>
                            <td>
                              {typeof count === 'number' &&
                              Number.isFinite(count) ? (
                                cumulativeCycles.length === 1 ? (
                                  <button
                                    type="button"
                                    aria-label={`Drill into ${stage}`}
                                    title={definition}
                                    onClick={() =>
                                      onSelectStageForCycle?.(
                                        funnelCycle.cycleId,
                                        stage,
                                      )
                                    }
                                  >
                                    {count.toLocaleString()}
                                  </button>
                                ) : (
                                  <span title={definition}>
                                    {count.toLocaleString()}
                                  </span>
                                )
                              ) : (
                                <span title={definition}>Unavailable</span>
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </CompactTable>
                    <details className="decision-funnel-details">
                      <summary>How to read these totals</summary>
                      <p>
                        Values sum producer-reported stage counts. Activity can
                        repeat across reports; stage populations do not share a
                        denominator, so conversion is not inferred.
                      </p>
                    </details>
                    <details className="decision-funnel-details">
                      <summary>
                        Latest-cycle definitions and execution detail
                      </summary>
                      <CompactTable label="Latest cycle stage definitions">
                        <thead>
                          <tr>
                            <th scope="col">Stage</th>
                            <th scope="col">Latest cycle</th>
                            <th scope="col">Source detail</th>
                          </tr>
                        </thead>
                        <tbody>
                          {stageRows.map(([stage, count, definition]) => (
                            <tr key={stage}>
                              <th scope="row">{stage}</th>
                              <td>
                                {typeof count === 'number' &&
                                Number.isFinite(count) ? (
                                  <button
                                    type="button"
                                    aria-label={
                                      activityOrderFilterByStage[stage]
                                        ? `Show matching rows for ${stage}`
                                        : `Drill into latest-cycle ${stage}`
                                    }
                                    aria-pressed={
                                      activityOrderFilterByStage[stage]
                                        ? selectedActivityOrderFilter ===
                                          activityOrderFilterByStage[stage]
                                        : undefined
                                    }
                                    title={definition}
                                    onClick={() => {
                                      const orderFilter =
                                        activityOrderFilterByStage[stage];
                                      if (orderFilter)
                                        onSelectActivityOrderFilter?.(
                                          orderFilter,
                                        );
                                      else
                                        onSelectStageForCycle?.(
                                          funnelCycle.cycleId,
                                          stage,
                                        );
                                    }}
                                  >
                                    {count.toLocaleString()}
                                  </button>
                                ) : (
                                  <span title={definition}>{count ?? '—'}</span>
                                )}
                              </td>
                              <td>{definition}</td>
                            </tr>
                          ))}
                        </tbody>
                      </CompactTable>
                    </details>
                    {selectedActivityOrderFilter && downstreamRuntime && (
                      <section aria-label="AutoTrader signal-order decision drilldown">
                        <h3>
                          Matching activity order rows ·{' '}
                          {activityOrderFilterLabel(
                            selectedActivityOrderFilter,
                          )}{' '}
                          ·{' '}
                          {downstreamRuntime.autoTraderReturnedOrders.matchingRows.length.toLocaleString()}
                        </h3>
                        <p className="decision-funnel-caveat">
                          AutoTrader activity returned rows only. Coverage is
                          unknown: the response exposes no row cap, pagination,
                          or retention total. Rows below are not joined to cycle
                          counts or aggregate execution summaries. Snapshot
                          state:{' '}
                          {downstreamRuntime.autoTraderReturnedOrders.status};{' '}
                          {downstreamRuntime.autoTraderReturnedOrders.freshness}
                          .
                        </p>
                        {downstreamRuntime.autoTraderReturnedOrders.matchingRows
                          .length > 0 ? (
                          <CompactTable label="Matching AutoTrader signal-order rows">
                            <thead>
                              <tr>
                                <th scope="col">Symbol</th>
                                <th scope="col">Strategy</th>
                                <th scope="col">Activity timestamp (UTC)</th>
                                <th scope="col">Status / outcome</th>
                                <th scope="col">Quantity / filled</th>
                                <th scope="col">Average execution price</th>
                                <th scope="col">Order type</th>
                                <th scope="col">Decision ID</th>
                              </tr>
                            </thead>
                            <tbody>
                              {downstreamRuntime.autoTraderReturnedOrders.matchingRows.map(
                                (order, index) => (
                                  <tr
                                    key={`${order.timestamp}:${order.symbol}:${order.decisionId ?? index}`}
                                  >
                                    <th scope="row">{order.symbol}</th>
                                    <td>{order.strategy ?? 'Unavailable'}</td>
                                    <td>
                                      {Number.isFinite(order.timestamp)
                                        ? new Date(
                                            order.timestamp,
                                          ).toISOString()
                                        : 'Unavailable'}
                                      {downstreamRuntime
                                        .autoTraderReturnedOrders.status !==
                                        'available' && (
                                        <small className="decision-funnel-source-state">
                                          {downstreamRuntime
                                            .autoTraderReturnedOrders.status ===
                                          'stale'
                                            ? 'Stale activity snapshot'
                                            : downstreamRuntime
                                                  .autoTraderReturnedOrders
                                                  .status === 'unknown'
                                              ? 'Snapshot freshness unknown'
                                              : 'Activity unavailable'}
                                        </small>
                                      )}
                                    </td>
                                    <td>
                                      {order.status} · {order.outcomeLabel}
                                    </td>
                                    <td>
                                      {order.quantity} / {order.filledQuantity}
                                    </td>
                                    <td>
                                      {order.executionPrice === null
                                        ? 'Unavailable'
                                        : order.executionPrice.toLocaleString()}
                                    </td>
                                    <td>{order.orderType}</td>
                                    <td>{order.decisionId ?? 'Unavailable'}</td>
                                  </tr>
                                ),
                              )}
                            </tbody>
                          </CompactTable>
                        ) : (
                          <p role="status">
                            No matching rows exist in the currently returned
                            source window; source completeness remains unknown.
                          </p>
                        )}
                      </section>
                    )}
                    <section aria-label="Latest successful signal-order transition">
                      <h3>Latest successful signal-order transition</h3>
                      {downstreamRuntime?.autoTraderReturnedOrders
                        .latestSuccessfulSignalOrder ? (
                        <p role="status">
                          {downstreamRuntime.autoTraderReturnedOrders.status ===
                          'available'
                            ? ''
                            : downstreamRuntime.autoTraderReturnedOrders
                                  .status === 'stale'
                              ? 'Stale snapshot · '
                              : downstreamRuntime.autoTraderReturnedOrders
                                    .status === 'unknown'
                                ? 'Snapshot freshness unknown · '
                                : 'Unavailable snapshot · '}
                          {
                            downstreamRuntime.autoTraderReturnedOrders
                              .latestSuccessfulSignalOrder.symbol
                          }{' '}
                          ·{' '}
                          {
                            downstreamRuntime.autoTraderReturnedOrders
                              .latestSuccessfulSignalOrder.outcomeLabel
                          }{' '}
                          ·{' '}
                          {Number.isFinite(
                            downstreamRuntime.autoTraderReturnedOrders
                              .latestSuccessfulSignalOrder.timestamp,
                          )
                            ? new Date(
                                downstreamRuntime.autoTraderReturnedOrders.latestSuccessfulSignalOrder.timestamp,
                              ).toISOString()
                            : 'Timestamp unavailable'}{' '}
                          · AutoTrader activity row timestamp; returned-row
                          coverage unknown.
                        </p>
                      ) : (
                        <p role="status">
                          No successful signal-order row is available in the
                          returned AutoTrader activity snapshot; completeness is
                          unknown.
                        </p>
                      )}
                    </section>
                  </>
                ) : (
                  <section aria-label="Missing AutoTrader funnel instrumentation">
                    <p role="status">
                      No entry-cycle report is available for this selection.
                      Stage counts are unavailable, not zero; the current
                      runtime source has returned no cycle record to measure
                      these stages.
                    </p>
                    <p className="decision-funnel-caveat">{historyNote}</p>
                    <CompactTable label="AutoTrader stages without a cycle report">
                      <thead>
                        <tr>
                          <th scope="col">Stage</th>
                          <th scope="col">Source state</th>
                          <th scope="col">Reason</th>
                        </tr>
                      </thead>
                      <tbody>
                        {[
                          'Market events',
                          'Strategy evaluations',
                          'Signals and directional opportunities',
                          'Strict and exploratory eligibility',
                          'Risk and capital eligibility',
                          'Selected opportunities and submitted orders',
                          'Fills, positions, outcomes and Learning acceptance',
                        ].map((stage) => (
                          <tr key={stage}>
                            <th scope="row">{stage}</th>
                            <td>Unavailable · no cycle report</td>
                            <td>
                              No source record for the selected range; absence
                              does not establish zero activity.
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </CompactTable>
                  </section>
                )}
                {sourceMode === 'auto_trader' && rangeCycles.length > 1 && (
                  <details
                    className="decision-funnel-details"
                    open={timeRange !== 'latest'}
                  >
                    <summary>
                      Per-cycle reports in selected range ·{' '}
                      {rangeCycles.length.toLocaleString()}
                    </summary>
                    <p className="decision-funnel-caveat">
                      Counts remain attached to each producer report; they are
                      not summed across cycles and do not establish common
                      conversion denominators. Select a cycle to inspect its
                      stage details.
                    </p>
                    <CompactTable label="Per-cycle reported stage counts">
                      <thead>
                        <tr>
                          <th scope="col">As of / outcome</th>
                          <th scope="col">Raw</th>
                          <th scope="col">Allowed</th>
                          <th scope="col">Fresh directional</th>
                          <th scope="col">Eligible (measured)</th>
                          <th scope="col">Selected</th>
                          <th scope="col">Attempts</th>
                          <th scope="col">Submitted</th>
                          <th scope="col">Cycle blocker</th>
                          <th scope="col">Inspect</th>
                        </tr>
                      </thead>
                      <tbody>
                        {[...rangeCycles].reverse().map((cycle, index) => (
                          <tr
                            key={`${cycle.cycleId}:${cycle.timestampMs}:${index}`}
                          >
                            <th scope="row">
                              {new Date(cycle.timestampMs).toLocaleString()} ·{' '}
                              {entryOutcomeLabel(cycle.outcome)}
                            </th>
                            <td>{cycle.rawSignalCount.toLocaleString()}</td>
                            <td>{cycle.allowedSignalCount.toLocaleString()}</td>
                            <td>
                              {metricValue(
                                cycle.freshDirectionalCandidateCount,
                              )}
                            </td>
                            <td
                              title={
                                cycle.eligibleCandidateCount == null
                                  ? `Unmeasured; ${retentionNote}`
                                  : undefined
                              }
                            >
                              {metricValue(cycle.eligibleCandidateCount)}
                            </td>
                            <td>
                              {cycle.selectedCandidateCount.toLocaleString()}
                            </td>
                            <td>{cycle.orderAttemptCount.toLocaleString()}</td>
                            <td>
                              {cycle.submittedOrderCount.toLocaleString()}
                            </td>
                            <td>
                              {cycle.primaryBlocker ??
                                cycle.primaryGateId ??
                                'None reported'}
                            </td>
                            <td>
                              <button
                                type="button"
                                aria-label={`Inspect cycle ${new Date(cycle.timestampMs).toLocaleString()}`}
                                aria-pressed={cycleFilter === cycle.cycleId}
                                onClick={() =>
                                  onSetCycleFilter?.(cycle.cycleId)
                                }
                              >
                                Select cycle
                              </button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </CompactTable>
                  </details>
                )}
                {selectedStage && (
                  <section aria-label={`${selectedStage} candidate drilldown`}>
                    <h3>{selectedStage} · candidate detail drilldown</h3>
                    <p>
                      {stageDrilldown.matchRule} Producer count is separate from
                      these details; rows shown:{' '}
                      {stageDrilldown.records.length.toLocaleString()}.
                    </p>
                    {stageDrilldown.records.length ? (
                      <ul>
                        {stageDrilldown.records.map(
                          ({ cycleId, candidate }, index) => (
                            <li
                              key={`${cycleId}:${candidate.decisionId}:${index}`}
                            >
                              <strong>
                                {candidate.symbol} ·{' '}
                                {candidate.strategy ?? 'Unattributed'} ·{' '}
                                {candidate.stage}
                              </strong>
                              <span>
                                Decision {candidate.decisionId} ·{' '}
                                {candidate.reasons.join('; ') ||
                                  'No reason recorded'}
                              </span>
                              <details>
                                <summary>Observed and required values</summary>
                                <pre>
                                  {JSON.stringify(
                                    {
                                      observed: candidate.observed,
                                      required: candidate.required,
                                      checks: candidate.checks,
                                      measurements:
                                        candidate.measurements ?? [],
                                    },
                                    null,
                                    2,
                                  )}
                                </pre>
                              </details>
                              <details>
                                <summary>Candlestick context</summary>
                                <TradeCandleInspector
                                  sourceLabel="Opportunity decision"
                                  outcome={{
                                    rowId: `${cycleId}:${candidate.decisionId}`,
                                    decisionId: candidate.decisionId,
                                    symbol: candidate.symbol,
                                  }}
                                />
                              </details>
                            </li>
                          ),
                        )}
                      </ul>
                    ) : (
                      <p role="status">
                        No retained candidate detail satisfies this rule; this
                        does not establish a zero producer-stage count.
                      </p>
                    )}
                  </section>
                )}
                <div className="decision-funnel-lower-grid">
                  <section aria-label="Gate breakdown">
                    <h3>Gate breakdown</h3>
                    <p className="decision-funnel-caveat">
                      Failed measured gates and reported reason mentions. One
                      candidate may contribute multiple records.
                    </p>
                    {gateRows.length ? (
                      <CompactTable label="Reported gate failures and reasons">
                        <thead>
                          <tr>
                            <th scope="col">Gate or reported reason</th>
                            <th scope="col">Records</th>
                          </tr>
                        </thead>
                        <tbody>
                          {gateRows.map((row) => (
                            <tr key={`${row.kind}:${row.label}`}>
                              <th scope="row">{row.label}</th>
                              <td>{row.count.toLocaleString()}</td>
                            </tr>
                          ))}
                        </tbody>
                      </CompactTable>
                    ) : (
                      <p role="status">
                        No measured gate failures or reported reasons in this
                        filtered candidate population.
                      </p>
                    )}
                  </section>
                  <section aria-label="Candidate coverage">
                    <h3>Candidate coverage</h3>
                    <p>
                      {records.length.toLocaleString()} retained candidate
                      detail records
                    </p>
                    <p>
                      {coverage
                        ? `${coverage.state}; ${coverage.retained} retained${typeof coverage.observed === 'number' ? ` of ${coverage.observed} observed` : ''}; ${coverage.truncated ? 'truncated' : 'not marked truncated'}`
                        : 'Coverage unavailable'}
                    </p>
                    <button
                      type="button"
                      className="decision-funnel-link"
                      onClick={() => onSetTab?.('heatmap')}
                    >
                      View eligibility heatmap
                    </button>
                  </section>
                </div>
                {sourceMode === 'auto_trader' && (
                  <StrategyRejectionAuditPanel
                    audit={strategyRejectionAudit}
                    expanded={strategyRejectionAuditExpanded}
                    visibleLimit={strategyRejectionAuditVisibleLimit}
                    selectedRecord={selectedStrategyRejectionAuditRecord}
                    selectedTab={strategyRejectionAuditTab}
                    onToggle={onToggleStrategyRejectionAudit}
                    onLoadMore={onLoadMoreStrategyRejectionAudit}
                    onSelectRecord={onSelectStrategyRejectionAuditRecord}
                    onSelectTab={onSetStrategyRejectionAuditTab}
                    onClose={onCloseStrategyRejectionAudit}
                  />
                )}
                <details className="decision-funnel-details">
                  <summary>
                    Candidate decisions · {records.length.toLocaleString()}{' '}
                    retained detail rows
                  </summary>
                  {records.length ? (
                    <ul className="decision-funnel-candidate-list">
                      {records.map(
                        ({ cycleId, cycleTimestampMs, candidate }, index) => (
                          <li
                            key={`${cycleId}:${candidate.decisionId}:${index}`}
                          >
                            <strong>
                              {candidate.symbol}
                              {candidate.strategy
                                ? ` · ${candidate.strategy}`
                                : ''}
                            </strong>
                            <span>
                              Stage {candidate.stage} · mode{' '}
                              {candidate.selectionMode ?? 'Unknown'} · strict{' '}
                              {explicitEligibility(candidate.strictEligibility)}{' '}
                              · exploratory{' '}
                              {explicitEligibility(
                                candidate.exploratoryEligibility,
                              )}
                            </span>
                            <span>
                              {candidate.reasons.length
                                ? `Reported reasons (unordered): ${candidate.reasons.join('; ')}`
                                : 'No candidate reasons reported.'}
                            </span>
                            {(candidate.measurements?.length ?? 0) > 0 && (
                              <ul>
                                {candidate.measurements!.map(
                                  (measurement, index) => (
                                    <li key={`${measurement.gateId}:${index}`}>
                                      {measurement.gateId}: observed{' '}
                                      {measurement.observed}{' '}
                                      {measurement.unit ?? ''}{' '}
                                      {measurement.comparator}{' '}
                                      {measurement.required}{' '}
                                      {measurement.unit ?? ''} ·{' '}
                                      {measurement.passed == null
                                        ? 'result unavailable'
                                        : measurement.passed
                                          ? 'passed'
                                          : 'failed'}
                                    </li>
                                  ),
                                )}
                              </ul>
                            )}
                            <details>
                              <summary>
                                Technical identity and raw checks
                              </summary>
                              <dl>
                                <div>
                                  <dt>Decision / cycle / worker event</dt>
                                  <dd>
                                    {candidate.decisionId} / {cycleId} /{' '}
                                    {candidate.workerEventId ?? 'Unavailable'}
                                  </dd>
                                </div>
                                <div>
                                  <dt>Profile / timestamp</dt>
                                  <dd>
                                    {candidate.profileId ?? 'Unavailable'} /{' '}
                                    {new Date(
                                      cycleTimestampMs,
                                    ).toLocaleString()}
                                  </dd>
                                </div>
                              </dl>
                              <pre>
                                {JSON.stringify(
                                  {
                                    observed: candidate.observed,
                                    required: candidate.required,
                                    checks: candidate.checks,
                                    evidenceContract:
                                      candidate.evidenceContract,
                                  },
                                  null,
                                  2,
                                )}
                              </pre>
                            </details>
                          </li>
                        ),
                      )}
                    </ul>
                  ) : (
                    <p role="status">
                      No candidate detail rows for these filters. This does not
                      mean zero signals were generated.
                    </p>
                  )}
                  {funnelCycle && (
                    <details>
                      <summary>Cycle source and completeness</summary>
                      <dl>
                        <div>
                          <dt>Cycle identity</dt>
                          <dd>{funnelCycle.cycleId}</dd>
                        </div>
                        <div>
                          <dt>Candidate detail coverage</dt>
                          <dd>
                            {coverage
                              ? `${coverage.state}; ${coverage.retained} retained${typeof coverage.observed === 'number' ? ` of ${coverage.observed} observed` : ''}; ${coverage.truncated ? 'truncated' : 'not marked truncated'}`
                              : 'Unavailable'}
                          </dd>
                        </div>
                        <div>
                          <dt>Backend history</dt>
                          <dd>{historyNote}</dd>
                        </div>
                      </dl>
                    </details>
                  )}
                </details>
              </>
            )}
          </div>
        )}

        {tab === 'funnel' && sourceMode === 'auto_trader' && (
          <>
            <details className="decision-funnel-details decision-funnel-technical-details">
              <summary>Audit queue diagnostics & provenance</summary>
              <DecisionAuditLossWatermarkPanel
                watermark={
                  downstreamRuntime?.decisionAuditLossWatermark ?? null
                }
                timeRange={timeRange}
                refreshError={autoTraderStatusRefreshError}
              />
              <PersistedDecisionAuditLossWatermarkPanel
                period={
                  timeRange === '24h' ? '24h' : timeRange === '7d' ? '7d' : '1h'
                }
                state={persistedDecisionAuditLossWatermark}
              />
            </details>
            <details className="decision-funnel-details decision-funnel-technical-details">
              <summary>Learning evidence gains</summary>
              <LearningEvidenceGainPanel state={learningEvidenceGains} />
            </details>
          </>
        )}

        {tab === 'heatmap' && sourceMode === 'auto_trader' && (
          <div className="decision-funnel-heatmap-view">
            <div
              className="decision-funnel-heatmap-controls"
              role="group"
              aria-label="Eligibility mode"
            >
              <button
                type="button"
                aria-pressed={eligibilityMode === 'strictEligibility'}
                onClick={() => onSetEligibilityMode?.('strictEligibility')}
              >
                Strict
              </button>
              <button
                type="button"
                aria-pressed={eligibilityMode === 'exploratoryEligibility'}
                onClick={() => onSetEligibilityMode?.('exploratoryEligibility')}
              >
                Exploratory
              </button>
            </div>
            <p className="decision-funnel-caveat">
              {heatmapScopeNote} Cells show blocked/known candidates; red means
              blocked, amber mixed/partial, green unblocked, gray unknown. “?”
              means no classifiable records. The final column names the dominant
              blocker; totals may repeat across cycles.
            </p>
            <div className="decision-funnel-heatmap-scroll">
              <div
                className="operator-funnel-heatmap"
                role="table"
                aria-label="Symbol and strategy eligibility heatmap"
              >
                <div
                  className="operator-funnel-heatmap__row is-header"
                  role="row"
                  style={{
                    gridTemplateColumns: `minmax(120px, 1.25fr) repeat(${heatmapColumnHeaders.length}, minmax(0, 1fr)) minmax(140px, 1.7fr)`,
                  }}
                >
                  <span role="columnheader">{heatmapRowHeader}</span>
                  {heatmapColumnHeaders.map((header) => (
                    <span role="columnheader" key={header}>
                      {header}
                    </span>
                  ))}
                  <span role="columnheader">Dominant blocker</span>
                </div>
                {heatmapRows.map((row) => {
                  const rowStats = heatmapRowStats.get(row.label)!;
                  const blockerLabel =
                    rowStats.dominantBlocker ??
                    (rowStats.blocked > 0
                      ? 'Reason unavailable'
                      : rowStats.unknown > 0
                        ? 'Attribution unknown'
                        : rowStats.total > 0
                          ? 'No blocked candidates'
                          : '—');
                  return (
                    <div
                      className="operator-funnel-heatmap__row"
                      role="row"
                      key={row.label}
                      style={{
                        gridTemplateColumns: `minmax(120px, 1.25fr) repeat(${heatmapColumnHeaders.length}, minmax(0, 1fr)) minmax(140px, 1.7fr)`,
                      }}
                    >
                      <strong role="rowheader">{row.label}</strong>
                      {row.cells.map((cell) => {
                        const result = heatmapStats(cell.records);
                        const drillable =
                          cell.sourceBacked &&
                          Boolean(cell.symbol) &&
                          Boolean(cell.strategy) &&
                          Boolean(onSetSymbolFilter) &&
                          Boolean(onSetStrategyFilter) &&
                          Boolean(onSetTab);
                        const cellTitle =
                          `${result.blocked} blocked / ${result.classified} classified; ${result.unknown} unclassified of ${result.total} candidate records. ` +
                          (result.dominantBlocker
                            ? `Dominant blocker: ${result.dominantBlocker}. `
                            : '') +
                          (drillable
                            ? `Open exact ${cell.symbol} / ${cell.strategy} candidates.`
                            : cell.records.length === 0
                              ? 'No candidate records for this exact pair.'
                              : 'This cell cannot drill into an exact candidate population.');
                        const selectCell = () =>
                          drillCandidateHeatmapCell(cell, {
                            onSetSymbolFilter,
                            onSetStrategyFilter,
                            onSetTab,
                          });
                        return (
                          <span
                            className="operator-funnel-heatmap__cell"
                            key={`${row.label}:${cell.label}`}
                            data-eligibility={result.tone}
                            data-drill-symbol={
                              drillable ? cell.symbol : undefined
                            }
                            data-drill-strategy={
                              drillable ? cell.strategy : undefined
                            }
                            role="button"
                            aria-disabled={!drillable}
                            aria-label={
                              drillable
                                ? `${cell.symbol} / ${cell.strategy}: ${result.blocked} blocked of ${result.classified} classified candidates; ${result.unknown} unclassified; open candidates`
                                : `Not drillable. ${cellTitle}`
                            }
                            tabIndex={drillable ? 0 : -1}
                            title={cellTitle}
                            onClick={drillable ? selectCell : undefined}
                            onKeyDown={
                              drillable
                                ? (event) => {
                                    if (
                                      event.key === 'Enter' ||
                                      event.key === ' '
                                    ) {
                                      event.preventDefault();
                                      selectCell();
                                    }
                                  }
                                : undefined
                            }
                          >
                            <b>{result.label}</b>
                          </span>
                        );
                      })}
                      <span
                        className="operator-funnel-heatmap__blocker"
                        title={
                          rowStats.dominantBlocker
                            ? `${rowStats.dominantBlocker} · ${rowStats.dominantBlockerCount} blocked records`
                            : blockerLabel
                        }
                      >
                        {rowStats.dominantBlocker
                          ? `${blockerLabel} · ${rowStats.dominantBlockerCount}`
                          : blockerLabel}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
            {!heatmapRecords.length && (
              <p role="status">
                No candidate detail records for these heatmap filters.
              </p>
            )}
          </div>
        )}
        {downstreamRuntime && sourceMode === 'auto_trader' && (
          <details className="decision-funnel-details">
            <summary>Downstream runtime snapshots · separate sources</summary>
            <DownstreamRuntimeSection
              sourceMode={sourceMode}
              runtime={downstreamRuntime}
            />
          </details>
        )}
      </OperatorPanel>
      {sourceMode === 'auto_trader' && (
        <section
          className="decision-gate-evidence"
          aria-label="Recorded decision gate evidence"
        >
          <div className="decision-gate-heading">
            <div>
              <h2>Decision gates</h2>
              <p>
                Expand a recorded lifecycle stage, then select a gate to inspect
                its decisions.
              </p>
            </div>
            <span className="decision-gate-population-summary">
              Separate populations · evaluated{' '}
              {selectedPersistedWindow
                ? count(selectedPersistedWindow.metrics.evaluatedDecisions)
                : '—'}{' '}
              · orders{' '}
              {selectedPersistedWindow
                ? count(selectedPersistedWindow.metrics.orderAttempts)
                : '—'}{' '}
              · fills{' '}
              {selectedPersistedWindow
                ? count(selectedPersistedWindow.metrics.actualFills)
                : '—'}
            </span>
          </div>
          {recordedGateCounts.length ? (
            <div
              className="decision-gate-stages"
              aria-label="Gate counts from bounded source scan"
            >
              {recordedGateStages.map(([stage, gates], index) => (
                <details
                  className="decision-gate-stage"
                  key={stage}
                  open={index === 0}
                >
                  <summary>
                    <span className="decision-gate-stage-index">
                      {String(index + 1).padStart(2, '0')}
                    </span>
                    <strong>{stage.replaceAll('_', ' ')}</strong>
                    <span>
                      {gates.length} recorded gate
                      {gates.length === 1 ? '' : 's'}
                    </span>
                  </summary>
                  <div className="decision-gate-evaluations">
                    {gates.map(([gate, counts]) => (
                      <button
                        type="button"
                        key={`${counts.parentStage}:${gate}`}
                        onClick={() =>
                          onRefreshDecisionExplorer?.({
                            ...explorerFilters,
                            gate,
                          })
                        }
                      >
                        <span className="decision-gate-name">
                          <strong>{counts.label}</strong>
                          <small>{gate}</small>
                        </span>
                        <span className="decision-gate-stat">
                          <b>{counts.evaluated.toLocaleString()}</b>
                          <small>evaluated</small>
                        </span>
                        <span className="decision-gate-stat is-pass">
                          <b>{counts.passed.toLocaleString()}</b>
                          <small>passed</small>
                        </span>
                        <span className="decision-gate-stat is-fail">
                          <b>{counts.rejected.toLocaleString()}</b>
                          <small>failed</small>
                        </span>
                        <span className="decision-gate-stat">
                          <b>{counts.deferred.toLocaleString()}</b>
                          <small>deferred / skipped</small>
                        </span>
                        <span className="decision-gate-terminal">
                          <b>
                            {counts.firstTerminalRejections.toLocaleString()}
                          </b>
                          <small>terminal rejects</small>
                        </span>
                        <span className="decision-gate-open">Inspect →</span>
                      </button>
                    ))}
                  </div>
                </details>
              ))}
              {decisionExplorer.gateEvidence?.coverage !== 'complete' && (
                <p role="status">
                  Gate evidence coverage is{' '}
                  {decisionExplorer.gateEvidence?.coverage ?? 'unknown'};{' '}
                  {decisionExplorer.gateEvidence?.missingEvidenceEventCount ??
                    'unknown'}{' '}
                  scanned events lack canonical gate records
                  {decisionExplorer.gateEvidence?.queryTruncated
                    ? ' and the source scan reached its bound'
                    : ''}
                  .
                </p>
              )}
            </div>
          ) : (
            <div className="decision-gate-unknown" role="status">
              <strong>
                Per-gate entered / passed / failed / deferred counts:
                unavailable for this interval.
              </strong>
              <span>
                Only versioned records emitted at observed evaluation boundaries
                count as gates. Historical records without canonical gate
                evidence remain incomplete; rejection phase and reason are not
                treated as gates.
              </span>
            </div>
          )}
          {selectedPersistedWindow?.completeness.sourceRecordLimitReached && (
            <p role="status">
              Canonical summary reached its source-record limit; rejection
              reasons and event detail are incomplete. Page counts below are not
              population totals.
            </p>
          )}
        </section>
      )}
      {sourceMode === 'auto_trader' && (
        <section
          className="decision-explorer"
          aria-label="Complete recorded decision explorer"
        >
          <header>
            <h2>Recorded decision explorer</h2>
            <p>
              Event records are paged by the Read Service. The current page is
              not the total population; missing lifecycle evidence is not
              reconstructed.
            </p>
          </header>
          <div className="decision-explorer-controls">
            {timeRange === 'custom' && (
              <>
                <label>
                  Start · local time
                  <input
                    aria-label="Custom interval start local time"
                    type="datetime-local"
                    step="60"
                    value={customFrom}
                    onChange={(event) => setCustomFrom(event.target.value)}
                  />
                </label>
                <label>
                  End · local time
                  <input
                    aria-label="Custom interval end local time"
                    type="datetime-local"
                    step="60"
                    value={customTo}
                    onChange={(event) => setCustomTo(event.target.value)}
                  />
                </label>
                <span>
                  Times are converted to UTC epoch milliseconds for the query.
                </span>
                <button
                  type="button"
                  onClick={() =>
                    onSetCustomRange?.(
                      new Date(customFrom).getTime(),
                      new Date(customTo).getTime(),
                    )
                  }
                >
                  Apply custom interval
                </button>
              </>
            )}
            <label>
              Exact decision / opportunity ID
              <input
                value={decisionSearch}
                onChange={(event) => setDecisionSearch(event.target.value)}
              />
            </label>
            {(['strategy', 'symbol', 'gate', 'outcome', 'reason'] as const).map(
              (key) => (
                <label key={key}>
                  {key[0].toUpperCase() + key.slice(1)}
                  <input
                    value={explorerFilters[key]}
                    onChange={(event) =>
                      setExplorerFilters({
                        ...explorerFilters,
                        [key]: event.target.value,
                      })
                    }
                  />
                </label>
              ),
            )}
            <button
              type="button"
              onClick={() =>
                onRefreshDecisionExplorer?.({
                  ...explorerFilters,
                  ...(decisionSearch ? { search: decisionSearch } : {}),
                })
              }
            >
              Search recorded decisions
            </button>
          </div>
          <section
            className="decision-timeline"
            aria-label="Timeline histogram of loaded decision event records"
          >
            <h3>Timeline · loaded event-page records</h3>
            <p>
              Bars count only loaded Read Service rows in five-minute UTC
              buckets, not the full event population. Select a bucket to query
              that exact interval.
            </p>
            {timelineBuckets.length ? (
              <div className="decision-timeline-bars">
                {timelineBuckets.map(([start, value]) => (
                  <button
                    type="button"
                    key={start}
                    aria-label={`Filter to five-minute bucket ${new Date(start).toISOString()}, ${value} loaded records`}
                    title={`${new Date(start).toLocaleString()} · ${value} loaded records`}
                    onClick={() => onSetCustomRange?.(start, start + 300_000)}
                  >
                    <span
                      style={{
                        height: `${Math.max(4, Math.min(100, value * 12))}%`,
                      }}
                    />
                    <small>
                      {new Date(start).toLocaleTimeString([], {
                        hour: '2-digit',
                        minute: '2-digit',
                      })}
                    </small>
                  </button>
                ))}
              </div>
            ) : (
              <p role="status">No returned event timestamps to histogram.</p>
            )}
          </section>
          <p role="status">
            {decisionExplorer.status === 'loading'
              ? 'Loading recorded decisions…'
              : decisionExplorer.status === 'unavailable'
                ? (decisionExplorer.error ?? 'Decision records unavailable.')
                : `${decisionExplorer.items.length} records returned on loaded pages${decisionExplorer.page?.totalStatus === 'known' && decisionExplorer.page.totalMatching !== null ? ` · ${decisionExplorer.page.totalMatching.toLocaleString()} matching` : ' · matching total not yet known'}.`}
          </p>
          {decisionExplorer.completeness &&
            (decisionExplorer.completeness.partial ||
              decisionExplorer.completeness.queryTruncated ||
              decisionExplorer.completeness.missingSourceEvidence ||
              decisionExplorer.completeness.scanCap) && (
              <p role="status">
                Incomplete evidence:{' '}
                {decisionExplorer.completeness.partial
                  ? 'partial source coverage · '
                  : ''}
                {decisionExplorer.completeness.queryTruncated
                  ? 'bounded query truncated · '
                  : ''}
                {decisionExplorer.completeness.scanCap
                  ? 'server scan cap reached · '
                  : ''}
                {decisionExplorer.completeness.missingSourceEvidence
                  ? 'some source evidence missing'
                  : ''}
              </p>
            )}
          <div className="decision-explorer-list">
            {decisionExplorer.items.map((row) => (
              <button
                type="button"
                key={row.rowId}
                aria-pressed={decisionExplorer.selectedRowId === row.rowId}
                onClick={() =>
                  onSelectDecisionExplorerRow?.(
                    decisionExplorer.selectedRowId === row.rowId
                      ? null
                      : row.rowId,
                  )
                }
              >
                <time dateTime={new Date(row.timestampMs).toISOString()}>
                  {new Date(row.timestampMs).toLocaleString()}
                </time>
                <code>
                  {String(
                    row.event.decision_id ??
                      row.event.decisionId ??
                      'Decision ID unavailable',
                  )}
                </code>
                <span>
                  {String(row.event.strategy ?? 'Strategy unavailable')} ·{' '}
                  {String(row.event.symbol ?? 'Symbol unavailable')}
                </span>
              </button>
            ))}
          </div>
          {decisionExplorer.page?.hasMore && (
            <button type="button" onClick={onLoadMoreDecisionExplorer}>
              Load next 100 records
            </button>
          )}
          {decisionExplorer.selectedRowId && (
            <section
              className="decision-explorer-inspector"
              aria-label="Recorded decision evidence"
            >
              <h3>Decision journey · recorded evidence only</h3>
              <p>
                {identityLinkedInspector
                  ? 'Exact canonical identity filter applied; every event shown below was stored under that identity.'
                  : 'This event has no canonical decision or opportunity identity to link other records.'}{' '}
                {!decisionExplorer.completeness ||
                decisionExplorer.page?.hasMore ||
                decisionExplorer.completeness.partial ||
                decisionExplorer.completeness.queryTruncated ||
                decisionExplorer.completeness.missingSourceEvidence
                  ? 'Evidence is incomplete or still paginated; missing lifecycle stages are not inferred.'
                  : 'No further matching page or source incompleteness was reported.'}
              </p>
              <p>
                Order, fill, position or gate evidence appears only if recorded
                in these event payloads; absent evidence remains unavailable.
              </p>
              <pre>
                {JSON.stringify(
                  decisionExplorer.items.map((row) => ({
                    rowId: row.rowId,
                    timestampMs: row.timestampMs,
                    event: row.event,
                  })),
                  null,
                  2,
                )}
              </pre>
            </section>
          )}
        </section>
      )}
    </div>
  );
}

function StrategyRejectionAuditPanel({
  timeRangeLabel = 'Latest',
  audit,
  expanded,
  visibleLimit,
  selectedRecord,
  selectedTab = 'checks',
  onToggle,
  onLoadMore,
  onSelectRecord,
  onSelectTab,
  onClose = () => {},
  renderDialog = true,
}: {
  timeRangeLabel?: string;
  audit?: StrategyRejectionAuditState;
  expanded: boolean;
  visibleLimit: number;
  selectedRecord: StrategyRejectionAuditRecord | null;
  selectedTab?: StrategyRejectionAuditTab;
  onToggle?: () => void;
  onLoadMore?: () => void;
  onSelectRecord?: (recordKey: string) => void;
  onSelectTab?: (tab: StrategyRejectionAuditTab) => void;
  onClose?: () => void;
  renderDialog?: boolean;
}) {
  const records = audit?.records ?? [];
  const cycleScopedUnavailable = timeRangeLabel === 'Last Cycle';
  const visibleRecords = records.slice(0, visibleLimit);
  const uniqueAuditIds = new Set(
    records
      .map((record) => record.decisionId)
      .filter((decisionId): decisionId is string => decisionId !== null),
  ).size;
  const reasonGroups = new Map<string, StrategyRejectionAuditRecord[]>();
  records.forEach((record) => {
    const reason = record.reason?.trim();
    if (!reason) return;
    reasonGroups.set(reason, [...(reasonGroups.get(reason) ?? []), record]);
  });
  const commonReasons = [...reasonGroups.entries()]
    .sort((left, right) => right[1].length - left[1].length)
    .slice(0, 5);
  const reasonsByStrategy = new Map<
    string,
    Map<string, StrategyRejectionAuditRecord[]>
  >();
  for (const record of records) {
    if (!record.reason?.trim()) continue;
    const strategy = record.strategy?.trim() || 'Strategy unavailable';
    const strategyReasons = reasonsByStrategy.get(strategy) ?? new Map();
    strategyReasons.set(record.reason, [
      ...(strategyReasons.get(record.reason) ?? []),
      record,
    ]);
    reasonsByStrategy.set(strategy, strategyReasons);
  }
  const orderedStrategyReasons = [...reasonsByStrategy.entries()].sort(
    ([left], [right]) => left.localeCompare(right),
  );
  const latestTimestamp = (reasonRecords: StrategyRejectionAuditRecord[]) =>
    reasonRecords.reduce<number | null>(
      (latest, record) =>
        record.timestampMs === null
          ? latest
          : Math.max(latest ?? record.timestampMs, record.timestampMs),
      null,
    );
  return (
    <>
      <section
        className="decision-funnel-rejection-audit"
        aria-label="Durable strategy rejection audit"
      >
        <div className="decision-funnel-rejection-heading">
          <h3>
            Rejection reasons
            {cycleScopedUnavailable
              ? ' · unavailable for Last Cycle'
              : audit?.capped
                ? ' · capped sample'
                : ''}
          </h3>
          <span>
            {timeRangeLabel} window ·{' '}
            {audit?.capped
              ? 'first 1,000 returned records'
              : `${records.length.toLocaleString()} ${records.length === 1 ? 'record' : 'records'} returned`}
          </span>
        </div>
        {cycleScopedUnavailable ? (
          <p role="status">
            Cycle-scoped rejection reasons are unavailable because the Read
            Service does not provide persisted completed-cycle boundaries or
            cycle identity for these audit records.
          </p>
        ) : !audit || audit.status === 'unavailable' ? (
          <p role="status">
            Strategy rejection audit unavailable
            {audit?.error ? ` · ${audit.error}` : ''}
          </p>
        ) : audit.status === 'loading' ? (
          <p role="status">Loading durable rejection audit…</p>
        ) : (
          <>
            <p className="decision-funnel-rejection-coverage" role="status">
              {audit.status === 'stale' ? 'Stale snapshot · ' : ''}
              {audit.records.length.toLocaleString()} matching records returned
              {audit.capped ? ' · result capped' : ''}
              {` · selected ${timeRangeLabel} window`}
              {audit.error ? ` · refresh failed: ${audit.error}` : ''}
            </p>
            {commonReasons.length > 0 && (
              <div
                className="decision-funnel-reason-list"
                aria-label={
                  audit.capped
                    ? 'Most common rejection reasons in the returned sample'
                    : 'Most common rejection reasons'
                }
              >
                {commonReasons.map(([reason, reasonRecords]) => (
                  <button
                    type="button"
                    key={reason}
                    onClick={() => onSelectRecord?.(reasonRecords[0].recordKey)}
                    title="Open an individual rejection inspector"
                  >
                    <span>{reason}</span>
                    <strong>{reasonRecords.length.toLocaleString()}</strong>
                    <small>
                      {latestTimestamp(reasonRecords) === null
                        ? 'Timestamp unavailable'
                        : `Latest ${new Date(latestTimestamp(reasonRecords)!).toISOString()} UTC`}{' '}
                      · Inspect →
                    </small>
                  </button>
                ))}
              </div>
            )}
            {orderedStrategyReasons.length > 0 && (
              <details className="decision-funnel-details decision-funnel-reasons-by-strategy">
                <summary>
                  All rejection reasons by strategy · returned records
                </summary>
                <p role="note">
                  Each row shows the stored strategy and latest event timestamp
                  in this {timeRangeLabel} result. The audit source has no
                  persisted cycle identity, so per-cycle grouping is
                  unavailable.
                  {audit.capped
                    ? ' Results are limited to 1,000 records; counts below are sample counts, not complete totals.'
                    : ''}
                </p>
                <div className="decision-funnel-strategy-reason-groups">
                  {orderedStrategyReasons.map(([strategy, strategyReasons]) => (
                    <section key={strategy}>
                      <h4>{strategy}</h4>
                      <ul>
                        {[...strategyReasons.entries()]
                          .sort(
                            (left, right) => right[1].length - left[1].length,
                          )
                          .map(([reason, reasonRecords]) => {
                            const latest = latestTimestamp(reasonRecords);
                            const inspectRecord = reasonRecords.reduce(
                              (selected, record) =>
                                selected.timestampMs === null ||
                                (record.timestampMs !== null &&
                                  record.timestampMs > selected.timestampMs)
                                  ? record
                                  : selected,
                              reasonRecords[0]!,
                            );
                            return (
                              <li key={`${strategy}:${reason}`}>
                                <button
                                  type="button"
                                  onClick={() =>
                                    onSelectRecord?.(inspectRecord.recordKey)
                                  }
                                >
                                  <span>{reason}</span>
                                  <strong>
                                    {reasonRecords.length.toLocaleString()}{' '}
                                    {audit.capped
                                      ? 'sample records'
                                      : 'records'}
                                  </strong>
                                  <small>
                                    {latest === null
                                      ? 'Event timestamp unavailable'
                                      : `${new Date(latest).toISOString()} UTC`}
                                  </small>
                                  <small>Inspect decision →</small>
                                </button>
                              </li>
                            );
                          })}
                      </ul>
                    </section>
                  ))}
                </div>
              </details>
            )}
            <details className="decision-funnel-details decision-funnel-technical-details">
              <summary>Audit coverage details</summary>
              <p role="note">
                {uniqueAuditIds.toLocaleString()} distinct stored audit IDs ·
                affected opportunities are not deduplicated · records are
                filtered to the selected {timeRangeLabel} window
                {audit.fetchedAtMs === null
                  ? ''
                  : ` · refreshed ${new Date(audit.fetchedAtMs).toLocaleTimeString()}`}
                {audit.capped
                  ? ` · response limit ${STRATEGY_REJECTION_AUDIT_LIMIT.toLocaleString()} reached; total may be higher`
                  : ''}
              </p>
            </details>
            {audit.records.length > 0 ? (
              <button type="button" aria-expanded={expanded} onClick={onToggle}>
                {expanded ? 'Hide' : 'View decisions'}{' '}
                {audit.records.length.toLocaleString()} records
              </button>
            ) : (
              <p>
                No rejection records were returned by the selected{' '}
                {timeRangeLabel} source.
              </p>
            )}
          </>
        )}
      </section>
      {renderDialog &&
        expanded &&
        audit &&
        audit.status !== 'unavailable' &&
        records.length > 0 && (
          <StrategyRejectionAuditDialog
            timeRangeLabel={timeRangeLabel}
            audit={audit}
            records={records}
            visibleRecords={visibleRecords}
            selectedRecord={selectedRecord}
            selectedTab={selectedTab}
            onSelectRecord={onSelectRecord}
            onSelectTab={onSelectTab}
            onLoadMore={onLoadMore}
            onBackToRecords={() =>
              selectedRecord && onSelectRecord?.(selectedRecord.recordKey)
            }
            onClose={onClose}
          />
        )}
    </>
  );
}

function StrategyRejectionAuditDialog({
  timeRangeLabel,
  audit,
  records,
  visibleRecords,
  selectedRecord,
  selectedTab,
  onSelectRecord,
  onSelectTab,
  onLoadMore,
  onBackToRecords,
  onClose,
  unavailableMessage,
}: {
  timeRangeLabel: string;
  audit: StrategyRejectionAuditState;
  records: StrategyRejectionAuditRecord[];
  visibleRecords: StrategyRejectionAuditRecord[];
  selectedRecord: StrategyRejectionAuditRecord | null;
  selectedTab: StrategyRejectionAuditTab;
  onSelectRecord?: (recordKey: string) => void;
  onSelectTab?: (tab: StrategyRejectionAuditTab) => void;
  onLoadMore?: () => void;
  onBackToRecords: () => void;
  onClose: () => void;
  unavailableMessage?: string;
}) {
  const [filter, setFilter] = useState('');
  const normalizedFilter = filter.trim().toLocaleLowerCase();
  const matchingRecords = normalizedFilter
    ? records.filter((record) =>
        [record.symbol, record.strategy, record.reason, record.decisionId].some(
          (value) => value?.toLocaleLowerCase().includes(normalizedFilter),
        ),
      )
    : records;
  const visibleMatchingRecords = matchingRecords.slice(
    0,
    visibleRecords.length,
  );
  const dialogRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  useEffect(() => {
    const previouslyFocused = document.activeElement;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onCloseRef.current();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      if (previouslyFocused instanceof HTMLElement) previouslyFocused.focus();
    };
  }, []);
  useEffect(() => {
    dialogRef.current?.focus();
  }, [selectedRecord?.recordKey]);

  const dialog = (
    <div
      className="trade-popup-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <section
        ref={dialogRef}
        className="trade-popup auto-trader-strategy-rejection-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Durable strategy rejection audit details"
        tabIndex={-1}
      >
        <header>
          <div>
            <span>
              DECISION RECORDS · {timeRangeLabel.toUpperCase()} WINDOW
            </span>
            <h2>
              {unavailableMessage
                ? 'Cycle-scoped decision records unavailable'
                : selectedRecord
                  ? `${selectedRecord.symbol ?? 'Symbol unavailable'} · ${selectedRecord.strategy ?? 'Strategy unavailable'}`
                  : `${records.length.toLocaleString()} returned audit records`}
            </h2>
          </div>
          <button
            type="button"
            aria-label="Close rejection details"
            onClick={onClose}
          >
            ×
          </button>
        </header>
        <p className="decision-funnel-caveat">
          {unavailableMessage
            ? 'The selected cycle has no persisted boundary or audit identity mapping, so this view cannot report cycle-scoped record counts.'
            : `${audit.status === 'stale' ? 'Stale snapshot · ' : ''}${uniqueAuditIdCount(records).toLocaleString()} distinct stored audit IDs · affected distinct opportunities unavailable (phase rows are not deduplicated) · filtered to selected ${timeRangeLabel} window${audit.capped ? ' · response limit reached; total may be higher' : ''}`}
        </p>
        {unavailableMessage ? (
          <>
            <label className="decision-funnel-audit-filter">
              Filter decisions
              <input
                type="search"
                aria-label="Filter decisions"
                placeholder="Symbol, strategy, reason or ID"
                value={filter}
                onChange={(event) => setFilter(event.target.value)}
              />
            </label>
            <p role="status">{unavailableMessage}</p>
          </>
        ) : selectedRecord ? (
          <>
            <p>
              {selectedRecord.timestampMs === null
                ? 'Timestamp unavailable'
                : new Date(selectedRecord.timestampMs).toISOString()}
              {' · '}
              {selectedRecord.reason ?? 'Rejection reason unavailable'}
            </p>
            <p>
              Exact stored audit ID:{' '}
              <code>{selectedRecord.decisionId ?? 'Unavailable'}</code>
            </p>
            <OperatorTabBar
              label="Decision rejection inspector views"
              tabs={[
                { id: 'checks', label: 'Checks' },
                { id: 'timeline', label: 'Timeline' },
                { id: 'market', label: 'Market' },
                { id: 'evidence', label: 'Evidence' },
              ]}
              selectedId={selectedTab}
              onSelect={(id) => onSelectTab?.(id as StrategyRejectionAuditTab)}
            />
            {selectedTab === 'checks' && (
              <section aria-label="Recorded rejection checks">
                <h3>Observed, required and checks</h3>
                {selectedRecord.entryGate ? (
                  <pre>{JSON.stringify(selectedRecord.entryGate, null, 2)}</pre>
                ) : (
                  <p role="status">
                    Gate measurements unavailable in this record.
                  </p>
                )}
              </section>
            )}
            {selectedTab === 'timeline' && (
              <section aria-label="Recorded decision timeline">
                <h3>Recorded timeline evidence</h3>
                <ol>
                  <li>
                    {selectedRecord.timestampMs === null
                      ? 'Timestamp unavailable'
                      : new Date(selectedRecord.timestampMs).toISOString()}
                    {' · '}
                    Strategy rejection recorded
                    {selectedRecord.reason ? ' · ' + selectedRecord.reason : ''}
                  </li>
                </ol>
                <p role="status">
                  This source records the rejection event only. Signal,
                  intermediate gate, order, fill and position events are not
                  included and are not inferred.
                </p>
              </section>
            )}
            {selectedTab === 'market' && (
              <section aria-label="Decision market context">
                {selectedRecord.symbol &&
                selectedRecord.timestampMs !== null ? (
                  <TradeCandleInspector
                    sourceLabel="Decision rejection audit"
                    timestampLabel="Stored audit timestamp"
                    timeViewLabel="Audit-time"
                    outcome={{
                      rowId: selectedRecord.recordKey,
                      decisionId: selectedRecord.decisionId,
                      symbol: selectedRecord.symbol,
                      decisionAt: selectedRecord.timestampMs,
                    }}
                  />
                ) : (
                  <p role="status">
                    Market candles unavailable: the stored rejection has no
                    symbol or timestamp anchor.
                  </p>
                )}
              </section>
            )}
            {selectedTab === 'evidence' && (
              <section aria-label="Decision evidence provenance">
                <h3>Stored evidence and coverage</h3>
                <dl>
                  <dt>Source</dt>
                  <dd>AutoTrader durable strategy-rejection audit</dd>
                  <dt>Stored audit ID</dt>
                  <dd>{selectedRecord.decisionId ?? 'Unavailable'}</dd>
                  <dt>Symbol</dt>
                  <dd>{selectedRecord.symbol ?? 'Unavailable'}</dd>
                  <dt>Strategy</dt>
                  <dd>{selectedRecord.strategy ?? 'Unavailable'}</dd>
                  <dt>Event timestamp</dt>
                  <dd>
                    {selectedRecord.timestampMs === null
                      ? 'Unavailable'
                      : new Date(selectedRecord.timestampMs).toISOString()}
                  </dd>
                  <dt>Gate evidence</dt>
                  <dd>
                    {selectedRecord.entryGate
                      ? 'Recorded'
                      : 'Unavailable · no entry-gate payload on this record'}
                  </dd>
                  <dt>Retention</dt>
                  <dd>
                    Filtered to the selected {timeRangeLabel} window
                    {audit.capped
                      ? ' · response limit reached; additional matching records may be omitted'
                      : ''}
                  </dd>
                </dl>
                <p role="status">
                  This record does not provide profile/configuration version,
                  audit acknowledgement, linked order/fill/fee/position IDs or
                  raw-evidence URL. Those fields are unavailable, not inferred.
                </p>
              </section>
            )}
            <button type="button" onClick={onBackToRecords}>
              Back to rejection records
            </button>
          </>
        ) : (
          <>
            <label className="decision-funnel-audit-filter">
              Filter decisions
              <input
                type="search"
                aria-label="Filter decisions"
                placeholder="Symbol, strategy, reason or ID"
                value={filter}
                onChange={(event) => setFilter(event.target.value)}
              />
            </label>
            <p>
              Showing {visibleMatchingRecords.length.toLocaleString()} of{' '}
              {matchingRecords.length.toLocaleString()} returned records.
            </p>
            <CompactTable
              label={`Strategy rejection decision records for ${timeRangeLabel}`}
            >
              <thead>
                <tr>
                  <th scope="col">Timestamp (UTC)</th>
                  <th scope="col">Symbol</th>
                  <th scope="col">Strategy</th>
                  <th scope="col">Reported rejection reason</th>
                  <th scope="col">Audit record</th>
                </tr>
              </thead>
              <tbody>
                {visibleMatchingRecords.map((record) => (
                  <StrategyRejectionAuditRow
                    key={record.recordKey}
                    record={record}
                    selected={false}
                    onSelect={onSelectRecord}
                  />
                ))}
              </tbody>
            </CompactTable>
            {matchingRecords.length === 0 && (
              <p role="status">No decisions match this filter.</p>
            )}
            {visibleMatchingRecords.length < matchingRecords.length && (
              <p>
                <button type="button" onClick={onLoadMore}>
                  Show next{' '}
                  {Math.min(
                    STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
                    matchingRecords.length - visibleMatchingRecords.length,
                  ).toLocaleString()}{' '}
                  records
                </button>
              </p>
            )}
          </>
        )}
      </section>
    </div>
  );
  return typeof document === 'undefined'
    ? dialog
    : createPortal(dialog, document.body);
}

function uniqueAuditIdCount(records: readonly StrategyRejectionAuditRecord[]) {
  return new Set(
    records
      .map((record) => record.decisionId)
      .filter((decisionId): decisionId is string => decisionId !== null),
  ).size;
}

function StrategyRejectionAuditRow({
  record,
  selected,
  onSelect,
}: {
  record: StrategyRejectionAuditRecord;
  selected: boolean;
  onSelect?: (recordKey: string) => void;
}) {
  return (
    <tr>
      <td>
        {record.timestampMs === null
          ? 'Unavailable'
          : new Date(record.timestampMs).toISOString()}
      </td>
      <td>{record.symbol ?? 'Unavailable'}</td>
      <td>{record.strategy ?? 'Unavailable'}</td>
      <td>{record.reason ?? 'Unavailable'}</td>
      <td>
        <button
          type="button"
          aria-label={`Inspect audit record ${record.decisionId ?? 'unavailable'}`}
          aria-pressed={selected}
          onClick={() => onSelect?.(record.recordKey)}
        >
          {record.decisionId ? compactDecisionId(record.decisionId) : 'Inspect'}
        </button>
      </td>
    </tr>
  );
}

function compactDecisionId(value: string): string {
  return value.length > 22 ? `${value.slice(0, 11)}…${value.slice(-8)}` : value;
}

function DownstreamRuntimeSection({
  sourceMode,
  runtime,
}: {
  sourceMode: DecisionFunnelViewState['sourceMode'];
  runtime: DownstreamRuntimeSummary;
}) {
  const count = (value: number | null | undefined) =>
    typeof value === 'number' && Number.isFinite(value)
      ? value.toLocaleString()
      : '—';
  const returnedOrderCount = (value: number) =>
    runtime.autoTraderReturnedOrders.status === 'available'
      ? count(value)
      : runtime.autoTraderReturnedOrders.status === 'stale'
        ? `Stale · ${count(value)}`
        : runtime.autoTraderReturnedOrders.status === 'unknown'
          ? `Freshness unknown · ${count(value)}`
          : '—';
  const rangeLabel =
    runtime.autoTraderReturnedOrders.selectedRange === 'latest'
      ? 'Latest returned rows (no time bound)'
      : `Selected range: ${runtime.autoTraderReturnedOrders.selectedRange}`;
  const timestampLabel = (value: number | null) =>
    value !== null && Number.isFinite(value)
      ? new Date(value).toLocaleString()
      : '—';

  return (
    <section
      className="decision-funnel-downstream"
      aria-label="Downstream runtime source snapshots"
    >
      <h3>Downstream runtime · separate source populations</h3>
      <p className="decision-funnel-caveat">
        Counts are shown within their source populations. No stage conversion,
        reconciliation, or Learning acceptance totals are inferred.
      </p>
      {sourceMode === 'scout' ? (
        <>
          <section aria-label="Strategy Scout worker outcomes">
            <h4>Strategy Scout · /outcomes</h4>
            <p>
              This endpoint is queried from local midnight for the selected
              local day. All and live source summaries are separate; these are
              not Decision Funnel stage totals.
            </p>
            <OperatorKeyValueList
              label="Strategy Scout outcomes source counts"
              rows={[
                {
                  label: 'All-source outcomes',
                  value: count(runtime.scoutWorkerOutcomes.all?.total),
                },
                {
                  label: 'All-source open',
                  value: count(runtime.scoutWorkerOutcomes.all?.open),
                },
                {
                  label: 'All-source resolved',
                  value: count(runtime.scoutWorkerOutcomes.all?.resolved),
                },
                {
                  label: 'Live-source outcomes',
                  value: count(runtime.scoutWorkerOutcomes.live?.total),
                },
                {
                  label: 'Live-source open',
                  value: count(runtime.scoutWorkerOutcomes.live?.open),
                },
                {
                  label: 'Live-source resolved',
                  value: count(runtime.scoutWorkerOutcomes.live?.resolved),
                },
                {
                  label: 'Coverage',
                  value: runtime.scoutWorkerOutcomes.coverage?.status ?? '—',
                },
                {
                  label: 'Freshness',
                  value: runtime.scoutWorkerOutcomes.freshness,
                },
              ]}
            />
            {!runtime.scoutWorkerOutcomes.available && (
              <p role="status">
                {runtime.scoutWorkerOutcomes.unavailableReason}
              </p>
            )}
            {runtime.scoutWorkerOutcomes.stale && (
              <p role="status">{runtime.scoutWorkerOutcomes.freshness}</p>
            )}
            {runtime.scoutWorkerOutcomes.coverage?.complete === false && (
              <p role="status">
                Partial worker coverage. Missing workers:{' '}
                {runtime.scoutWorkerOutcomes.workerErrors
                  .map((worker) => worker.strategy)
                  .join(', ') || 'not enumerated by the response'}
                .
              </p>
            )}
          </section>
          <section aria-label="Learning Scout status">
            <h4>Learning · /status</h4>
            <OperatorKeyValueList
              label="Learning Scout status source fields"
              rows={[
                {
                  label: 'Active samples',
                  value: count(runtime.learningScoutStatus.activeSamples),
                },
                {
                  label: 'Learning samples',
                  value: count(runtime.learningScoutStatus.learningSamples),
                },
                {
                  label: 'Win rate (reported)',
                  value: count(runtime.learningScoutStatus.winRate),
                },
                {
                  label: 'Realized P&L (reported USD)',
                  value: count(runtime.learningScoutStatus.realizedPnlUsd),
                },
                {
                  label: 'Freshness',
                  value: runtime.learningScoutStatus.freshness,
                },
                {
                  label: 'Snapshot state',
                  value: runtime.learningScoutStatus.available
                    ? runtime.learningScoutStatus.stale
                      ? 'Stale or refresh in progress'
                      : 'Available; timestamp not supplied'
                    : 'Unavailable',
                },
              ]}
            />
            {runtime.learningScoutStatus.stale && (
              <p role="status">{runtime.learningScoutStatus.freshness}</p>
            )}
            {!runtime.learningScoutStatus.available && (
              <p role="status">
                {runtime.learningScoutStatus.unavailableReason}
              </p>
            )}
          </section>
          <p role="status">
            No typed React response mapping is currently available here for
            Strategy /status or /scout-lifecycle/state, AutoTrader
            /internal/learning-feedback-queues, or Learning /summary. Those
            lifecycle populations remain unavailable; no counts are inferred
            from outcomes or retired Insights quality summaries.
          </p>
        </>
      ) : (
        <>
          <section aria-label="AutoTrader activity downstream counts">
            <h4>AutoTrader activity</h4>
            <OperatorKeyValueList
              label="AutoTrader activity counts"
              rows={[
                {
                  label: 'Open symbols',
                  value: count(runtime.autoTraderActivity.openSymbolCount),
                },
                {
                  label: 'Closed outcomes · wins / losses / flat',
                  value: runtime.autoTraderActivity.closedOutcomeCounts
                    ? `${count(runtime.autoTraderActivity.closedOutcomeCounts.wins)} / ${count(runtime.autoTraderActivity.closedOutcomeCounts.losses)} / ${count(runtime.autoTraderActivity.closedOutcomeCounts.flat)}`
                    : '—',
                },
                {
                  label: 'Freshness',
                  value: runtime.autoTraderActivity.freshness,
                },
                {
                  label: 'History truncation',
                  value: runtime.autoTraderActivity.truncation,
                },
              ]}
            />
            {runtime.autoTraderActivity.openSymbolUnavailableReason && (
              <p role="status">
                {runtime.autoTraderActivity.openSymbolUnavailableReason}
              </p>
            )}
            {runtime.autoTraderActivity.closedOutcomeUnavailableReason && (
              <p role="status">
                {runtime.autoTraderActivity.closedOutcomeUnavailableReason}
              </p>
            )}
          </section>
          <section aria-label="AutoTrader activity returned order rows">
            <h4>AutoTrader activity · returned order rows</h4>
            <p>
              Separate from entry-cycle reports. Only purpose=signal rows are
              shown as entry orders; protective and other purposes stay
              separate.
            </p>
            <OperatorKeyValueList
              label="AutoTrader returned activity order counts"
              rows={[
                {
                  label: 'Selected order-row window',
                  value: rangeLabel,
                },
                {
                  label: 'Rows returned by activity endpoint',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.returnedRowCount,
                  ),
                },
                {
                  label: 'Rows in selected range',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.selectedRangeRowCount,
                  ),
                },
                {
                  label: 'Signal-purpose order rows',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.signalOrderRowCount,
                  ),
                },
                {
                  label: 'Signal-purpose filled orders',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.signalFilledOrderCount,
                  ),
                },
                {
                  label: 'Signal-purpose partial fills',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders
                      .signalPartialFillOrderCount,
                  ),
                },
                {
                  label: 'Signal-purpose terminal unfilled',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders
                      .signalTerminalUnfilledOrderCount,
                  ),
                },
                {
                  label:
                    'Rolling 24h signal orders · rows / filled / terminal unfilled',
                  value: `${returnedOrderCount(runtime.autoTraderReturnedOrders.rolling24h.signalOrderRowCount)} / ${returnedOrderCount(runtime.autoTraderReturnedOrders.rolling24h.signalFilledOrderCount)} / ${returnedOrderCount(runtime.autoTraderReturnedOrders.rolling24h.signalTerminalUnfilledOrderCount)}`,
                },
                {
                  label: 'Signal-purpose pending / unknown',
                  value: `${returnedOrderCount(runtime.autoTraderReturnedOrders.signalPendingOrderCount)} / ${returnedOrderCount(runtime.autoTraderReturnedOrders.signalUnknownOutcomeCount)}`,
                },
                {
                  label: 'Other-purpose order rows',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.otherPurposeRowCount,
                  ),
                },
                {
                  label: 'Order rows with unknown purpose',
                  value: returnedOrderCount(
                    runtime.autoTraderReturnedOrders.unknownPurposeRowCount,
                  ),
                },
                {
                  label: 'Other-purpose breakdown',
                  value:
                    runtime.autoTraderReturnedOrders.otherPurposeCounts
                      .map(({ purpose, count: rows }) => `${purpose}: ${rows}`)
                      .join(' · ') || '—',
                },
                {
                  label: 'Oldest returned order timestamp',
                  value: timestampLabel(
                    runtime.autoTraderReturnedOrders.oldestReturnedTimestampMs,
                  ),
                },
                {
                  label: 'Oldest selected-range order timestamp',
                  value: timestampLabel(
                    runtime.autoTraderReturnedOrders.oldestSelectedTimestampMs,
                  ),
                },
                {
                  label: 'Rows without timestamp',
                  value: count(
                    runtime.autoTraderReturnedOrders.missingTimestampRowCount,
                  ),
                },
                {
                  label: 'Row cap / coverage',
                  value:
                    'Unknown · endpoint exposes no cap or completeness metadata',
                },
                {
                  label: 'Snapshot freshness',
                  value: runtime.autoTraderReturnedOrders.freshness,
                },
              ]}
            />
          </section>
          <section aria-label="Position Management open positions">
            <h4>Position Management</h4>
            <OperatorKeyValueList
              label="Position Management open-symbol snapshot"
              rows={[
                {
                  label: 'Open symbols',
                  value: count(runtime.positionManagement.openSymbolCount),
                },
                {
                  label: 'Freshness',
                  value: runtime.positionManagement.freshness,
                },
                {
                  label: 'History truncation',
                  value: runtime.positionManagement.truncation,
                },
              ]}
            />
            {runtime.positionManagement.unavailableReason && (
              <p role="status">
                {runtime.positionManagement.unavailableReason}
              </p>
            )}
          </section>
        </>
      )}
    </section>
  );
}

function equalDecisionFunnelValue(left: unknown, right: unknown): boolean {
  if (Object.is(left, right)) return true;
  if (
    left === null ||
    right === null ||
    typeof left !== 'object' ||
    typeof right !== 'object'
  )
    return false;
  if (Array.isArray(left) !== Array.isArray(right)) return false;
  const leftRecord = left as Record<string, unknown>;
  const rightRecord = right as Record<string, unknown>;
  const leftKeys = Object.keys(leftRecord);
  if (leftKeys.length !== Object.keys(rightRecord).length) return false;
  return leftKeys.every(
    (key) =>
      Object.hasOwn(rightRecord, key) &&
      equalDecisionFunnelValue(leftRecord[key], rightRecord[key]),
  );
}

export const DecisionFunnelPanel = memo(
  DecisionFunnelPanelContent,
  (previous, next) => {
    const previousProps = previous as Record<string, unknown>;
    const nextProps = next as Record<string, unknown>;
    const keys = Object.keys(previousProps);
    return (
      keys.length === Object.keys(nextProps).length &&
      keys.every((key) => {
        if (key === 'nowMs') {
          const previousTick = Math.floor(Number(previousProps[key]) / 5_000);
          const nextTick = Math.floor(Number(nextProps[key]) / 5_000);
          return previousTick === nextTick;
        }
        return equalDecisionFunnelValue(previousProps[key], nextProps[key]);
      })
    );
  },
);

export function AutoTraderDiagnostics() {
  const model = useMemo(() => new AutoTraderDiagnosticsModel(), []);
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  const state = useBehaviorSnapshot(model.state$);
  const funnelCallbacks = useMemo(
    () => ({
      onSetTab: (tab: DecisionFunnelViewState['tab']) =>
        model.setFunnelTab(tab),
      onSetDimension: (dimension: DecisionFunnelViewState['dimension']) =>
        model.setFunnelDimension(dimension),
      onSetEligibilityMode: (
        mode: DecisionFunnelViewState['eligibilityMode'],
      ) => model.setEligibilityMode(mode),
      onSetSymbolFilter: (symbol: string) => model.setSymbolFilter(symbol),
      onSetStrategyFilter: (strategy: string) =>
        model.setStrategyFilter(strategy),
      onSetProfileIdFilter: (profileId: string) =>
        model.setProfileIdFilter(profileId),
      onSetPolicyFilter: (policy: DecisionFunnelViewState['policyFilter']) =>
        model.setPolicyFilter(policy),
      onSetCycleFilter: (cycleId: string) => model.setCycleFilter(cycleId),
      onSelectStageForCycle: (cycleId: string, stage: string) =>
        model.selectFunnelStageForCycle(cycleId, stage),
      onSetSourceMode: (mode: DecisionFunnelViewState['sourceMode']) =>
        model.setFunnelSourceMode(mode),
      onSetTimeRange: (range: DecisionFunnelViewState['timeRange']) =>
        model.setFunnelTimeRange(range),
      onRefreshPersistedAutoTraderFunnel: () =>
        model.refreshPersistedAutoTraderFunnel(),
      onSelectActivityOrderFilter: (filter: ActivityOrderFilter) =>
        model.selectActivityOrderFilter(filter),
      onToggleStrategyRejectionAudit: () =>
        model.toggleStrategyRejectionAudit(),
      onLoadMoreStrategyRejectionAudit: () =>
        model.loadMoreStrategyRejectionAudit(),
      onSelectStrategyRejectionAuditRecord: (recordKey: string) =>
        model.selectStrategyRejectionAuditRecord(recordKey),
      onSetStrategyRejectionAuditTab: (tab: StrategyRejectionAuditTab) =>
        model.setStrategyRejectionAuditTab(tab),
      onCloseStrategyRejectionAudit: () => model.closeStrategyRejectionAudit(),
      onSetScoutFunnelDetailSource: (
        source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
      ) => model.setScoutFunnelDetailSource(source),
      onSetScoutFunnelPage: (page: number) => model.setScoutFunnelPage(page),
      onSelectScoutFunnelPopulation: (
        strategy: string,
        source: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
      ) => model.selectScoutFunnelPopulation(strategy, source),
      onRefreshScoutFunnel: () => model.refreshScoutFunnel(),
    }),
    [model],
  );
  const nowMs = state.nowMs;
  const {
    diagnosticRows: gridRows,
    symbolGroupCount,
    funnelHistory,
    funnelView,
  } = state;
  const entryDiagnostic = state.latestEntryDiagnostic;
  const diagnosticRetention = state.entryDiagnosticHistoryRetention;
  const diagnosticRetentionLabel = diagnosticRetention
    ? diagnosticRetention.basis === 'bounded_cycle_count'
      ? `bounded cycle count · maximum ${diagnosticRetention.maximumCycles}, observed ${diagnosticRetention.observedCycles}; no time-window guarantee`
      : `${diagnosticRetention.basis} · ${diagnosticRetention.observedCycles} observed cycles`
    : 'retention window unavailable';
  const workerResults = state.latestSymbolEntryResults
    .slice()
    .sort(
      (left, right) => (right.timestamp_ms ?? 0) - (left.timestamp_ms ?? 0),
    );
  const entryFreshness = entryDiagnostic
    ? entryDiagnosticFreshness(entryDiagnostic.timestampMs, nowMs)
    : null;
  const primaryGates = state.gateHits
    .slice()
    .sort((a, b) => b.count - a.count)
    .slice(0, 5);
  const strategyColumns = useMemo<ColDef<StrategyDiagnosticRow>[]>(
    () => [
      { field: 'symbol', headerName: 'Symbol', minWidth: 110, flex: 0.7 },
      {
        field: 'close',
        headerName: 'Daily close',
        minWidth: 110,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? value.toPrecision(8) : '—',
      },
      {
        field: 'primary_rule',
        headerName: 'Primary rule',
        minWidth: 150,
        flex: 1,
      },
      {
        field: 'primary_level',
        headerName: 'Primary level',
        minWidth: 110,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && value > 0 ? value.toPrecision(8) : '—',
      },
      {
        field: 'primary_distance_percent',
        headerName: 'Distance to primary',
        minWidth: 150,
        valueFormatter: ({ value, data }) =>
          typeof value === 'number'
            ? `${Math.abs(value).toFixed(2)} ${data?.primary_distance_unit ?? '%'} ${value >= 0 ? 'above' : 'below'}`
            : '—',
      },
      {
        field: 'secondary_rule',
        headerName: 'Secondary rule',
        minWidth: 140,
        valueFormatter: ({ value }) => value ?? '—',
      },
      {
        field: 'secondary_level',
        headerName: 'Secondary level',
        minWidth: 115,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? value.toPrecision(8) : '—',
      },
      {
        field: 'secondary_distance_percent',
        headerName: 'Distance to secondary',
        minWidth: 165,
        valueFormatter: ({ value }) =>
          typeof value === 'number'
            ? Math.abs(value).toFixed(2) +
              '% ' +
              (value >= 0 ? 'above' : 'below')
            : '—',
      },
      {
        field: 'signal_active',
        headerName: 'Signal',
        minWidth: 95,
        valueFormatter: ({ value }) => (value ? 'Active' : 'No signal'),
      },
    ],
    [],
  );
  const symbolColumns = useMemo<ColDef<DiagnosticsRow>[]>(
    () => [
      {
        field: 'symbol',
        headerName: 'Symbol',
        minWidth: 120,
        flex: 1,
        sort: 'asc',
        sortIndex: 0,
        comparator: (a, b, left, right) => {
          const bySymbol = String(a ?? '').localeCompare(String(b ?? ''));
          if (bySymbol) return bySymbol;
          const leftRow = left.data;
          const rightRow = right.data;
          if (!leftRow || !rightRow) return 0;
          const byDirection = leftRow.direction.localeCompare(
            rightRow.direction,
          );
          if (byDirection) return byDirection;
          if (leftRow.kind !== rightRow.kind)
            return leftRow.kind === 'symbol' ? -1 : 1;
          return leftRow.kind === 'gate' && rightRow.kind === 'gate'
            ? leftRow.gate.localeCompare(rightRow.gate)
            : 0;
        },
        cellRenderer: (params: ICellRendererParams<DiagnosticsRow>) =>
          params.data?.kind === 'symbol' ? params.value : '',
      },
      {
        field: 'direction',
        headerName: 'Direction',
        minWidth: 100,
        valueFormatter: ({ value, data }) =>
          data?.kind === 'symbol' ? String(value ?? '').toUpperCase() : '',
      },
      {
        field: 'distance',
        headerName: 'Distance to pass',
        minWidth: 145,
        valueFormatter: ({ value, data }) =>
          data?.kind !== 'symbol'
            ? ''
            : value == null
              ? 'Unavailable'
              : Number(value).toFixed(2) + ' gap',
      },
      {
        field: 'readinessScore',
        headerName: 'Readiness',
        minWidth: 110,
        valueFormatter: ({ value, data }) =>
          data?.kind === 'symbol' ? String(value ?? 0) + '/100' : '',
      },
      {
        field: 'gate',
        colId: 'gate',
        headerName: 'Gate',
        minWidth: 170,
        sortable: false,
        filter: false,
        cellRenderer: GateColumnCell,
        cellRendererParams: {
          onToggle: (symbol: string, direction: string) =>
            model.toggleGroup(symbol, direction),
        },
      },
      {
        field: 'count',
        headerName: 'Blocked',
        minWidth: 90,
        sortable: false,
        filter: false,
        valueFormatter: ({ value }) =>
          value == null ? '' : Number(value).toLocaleString(),
      },
      {
        field: 'detail',
        headerName: 'Latest detail',
        minWidth: 280,
        flex: 2,
        sortable: false,
        filter: false,
        tooltipField: 'detail',
        cellClass: 'auto-trader-nested-detail',
        wrapText: true,
        autoHeight: true,
      },
    ],
    [],
  );

  return (
    <section
      className="feed-section auto-trader-diagnostics"
      aria-label="Auto Trader diagnostics"
    >
      <FeedToolbar title="Auto Trader diagnostics" />
      <div className="auto-trader-diagnostics-content">
        <DecisionFunnelPanel
          {...funnelCallbacks}
          cycles={funnelHistory}
          availableFromApiCount={state.availableFromApiCount}
          displayedCycleCount={state.displayedCycleCount}
          nowMs={nowMs}
          viewState={funnelView}
          historyRetention={state.entryDiagnosticHistoryRetention}
          downstreamRuntime={state.downstreamRuntime}
          autoTraderStatusRefreshError={state.autoTraderStatusRefreshError}
          persistedAutoTraderFunnel={state.persistedAutoTraderFunnel}
          learningEvidenceGains={state.learningEvidenceGains}
          persistedDecisionAuditLossWatermark={
            state.persistedDecisionAuditLossWatermark
          }
          selectedActivityOrderFilter={state.selectedActivityOrderFilter}
          strategyRejectionAudit={state.strategyRejectionAudit}
          strategyRejectionAuditExpanded={state.strategyRejectionAuditExpanded}
          strategyRejectionAuditVisibleLimit={
            state.strategyRejectionAuditVisibleLimit
          }
          selectedStrategyRejectionAuditRecord={
            state.selectedStrategyRejectionAuditRecord
          }
          strategyRejectionAuditTab={state.strategyRejectionAuditTab}
          scoutDecisionFunnel={state.scoutDecisionFunnel}
          decisionExplorer={state.decisionExplorer}
          onRefreshDecisionExplorer={(filters) =>
            model.refreshDecisionExplorer(filters)
          }
          onLoadMoreDecisionExplorer={() => model.loadMoreDecisionExplorer()}
          onSelectDecisionExplorerRow={(rowId) =>
            model.selectDecisionExplorerRow(rowId)
          }
          onSetCustomRange={(fromMs, toMs) =>
            model.setFunnelCustomRange(fromMs, toMs)
          }
        />
        <details className="auto-trader-diagnostics-block">
          <summary className="auto-trader-diagnostics-heading">
            <strong>Additional diagnostics and lineage</strong>
            <span>Worker decisions · cycle history · strategy checks</span>
          </summary>
          <div className="auto-trader-diagnostics-details">
            <section
              className="auto-trader-diagnostics-block"
              aria-label="Latest entry outcome"
              aria-live="polite"
            >
              <div className="auto-trader-diagnostics-heading">
                <strong>Latest entry outcome</strong>
                {entryDiagnostic && entryFreshness && (
                  <span
                    role={entryFreshness.stale ? 'alert' : undefined}
                    aria-label={`Diagnostic freshness: ${entryFreshness.label}`}
                  >
                    {entryFreshness.label}
                  </span>
                )}
              </div>
              {entryDiagnostic ? (
                <>
                  <h3>{entryOutcomeLabel(entryDiagnostic.outcome)}</h3>
                  <p className="auto-trader-diagnostics-note">
                    <strong>Primary blocker: </strong>
                    {entryDiagnostic.primaryBlocker || 'None reported'}
                    {entryDiagnostic.primaryGateId
                      ? ` · Gate: ${entryDiagnostic.primaryGateId}`
                      : ''}
                  </p>
                  {entryDiagnostic.detail &&
                    entryDiagnostic.detail !==
                      entryDiagnostic.primaryBlocker && (
                      <p className="auto-trader-diagnostics-note">
                        <strong>Cycle detail: </strong>
                        {entryDiagnostic.detail}
                      </p>
                    )}
                  <dl className="auto-trader-entry-funnel">
                    <div>
                      <dt>Signals</dt>
                      <dd>{entryDiagnostic.rawSignalCount}</dd>
                    </div>
                    <div>
                      <dt>Allowed</dt>
                      <dd>{entryDiagnostic.allowedSignalCount}</dd>
                    </div>
                    <div>
                      <dt>Strategy candidates</dt>
                      <dd>{entryDiagnostic.strategyCandidateCount}</dd>
                    </div>
                    <div>
                      <dt>Fresh directional</dt>
                      <dd>
                        {entryDiagnostic.freshDirectionalCandidateCount ?? '—'}
                      </dd>
                    </div>
                    <div>
                      <dt>Stale</dt>
                      <dd>{entryDiagnostic.staleCandidateCount ?? '—'}</dd>
                    </div>
                    <div>
                      <dt>Non directional</dt>
                      <dd>
                        {entryDiagnostic.nonDirectionalCandidateCount ?? '—'}
                      </dd>
                    </div>
                    <div>
                      <dt>Position blocked</dt>
                      <dd>
                        {entryDiagnostic.positionBlockedCandidateCount ?? '—'}
                      </dd>
                    </div>
                    <div>
                      <dt>Strategy rejected</dt>
                      <dd>
                        {entryDiagnostic.strategyRejectedCandidateCount ?? '—'}
                      </dd>
                    </div>
                    <div>
                      <dt>Walk-forward field present</dt>
                      <dd>
                        {entryDiagnostic.evidencePresentCandidateCount ?? '—'}
                      </dd>
                    </div>
                    <div>
                      <dt>Eligible candidates (producer measured)</dt>
                      <dd>
                        {entryDiagnostic.eligibleCandidateCount == null
                          ? `— · unmeasured; ${diagnosticRetentionLabel}`
                          : entryDiagnostic.eligibleCandidateCount.toLocaleString()}
                      </dd>
                    </div>
                    <div>
                      <dt>Rejected</dt>
                      <dd>{entryDiagnostic.rejectedCandidateCount}</dd>
                    </div>
                    <div>
                      <dt>Selected</dt>
                      <dd>{entryDiagnostic.selectedCandidateCount}</dd>
                    </div>
                    <div>
                      <dt>Order attempts</dt>
                      <dd>{entryDiagnostic.orderAttemptCount}</dd>
                    </div>
                    <div>
                      <dt>Orders submitted</dt>
                      <dd>{entryDiagnostic.submittedOrderCount}</dd>
                    </div>
                    <div>
                      <dt>Trade fill</dt>
                      <dd>
                        {entryDiagnostic.fillConfirmed
                          ? 'Confirmed'
                          : 'Not confirmed'}
                      </dd>
                    </div>
                  </dl>
                  {(entryDiagnostic.gateCounts?.length ?? 0) > 0 && (
                    <p className="auto-trader-diagnostics-note">
                      <strong>Gate counts this cycle: </strong>
                      {entryDiagnostic
                        .gateCounts!.map(
                          ({ gate, count }) => `${gate} (${count})`,
                        )
                        .join(' · ')}
                    </p>
                  )}
                  {(entryDiagnostic.candidateGateCounts?.length ?? 0) > 0 && (
                    <ul className="auto-trader-gate-list">
                      {entryDiagnostic.candidateGateCounts!.map((item) => (
                        <li
                          key={`${item.gateId}:${item.symbol}:${item.strategy ?? ''}`}
                        >
                          <span>
                            {item.gateId} · {item.symbol}
                            {item.strategy ? ` · ${item.strategy}` : ''}
                          </span>
                          <strong>
                            {item.count} candidate{item.count === 1 ? '' : 's'}
                          </strong>
                        </li>
                      ))}
                    </ul>
                  )}
                  {(entryDiagnostic.candidateDetails?.length ?? 0) > 0 && (
                    <details className="auto-trader-diagnostics-block">
                      <summary className="auto-trader-diagnostics-heading">
                        <strong>Candidate checks</strong>
                        <span>
                          {entryDiagnostic.candidateDetails!.length} candidates
                        </span>
                      </summary>
                      <ul className="auto-trader-gate-list">
                        {entryDiagnostic.candidateDetails!.map(
                          (candidate, index) => (
                            <li
                              key={`${candidate.decisionId}:${candidate.strategy ?? ''}:${candidate.symbol}:${candidate.profileId ?? ''}:${index}`}
                            >
                              <span>
                                <strong>
                                  {candidate.strategy ?? 'Unattributed'}
                                </strong>
                                {' · '}
                                {candidate.symbol}
                                {candidate.profileId
                                  ? ` · profile ${candidate.profileId}`
                                  : ''}
                                {candidate.workerEventId
                                  ? ` · event ${candidate.workerEventId}`
                                  : ''}
                              </span>
                              <strong>
                                {candidate.reasons.length
                                  ? candidate.reasons.join('; ')
                                  : 'No preparation-stage threshold failure'}
                              </strong>
                              <pre>
                                {JSON.stringify(
                                  {
                                    observed: candidate.observed,
                                    required: candidate.required,
                                    checks: candidate.checks,
                                    measurements: candidate.measurements ?? [],
                                    evidenceContract:
                                      candidate.evidenceContract,
                                  },
                                  null,
                                  2,
                                )}
                              </pre>
                            </li>
                          ),
                        )}
                      </ul>
                    </details>
                  )}
                  <p className="auto-trader-diagnostics-note">
                    Cycle {entryDiagnostic.cycleId} ·{' '}
                    {new Date(entryDiagnostic.timestampMs).toLocaleString()}
                  </p>
                </>
              ) : (
                <p className="auto-trader-diagnostics-empty" role="status">
                  {state.loading
                    ? 'Loading entry diagnostics…'
                    : state.latestSignalDiagnostic
                      ? `No entry cycle was reached. Latest signal blocker: ${state.latestSignalDiagnostic}`
                      : 'Diagnostics unavailable: no entry-cycle report has been recorded yet.'}
                </p>
              )}
              {state.entryDiagnosticHistory.length > 1 && (
                <details className="auto-trader-diagnostics-block">
                  <summary className="auto-trader-diagnostics-heading">
                    <strong>Recent entry cycles</strong>
                    <span>{state.entryDiagnosticHistory.length} retained</span>
                  </summary>
                  <ol>
                    {state.entryDiagnosticHistory
                      .slice(-10)
                      .reverse()
                      .map((cycle, index) => (
                        <li
                          key={`${cycle.cycleId}:${cycle.timestampMs}:${index}`}
                        >
                          <strong>{entryOutcomeLabel(cycle.outcome)}</strong>
                          {' · '}
                          {new Date(cycle.timestampMs).toLocaleString()}
                          {cycle.primaryBlocker
                            ? ` · ${cycle.primaryBlocker}`
                            : ''}
                        </li>
                      ))}
                  </ol>
                </details>
              )}
              <details className="auto-trader-diagnostics-block">
                <summary className="auto-trader-diagnostics-heading">
                  <strong>Worker profile decisions and skips</strong>
                  <span>{workerResults.length} rows</span>
                </summary>
                {workerResults.length ? (
                  <ul className="auto-trader-gate-list">
                    {workerResults.slice(0, 30).map((result, index) => (
                      <li
                        key={`${result.strategy}:${result.symbol}:${result.profile_id ?? 'unscoped'}:${result.event_id ?? ''}:${result.timestamp_ms ?? 0}:${index}`}
                      >
                        <span>
                          <strong>{result.strategy}</strong> · {result.symbol}
                          {result.profile_id
                            ? ` · profile ${result.profile_id}`
                            : ''}
                          {result.event_id ? ` · event ${result.event_id}` : ''}
                          {result.timestamp_ms
                            ? ` · ${entryDiagnosticFreshness(result.timestamp_ms, nowMs).label}`
                            : ' · no report received'}
                        </span>
                        <strong>
                          {result.decision ?? 'Skipped'} · {result.reason}
                        </strong>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p className="auto-trader-diagnostics-empty" role="status">
                    Worker diagnostics unavailable: no profile decision or skip
                    report has been received.
                  </p>
                )}
              </details>
              <div className="auto-trader-diagnostics-heading">
                <strong>Most frequent blocked gates</strong>
              </div>
              {primaryGates.length ? (
                <ul className="auto-trader-gate-list">
                  {primaryGates.map((item) => (
                    <li key={item.gate}>
                      <span>{item.gate}</span>
                      <strong>{item.count.toLocaleString()} scans</strong>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="auto-trader-diagnostics-empty">
                  No blocked gates are recorded in the current diagnostic
                  window.
                </p>
              )}
            </section>
            <p className="auto-trader-diagnostics-note">
              Gate hit counts are blocked decision scans since the current UTC
              day began; each gate is counted at most once per scan, even when
              several candidates failed it. Counts reset after a submitted trade
              or at UTC day rollover. Readiness is a ranking index: numeric
              blockers add their normalized gap (at least 0.05), and qualitative
              blockers add one unit. A submitted entry is 100/100 after passing
              the gates. Distance separately shows the largest normalized
              numeric shortfall.
            </p>
            <details className="auto-trader-diagnostics-block auto-trader-gate-hits">
              <summary className="auto-trader-diagnostics-heading">
                <strong>Gate hits</strong>
                <span>{state.decisionsSinceTrade.toLocaleString()} scans</span>
              </summary>
              {state.gateHits.length > 0 ? (
                <ul className="auto-trader-gate-list">
                  {state.gateHits
                    .slice()
                    .sort((a, b) => b.count - a.count)
                    .map((item) => (
                      <li key={item.gate}>
                        <span>{item.gate}</span>
                        <strong>{item.count.toLocaleString()} scans</strong>
                      </li>
                    ))}
                </ul>
              ) : (
                <p className="auto-trader-diagnostics-empty">
                  {state.loading
                    ? 'Loading current gate counts…'
                    : 'No blocked gates recorded for this running session.'}
                </p>
              )}
            </details>

            <section
              className="auto-trader-diagnostics-block"
              aria-label="Daily strategy decisions"
            >
              <div className="auto-trader-diagnostics-heading">
                <strong>Daily strategy diagnostics</strong>
                <span>
                  {
                    state.strategyDiagnostics.filter((item) =>
                      state.strategies.includes(item.strategy),
                    ).length
                  }{' '}
                  enabled strategies
                </span>
              </div>
              {state.strategyDiagnostics.filter((item) =>
                state.strategies.includes(item.strategy),
              ).length > 0 ? (
                state.strategyDiagnostics
                  .filter((item) => state.strategies.includes(item.strategy))
                  .map((diagnostic) => (
                    <section
                      key={diagnostic.strategy}
                      className="auto-trader-strategy-diagnostic"
                    >
                      <div className="auto-trader-diagnostics-heading">
                        <strong>{diagnostic.strategy}</strong>
                        <span>
                          Evaluated{' '}
                          {new Date(diagnostic.as_of_ms).toLocaleString()}
                        </span>
                      </div>
                      <p className="auto-trader-diagnostics-note">
                        {diagnostic.btc_gate_required
                          ? 'BTC ' +
                            diagnostic.btc_window_days +
                            '-day SMA gate: ' +
                            (diagnostic.btc_gate_passed ? 'pass' : 'blocked') +
                            ' · BTC close ' +
                            diagnostic.btc_close?.toPrecision(8) +
                            ' vs SMA ' +
                            diagnostic.btc_sma?.toPrecision(8) +
                            ' · ' +
                            Math.abs(
                              diagnostic.btc_distance_percent ?? 0,
                            ).toFixed(2) +
                            '% ' +
                            ((diagnostic.btc_distance_percent ?? 0) >= 0
                              ? 'above'
                              : 'below') +
                            '.'
                          : 'This strategy does not use a BTC regime gate.'}{' '}
                        {diagnostic.btc_gate_required ? (
                          <>
                            <BtcRegimeSourceLabel
                              diagnostic={diagnostic}
                            />{' '}
                          </>
                        ) : null}
                        Symbol distances use the evaluated symbol close against
                        each strategy threshold; negative values are below the
                        level.
                      </p>
                      <div className="data-grid-wrap auto-trader-symbol-grid">
                        <AgGridReact<StrategyDiagnosticRow>
                          animateRows={false}
                          rowData={diagnostic.symbols}
                          columnDefs={strategyColumns}
                          defaultColDef={{
                            sortable: true,
                            resizable: true,
                            filter: true,
                            minWidth: 85,
                          }}
                          theme={diagnosticsGridTheme}
                          domLayout="autoHeight"
                          rowHeight={34}
                          headerHeight={29}
                          getRowId={({ data }) => data.symbol}
                        />
                      </div>
                    </section>
                  ))
              ) : (
                <p className="auto-trader-diagnostics-empty">
                  Daily candle diagnostics for enabled strategies will appear
                  after the next successful evaluation.
                </p>
              )}
            </section>

            <section
              className="auto-trader-diagnostics-block"
              aria-label="Gate counts by symbol"
            >
              <div className="auto-trader-diagnostics-heading">
                <strong>By symbol and direction</strong>
                <span>{symbolGroupCount} groups</span>
              </div>
              {symbolGroupCount > 0 ? (
                <div className="data-grid-wrap auto-trader-symbol-grid">
                  <AgGridReact<DiagnosticsRow>
                    animateRows={false}
                    rowData={gridRows}
                    columnDefs={symbolColumns}
                    defaultColDef={{
                      sortable: true,
                      resizable: true,
                      filter: true,
                      minWidth: 85,
                      cellStyle: ({ data }) => {
                        if (data?.distance == null)
                          return {
                            backgroundColor: 'var(--surface)',
                            color: 'var(--ink)',
                          };
                        const hue = Math.round(
                          120 * (1 - Math.min(Math.max(data.distance, 0), 1)),
                        );
                        return {
                          backgroundColor: 'hsl(' + hue + ' 58% 19%)',
                          color: 'hsl(' + hue + ' 75% 83%)',
                        };
                      },
                    }}
                    theme={diagnosticsGridTheme}
                    domLayout="autoHeight"
                    rowHeight={34}
                    headerHeight={29}
                    getRowId={({ data }) =>
                      data.kind === 'symbol'
                        ? 'symbol:' + data.symbol + ':' + data.direction
                        : 'gate:' +
                          data.symbol +
                          ':' +
                          data.direction +
                          ':' +
                          data.gate
                    }
                    getRowClass={({ data }) =>
                      data?.kind === 'gate'
                        ? 'auto-trader-gate-detail-row'
                        : undefined
                    }
                  />
                </div>
              ) : (
                <p className="auto-trader-diagnostics-empty">
                  Symbol-level counts cover signal quality and freshness checks
                  plus post-selection market-data, position/cooldown, capacity,
                  order-type, and deep-book gates when a candidate was selected.
                </p>
              )}
            </section>

            <section
              className="auto-trader-diagnostics-block"
              aria-label="Latest signal gate checks"
            >
              <div className="auto-trader-diagnostics-heading">
                <strong>Latest signal check</strong>
              </div>
              {state.latestSignalDiagnostic ? (
                <pre className="auto-trader-latest-check">
                  {state.latestSignalDiagnostic}
                </pre>
              ) : (
                <p className="auto-trader-diagnostics-empty">
                  Waiting for a completed decision cycle.
                </p>
              )}
            </section>

            {state.lastDecisionAt > 0 && (
              <time
                className="auto-trader-diagnostics-time"
                dateTime={new Date(state.lastDecisionAt).toISOString()}
              >
                Last decision{' '}
                {new Intl.DateTimeFormat(undefined, {
                  hour: '2-digit',
                  minute: '2-digit',
                  second: '2-digit',
                }).format(state.lastDecisionAt)}{' '}
                · {state.lastDecision}
              </time>
            )}
          </div>
        </details>
      </div>
    </section>
  );
}
