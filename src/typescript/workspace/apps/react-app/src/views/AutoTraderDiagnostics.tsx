import { memo, useEffect, useMemo, useRef, useState } from 'react';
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
import {
  QeprCandleInspector,
  TradeCandleInspector,
} from './TradeCandleInspector';
import { uiReadRpc } from '../ui_read_api';
import {
  AutoTraderDiagnosticsModel,
  candidateBlockerLabel,
  candidateFunnelDisposition,
  candidateDetailsForReportedStage,
  candidateFunnelRecords,
  filterCandidateFunnelRecords,
  groupCandidateFunnelRecords,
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
  type DecisionExplorerFilters,
  type DecisionExplorerState,
  recordedGateMatches,
  decisionGateFilter,
  filterFunnelCycles,
} from '../models/AutoTraderDiagnosticsModel';
import {
  decisionStrategySelection,
  decisionStrategyUrl,
} from '../dashboard/strategy_route';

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
  if (timeRange === 'today')
    return (
      <section aria-label="Decision audit producer-loss watermark">
        <h3>Decision audit producer loss · Today</h3>
        <p role="status">
          A UTC calendar-day queue-loss watermark is not recorded by this
          source; the rolling 1h value is not substituted.
        </p>
      </section>
    );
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
  selectedStrategy,
  showAuditSummary,
  onRefresh,
}: {
  state: PersistedAutoTraderFunnelState;
  windowName: DecisionFunnelViewState['timeRange'];
  selectedStrategy: string;
  showAuditSummary: boolean;
  onRefresh: () => void;
}) {
  const qeprActivity = state.data?.qeprCompletedCandleActivity;
  const [selectedQeprItemKey, setSelectedQeprItemKey] = useState<string | null>(
    null,
  );
  const qeprDetailCloseButtonRef = useRef<HTMLButtonElement>(null);
  const qeprRowTriggerRef = useRef<HTMLButtonElement | null>(null);
  const window =
    windowName === 'latest' || windowName === 'last_cycle'
      ? undefined
      : state.data?.windows.find((row) => row.window === windowName);
  const historyWindowMs: Partial<
    Record<DecisionFunnelViewState['timeRange'], number>
  > = {
    '5m': 5 * 60_000,
    '15m': 15 * 60_000,
    '30m': 30 * 60_000,
    '1h': 60 * 60_000,
    '3h': 3 * 60 * 60_000,
    '6h': 6 * 60 * 60_000,
    '12h': 12 * 60 * 60_000,
    '24h': 24 * 60 * 60_000,
    '7d': 7 * 24 * 60 * 60_000,
  };
  const rangeEndMs = qeprActivity?.asOfMs ?? state.data?.asOfMs ?? null;
  const rangeStartMs =
    windowName === 'today' && rangeEndMs !== null
      ? Math.floor(rangeEndMs / 86_400_000) * 86_400_000
      : rangeEndMs !== null && historyWindowMs[windowName] !== undefined
        ? rangeEndMs - historyWindowMs[windowName]!
        : null;
  const selectedCandidateId = selectedStrategy.startsWith('qepr:')
    ? selectedStrategy.slice('qepr:'.length)
    : null;
  const visibleQeprItems = (qeprActivity?.items ?? []).filter((item) => {
    if (selectedStrategy !== '' && selectedCandidateId === null) return false;
    if (
      selectedCandidateId !== null &&
      item.candidateId !== selectedCandidateId
    )
      return false;
    if (
      item.evaluatedAtMs === null ||
      rangeStartMs === null ||
      rangeEndMs === null
    )
      return false;
    return (
      item.evaluatedAtMs >= rangeStartMs && item.evaluatedAtMs <= rangeEndMs
    );
  });
  const qeprItemKey = (
    item: NonNullable<typeof qeprActivity>['items'][number],
  ) =>
    `${item.candidateId}-${item.symbol ?? 'none'}-${item.timeframe ?? 'none'}-${item.observationId ?? item.sourceCandleIdentity ?? item.evaluatedAtMs ?? 'none'}`;
  const selectedQeprItem = qeprActivity?.items.find(
    (item) => qeprItemKey(item) === selectedQeprItemKey,
  );
  useEffect(() => {
    if (selectedQeprItemKey === null) return;
    const previousBodyOverflow = document.body.style.overflow;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setSelectedQeprItemKey(null);
      } else if (event.key === 'Tab') {
        event.preventDefault();
        qeprDetailCloseButtonRef.current?.focus();
      }
    };
    document.body.style.overflow = 'hidden';
    globalThis.window.addEventListener('keydown', closeOnEscape);
    qeprDetailCloseButtonRef.current?.focus();
    return () => {
      document.body.style.overflow = previousBodyOverflow;
      globalThis.window.removeEventListener('keydown', closeOnEscape);
      qeprRowTriggerRef.current?.focus();
    };
  }, [selectedQeprItemKey]);
  const populations = [
    ['Unique opportunities', window?.metrics.uniqueOpportunities],
    ['Evaluated decisions', window?.metrics.evaluatedDecisions],
    ['Order attempts', window?.metrics.orderAttempts],
    ['Accepted orders', window?.metrics.acceptedOrders],
    ['Actual fills', window?.metrics.actualFills],
  ] as const;
  const formatCount = (value: number | null | undefined) =>
    value === null || value === undefined ? '—' : value.toLocaleString();
  const supportedWindow =
    windowName === 'today' ||
    windowName === '1h' ||
    windowName === '24h' ||
    windowName === '7d';
  const strategyRejectionRate =
    window?.completeness.status === 'complete' &&
    typeof window.metrics.evaluatedDecisions === 'number' &&
    window.metrics.evaluatedDecisions > 0 &&
    typeof window.metrics.strategyRejections === 'number'
      ? (window.metrics.strategyRejections /
          window.metrics.evaluatedDecisions) *
        100
      : null;

  return (
    <>
      {window?.linkedLifecycle && (
        <section
          className="decision-pipeline-primary"
          aria-label="Decision pipeline"
        >
          <header>
            <div>
              <h2>Decision flow</h2>
              <p>
                These are different identity counts, not steps in a conserved
                funnel. A signal may evaluate against multiple strategies; gate
                failures can overlap.
              </p>
            </div>
            <span>
              {windowName === 'today' ? 'Today · UTC' : windowName}
              {' · '}as of{' '}
              {new Date(window.windowEndMs).toLocaleTimeString('en-GB', {
                timeZone: 'UTC',
                hour: '2-digit',
                minute: '2-digit',
                second: '2-digit',
                timeZoneName: 'short',
              })}
            </span>
          </header>
          <div className="decision-pipeline-flow">
            <article>
              <span>Strategy signal events</span>
              <strong>
                {window.linkedLifecycle.sourceSignalEvents.toLocaleString()}
              </strong>
              <small>unique canonical decision IDs · not raw feed ticks</small>
            </article>
            <article>
              <span>Strategy evaluations</span>
              <strong>
                {window.linkedLifecycle.strategyEvaluations.toLocaleString()}
              </strong>
              <small>distinct decision × strategy pairs</small>
            </article>
            <article className="is-blocker">
              <span>Blocked by strategy gates</span>
              <strong>
                {window.linkedLifecycle.strategyGateBlockedEvaluations.toLocaleString()}
              </strong>
              <small>distinct pairs with terminal gate failure</small>
            </article>
            <article className="is-blocker">
              <span>Execution preflight blocks</span>
              <strong>
                {window.linkedLifecycle.executionPreflightBlockedEvaluations.toLocaleString()}
              </strong>
              <small>preflight rejection identities</small>
            </article>
            <article className="is-entry">
              <span>Order attempts</span>
              <strong>{formatCount(window.metrics.orderAttempts)}</strong>
              <small>recorded submission attempts</small>
            </article>
          </div>
          <footer>
            <span>
              Positions opened / closed:{' '}
              <strong>
                {window.linkedLifecycle.positionsOpened.toLocaleString()} /{' '}
                {window.linkedLifecycle.positionsClosed.toLocaleString()}
              </strong>
            </span>
            <span>
              Allocation outcomes and raw market-data totals are not recorded in
              this source.
            </span>
            {window.completeness.sourceRecordLimitReached && (
              <span role="status">
                Source scan capped · counts are lower bounds
              </span>
            )}
          </footer>
        </section>
      )}
      {showAuditSummary && (
        <section
          className="decision-overview"
          aria-label={`${windowName} AutoTrader decision populations`}
        >
          <header className="decision-overview-heading">
            <div>
              <h2>Recorded decision populations</h2>
              <p>
                {windowName === 'last_cycle'
                  ? 'Last Cycle requires authoritative cycle boundaries.'
                  : `${windowName} · separate source populations; counts are not converted into a linear funnel.`}
              </p>
            </div>
            {(state.status === 'loading' ||
              state.status === 'stale' ||
              window?.completeness.status === 'complete' ||
              window?.completeness.status === 'partial') && (
              <span
                className={`decision-funnel-coverage-badge is-${state.status === 'stale' ? 'partial' : (window?.completeness.status ?? 'partial')}`}
                role="status"
              >
                {state.status === 'loading' && window
                  ? 'Refreshing summary'
                  : state.status === 'stale'
                    ? 'Stale summary'
                    : window?.completeness.status === 'complete'
                      ? 'Complete coverage'
                      : window?.completeness.status === 'partial'
                        ? 'Reporting incomplete'
                        : 'Loading summary'}
              </span>
            )}
          </header>
          {!window && (
            <section
              className="decision-blocker-summary"
              aria-label="Decision counts unavailable"
            >
              <h3>Recorded blockers and decisions</h3>
              <p>
                There is no population summary for this interval. Select a
                supported time window to view recorded rejection counts and
                inspect gate-level decision evidence below.
              </p>
            </section>
          )}
          {window ? (
            <>
              <div
                className="decision-blocker-summary"
                aria-label="Recorded pipeline counts and blockers"
              >
                <section
                  className="decision-flow-counts"
                  aria-label="Recorded populations"
                >
                  <h3>Recorded decision populations</h3>
                  <div className="decision-count-grid">
                    {populations.map(([label, value]) => (
                      <article key={label}>
                        <span>{label}</span>
                        <strong>{formatCount(value)}</strong>
                      </article>
                    ))}
                  </div>
                  <p>
                    These are separate source populations; counts are not linked
                    into one end-to-end cohort.
                  </p>
                </section>
                <section
                  className="decision-blocker-counts"
                  aria-label="Recorded rejection counts"
                >
                  <h3>Recorded blockers · {windowName}</h3>
                  <div className="decision-blocker-grid">
                    <article>
                      <span>Strategy rejections</span>
                      <strong>
                        {formatCount(window.metrics.strategyRejections)}
                      </strong>
                      {strategyRejectionRate !== null && (
                        <small>
                          {strategyRejectionRate.toFixed(1)}% of evaluated
                          decisions
                        </small>
                      )}
                    </article>
                    <article>
                      <span>Order rejections</span>
                      <strong>
                        {formatCount(window.metrics.orderRejections)}
                      </strong>
                      <small>
                        Order-stage rejections · not a conversion rate
                      </small>
                    </article>
                    <article>
                      <span>Actual fills</span>
                      <strong>{formatCount(window.metrics.actualFills)}</strong>
                      <small>
                        Fills are not equivalent to opened positions
                      </small>
                    </article>
                  </div>
                  <p>
                    For gate-level reasons and matching decision records, use
                    the Gate breakdown below.
                  </p>
                </section>
              </div>
              {window.linkedLifecycle && (
                <section
                  className="decision-linked-lifecycle"
                  aria-label="Identity-backed decision lifecycle"
                >
                  <h3>Identity-backed lifecycle counts</h3>
                  <p>
                    Counts use versioned decision or trade identities. Stage
                    totals are not a reconciled cohort; blocker counts may
                    overlap and are not summed into an exclusive funnel.
                  </p>
                  <div className="decision-linked-grid">
                    <article>
                      <span>Unique strategy signals</span>
                      <strong>
                        {window.linkedLifecycle.sourceSignalEvents.toLocaleString()}
                      </strong>
                    </article>
                    <article>
                      <span>Strategy evaluations</span>
                      <strong>
                        {window.linkedLifecycle.strategyEvaluations.toLocaleString()}
                      </strong>
                    </article>
                    <article className="is-blocker">
                      <span>Blocked by strategy gates</span>
                      <strong>
                        {window.linkedLifecycle.strategyGateBlockedEvaluations.toLocaleString()}
                      </strong>
                    </article>
                    <article className="is-blocker">
                      <span>Blocked at execution preflight</span>
                      <strong>
                        {window.linkedLifecycle.executionPreflightBlockedEvaluations.toLocaleString()}
                      </strong>
                    </article>
                    <article>
                      <span>Positions opened</span>
                      <strong>
                        {window.linkedLifecycle.positionsOpened.toLocaleString()}
                      </strong>
                    </article>
                    <article>
                      <span>Positions closed</span>
                      <strong>
                        {window.linkedLifecycle.positionsClosed.toLocaleString()}
                      </strong>
                    </article>
                  </div>
                  <small>
                    Raw market-data event totals, allocation blockers, and the
                    complete configured Entry/Exit gate map are not in this
                    source.
                  </small>
                  {window.completeness.sourceRecordLimitReached && (
                    <small role="status">
                      The source scan reached its record limit; these identity
                      counts are lower bounds for this window.
                    </small>
                  )}
                </section>
              )}
              {window.metrics.evaluatedDecisions === 0 && (
                <p className="decision-overview-coverage" role="alert">
                  No evaluated decisions were recorded in this window. This is
                  not a healthy or successful funnel state.
                </p>
              )}
              <p className="decision-overview-footnote">
                Strategy rejection share:{' '}
                {strategyRejectionRate === null
                  ? 'unavailable until reporting is complete'
                  : `${strategyRejectionRate.toFixed(1)}% of evaluated strategy decisions`}
                . Order-stage conversion is unavailable because order identities
                are not one verified cohort. These totals use AutoTrader audit
                events; QEPR retained completed-candle decisions above are
                separate and are not added here.
              </p>
              {window.completeness.status === 'partial' && (
                <p className="decision-overview-coverage" role="status">
                  {`Counts are lower bounds. ${window.completeness.sourceRecordLimitReached ? 'The source record cap was reached. ' : ''}${window.completeness.queueLossCount === null ? 'Queue-loss count was not returned.' : window.completeness.queueLossCount > 0 ? `${formatCount(window.completeness.queueLossCount)} queued audit events were lost or coalesced.` : 'Some source identities or records are missing.'}`}
                </p>
              )}
              {state.status === 'stale' && (
                <p className="decision-overview-coverage" role="alert">
                  Showing the last retained summary; the latest Read Service
                  refresh failed.
                </p>
              )}
              <details className="decision-overview-advanced">
                <summary>Reporting and identity detail</summary>
                <p>
                  Window (UTC): {new Date(window.windowStartMs).toISOString()} →{' '}
                  {new Date(window.windowEndMs).toISOString()}
                </p>
                <p>
                  Source record limit:{' '}
                  {window.completeness.sourceRecordLimitReached === undefined
                    ? 'not reported'
                    : window.completeness.sourceRecordLimitReached
                      ? 'reached'
                      : 'not reached'}{' '}
                  · queue loss:{' '}
                  {formatCount(window.completeness.queueLossCount)} · missing
                  opportunity IDs:{' '}
                  {formatCount(
                    window.completeness.missingOpportunityIdentityCount,
                  )}{' '}
                  · missing decision IDs:{' '}
                  {formatCount(
                    window.completeness.missingDecisionIdentityCount,
                  )}
                </p>
                <p>
                  Opportunities, decisions, orders and fills remain separate
                  identities. No cross-population conversion is inferred.
                </p>
              </details>
            </>
          ) : (
            <div
              className="decision-overview-empty"
              role={
                state.status === 'loading' && supportedWindow
                  ? 'status'
                  : 'note'
              }
            >
              <strong>
                {state.status === 'loading' && supportedWindow
                  ? 'Loading persisted AutoTrader summary…'
                  : windowName === 'last_cycle'
                    ? 'Cycle-scoped totals unavailable'
                    : supportedWindow
                      ? 'Persisted summary unavailable'
                      : 'Population totals unavailable for this interval'}
              </strong>
              <p>
                {windowName === 'last_cycle'
                  ? 'The source does not provide authoritative cycle boundaries. No rolling duration is substituted.'
                  : supportedWindow
                    ? `${state.error ? `Read Service error: ${state.error}. ` : ''}No persisted population summary is available for this interval. Use the recorded gate breakdown below to inspect observed blockers.`
                    : 'This summary endpoint provides Today, rolling 1h, 24h and 7d windows. The bounded event explorer below uses the selected interval.'}
              </p>
              {supportedWindow && state.status !== 'loading' && (
                <button type="button" onClick={onRefresh}>
                  Retry summary
                </button>
              )}
            </div>
          )}
        </section>
      )}
      <section
        className="decision-overview"
        aria-label="QEPR completed-candle evaluation evidence"
      >
        <header className="decision-overview-heading">
          <div>
            <h2>QEPR completed-candle evaluation evidence</h2>
            <p>
              Latest persisted candidate observations, separate from AutoTrader
              audit funnel populations.
            </p>
          </div>
          <span className="decision-funnel-coverage-badge" role="status">
            {qeprActivity?.status === 'available'
              ? 'Persisted evidence available'
              : qeprActivity?.status === 'incomplete'
                ? 'Evidence incomplete'
                : qeprActivity?.status === 'unavailable'
                  ? 'Evidence unavailable'
                  : 'Not supplied by Read Service'}
          </span>
        </header>
        {qeprActivity?.status === 'available' ? (
          <>
            <p>
              Active portfolio revision:{' '}
              <strong>
                {qeprActivity.activePortfolioRevisionId ?? 'Unknown'}
              </strong>
              {' · '}worker poll interval:{' '}
              {qeprActivity.workerPollIntervalMs === null
                ? 'Unknown'
                : `${qeprActivity.workerPollIntervalMs / 1000}s`}
              {' · '}1h/24h evaluation counts: unavailable (retained records are
              latest snapshots, not rolling counts).
            </p>
            {rangeStartMs === null || rangeEndMs === null ? (
              <p role="status">
                QEPR history cannot be scoped to this interval because its
                time-window bounds are unavailable.
              </p>
            ) : visibleQeprItems.length === 0 ? (
              <p role="status">
                No retained QEPR evaluations match this strategy and time
                interval.
              </p>
            ) : (
              <div className="decision-qepr-workspace">
                <div className="decision-qepr-table-scroll">
                  <table className="decision-qepr-table">
                    <caption>
                      {visibleQeprItems.length} retained QEPR evaluations in{' '}
                      {windowName}
                      {selectedCandidateId ? ` · ${selectedCandidateId}` : ''}
                      {qeprActivity.retentionLimitReached
                        ? ' · retention cap reached; older records may be missing'
                        : ''}
                    </caption>
                    <thead>
                      <tr>
                        <th scope="col">Candidate</th>
                        <th scope="col">Market</th>
                        <th scope="col">Evaluation</th>
                        <th scope="col">Entry / regime</th>
                        <th scope="col">Last evaluated</th>
                      </tr>
                    </thead>
                    <tbody>
                      {visibleQeprItems.map((item) => {
                        const key = qeprItemKey(item);
                        const failedPredicates = (item.gateEvidence ?? [])
                          .flatMap((rawGate) => {
                            if (
                              typeof rawGate !== 'object' ||
                              rawGate === null ||
                              Array.isArray(rawGate)
                            )
                              return [];
                            const results = (rawGate as Record<string, unknown>)
                              .predicateResults;
                            return Array.isArray(results) ? results : [];
                          })
                          .flatMap((rawResult) => {
                            if (
                              typeof rawResult !== 'object' ||
                              rawResult === null ||
                              Array.isArray(rawResult)
                            )
                              return [];
                            const result = rawResult as Record<string, unknown>;
                            return result.outcome === 'fail' &&
                              typeof result.predicate === 'string'
                              ? [`${result.predicate}: fail`]
                              : [];
                          });
                        const evaluatedAt =
                          item.evaluatedAtMs === null
                            ? 'Not evaluated'
                            : new Date(item.evaluatedAtMs).toLocaleString();
                        const status =
                          item.state === 'no_completed_candle_record'
                            ? 'No completed-candle record'
                            : item.eligible
                              ? 'Qualifying signal'
                              : 'Evaluated; no qualifying entry';
                        return (
                          <tr
                            key={key}
                            className={
                              selectedQeprItemKey === key
                                ? 'is-selected'
                                : undefined
                            }
                          >
                            <td>
                              <button
                                type="button"
                                className="decision-qepr-row-select"
                                aria-pressed={selectedQeprItemKey === key}
                                onClick={(event) => {
                                  qeprRowTriggerRef.current =
                                    event.currentTarget;
                                  setSelectedQeprItemKey(key);
                                }}
                              >
                                {item.candidateId}
                              </button>
                            </td>
                            <td>
                              {item.symbol ?? 'Unknown'} ·{' '}
                              {item.timeframe ?? 'Unknown'}
                            </td>
                            <td>
                              <span
                                className={`decision-qepr-status ${item.eligible ? 'is-pass' : 'is-fail'}`}
                              >
                                {status}
                              </span>
                              {failedPredicates.length > 0 && (
                                <small className="decision-qepr-failed-predicates">
                                  {failedPredicates.join(' · ')}
                                </small>
                              )}
                            </td>
                            <td>
                              {item.entryConditionsMet === undefined
                                ? 'Unknown'
                                : `${item.entryConditionsMet ? 'Pass' : 'Fail'} / ${item.regimeConditionsMet ? 'Pass' : 'Fail'}`}
                            </td>
                            <td>{evaluatedAt}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
                {selectedQeprItem &&
                  (() => {
                    const item = selectedQeprItem;
                    const humanize = (value: string) =>
                      value
                        .replace(/[_-]+/g, ' ')
                        .replace(/\b\w/g, (letter) => letter.toUpperCase());
                    const parameterSummary = (value: unknown) => {
                      if (
                        typeof value !== 'object' ||
                        value === null ||
                        Array.isArray(value)
                      )
                        return '';
                      return Object.entries(value as Record<string, unknown>)
                        .map(([key, raw]) => {
                          const parameter =
                            typeof raw === 'object' &&
                            raw !== null &&
                            !Array.isArray(raw) &&
                            'value' in raw
                              ? (raw as Record<string, unknown>).value
                              : raw;
                          const label = key.replace(/[_-]+/g, ' ');
                          if (parameter === undefined || parameter === null)
                            return null;
                          if (
                            key === 'lookback' &&
                            typeof parameter === 'number'
                          )
                            return `${parameter}-bar lookback`;
                          if (
                            key === 'baseline_lookback' &&
                            typeof parameter === 'number'
                          )
                            return `${parameter}-bar baseline`;
                          if (key === 'threshold_bps')
                            return `${String(parameter)} bps threshold`;
                          return `${label}: ${typeof parameter === 'boolean' ? (parameter ? 'yes' : 'no') : String(parameter)}`;
                        })
                        .filter((part): part is string => part !== null)
                        .join(' · ');
                    };
                    const evaluatedAt =
                      item.evaluatedAtMs === null
                        ? 'No persisted completed-candle evaluation'
                        : new Date(item.evaluatedAtMs).toISOString();
                    const evidence = (item.gateEvidence ?? []).flatMap(
                      (rawGate) => {
                        if (
                          typeof rawGate !== 'object' ||
                          rawGate === null ||
                          Array.isArray(rawGate)
                        )
                          return [];
                        const gate = rawGate as Record<string, unknown>;
                        const gateId =
                          typeof gate.gateId === 'string'
                            ? gate.gateId
                            : 'unnamed gate';
                        const results = Array.isArray(gate.predicateResults)
                          ? gate.predicateResults
                          : [];
                        const outcome =
                          typeof gate.outcome === 'string'
                            ? gate.outcome
                            : gate.observedValue === true
                              ? 'pass'
                              : gate.observedValue === false
                                ? 'fail'
                                : 'unknown';
                        const predicates = results.flatMap((rawResult) => {
                          if (
                            typeof rawResult !== 'object' ||
                            rawResult === null ||
                            Array.isArray(rawResult)
                          )
                            return [];
                          const result = rawResult as Record<string, unknown>;
                          const name =
                            typeof result.predicate === 'string'
                              ? result.predicate
                              : 'predicate';
                          const component =
                            typeof result.component === 'string'
                              ? humanize(result.component)
                              : null;
                          const resultOutcome =
                            typeof result.outcome === 'string'
                              ? result.outcome
                              : 'unknown';
                          const observed =
                            result.observedValue === undefined
                              ? 'not recorded'
                              : String(result.observedValue);
                          const params = parameterSummary(
                            result.configuredParameters,
                          );
                          return [
                            {
                              name,
                              component,
                              resultOutcome,
                              observed,
                              params,
                            },
                          ];
                        });
                        return [{ gateId, outcome, predicates }];
                      },
                    );
                    return (
                      <div
                        className="decision-qepr-backdrop"
                        role="presentation"
                        onClick={(event) => {
                          if (event.target === event.currentTarget) {
                            setSelectedQeprItemKey(null);
                          }
                        }}
                      >
                        <aside
                          className="decision-qepr-detail"
                          role="dialog"
                          aria-modal="true"
                          aria-labelledby="decision-qepr-detail-title"
                          aria-label="Selected QEPR evaluation details"
                          onClick={(event) => event.stopPropagation()}
                        >
                          <header>
                            <div>
                              <span>Selected candidate</span>
                              <h3 id="decision-qepr-detail-title">
                                {item.symbol ?? 'Candidate'} ·{' '}
                                {item.timeframe ?? 'Unknown'}
                              </h3>
                            </div>
                            <div className="decision-qepr-detail-actions">
                              <span
                                className={`decision-qepr-status ${item.eligible ? 'is-pass' : 'is-fail'}`}
                              >
                                {item.eligible
                                  ? 'Qualifying signal'
                                  : 'Evaluated; no qualifying entry'}
                              </span>
                              <button
                                ref={qeprDetailCloseButtonRef}
                                type="button"
                                aria-label="Close candidate details"
                                onClick={() => setSelectedQeprItemKey(null)}
                              >
                                ×
                              </button>
                            </div>
                          </header>
                          <section
                            className="decision-qepr-conditions"
                            aria-labelledby="decision-qepr-conditions-title"
                          >
                            <h4 id="decision-qepr-conditions-title">
                              Strategy conditions
                            </h4>
                            {evidence.length === 0 ? (
                              <p className="decision-qepr-no-evidence">
                                No predicate details were retained for this
                                observation.
                              </p>
                            ) : (
                              <ul>
                                {evidence.map((gate) => {
                                  const gateLabel = humanize(gate.gateId);
                                  return (
                                    <li key={gate.gateId}>
                                      <div className="decision-qepr-condition-heading">
                                        <strong>{gateLabel}</strong>
                                        <span data-outcome={gate.outcome}>
                                          {gate.outcome}
                                        </span>
                                      </div>
                                      {gate.predicates.length > 0 && (
                                        <ul>
                                          {gate.predicates.map(
                                            (predicate, index) => {
                                              const predicateLabel = humanize(
                                                predicate.name,
                                              );
                                              return (
                                                <li
                                                  key={`${predicate.name}-${index}`}
                                                >
                                                  <span>
                                                    {predicate.component && (
                                                      <>
                                                        <b>
                                                          {predicate.component}
                                                        </b>
                                                        {' · '}
                                                      </>
                                                    )}
                                                    {predicateLabel}
                                                    {predicate.params && (
                                                      <small>
                                                        {' · '}
                                                        {predicate.params}
                                                      </small>
                                                    )}
                                                  </span>
                                                  <strong
                                                    data-outcome={
                                                      predicate.resultOutcome
                                                    }
                                                  >
                                                    {predicate.resultOutcome}
                                                  </strong>
                                                </li>
                                              );
                                            },
                                          )}
                                        </ul>
                                      )}
                                    </li>
                                  );
                                })}
                              </ul>
                            )}
                          </section>
                          <details className="decision-qepr-more">
                            <summary>More…</summary>
                            <dl className="decision-qepr-identities">
                              <div>
                                <dt>Candidate ID</dt>
                                <dd>{item.candidateId}</dd>
                              </div>
                              <div>
                                <dt>Portfolio revision</dt>
                                <dd>{item.portfolioRevisionId ?? 'Unknown'}</dd>
                              </div>
                              <div>
                                <dt>Configuration hash</dt>
                                <dd>
                                  <code>{item.configurationHash}</code>
                                </dd>
                              </div>
                              <div>
                                <dt>Last persisted evaluation</dt>
                                <dd>{evaluatedAt}</dd>
                              </div>
                              {item.signalCloseTimeMs !== undefined && (
                                <div>
                                  <dt>Completed signal candle close</dt>
                                  <dd>
                                    {new Date(
                                      item.signalCloseTimeMs,
                                    ).toISOString()}
                                  </dd>
                                </div>
                              )}
                              {item.signalCloseTimeMs !== undefined &&
                                item.timeframe === '1d' && (
                                  <div>
                                    <dt>Next expected daily candle boundary</dt>
                                    <dd>
                                      {new Date(
                                        item.signalCloseTimeMs + 86_400_000,
                                      ).toISOString()}{' '}
                                      UTC; evaluated only after a new validated
                                      completed candle
                                    </dd>
                                  </div>
                                )}
                              {item.sourceCandleIdentity && (
                                <div>
                                  <dt>Source candle identity</dt>
                                  <dd>
                                    <code>{item.sourceCandleIdentity}</code>
                                  </dd>
                                </div>
                              )}
                            </dl>
                            <h4>Recorded predicate evidence</h4>
                            {evidence.length === 0 ? (
                              <p className="decision-qepr-no-evidence">
                                No predicate details were retained for this
                                observation.
                              </p>
                            ) : (
                              <ul className="decision-qepr-predicates">
                                {evidence.map((gate) => (
                                  <li key={gate.gateId}>
                                    <strong>
                                      {gate.gateId}: {gate.outcome}
                                    </strong>
                                    {gate.predicates.length > 0 && (
                                      <ul>
                                        {gate.predicates.map(
                                          (predicate, index) => (
                                            <li
                                              key={`${predicate.name}-${index}`}
                                            >
                                              <code>
                                                {predicate.name}:{' '}
                                                {predicate.resultOutcome}
                                              </code>{' '}
                                              <span>
                                                (observed {predicate.observed}
                                                {predicate.params
                                                  ? ` · parameters ${predicate.params}`
                                                  : ''}
                                                )
                                              </span>
                                            </li>
                                          ),
                                        )}
                                      </ul>
                                    )}
                                  </li>
                                ))}
                              </ul>
                            )}
                            <QeprCandleInspector
                              observation={{
                                rowId: qeprItemKey(item),
                                symbol: item.symbol ?? '',
                                timeframe: item.timeframe,
                                decisionAt: item.signalCloseTimeMs,
                                gateEvidence: item.gateEvidence,
                              }}
                            />
                          </details>
                        </aside>
                      </div>
                    );
                  })()}
              </div>
            )}
            <p className="decision-overview-footnote">
              {qeprActivity.retention ?? 'Retention semantics not reported'}.{' '}
              {qeprActivity.freshnessValidation ??
                'Market-data freshness validation metadata unavailable.'}{' '}
              Source fetch time is not retained, so this view cannot prove a
              fresh worker pass between changed completed-candle identities.
            </p>
          </>
        ) : (
          <p role="status">
            {qeprActivity?.reason ??
              'The Read Service did not provide a QEPR completed-candle evidence projection.'}
          </p>
        )}
      </section>
    </>
  );
}

export function gateEvidenceForScope<T>(
  scopeKey: string,
  cached: { scopeKey: string; records: readonly T[] } | null,
  currentRecords: readonly T[],
): readonly T[] {
  return cached?.scopeKey === scopeKey ? cached.records : currentRecords;
}

export type StrategyEvaluationStatusEvidence = {
  coverage: 'complete' | 'partial' | 'unknown';
  evaluationCount: number | null;
  eligibleSignalCount?: number;
  noSignalCount?: number;
  rejectedCount?: number;
  lastEvaluationAtMs?: number | null;
};

export function strategyEvaluationEvidenceLabel(
  evidence: StrategyEvaluationStatusEvidence,
): string {
  if (evidence.evaluationCount === null) {
    if (
      Number.isFinite(evidence.lastEvaluationAtMs) &&
      (evidence.lastEvaluationAtMs ?? 0) > 0
    )
      return `evaluation observed · count unavailable · last ${new Date(evidence.lastEvaluationAtMs!).toISOString()}`;
    return evidence.coverage === 'complete'
      ? 'enabled · not observed in interval'
      : 'evaluation status unknown · telemetry incomplete';
  }
  if (evidence.evaluationCount === 0) {
    return evidence.coverage === 'complete'
      ? 'enabled · not observed in interval'
      : 'evaluation status unknown · telemetry incomplete';
  }
  const prefix = evidence.coverage === 'partial' ? '≥' : '';
  const classifications = [
    evidence.eligibleSignalCount,
    evidence.noSignalCount,
    evidence.rejectedCount,
  ];
  const classified = classifications.every((count) => count !== undefined);
  const countLabel =
    evidence.coverage === 'unknown'
      ? `${evidence.evaluationCount.toLocaleString()} retained evaluations · coverage unknown`
      : `${prefix}${evidence.evaluationCount.toLocaleString()} evaluations`;
  const label = classified
    ? `${countLabel} · ${prefix}${evidence.eligibleSignalCount!.toLocaleString()} eligible signals · ${prefix}${evidence.noSignalCount!.toLocaleString()} no signal · ${prefix}${evidence.rejectedCount!.toLocaleString()} predicate rejected`
    : `${countLabel} · outcome detail unavailable`;
  const lastEvaluationAtMs = evidence.lastEvaluationAtMs;
  return Number.isFinite(lastEvaluationAtMs) && (lastEvaluationAtMs ?? 0) > 0
    ? `${label} · last ${new Date(lastEvaluationAtMs!).toISOString()}`
    : `${label} · last evaluation timestamp unavailable`;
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
  onRefreshDecisionExplorerStrategyIdentities,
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
  onRefreshDecisionExplorerStrategyIdentities?: () => void;
  onLoadMoreDecisionExplorer?: () => void;
  onSelectDecisionExplorerRow?: (rowId: string | null) => void;
  onSetCustomRange?: (fromMs: number, toMs: number) => void;
}) {
  const [decisionSearch, setDecisionSearch] = useState('');
  const [selectedGateId, setSelectedGateId] = useState<string | null>(null);
  const [selectedGateStrategyId, setSelectedGateStrategyId] = useState<
    string | null
  >(null);
  const [selectedGateDecisionRowId, setSelectedGateDecisionRowId] = useState<
    string | null
  >(null);
  const [blockerSymbolFilter, setBlockerSymbolFilter] = useState('');
  const [blockerOutcomeFilter, setBlockerOutcomeFilter] = useState('failed');
  const [blockerReasonFilter, setBlockerReasonFilter] = useState('');
  const [customFrom, setCustomFrom] = useState('');
  const [customTo, setCustomTo] = useState('');
  const [strategySelection, setStrategySelection] = useState(() => {
    if (typeof window === 'undefined') return '';
    return decisionStrategySelection(window.location.search);
  });
  const [strategySearch, setStrategySearch] = useState('');
  const [qeprStrategyIds, setQeprStrategyIds] = useState<string[]>([]);
  const [enabledHistoricalStrategyIds, setEnabledHistoricalStrategyIds] =
    useState<string[]>([]);
  const [strategyLastEvaluationAtMsById, setStrategyLastEvaluationAtMsById] =
    useState<Record<string, number>>({});
  const [strategyRegistryStatus, setStrategyRegistryStatus] = useState<
    'loading' | 'available' | 'unavailable'
  >('loading');
  const [qeprBlockers, setQeprBlockers] = useState<Record<string, string>>({});
  const [explorerFilters, setExplorerFilters] =
    useState<DecisionExplorerFilters>({
      strategy: '',
      symbol: '',
      gate: '',
      outcome: '',
      reason: '',
    });
  const [unfilteredGateEvidence, setUnfilteredGateEvidence] = useState<
    NonNullable<DecisionExplorerState['gateEvidence']>['records']
  >([]);
  const refreshDecisionExplorerRef = useRef(onRefreshDecisionExplorer);
  const refreshStrategyIdentitiesRef = useRef(
    onRefreshDecisionExplorerStrategyIdentities,
  );
  const strategyIdentitiesRequestedRef = useRef(false);
  const controls: DecisionFunnelViewState = viewState ?? {
    tab: initialTab,
    dimension: 'strategy',
    eligibilityMode: 'strictEligibility',
    sourceMode: 'auto_trader',
    timeRange: 'today',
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
  useEffect(() => {
    refreshDecisionExplorerRef.current = onRefreshDecisionExplorer;
  }, [onRefreshDecisionExplorer]);
  useEffect(() => {
    refreshStrategyIdentitiesRef.current =
      onRefreshDecisionExplorerStrategyIdentities;
  }, [onRefreshDecisionExplorerStrategyIdentities]);
  const timelineBuckets = useMemo(() => {
    const grouped = new Map<number, number>();
    for (const row of decisionExplorer.items) {
      const start = Math.floor(row.timestampMs / 300_000) * 300_000;
      grouped.set(start, (grouped.get(start) ?? 0) + 1);
    }
    return [...grouped.entries()].sort(([left], [right]) => left - right);
  }, [decisionExplorer.items]);
  const liveStrategyIds = enabledHistoricalStrategyIds;
  const qeprActivity =
    persistedAutoTraderFunnel.data?.qeprCompletedCandleActivity ?? null;
  const qeprWindowDurationMs: Partial<
    Record<DecisionFunnelViewState['timeRange'], number>
  > = {
    '5m': 5 * 60_000,
    '15m': 15 * 60_000,
    '30m': 30 * 60_000,
    '1h': 60 * 60_000,
    '3h': 3 * 60 * 60_000,
    '6h': 6 * 60 * 60_000,
    '12h': 12 * 60 * 60_000,
    '24h': 24 * 60 * 60_000,
    '7d': 7 * 24 * 60 * 60_000,
  };
  const qeprSelectedWindowMs = qeprWindowDurationMs[timeRange];
  const customWindowFromMs = Date.parse(customFrom);
  const customWindowToMs = Date.parse(customTo);
  const qeprWindowEndMs =
    timeRange === 'custom' && Number.isFinite(customWindowToMs)
      ? customWindowToMs
      : (qeprActivity?.asOfMs ?? Date.now());
  const qeprWindowStartMs =
    timeRange === 'today'
      ? Math.floor(qeprWindowEndMs / 86_400_000) * 86_400_000
      : qeprSelectedWindowMs !== undefined
        ? qeprWindowEndMs - qeprSelectedWindowMs
        : timeRange === 'custom'
          ? Number.isFinite(customWindowFromMs)
            ? customWindowFromMs
            : null
          : 0;
  const selectedQeprCandidateId = strategySelection.startsWith('qepr:')
    ? strategySelection.slice('qepr:'.length)
    : null;
  const qeprWindowItems = (qeprActivity?.items ?? []).filter(
    (item) =>
      qeprStrategyIds.includes(item.candidateId) &&
      qeprWindowStartMs !== null &&
      item.evaluatedAtMs !== null &&
      item.evaluatedAtMs >= qeprWindowStartMs &&
      item.evaluatedAtMs <= qeprWindowEndMs,
  );
  const qeprSnapshotItems = qeprWindowItems.filter(
    (item) =>
      (strategySelection === '' || selectedQeprCandidateId !== null) &&
      (selectedQeprCandidateId === null ||
        item.candidateId === selectedQeprCandidateId),
  );
  const qeprSnapshotEligible = qeprSnapshotItems.filter(
    (item) => item.eligible === true,
  ).length;
  const qeprSnapshotNotEligible = qeprSnapshotItems.filter(
    (item) => item.eligible === false,
  ).length;
  const qeprSnapshotUnknown =
    qeprSnapshotItems.length - qeprSnapshotEligible - qeprSnapshotNotEligible;
  const currentGateEvidence = useMemo(
    () => decisionExplorer.gateEvidence?.records ?? [],
    [decisionExplorer.gateEvidence],
  );
  const gateEvidenceScopeKey = JSON.stringify([
    sourceMode,
    timeRange,
    customFrom,
    customTo,
    strategySelection,
  ]);
  const [unfilteredGateEvidenceScopeKey, setUnfilteredGateEvidenceScopeKey] =
    useState<string | null>(null);
  useEffect(() => {
    if (
      !explorerFilters.strategy &&
      !explorerFilters.symbol &&
      !explorerFilters.gate &&
      !explorerFilters.outcome &&
      !explorerFilters.reason
    ) {
      setUnfilteredGateEvidence(currentGateEvidence);
      setUnfilteredGateEvidenceScopeKey(gateEvidenceScopeKey);
    }
  }, [currentGateEvidence, explorerFilters, gateEvidenceScopeKey]);
  const recordedGateCounts = useMemo(() => {
    type GateCount = {
      source: 'live' | 'qepr';
      gateId: string;
      strategyId: string;
      passed: number;
      rejected: number;
      deferred: number;
      noSignal: number;
      evaluated: number;
      firstTerminalRejections: number | null;
      label: string;
      parentStage: string;
    };
    const records = gateEvidenceForScope(
      gateEvidenceScopeKey,
      unfilteredGateEvidenceScopeKey === null
        ? null
        : {
            scopeKey: unfilteredGateEvidenceScopeKey,
            records: unfilteredGateEvidence,
          },
      currentGateEvidence,
    );
    const liveRecords: [string, GateCount][] = records
      .filter((record) => liveStrategyIds.includes(record.strategyId))
      .map(
        (record) =>
          [
            `${record.strategyId}:${record.parentStage}:${record.gateId}`,
            {
              source: 'live' as const,
              gateId: record.gateId,
              strategyId: record.strategyId,
              passed: record.passed,
              rejected: record.failed,
              deferred: record.deferred + record.skipped,
              noSignal: record.notApplicable,
              evaluated: record.evaluated,
              firstTerminalRejections: record.firstTerminalRejections,
              label: record.label,
              parentStage: record.parentStage,
            },
          ] as const,
      );
    const qeprRecords = new Map<string, GateCount>();
    for (const item of qeprSnapshotItems) {
      if (item.state !== 'persisted_completed_candle_evaluation') continue;
      for (const rawGate of item.gateEvidence ?? []) {
        if (
          typeof rawGate !== 'object' ||
          rawGate === null ||
          Array.isArray(rawGate)
        )
          continue;
        const gate = rawGate as Record<string, unknown>;
        if (typeof gate.gateId !== 'string') continue;
        const predicateResults = Array.isArray(gate.predicateResults)
          ? gate.predicateResults.filter(
              (result): result is Record<string, unknown> =>
                typeof result === 'object' &&
                result !== null &&
                !Array.isArray(result),
            )
          : [];
        const outcome =
          gate.outcome === 'fail' ||
          predicateResults.some((result) => result.outcome === 'fail')
            ? 'failed'
            : gate.outcome === 'pass' ||
                (predicateResults.length > 0 &&
                  predicateResults.every((result) => result.outcome === 'pass'))
              ? 'passed'
              : gate.outcome === 'deferred'
                ? 'deferred'
                : gate.outcome === 'skipped'
                  ? 'skipped'
                  : null;
        if (!outcome) continue;
        const key = `${item.candidateId}:qepr_observation:${gate.gateId}`;
        const current = qeprRecords.get(key) ?? {
          source: 'qepr' as const,
          gateId: gate.gateId,
          strategyId: item.candidateId,
          passed: 0,
          rejected: 0,
          deferred: 0,
          noSignal: 0,
          evaluated: 0,
          firstTerminalRejections: null,
          label: gate.gateId.replaceAll('_', ' '),
          parentStage: 'strategy_evaluation',
        };
        current.evaluated += 1;
        if (outcome === 'passed') current.passed += 1;
        else if (outcome === 'failed') current.rejected += 1;
        else current.deferred += 1;
        qeprRecords.set(key, current);
      }
    }
    return [
      ...liveRecords,
      ...[...qeprRecords.entries()].map(
        ([key, value]) => [key, value] as const,
      ),
    ];
  }, [
    currentGateEvidence,
    gateEvidenceScopeKey,
    liveStrategyIds,
    qeprSnapshotItems,
    unfilteredGateEvidence,
    unfilteredGateEvidenceScopeKey,
  ]);
  const recordedGateStages = useMemo(() => {
    const stages = new Map<string, typeof recordedGateCounts>();
    for (const gate of recordedGateCounts) {
      const gates = stages.get(gate[1].parentStage) ?? [];
      stages.set(gate[1].parentStage, [...gates, gate]);
    }
    return [...stages.entries()]
      .map(
        ([stage, gates]) =>
          [
            stage,
            [...gates].sort(
              (left, right) => right[1].rejected - left[1].rejected,
            ),
          ] as const,
      )
      .sort(
        (left, right) =>
          (right[1][0]?.[1].rejected ?? 0) - (left[1][0]?.[1].rejected ?? 0),
      );
  }, [recordedGateCounts]);
  const strategyEvaluatorEvidence = useMemo(() => {
    const records = new Map<
      string,
      { evaluated: number; eligible: number; noSignal: number; failed: number }
    >();
    for (const [, gate] of recordedGateCounts) {
      if (
        gate.parentStage !== 'strategy_evaluation' ||
        gate.gateId !== `strategy_evaluator:${gate.strategyId}`
      )
        continue;
      records.set(gate.strategyId, {
        evaluated: gate.evaluated,
        eligible: gate.passed,
        noSignal: gate.noSignal,
        failed: gate.rejected,
      });
    }
    return records;
  }, [recordedGateCounts]);
  const strategyGateEvidenceIds = useMemo(
    () => new Set(recordedGateCounts.map(([, gate]) => gate.strategyId)),
    [recordedGateCounts],
  );
  const observedEvaluationStrategyCount = useMemo(
    () =>
      new Set([
        ...strategyEvaluatorEvidence.keys(),
        ...qeprWindowItems.map((item) => item.candidateId),
      ]).size,
    [qeprWindowItems, strategyEvaluatorEvidence],
  );
  const strategyEvaluationLabel = (strategyId: string) => {
    const catalogueLastEvaluationAtMs =
      strategyLastEvaluationAtMsById[strategyId] ?? null;
    const lastEvaluationAtMsInRange =
      catalogueLastEvaluationAtMs !== null &&
      qeprWindowStartMs !== null &&
      catalogueLastEvaluationAtMs >= qeprWindowStartMs &&
      catalogueLastEvaluationAtMs <= qeprWindowEndMs
        ? catalogueLastEvaluationAtMs
        : null;
    const evaluator = strategyEvaluatorEvidence.get(strategyId);
    if (evaluator) {
      const coverage =
        decisionExplorer.gateEvidence?.coverage === 'complete' &&
        !decisionExplorer.gateEvidence.queryTruncated
          ? 'complete'
          : decisionExplorer.gateEvidence?.coverage === 'partial' ||
              decisionExplorer.completeness?.queryTruncated
            ? 'partial'
            : 'unknown';
      return strategyEvaluationEvidenceLabel({
        coverage,
        evaluationCount: evaluator.evaluated,
        eligibleSignalCount: evaluator.eligible,
        noSignalCount: evaluator.noSignal,
        rejectedCount: evaluator.failed,
        lastEvaluationAtMs: lastEvaluationAtMsInRange,
      });
    }
    if (strategyGateEvidenceIds.has(strategyId))
      return 'evaluation status unknown · gate detail incomplete';
    if (qeprStrategyIds.includes(strategyId)) {
      if (qeprActivity?.status !== 'available')
        return 'evaluation status unknown · QEPR telemetry unavailable';
      const observations = qeprWindowItems.filter(
        (item) => item.candidateId === strategyId,
      );
      return strategyEvaluationEvidenceLabel({
        coverage:
          qeprActivity.retentionLimitReached === true ? 'partial' : 'complete',
        evaluationCount: observations.length,
        eligibleSignalCount: observations.filter(
          (item) => item.eligible === true,
        ).length,
        noSignalCount: 0,
        rejectedCount: observations.filter((item) => item.eligible === false)
          .length,
        lastEvaluationAtMs: observations.reduce<number | null>(
          (latest, item) =>
            item.evaluatedAtMs === null
              ? latest
              : Math.max(latest ?? 0, item.evaluatedAtMs),
          null,
        ),
      });
    }
    const coverage =
      decisionExplorer.gateEvidence?.coverage === 'complete' &&
      !decisionExplorer.gateEvidence.queryTruncated
        ? 'complete'
        : decisionExplorer.gateEvidence?.coverage === 'partial' ||
            decisionExplorer.completeness?.queryTruncated
          ? 'partial'
          : 'unknown';
    return strategyEvaluationEvidenceLabel({
      coverage,
      evaluationCount: null,
      lastEvaluationAtMs: lastEvaluationAtMsInRange,
    });
  };
  const selectedGate =
    recordedGateCounts.find(
      ([, counts]) =>
        counts.gateId === selectedGateId &&
        counts.strategyId === selectedGateStrategyId,
    )?.[1] ?? null;
  useEffect(() => {
    if (!selectedGate) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setSelectedGateId(null);
        setSelectedGateStrategyId(null);
      }
    };
    window.addEventListener('keydown', closeOnEscape);
    return () => window.removeEventListener('keydown', closeOnEscape);
  }, [selectedGate]);
  const selectedGateDecisions = useMemo(() => {
    return recordedGateMatches(
      decisionExplorer.items,
      selectedGateId,
      selectedGateStrategyId,
    );
  }, [decisionExplorer.items, selectedGateId, selectedGateStrategyId]);
  const recordedDecisionReasons = useMemo(() => {
    return (
      decisionExplorer.gateEvidence?.records.find(
        (record) =>
          record.gateId === selectedGateId &&
          record.strategyId === selectedGateStrategyId,
      )?.reasonCounts ?? []
    );
  }, [decisionExplorer.gateEvidence, selectedGateId, selectedGateStrategyId]);
  const persistedMode =
    sourceMode === 'auto_trader' &&
    (timeRange === 'today' ||
      timeRange === 'last_cycle' ||
      timeRange === '1h' ||
      timeRange === '24h' ||
      timeRange === '7d');
  const selectedPersistedWindow = persistedMode
    ? (persistedAutoTraderFunnel.data?.windows.find(
        (window) => window.window === timeRange,
      ) ?? null)
    : null;
  const selectedDecisionEvent =
    decisionExplorer.items.find(
      (row) => row.rowId === decisionExplorer.selectedRowId,
    ) ?? null;
  const selectedDecisionGateTrace = useMemo(() => {
    const raw = selectedDecisionEvent?.event.canonical_gate_evaluations;
    if (!Array.isArray(raw)) return [];
    return raw
      .filter(
        (record): record is Record<string, unknown> =>
          record !== null &&
          typeof record === 'object' &&
          !Array.isArray(record),
      )
      .sort((left, right) => {
        const leftSequence = left.sequence;
        const rightSequence = right.sequence;
        return typeof leftSequence === 'number' &&
          typeof rightSequence === 'number'
          ? leftSequence - rightSequence
          : 0;
      });
  }, [selectedDecisionEvent]);
  useEffect(() => {
    let active = true;
    void uiReadRpc('/strategy-catalogue')
      .then((response) => (response.ok ? response.json() : null))
      .then(
        (
          catalog: {
            sourceStatus?: unknown;
            candidates?: {
              candidateId?: unknown;
              sourceKind?: unknown;
              blockedReason?: unknown;
              observationLastEvaluationAtMs?: unknown;
              execution?: {
                portfolioStatus?: unknown;
                lastEvaluationAtMs?: unknown;
              };
            }[];
          } | null,
        ) => {
          if (!active) return;
          const candidates = catalog?.candidates ?? [];
          const registryAvailable =
            catalog?.sourceStatus === 'available' &&
            Array.isArray(catalog.candidates);
          setStrategyRegistryStatus(
            registryAvailable ? 'available' : 'unavailable',
          );
          setQeprStrategyIds(
            candidates
              .filter(
                (candidate) =>
                  candidate.sourceKind === 'configuration_fixture' ||
                  candidate.sourceKind === 'native_metadata_only',
              )
              .filter(
                (candidate) =>
                  candidate.execution?.portfolioStatus === 'enabled',
              )
              .map((candidate) => candidate.candidateId)
              .filter((id): id is string => typeof id === 'string')
              .sort(),
          );
          setEnabledHistoricalStrategyIds(
            candidates
              .filter(
                (candidate) =>
                  candidate.sourceKind === 'historical' &&
                  candidate.execution?.portfolioStatus === 'enabled',
              )
              .map((candidate) => candidate.candidateId)
              .filter((id): id is string => typeof id === 'string')
              .sort(),
          );
          setStrategyLastEvaluationAtMsById(
            Object.fromEntries(
              candidates
                .filter(
                  (candidate) =>
                    typeof candidate.candidateId === 'string' &&
                    candidate.execution?.portfolioStatus === 'enabled',
                )
                .flatMap((candidate) => {
                  const timestamp =
                    candidate.sourceKind === 'configuration_fixture' ||
                    candidate.sourceKind === 'native_metadata_only'
                      ? candidate.observationLastEvaluationAtMs
                      : candidate.execution?.lastEvaluationAtMs;
                  return typeof timestamp === 'number' &&
                    Number.isFinite(timestamp)
                    ? [[String(candidate.candidateId), timestamp]]
                    : [];
                }),
            ),
          );
          setQeprBlockers(
            Object.fromEntries(
              candidates
                .filter(
                  (candidate) =>
                    typeof candidate.candidateId === 'string' &&
                    typeof candidate.blockedReason === 'string',
                )
                .map((candidate) => [
                  candidate.candidateId,
                  candidate.blockedReason as string,
                ]),
            ),
          );
        },
      )
      .catch(() => {
        if (active) {
          setStrategyRegistryStatus('unavailable');
          setQeprStrategyIds([]);
          setEnabledHistoricalStrategyIds([]);
          setStrategyLastEvaluationAtMsById({});
        }
      });
    return () => {
      active = false;
    };
  }, []);
  useEffect(() => {
    const applyLocation = () => {
      if (!strategyIdentitiesRequestedRef.current) {
        strategyIdentitiesRequestedRef.current = true;
        refreshStrategyIdentitiesRef.current?.();
      }
      const params = new URLSearchParams(window.location.search);
      const strategy = params.get('strategy');
      const source = params.get('source');
      const selection = decisionStrategySelection(window.location.search);
      setStrategySelection(selection);
      if (!strategy) {
        refreshDecisionExplorerRef.current?.({});
        return;
      }
      refreshDecisionExplorerRef.current?.(
        source === 'qepr'
          ? { source: 'qepr_observation', candidate_id: strategy, limit: '30' }
          : { strategy },
      );
    };
    applyLocation();
    window.addEventListener('popstate', applyLocation);
    return () => window.removeEventListener('popstate', applyLocation);
  }, []);
  const setStrategyRoute = (value: string) => {
    setStrategySelection(value);
    const url = decisionStrategyUrl(window.location.href, value);
    window.history.pushState({}, '', url);
    window.dispatchEvent(new PopStateEvent('popstate'));
  };
  const visibleStrategies = (ids: string[]) =>
    ids.filter((id) =>
      id.toLowerCase().includes(strategySearch.trim().toLowerCase()),
    );
  const refreshSelectedStrategy = (filters: Record<string, string>) => {
    const [source, ...identityParts] = strategySelection.split(':');
    const identity = identityParts.join(':');
    if (identity && source === 'qepr')
      onRefreshDecisionExplorer?.({
        ...filters,
        source: 'qepr_observation',
        candidate_id: identity,
        limit: '30',
      });
    else
      onRefreshDecisionExplorer?.({
        ...filters,
        ...(filters.strategy
          ? { strategy: filters.strategy }
          : identity
            ? { strategy: identity }
            : {}),
      });
  };
  const identityLinkedInspector = Boolean(
    selectedDecisionEvent?.event.observationId ??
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
      <section
        className="decision-strategy-navigation"
        aria-label="Strategy decision navigation"
      >
        <header>
          <strong>Filter decision flow</strong>
          <span>
            Choose a strategy population to narrow the gate blockers below.
          </span>
        </header>
        <div className="decision-strategy-controls">
          <label htmlFor="decision-strategy-search">
            <span>Find a strategy</span>
            <input
              id="decision-strategy-search"
              aria-label="Search strategies"
              value={strategySearch}
              placeholder="Type strategy name…"
              onChange={(event) => setStrategySearch(event.target.value)}
            />
          </label>
          <label htmlFor="decision-strategy-select">
            <span>Strategy population</span>
            <select
              id="decision-strategy-select"
              aria-label="Strategy selector"
              value={strategySelection}
              onChange={(event) => setStrategyRoute(event.target.value)}
            >
              <option value="">All strategies</option>
              <optgroup label="Strategies">
                {visibleStrategies(liveStrategyIds).map((strategy) => (
                  <option key={`live:${strategy}`} value={`live:${strategy}`}>
                    {strategy} · {strategyEvaluationLabel(strategy)}
                  </option>
                ))}
                {visibleStrategies(qeprStrategyIds).map((strategy) => (
                  <option key={`qepr:${strategy}`} value={`qepr:${strategy}`}>
                    {strategy} · {strategyEvaluationLabel(strategy)}
                  </option>
                ))}
              </optgroup>
            </select>
          </label>
          <div className="decision-strategy-scope" aria-live="polite">
            <span>Showing</span>
            {strategySelection === 'live:*' ? (
              <strong>All retained AutoTrader records</strong>
            ) : strategySelection ? (
              <strong>
                {strategySelection.slice(strategySelection.indexOf(':') + 1)}
              </strong>
            ) : (
              <strong>
                {strategyRegistryStatus === 'available'
                  ? `${liveStrategyIds.length + qeprStrategyIds.length} enabled · ${decisionExplorer.gateEvidence?.coverage === 'partial' || decisionExplorer.gateEvidence?.queryTruncated ? '≥' : ''}${observedEvaluationStrategyCount} with retained evaluation events in range · AutoTrader gate telemetry ${decisionExplorer.gateEvidence?.coverage ?? 'unavailable'} · QEPR telemetry ${qeprActivity?.status ?? 'unavailable'}`
                  : 'Enabled strategy registry unavailable'}
              </strong>
            )}
          </div>
        </div>
        <small>
          Strategy labels use retained worker evaluation evidence for the
          selected interval. “Not observed” is shown only with complete source
          coverage; otherwise the status remains unknown. Daily/live worker
          aggregates do not include a per-strategy last-evaluation timestamp.
        </small>
      </section>
      {sourceMode === 'auto_trader' && (
        <section
          className="decision-qepr-snapshot"
          aria-label="QEPR retained evaluations in selected interval"
        >
          <div className="decision-qepr-snapshot__heading">
            <div>
              <h3>QEPR · Retained evaluations in selected interval</h3>
              <p>
                Completed-candle decisions from the shared QEPR registry,
                filtered by the selected strategy and time range.
              </p>
            </div>
            <strong>
              {strategyRegistryStatus !== 'available'
                ? strategyRegistryStatus === 'loading'
                  ? 'Loading strategy registry'
                  : 'Strategy registry unavailable'
                : qeprActivity?.status === 'available'
                  ? 'History available'
                  : qeprActivity?.status === 'incomplete'
                    ? 'History incomplete'
                    : persistedAutoTraderFunnel.status === 'loading'
                      ? 'Loading history'
                      : 'History unavailable'}
            </strong>
          </div>
          {qeprActivity?.status === 'available' &&
          strategyRegistryStatus === 'available' ? (
            <>
              <dl>
                <div>
                  <dt>Evaluations in interval</dt>
                  <dd>
                    {metricValue(
                      qeprWindowStartMs === null
                        ? null
                        : qeprSnapshotItems.length,
                    )}
                  </dd>
                </div>
                <div>
                  <dt>Eligible</dt>
                  <dd>{metricValue(qeprSnapshotEligible)}</dd>
                </div>
                <div>
                  <dt>Not eligible</dt>
                  <dd>{metricValue(qeprSnapshotNotEligible)}</dd>
                </div>
                <div>
                  <dt>Eligibility unknown</dt>
                  <dd>{metricValue(qeprSnapshotUnknown)}</dd>
                </div>
              </dl>
              <p>
                {qeprActivity.retention ?? 'Retention semantics not reported'}.{' '}
                {qeprActivity.retentionLimitReached
                  ? 'The retention cap has been reached; older decisions may be missing.'
                  : 'Select a QEPR candidate to inspect each retained decision in this interval.'}
              </p>
            </>
          ) : (
            <p role="status">
              {qeprActivity?.reason ??
                (strategyRegistryStatus !== 'available'
                  ? 'The canonical strategy registry is unavailable; QEPR rows cannot be classified safely.'
                  : 'QEPR snapshot data is unavailable; unavailable is not zero.')}
            </p>
          )}
        </section>
      )}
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
                ? 'AutoTrader cycle report totals'
                : 'Scout source populations'
            }
          />
        )}
        {sourceMode === 'auto_trader' && !persistedMode && (
          <p className="decision-funnel-caveat">
            Not QEPR decision totals. Values sum {cumulativeCycles.length}{' '}
            retained AutoTrader cycle reports; the same activity may appear more
            than once.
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
                  <option value="today">Today (UTC)</option>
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
          {sourceMode === 'auto_trader' && (
            <div
              className="decision-time-presets"
              role="group"
              aria-label="Decision funnel time range"
            >
              {(
                [
                  ['5m', '5 min'],
                  ['15m', '15 min'],
                  ['30m', '30 min'],
                  ['1h', '1 h'],
                  ['3h', '3 h'],
                  ['6h', '6 h'],
                  ['12h', '12 h'],
                  ['today', 'Today'],
                  ['24h', '24 h rolling'],
                  ['custom', 'Custom'],
                ] as const
              ).map(([range, label]) => (
                <button
                  type="button"
                  key={range}
                  aria-pressed={timeRange === range}
                  onClick={() => onSetTimeRange?.(range)}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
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
                selectedStrategy={strategySelection}
                showAuditSummary={true}
                onRefresh={() => onRefreshPersistedAutoTraderFunnel?.()}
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

        {tab === 'funnel' &&
          sourceMode === 'auto_trader' &&
          !persistedMode &&
          timeRange !== 'latest' &&
          timeRange !== 'last_cycle' && (
            <PersistedAutoTraderFunnelContent
              state={persistedAutoTraderFunnel}
              windowName={timeRange}
              selectedStrategy={strategySelection}
              showAuditSummary={false}
              onRefresh={() => onRefreshPersistedAutoTraderFunnel?.()}
            />
          )}

        {tab === 'funnel' && sourceMode === 'auto_trader' && (
          <details className="decision-funnel-details decision-funnel-technical-details">
            <summary>
              Advanced diagnostics · audit provenance · Learning · runtime
            </summary>
            <DecisionAuditLossWatermarkPanel
              watermark={downstreamRuntime?.decisionAuditLossWatermark ?? null}
              timeRange={timeRange}
              refreshError={autoTraderStatusRefreshError}
            />
            {timeRange !== 'today' && (
              <PersistedDecisionAuditLossWatermarkPanel
                period={
                  timeRange === '24h' ? '24h' : timeRange === '7d' ? '7d' : '1h'
                }
                state={persistedDecisionAuditLossWatermark}
              />
            )}
            <LearningEvidenceGainPanel state={learningEvidenceGains} />
            {downstreamRuntime && (
              <DownstreamRuntimeSection
                sourceMode={sourceMode}
                runtime={downstreamRuntime}
              />
            )}
          </details>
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
                            onSetSymbolFilter: onSetSymbolFilter!,
                            onSetStrategyFilter: onSetStrategyFilter!,
                            onSetTab: onSetTab!,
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
      </OperatorPanel>
      {sourceMode === 'auto_trader' && (
        <section
          className="decision-gate-evidence"
          aria-label="Strategy blockers"
        >
          <div className="decision-gate-heading">
            <div>
              <h2>Strategy blockers</h2>
              <p>
                Gates with the most recorded failures are listed by lifecycle
                stage. Select a gate to filter its matching decisions.
              </p>
            </div>
          </div>
          {recordedGateCounts.length ? (
            <div
              className="decision-gate-stages"
              aria-label="Recorded strategy gate blockers"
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
                        key={gate}
                        aria-pressed={
                          selectedGateId === counts.gateId &&
                          selectedGateStrategyId === counts.strategyId
                        }
                        onClick={() => {
                          setSelectedGateDecisionRowId(null);
                          const filters = decisionGateFilter(
                            explorerFilters,
                            counts.gateId,
                            counts.strategyId,
                          );
                          setExplorerFilters(filters);
                          setSelectedGateId(counts.gateId);
                          setSelectedGateStrategyId(counts.strategyId);
                          setBlockerOutcomeFilter('failed');
                          setBlockerReasonFilter('');
                          if (counts.source === 'qepr') {
                            setStrategyRoute(`qepr:${counts.strategyId}`);
                            onRefreshDecisionExplorer?.({
                              source: 'qepr_observation',
                              candidate_id: counts.strategyId,
                              gate: counts.gateId,
                              outcome: 'failed',
                              limit: '30',
                            });
                          } else {
                            refreshSelectedStrategy({
                              ...filters,
                              outcome: 'failed',
                            });
                          }
                        }}
                      >
                        <span className="decision-gate-name">
                          <strong>{counts.label}</strong>
                          <small>{counts.strategyId}</small>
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
                            {counts.firstTerminalRejections === null
                              ? '—'
                              : counts.firstTerminalRejections.toLocaleString()}
                          </b>
                          <small>terminal rejects</small>
                        </span>
                        <span className="decision-gate-open">Inspect →</span>
                      </button>
                    ))}
                  </div>
                </details>
              ))}
            </div>
          ) : (
            <div className="decision-gate-unknown" role="status">
              <strong>
                No strategy gates recorded failures in this interval.
              </strong>
              <span>
                The selected interval and strategy population contain no
                recorded gate failures.
              </span>
            </div>
          )}
          {selectedGate && (
            <button
              type="button"
              className="decision-blocker-backdrop"
              aria-label="Close blocker details"
              onClick={() => {
                setSelectedGateId(null);
                setSelectedGateStrategyId(null);
              }}
            />
          )}
          {selectedGate && (
            <aside
              className="decision-gate-inspector"
              aria-label={`${selectedGate.label} gate summary`}
              role="dialog"
              aria-modal="false"
            >
              <div>
                <span className="decision-gate-inspector-kicker">
                  Blocker detail · {selectedGate.strategyId} ·{' '}
                  {selectedGate.parentStage.replaceAll('_', ' ')}
                </span>
                <h3>{selectedGate.label}</h3>
                <p>
                  {selectedGate.rejected.toLocaleString()} decisions failed this
                  gate in the selected interval.
                </p>
              </div>
              <div className="decision-blocker-filters">
                <label>
                  Strategy
                  <select
                    aria-label="Filter blocker decisions by strategy"
                    value={selectedGate.strategyId}
                    onChange={(event) => {
                      const strategyId = event.target.value;
                      setSelectedGateStrategyId(strategyId);
                      setBlockerReasonFilter('');
                      const filters = decisionGateFilter(
                        explorerFilters,
                        selectedGate.gateId,
                        strategyId,
                      );
                      setExplorerFilters(filters);
                      refreshSelectedStrategy({
                        ...filters,
                        symbol: blockerSymbolFilter,
                        outcome: blockerOutcomeFilter,
                        reason: blockerReasonFilter,
                      });
                    }}
                  >
                    {recordedGateCounts
                      .map(([, record]) => record)
                      .filter((record) => record.gateId === selectedGate.gateId)
                      .map((record) => record.strategyId)
                      .filter(
                        (strategyId, index, strategies) =>
                          strategies.indexOf(strategyId) === index,
                      )
                      .sort()
                      .map((strategyId) => (
                        <option key={strategyId} value={strategyId}>
                          {strategyId}
                        </option>
                      ))}
                  </select>
                </label>
                <label>
                  Symbol
                  <input
                    aria-label="Filter blocker decisions by symbol"
                    placeholder="All symbols"
                    value={blockerSymbolFilter}
                    onChange={(event) => {
                      const symbol = event.target.value.toUpperCase();
                      setBlockerSymbolFilter(symbol);
                      refreshSelectedStrategy({
                        ...explorerFilters,
                        strategy: selectedGate.strategyId,
                        gate: selectedGate.gateId,
                        symbol,
                        outcome: blockerOutcomeFilter,
                        reason: blockerReasonFilter,
                      });
                    }}
                  />
                </label>
                <label>
                  Result
                  <select
                    aria-label="Filter blocker decisions by result"
                    value={blockerOutcomeFilter}
                    onChange={(event) => {
                      const outcome = event.target.value;
                      setBlockerOutcomeFilter(outcome);
                      refreshSelectedStrategy({
                        ...explorerFilters,
                        strategy: selectedGate.strategyId,
                        gate: selectedGate.gateId,
                        symbol: blockerSymbolFilter,
                        outcome,
                        reason: blockerReasonFilter,
                      });
                    }}
                  >
                    <option value="">All results</option>
                    <option value="failed">Failed</option>
                    <option value="passed">Passed</option>
                    <option value="deferred">Deferred</option>
                    <option value="skipped">Skipped</option>
                  </select>
                </label>
                <label>
                  Reason
                  <select
                    aria-label="Filter blocker decisions by reason"
                    value={blockerReasonFilter}
                    onChange={(event) => {
                      const reason = event.target.value;
                      setBlockerReasonFilter(reason);
                      refreshSelectedStrategy({
                        ...explorerFilters,
                        strategy: selectedGate.strategyId,
                        gate: selectedGate.gateId,
                        symbol: blockerSymbolFilter,
                        outcome: blockerOutcomeFilter,
                        reason,
                      });
                    }}
                  >
                    <option value="">All reasons</option>
                    {recordedDecisionReasons.map((item) => (
                      <option
                        key={`${item.reasonCode}:${item.reason ?? ''}`}
                        value={item.reasonCode}
                      >
                        {item.reason || item.reasonCode.replaceAll('_', ' ')} ·{' '}
                        {item.count.toLocaleString()}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <button
                type="button"
                className="decision-blocker-reset"
                onClick={() => {
                  const filters = decisionGateFilter(
                    explorerFilters,
                    selectedGate.gateId,
                    selectedGate.strategyId,
                  );
                  setSelectedGateStrategyId(selectedGate.strategyId);
                  setBlockerSymbolFilter('');
                  setBlockerOutcomeFilter('failed');
                  setBlockerReasonFilter('');
                  setExplorerFilters(filters);
                  refreshSelectedStrategy({
                    ...filters,
                    symbol: '',
                    outcome: 'failed',
                    reason: '',
                  });
                }}
              >
                Reset filters
              </button>
              <div className="decision-gate-recorded-matches">
                {selectedGateDecisionRowId &&
                  (() => {
                    const match = selectedGateDecisions.find(
                      ({ row }) => row.rowId === selectedGateDecisionRowId,
                    );
                    if (!match) return null;
                    const { row, evaluation } = match;
                    const reason =
                      evaluation.reason ??
                      evaluation.reasonCode ??
                      row.event.reason ??
                      row.event.rejection_reason;
                    return (
                      <section
                        className="decision-gate-inline-detail"
                        aria-label="Decision details"
                      >
                        <button
                          type="button"
                          onClick={() => setSelectedGateDecisionRowId(null)}
                        >
                          ← Back to blocker results
                        </button>
                        <h4>
                          {String(row.event.symbol ?? 'Decision')} ·{' '}
                          {String(evaluation.outcome ?? 'Result not recorded')}
                        </h4>
                        <p>
                          <time
                            dateTime={new Date(row.timestampMs).toISOString()}
                          >
                            {new Date(row.timestampMs).toLocaleString()}
                          </time>{' '}
                          · {selectedGate.strategyId}
                        </p>
                        <dl>
                          <dt>Gate</dt>
                          <dd>{selectedGate.label}</dd>
                          <dt>Why</dt>
                          <dd>
                            {typeof reason === 'string' && reason
                              ? reason.replaceAll('_', ' ')
                              : 'No reason recorded'}
                          </dd>
                          <dt>Symbol</dt>
                          <dd>{String(row.event.symbol ?? 'Not recorded')}</dd>
                        </dl>
                      </section>
                    );
                  })()}
                {!selectedGateDecisionRowId && (
                  <strong>
                    Matching decisions · {selectedGateDecisions.length} shown
                    {decisionExplorer.page?.hasMore ? ' · more available' : ''}
                  </strong>
                )}
                {!selectedGateDecisionRowId &&
                  (selectedGateDecisions.length ? (
                    <table className="decision-blocker-table">
                      <thead>
                        <tr>
                          <th scope="col">Time</th>
                          <th scope="col">Strategy</th>
                          <th scope="col">Symbol</th>
                          <th scope="col">Result</th>
                          <th scope="col">Why</th>
                        </tr>
                      </thead>
                      <tbody>
                        {selectedGateDecisions.map(
                          ({ row, evaluation }, index) => {
                            const eventReason =
                              row.event.reason ?? row.event.rejection_reason;
                            return (
                              <tr key={`${row.rowId}:${index}`}>
                                <td>
                                  <button
                                    type="button"
                                    className="decision-blocker-open-decision"
                                    aria-label={`Open decision for ${String(row.event.symbol ?? 'unknown symbol')} at ${new Date(row.timestampMs).toLocaleString()}`}
                                    onClick={() =>
                                      setSelectedGateDecisionRowId(row.rowId)
                                    }
                                  >
                                    <time
                                      dateTime={new Date(
                                        row.timestampMs,
                                      ).toISOString()}
                                    >
                                      {new Date(
                                        row.timestampMs,
                                      ).toLocaleString()}
                                    </time>
                                    <span>Inspect →</span>
                                  </button>
                                </td>
                                <td>{selectedGate.strategyId}</td>
                                <td>{String(row.event.symbol ?? '—')}</td>
                                <td>
                                  {String(evaluation.outcome ?? 'Not recorded')}
                                </td>
                                <td>
                                  {typeof evaluation.reason === 'string' &&
                                  evaluation.reason
                                    ? evaluation.reason
                                    : typeof evaluation.reasonCode === 'string'
                                      ? evaluation.reasonCode.replaceAll(
                                          '_',
                                          ' ',
                                        )
                                      : typeof eventReason === 'string' &&
                                          eventReason
                                        ? eventReason
                                        : 'No reason recorded'}
                                </td>
                              </tr>
                            );
                          },
                        )}
                      </tbody>
                    </table>
                  ) : (
                    <p role="status">
                      {decisionExplorer.status === 'loading'
                        ? 'Searching recorded decisions…'
                        : decisionExplorer.status === 'unavailable'
                          ? 'Decision records could not be loaded. Try refreshing this interval.'
                          : 'No decisions match these filters. Change the strategy, symbol, or result filter to broaden the search.'}
                    </p>
                  ))}
                {!selectedGateDecisionRowId &&
                  decisionExplorer.page?.hasMore && (
                    <button
                      type="button"
                      className="decision-blocker-load-more"
                      onClick={() => onLoadMoreDecisionExplorer?.()}
                    >
                      Load more matching decisions
                    </button>
                  )}
              </div>
              <button
                type="button"
                className="decision-blocker-close"
                onClick={() => {
                  setSelectedGateId(null);
                  setSelectedGateStrategyId(null);
                }}
              >
                Close
              </button>
            </aside>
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
                refreshSelectedStrategy({
                  ...explorerFilters,
                  ...(decisionSearch ? { search: decisionSearch } : {}),
                })
              }
            >
              Search recorded decisions
            </button>
          </div>
          {!strategySelection.startsWith('qepr:') && (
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
          )}
          <p role="status">
            {decisionExplorer.status === 'loading'
              ? 'Loading recorded decisions…'
              : decisionExplorer.status === 'unavailable'
                ? (decisionExplorer.error ?? 'Decision records unavailable.')
                : `${decisionExplorer.items.length} records returned on loaded pages${decisionExplorer.page?.totalStatus === 'known' && decisionExplorer.page.totalMatching !== null ? ` · ${decisionExplorer.page.totalMatching.toLocaleString()} matching` : ' · matching total not yet known'}.`}
          </p>
          {strategySelection.startsWith('qepr:') &&
            decisionExplorer.status === 'available' && (
              <p role="note">
                Source: persisted QEPR observation snapshots. Entry, regime and
                eligibility are the recorded aggregate outcomes; predicate-level
                indicator values were not persisted.
              </p>
            )}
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
                    row.event.observationId ??
                      row.event.decision_id ??
                      row.event.decisionId ??
                      'Decision / observation ID unavailable',
                  )}
                </code>
                <span>
                  {row.event.sourcePopulation === 'qepr_observation'
                    ? 'QEPR observation · '
                    : 'Live execution evidence · '}
                  {String(
                    row.event.candidateId ??
                      row.event.strategy_id ??
                      row.event.strategy ??
                      'Strategy unavailable',
                  )}{' '}
                  · {String(row.event.symbol ?? 'Symbol unavailable')} ·{' '}
                  {String(row.event.timeframe ?? 'timeframe unknown')}
                  {row.event.sourcePopulation === 'qepr_observation' && (
                    <>
                      {' '}
                      · Entry{' '}
                      {typeof row.event.entryConditionsMet === 'boolean'
                        ? row.event.entryConditionsMet
                          ? 'pass'
                          : 'fail'
                        : 'unknown'}{' '}
                      · Regime{' '}
                      {typeof row.event.regimeConditionsMet === 'boolean'
                        ? row.event.regimeConditionsMet
                          ? 'pass'
                          : 'fail'
                        : 'unknown'}{' '}
                      · Eligible{' '}
                      {typeof row.event.eligible === 'boolean'
                        ? row.event.eligible
                          ? 'yes'
                          : 'no'
                        : 'unknown'}
                    </>
                  )}
                </span>
              </button>
            ))}
          </div>
          {decisionExplorer.status === 'available' &&
            decisionExplorer.items.length === 0 && (
              <p className="decision-explorer-empty" role="status">
                {strategySelection.startsWith('qepr:')
                  ? `No retained QEPR observation records for ${strategySelection.slice(5)}. ${qeprBlockers[strategySelection.slice(5)] ?? 'The observation source has no candidate-specific blocker detail available.'}`
                  : strategySelection
                    ? `No persisted decisions for ${strategySelection.slice(strategySelection.indexOf(':') + 1)} in the selected time range.`
                    : 'No persisted decisions match the current filters.'}
              </p>
            )}
          {decisionExplorer.page?.hasMore && (
            <button type="button" onClick={onLoadMoreDecisionExplorer}>
              Load next 100 records
            </button>
          )}
        </section>
      )}
      {selectedDecisionEvent && (
        <div
          className="decision-inspector-backdrop"
          role="presentation"
          onClick={() => onSelectDecisionExplorerRow?.(null)}
        >
          <aside
            className="decision-inspector-drawer"
            aria-label="Decision journey inspector"
            onClick={(event) => event.stopPropagation()}
          >
            <header>
              <div>
                <span>Recorded decision evidence</span>
                <h2>Decision journey</h2>
              </div>
              <button
                type="button"
                aria-label="Close decision inspector"
                onClick={() => onSelectDecisionExplorerRow?.(null)}
              >
                ×
              </button>
            </header>
            <p className="decision-inspector-coverage">
              {selectedDecisionEvent.event.sourcePopulation ===
              'qepr_observation'
                ? 'QEPR observation-only evidence. This is not an AutoTrader execution admission or paper order.'
                : identityLinkedInspector
                  ? 'Identity filter uses the exact recorded decision or opportunity ID.'
                  : 'This record has no canonical decision or opportunity identity to link other records.'}{' '}
              {!decisionExplorer.completeness ||
              decisionExplorer.page?.hasMore ||
              decisionExplorer.completeness.partial ||
              decisionExplorer.completeness.queryTruncated ||
              decisionExplorer.completeness.missingSourceEvidence ||
              decisionExplorer.completeness.scanCap
                ? 'Evidence is incomplete or still paginated; missing lifecycle stages are not inferred.'
                : 'No further matching page or source incompleteness was reported.'}
            </p>
            <dl className="decision-inspector-identities">
              <div>
                <dt>Opportunity ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.opportunity_id ??
                      selectedDecisionEvent.event.opportunityId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>
                  {selectedDecisionEvent.event.sourcePopulation ===
                  'qepr_observation'
                    ? 'Observation ID'
                    : 'Decision ID'}
                </dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.observationId ??
                      selectedDecisionEvent.event.decision_id ??
                      selectedDecisionEvent.event.decisionId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Attempt ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.attempt_id ??
                      selectedDecisionEvent.event.attemptId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>
                  {selectedDecisionEvent.event.sourcePopulation ===
                  'qepr_observation'
                    ? 'Candidate identity'
                    : 'Strategy identity'}
                </dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.candidateId ??
                      selectedDecisionEvent.event.strategy_id ??
                      selectedDecisionEvent.event.strategy ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Configuration</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.configuration_version ??
                      selectedDecisionEvent.event.configurationVersion ??
                      selectedDecisionEvent.event.configuration_hash ??
                      selectedDecisionEvent.event.configurationHash ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Signal ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.signal_id ??
                      selectedDecisionEvent.event.signalId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Symbol</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.symbol ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Source timestamp</dt>
                <dd>
                  {new Date(selectedDecisionEvent.timestampMs).toISOString()}
                </dd>
              </div>
            </dl>
            {selectedDecisionEvent.event.sourcePopulation ===
              'qepr_observation' && (
              <section
                className="decision-inspector-trace"
                aria-label="Recorded QEPR observation outcomes"
              >
                <h3>Recorded observation outcome · not execution</h3>
                <dl className="decision-inspector-identities">
                  <div>
                    <dt>Entry conditions</dt>
                    <dd>
                      {typeof selectedDecisionEvent.event.entryConditionsMet ===
                      'boolean'
                        ? selectedDecisionEvent.event.entryConditionsMet
                          ? 'Pass'
                          : 'Fail'
                        : 'Unknown / Not recorded'}
                    </dd>
                  </div>
                  <div>
                    <dt>Regime conditions</dt>
                    <dd>
                      {typeof selectedDecisionEvent.event
                        .regimeConditionsMet === 'boolean'
                        ? selectedDecisionEvent.event.regimeConditionsMet
                          ? 'Pass'
                          : 'Fail'
                        : 'Unknown / Not recorded'}
                    </dd>
                  </div>
                  <div>
                    <dt>Candidate eligible</dt>
                    <dd>
                      {typeof selectedDecisionEvent.event.eligible === 'boolean'
                        ? selectedDecisionEvent.event.eligible
                          ? 'Yes'
                          : 'No'
                        : 'Unknown / Not recorded'}
                    </dd>
                  </div>
                  <div>
                    <dt>Candle close</dt>
                    <dd>
                      {typeof selectedDecisionEvent.event.signalCloseTimeMs ===
                      'number'
                        ? new Date(
                            selectedDecisionEvent.event.signalCloseTimeMs,
                          ).toISOString()
                        : 'Unknown / Not recorded'}
                    </dd>
                  </div>
                  <div>
                    <dt>Source candle</dt>
                    <dd>
                      {String(
                        selectedDecisionEvent.event.sourceCandleIdentity ??
                          'Unknown / Not recorded',
                      )}
                    </dd>
                  </div>
                  <div>
                    <dt>Recorded gate evidence</dt>
                    <dd>
                      {Array.isArray(
                        selectedDecisionEvent.event.gateEvidence,
                      ) &&
                      selectedDecisionEvent.event.gateEvidence.length > 0 ? (
                        <div>
                          <p>
                            Evidence schema v
                            {String(
                              selectedDecisionEvent.event
                                .evidenceSchemaVersion ?? 'Unknown',
                            )}
                            . Leaf predicate outcomes and configured parameters
                            are persisted; numeric indicator measurements are
                            not reconstructed.
                          </p>
                          <ol>
                            {selectedDecisionEvent.event.gateEvidence.map(
                              (raw, index) => {
                                if (
                                  raw === null ||
                                  typeof raw !== 'object' ||
                                  Array.isArray(raw)
                                )
                                  return null;
                                const evidence = raw as Record<string, unknown>;
                                return (
                                  <li
                                    key={`${String(evidence.gateId)}-${index}`}
                                  >
                                    <strong>
                                      {String(
                                        evidence.gateId ?? 'Unknown gate',
                                      )}
                                      :{' '}
                                      {String(
                                        evidence.outcome ??
                                          'Unknown / Not recorded',
                                      )}
                                    </strong>
                                    <p>
                                      Recorded expression / configured
                                      parameters:
                                    </p>
                                    <pre>
                                      {JSON.stringify(
                                        evidence.configuredExpression ?? null,
                                        null,
                                        2,
                                      )}
                                    </pre>
                                    <p>
                                      Observed gate result:{' '}
                                      {evidence.observedValue === true
                                        ? 'true'
                                        : evidence.observedValue === false
                                          ? 'false'
                                          : 'Unknown / Not recorded'}
                                      . Leaf predicate results and their
                                      configured parameters:
                                    </p>
                                    <pre>
                                      {JSON.stringify(
                                        evidence.predicateResults ?? [],
                                        null,
                                        2,
                                      )}
                                    </pre>
                                    <p>
                                      Numeric indicator measurements are not
                                      recorded; no values are inferred from
                                      another candle window.
                                    </p>
                                  </li>
                                );
                              },
                            )}
                          </ol>
                        </div>
                      ) : (
                        'Not recorded by this observation schema; no indicator values or per-predicate thresholds are reconstructed.'
                      )}
                    </dd>
                  </div>
                </dl>
              </section>
            )}
            <section
              className="decision-inspector-trace"
              aria-label="Recorded gate evaluations"
            >
              <h3>Gate evaluations · recorded order only</h3>
              {selectedDecisionGateTrace.length ? (
                <ol>
                  {selectedDecisionGateTrace.map((gate, index) => (
                    <li
                      key={`${String(gate.gateId ?? 'gate')}:${String(gate.sequence ?? index)}`}
                      data-outcome={String(gate.outcome ?? 'unknown')}
                      data-terminal={gate.terminal === true}
                    >
                      <span className="decision-inspector-trace-index">
                        {typeof gate.sequence === 'number'
                          ? gate.sequence
                          : '—'}
                      </span>
                      <div>
                        <strong>
                          {String(
                            gate.gateLabel ??
                              gate.gateId ??
                              'Gate label missing',
                          )}
                        </strong>
                        <span>
                          {String(gate.outcome ?? 'Outcome missing')}
                          {gate.terminal === true ? ' · terminal decision' : ''}
                        </span>
                        <small>
                          Stage:{' '}
                          {String(
                            gate.parentStage ?? 'Missing source evidence',
                          )}{' '}
                          · Event:{' '}
                          {typeof gate.eventTimestampMs === 'number'
                            ? new Date(gate.eventTimestampMs).toISOString()
                            : 'Missing source evidence'}
                        </small>
                        <small>
                          Observed:{' '}
                          {gate.observedValue === undefined ||
                          gate.observedValue === null
                            ? 'Missing source evidence'
                            : JSON.stringify(gate.observedValue)}{' '}
                          · Threshold:{' '}
                          {gate.threshold === undefined ||
                          gate.threshold === null
                            ? 'Missing source evidence'
                            : JSON.stringify(gate.threshold)}
                        </small>
                        <small>
                          Reason:{' '}
                          {String(gate.reasonCode ?? 'No reason code recorded')}
                          {typeof gate.reason === 'string' && gate.reason.length
                            ? ` · ${gate.reason}`
                            : ''}
                        </small>
                      </div>
                    </li>
                  ))}
                </ol>
              ) : (
                <p role="status">
                  No canonical gate-evaluation records are present on this
                  source event. Historical gate outcomes are not reconstructed.
                </p>
              )}
            </section>
            <p className="decision-inspector-reason">
              <strong>Recorded rejection reason:</strong>{' '}
              {String(
                selectedDecisionEvent.event.reason_code ??
                  selectedDecisionEvent.event.reasonCode ??
                  selectedDecisionEvent.event.reason ??
                  'Missing source evidence',
              )}
            </p>
            {typeof selectedDecisionEvent.event.symbol === 'string' &&
            selectedDecisionEvent.event.symbol.length > 0 ? (
              <TradeCandleInspector
                sourceLabel={
                  selectedDecisionEvent.event.sourcePopulation ===
                  'qepr_observation'
                    ? 'QEPR observation · decision-time evidence'
                    : 'Decision-time evidence'
                }
                timestampLabel="Recorded event timestamp"
                timeViewLabel={
                  selectedDecisionEvent.event.sourcePopulation ===
                  'qepr_observation'
                    ? 'Evaluated candle close'
                    : 'Decision timestamp'
                }
                outcome={{
                  rowId: selectedDecisionEvent.rowId,
                  decisionId:
                    typeof selectedDecisionEvent.event.decision_id === 'string'
                      ? selectedDecisionEvent.event.decision_id
                      : typeof selectedDecisionEvent.event.decisionId ===
                          'string'
                        ? selectedDecisionEvent.event.decisionId
                        : null,
                  symbol: selectedDecisionEvent.event.symbol,
                  timeframe:
                    typeof selectedDecisionEvent.event.timeframe === 'string'
                      ? selectedDecisionEvent.event.timeframe
                      : null,
                  decisionAt:
                    selectedDecisionEvent.event.sourcePopulation ===
                      'qepr_observation' &&
                    typeof selectedDecisionEvent.event.signalCloseTimeMs ===
                      'number'
                      ? selectedDecisionEvent.event.signalCloseTimeMs
                      : selectedDecisionEvent.timestampMs,
                }}
              />
            ) : (
              <p role="status">
                Historical chart unavailable: the source event has no recorded
                symbol identity.
              </p>
            )}
            <dl className="decision-inspector-identities decision-inspector-lineage">
              <div>
                <dt>Order ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.order_id ??
                      selectedDecisionEvent.event.orderId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Fill ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.fill_id ??
                      selectedDecisionEvent.event.fillId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
              <div>
                <dt>Position ID</dt>
                <dd>
                  {String(
                    selectedDecisionEvent.event.position_id ??
                      selectedDecisionEvent.event.positionId ??
                      'Missing source evidence',
                  )}
                </dd>
              </div>
            </dl>
          </aside>
        </div>
      )}
    </div>
  );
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

export function drillCandidateHeatmapCell(
  cell: {
    symbol: string | null;
    strategy: string | null;
    sourceBacked: boolean;
  },
  actions: {
    onSetSymbolFilter: (symbol: string) => void;
    onSetStrategyFilter: (strategy: string) => void;
    onSetTab: (tab: DecisionFunnelViewState['tab']) => void;
  },
): boolean {
  if (!cell.sourceBacked || !cell.symbol || !cell.strategy) return false;
  actions.onSetSymbolFilter(cell.symbol);
  actions.onSetStrategyFilter(cell.strategy);
  actions.onSetTab('funnel');
  return true;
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
          scoutDecisionFunnel={state.scoutDecisionFunnel}
          decisionExplorer={state.decisionExplorer}
          onRefreshDecisionExplorer={(filters) =>
            model.refreshDecisionExplorer(filters)
          }
          onRefreshDecisionExplorerStrategyIdentities={() =>
            model.refreshDecisionExplorerStrategyIdentities()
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
