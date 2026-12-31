import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { BehaviorSubject } from 'rxjs';
import { setAutoTraderRpcRequesterForTests } from '../auto_trader_rsocket';
import { setUiReadRequesterForTests } from '../ui_read_api';
import {
  setLearningRpcRequesterForTests,
  setScoutWorkerRpcRequesterForTests,
} from '../learning_rsocket';
import { AutoTraderModel, type AutoTraderOrder } from './AutoTraderModel';
import {
  autoTraderScoutModel,
  type AutoTraderScoutModel,
} from './AutoTraderScoutModel';
import {
  AutoTraderDiagnosticsModel,
  boundedFunnelHistory,
  candidateBlockerLabel,
  candidateDetailsForReportedStage,
  candidateFunnelDisposition,
  candidateFunnelRecords,
  filterCandidateFunnelRecords,
  filterFunnelCycles,
  groupCandidateFunnelRecords,
  projectDownstreamRuntime,
  parseStrategyRejectionAuditRecords,
  parseScoutDecisionFunnel,
  parsePersistedAutoTraderFunnelSnapshot,
  parsePersistedDecisionAuditLossWatermarkPage,
  parseLearningEvidenceGainWindow,
  STRATEGY_REJECTION_AUDIT_LIMIT,
  type FunnelCycle,
  type FunnelCandidate,
  buildAutoTraderDiagnosticRows,
} from './AutoTraderDiagnosticsModel';

afterEach(() => {
  setAutoTraderRpcRequesterForTests();
  setUiReadRequesterForTests();
  setLearningRpcRequesterForTests();
  setScoutWorkerRpcRequesterForTests();
});

it('queries bounded decision pages with UTC epoch boundaries and preserves unknown totals', async () => {
  const calls: string[] = [];
  const model = new AutoTraderDiagnosticsModel(
    undefined,
    () => 1_800_000_000_000,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    async (path) => {
      calls.push(path);
      return Response.json({
        items: [
          {
            rowId: 'row-1',
            timestampMs: 1_799_999_999_000,
            event: { decision_id: 'decision-1' },
          },
        ],
        page: {
          pageSize: 1,
          hasMore: false,
          nextCursor: null,
          totalMatching: null,
          totalStatus: 'unknown',
        },
        completeness: {
          partial: false,
          queryTruncated: false,
          missingSourceEvidence: false,
        },
        gateEvidence: {
          records: [
            {
              parentStage: 'strategy_evaluation',
              gateId: 'strategy_evaluator:momentum',
              label: 'Momentum evaluator',
              evaluated: 3,
              passed: 2,
              failed: 1,
              deferred: 0,
              skipped: 0,
              notApplicable: 0,
              firstTerminalRejections: 1,
            },
          ],
          missingEvidenceEventCount: 0,
          coverage: 'unknown',
          queryTruncated: false,
        },
      });
    },
  );
  model.setFunnelTimeRange('5m');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(calls.some((path) => /from_ms=1799999700000/.test(path)));
  assert.ok(calls.some((path) => /to_ms=1800000000000/.test(path)));
  assert.ok(calls.some((path) => /limit=100/.test(path)));
  assert.equal(model.state$.value.decisionExplorer.items.length, 1);
  assert.equal(
    model.state$.value.decisionExplorer.page?.totalStatus,
    'unknown',
  );
  assert.equal(model.state$.value.decisionExplorer.page?.totalMatching, null);
  assert.equal(
    model.state$.value.decisionExplorer.gateEvidence?.records[0]?.failed,
    1,
  );
  model.stop();
});

it('loads QEPR observations through the separate candidate-scoped read path', async () => {
  const calls: string[] = [];
  const model = new AutoTraderDiagnosticsModel(
    undefined,
    () => 1_800_000_000_000,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    async (path) => {
      calls.push(path);
      return Response.json({
        items: [
          {
            rowId: 'qepr:DAY001:btc-1d',
            timestampMs: 1_799_999_999_000,
            event: {
              sourcePopulation: 'qepr_observation',
              candidateId: 'DAY001',
              evidenceSchemaVersion: 1,
              gateEvidence: [
                {
                  gateId: 'entry_conditions',
                  configuredExpression: { predicate: 'price_above' },
                  observedValue: false,
                  outcome: 'fail',
                  numericMeasurementsRecorded: false,
                },
              ],
            },
          },
        ],
        page: {
          pageSize: 1,
          hasMore: false,
          nextCursor: null,
          totalMatching: 1,
          totalStatus: 'known',
        },
        sourceStatus: 'available',
        retention: 'latest_retained_record_per_candidate_symbol_timeframe',
      });
    },
  );
  await model.refreshDecisionExplorer({
    source: 'qepr_observation',
    candidate_id: 'DAY001',
    limit: '30',
  });
  assert.match(calls[0] ?? '', /^\/autotrader\/qepr-observations\?/);
  assert.ok(calls[0]?.includes('candidate_id=DAY001'));
  assert.equal(
    model.state$.value.decisionExplorer.items[0]?.event.candidateId,
    'DAY001',
  );
  assert.equal(
    (
      model.state$.value.decisionExplorer.items[0]?.event
        .gateEvidence as Array<{
        outcome: string;
      }>
    )[0]?.outcome,
    'fail',
  );
  model.stop();
});

it('loads live strategy identities independently from selected QEPR observations', async () => {
  const calls: string[] = [];
  const model = new AutoTraderDiagnosticsModel(
    undefined,
    () => 1_800_000_000_000,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    async (path) => {
      calls.push(path);
      return Response.json({
        items: [
          { event: { strategy: 'live-momentum' } },
          { event: { strategy: 'live-trade-flow' } },
        ],
      });
    },
  );
  await model.refreshDecisionExplorer({
    source: 'qepr_observation',
    candidate_id: 'DAY001',
    limit: '30',
  });
  const qeprItems = model.state$.value.decisionExplorer.items;
  await model.refreshDecisionExplorerStrategyIdentities();
  assert.match(calls.at(-1) ?? '', /\/autotrader\/decisions\?/);
  assert.deepEqual(model.state$.value.decisionExplorer.strategyIdentities, [
    'live-momentum',
    'live-trade-flow',
  ]);
  assert.equal(model.state$.value.decisionExplorer.items, qeprItems);
  model.stop();
});

it('keeps cursor pagination bounded and uses the applied custom UTC interval', async () => {
  const calls: string[] = [];
  const model = new AutoTraderDiagnosticsModel(
    undefined,
    () => 1_800_000_000_000,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    async (path) => {
      calls.push(path);
      const page =
        calls.length === 1
          ? {
              pageSize: 100,
              hasMore: true,
              nextCursor: 'opaque-2',
              totalMatching: null,
              totalStatus: 'unknown',
            }
          : {
              pageSize: 1,
              hasMore: false,
              nextCursor: null,
              totalMatching: null,
              totalStatus: 'unknown',
            };
      return Response.json({
        items: [],
        page,
        completeness: {
          partial: false,
          queryTruncated: false,
          missingSourceEvidence: false,
        },
      });
    },
  );
  model.setFunnelCustomRange(1_799_999_000_000, 1_799_999_060_000);
  await new Promise((resolve) => setTimeout(resolve, 0));
  await model.loadMoreDecisionExplorer();
  assert.equal(calls.length, 2);
  assert.ok(
    calls.every(
      (path) =>
        path.includes('from_ms=1799999000000') &&
        path.includes('to_ms=1799999060000'),
    ),
  );
  assert.ok(calls[0].includes('limit=100'));
  assert.ok(calls[1].includes('cursor=opaque-2'));
  model.stop();
});

it('preserves filters across ranges and cursor-paginates recorded exact decision evidence', async () => {
  const calls: string[] = [];
  let callNumber = 0;
  const model = new AutoTraderDiagnosticsModel(
    undefined,
    () => 1_800_000_000_000,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    async (path) => {
      calls.push(path);
      callNumber++;
      const isIdentityRead = path.includes('decision_id=decision-7');
      const items =
        callNumber === 1
          ? [
              {
                rowId: 'source-row',
                timestampMs: 1_799_999_999_000,
                event: {
                  decision_id: 'decision-7',
                  opportunity_id: 'opportunity-4',
                },
              },
            ]
          : isIdentityRead && callNumber === 2
            ? [
                {
                  rowId: 'decision-a',
                  timestampMs: 1_799_999_998_000,
                  event: {
                    decision_id: 'decision-7',
                    gate: 'signal',
                    outcome: 'passed',
                  },
                },
              ]
            : [
                {
                  rowId: 'decision-b',
                  timestampMs: 1_799_999_997_000,
                  event: {
                    decision_id: 'decision-7',
                    gate: 'risk',
                    outcome: 'rejected',
                  },
                },
              ];
      return Response.json({
        items,
        page: {
          pageSize: items.length,
          hasMore: callNumber === 2,
          nextCursor: callNumber === 2 ? 'identity-next' : null,
          totalMatching: null,
          totalStatus: 'unknown',
        },
        completeness: {
          partial: false,
          queryTruncated: false,
          missingSourceEvidence: false,
        },
      });
    },
  );
  await model.refreshDecisionExplorer({ strategy: 'alpha' });
  model.selectDecisionExplorerRow('source-row');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(calls.some((path) => path.includes('decision_id=decision-7')));
  await model.loadMoreDecisionExplorer();
  assert.ok(calls.at(-1)?.includes('cursor=identity-next'));
  assert.ok(calls.at(-1)?.includes('decision_id=decision-7'));
  model.setFunnelTimeRange('15m');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(calls.at(-1)?.includes('from_ms=1799999100000'));
  assert.ok(calls.at(-1)?.includes('decision_id=decision-7'));
  model.stop();
});

function evidenceGainRecord(overrides: Record<string, unknown> = {}) {
  return {
    schema_version: 3,
    record_id: 'gain-record-1',
    outcome_event_id: 'outcome-1',
    coverage_event_id: 'coverage-event-1',
    coverage_source_event_id: 'source-event-1',
    coverage_profile_id: 'profile-1',
    coverage_source_profile_id: 'profile-1',
    coverage_source_profile_version: 5,
    coverage_attempt_started_at_ms: 1_799_999_999_000,
    coverage_observed_at_ms: 1_800_000_000_100,
    reconciliation_event_id: 'reconciliation-event-1',
    reconciliation_source_event_id: 'source-event-1',
    reconciliation_profile_id: 'profile-1',
    reconciliation_opportunity_id: 'opportunity-1',
    reconciliation_observed_at_ms: 1_800_000_000_200,
    reconciliation_match_ledger_epoch: 'match-epoch-1',
    reconciliation_financial_evidence_epoch: 'financial-epoch-1',
    reconciliation_observed_max_cursor: 10,
    coverage_blocked_reasons: [],
    reconciliation_blocked_reasons: [],
    source_event_id: 'source-event-1',
    trade_id: 'trade-1',
    episode_id: 'episode-1',
    profile_id: 'profile-1',
    profile_hash: 'hash-1',
    profile_version: 5,
    execution_mode: 'paper',
    evidence_cohort_id: 'BTC-USDT|live-momentum|profile:profile-1',
    evidence_request_id: 'request-1',
    evidence_request_attempt: 2,
    observed_at_ms: 1_800_000_000_300,
    coverage_before_status: 'stale',
    coverage_after_status: 'fresh',
    sample_count_before: 8,
    sample_count_after: 10,
    effective_sample_size_before: 7.25,
    effective_sample_size_after: 8.5,
    last_sample_before_ms: 1_799_900_000_000,
    last_sample_after_ms: 1_800_000_000_100,
    new_coverage_observed: true,
    request_closed_at_ms: 1_800_000_000_250,
    cost_status: 'complete',
    reconciliation_status: 'reconciled',
    eligibility_status: 'accepted',
    blocked_reasons: [],
    ...overrides,
  };
}

function evidenceGainsResponse(overrides: Record<string, unknown> = {}) {
  const summary = {
    observed_fresh_coverage_transitions: 3,
    effective_sample_delta_known_records: 2,
    observed_positive_effective_sample_gain_records: 1,
    observed_positive_effective_sample_delta: 0.75,
    independently_accepted_gain_records: 1,
    independently_accepted_effective_sample_delta: 0.5,
    blocked_or_unreconciled_records: 2,
  };
  return {
    schema_version: 1,
    as_of_ms: 1_800_000_000_000,
    provenance: {
      latestPersistedWindowEventAtMs: 1_799_999_000_000,
    },
    total_count: 1,
    returned_count: 1,
    omitted_count: 0,
    summary_record_count: 1,
    retained_window_summary_complete: true,
    retained_window_summary_status: 'complete',
    retained_window_summary_scope:
      'all currently retained evidence-gain records matching since_ms, independent of page cursor; not all ScoutOutcome events',
    retention_limit: 10_000,
    retention_overflowed: false,
    next_before_observed_at_ms: null,
    next_before_record_id: null,
    summary,
    retained_window_summary: summary,
    records: [evidenceGainRecord()],
    ...overrides,
  };
}

function diagnosticsSourceFixture() {
  const base = new AutoTraderModel().state$.value;
  const state$ = new BehaviorSubject(base);
  let starts = 0;
  let stops = 0;
  return {
    source: {
      state$,
      start: () => starts++,
      stop: () => stops++,
    } as unknown as AutoTraderModel,
    get starts() {
      return starts;
    },
    get stops() {
      return stops;
    },
  };
}

function diagnosticsScoutSourceFixture() {
  const state$ = new BehaviorSubject(autoTraderScoutModel.state$.value);
  let starts = 0;
  let stops = 0;
  return {
    source: {
      state$,
      start: () => starts++,
      stop: () => stops++,
    } as unknown as AutoTraderScoutModel,
    get starts() {
      return starts;
    },
    get stops() {
      return stops;
    },
  };
}

function funnelCycle(
  cycleId: string,
  timestampMs: number,
  candidateDetails: FunnelCycle['candidateDetails'] = [],
): FunnelCycle {
  return {
    cycleId,
    timestampMs,
    outcome: 'candidates_rejected',
    rawSignalCount: 1,
    allowedSignalCount: 1,
    strategyCandidateCount: 1,
    eligibleCandidateCount: 1,
    rejectedCandidateCount: 1,
    selectedCandidateCount: 0,
    orderAttemptCount: 0,
    submittedOrderCount: 0,
    fillConfirmed: false,
    detail: '',
    candidateDetails,
  };
}

function scoutFunnelPayload(
  options: {
    window?: 'latest' | '1h' | '24h' | '7d';
    groupBy?: 'symbol' | 'strategy' | 'pair';
    detailSource?: 'planner_candidates' | 'instances' | 'outcomes';
    page?: number;
  } = {},
) {
  const detailSource = options.detailSource ?? 'planner_candidates';
  const page = options.page ?? 0;
  return {
    datasetVersion: 1,
    source: 'scout_records',
    window: options.window ?? 'latest',
    requestedSinceMs: options.window === 'latest' ? null : 1_799_996_400_000,
    generatedAtMs: 1_800_000_000_000,
    groupBy: options.groupBy ?? 'strategy',
    populations: {
      planner: {
        requests: 4,
        candidateRecords: 8,
        inputCandidateRecords: 4,
        expandedCandidateRecords: 4,
        callerMarkedEligibleExpandedCandidateRecords: 2,
        selectedExpandedCandidateRecords: 1,
        notSelectedExpandedCandidateRecords: 3,
        selectedAuditDecisionIds: 1,
        malformedRecords: 0,
        complete: true,
        truncated: false,
        scannedRequests: 4,
        scannedRows: 4,
        payloadBytes: 4_096,
        oversizedRows: 0,
        byteBudgetExhausted: false,
      },
      simulatedInstances: {
        records: 1,
        distinctDecisionIds: 1,
        malformedRecords: 0,
        complete: true,
        truncated: false,
        scannedRows: 1,
        payloadBytes: 1_024,
        oversizedRows: 0,
        byteBudgetExhausted: false,
      },
      evaluatedOutcomes: {
        records: 2,
        distinctDecisionIds: 1,
        distinctSampleGroupIds: 1,
        malformedRecords: 0,
        complete: false,
        truncated: true,
        scannedRows: 2,
        payloadBytes: 2_048,
        oversizedRows: 0,
        byteBudgetExhausted: false,
      },
      marketGeneratedSignals: {
        available: false,
        reason: 'not_persisted_in_scout_search_ledger',
      },
      physicalPositionsAndFills: {
        available: false,
        reason: 'not a PM or Paper lifecycle',
      },
      learningAcceptedExcludedAndEffectiveGain: {
        available: false,
        reason: 'not durably exposed by Strategy',
      },
    },
    groups: [
      {
        key: 'trend-50-200',
        symbol: null,
        strategy: 'trend-50-200',
        planner: {
          submittedPlanRequests: 4,
          submittedInputCandidateRecords: 4,
          expandedCandidateRecords: 4,
          callerMarkedEligibleExpandedCandidates: 2,
          selectedExpandedCandidates: 1,
          notSelectedExpandedCandidates: 3,
          selectedAuditDecisionIds: 1,
        },
        instances: {
          aggregateComplete: true,
          simulatedInstanceRecords: 1,
          distinctDecisionIds: 1,
          evaluatedInstanceRecords: 0,
          stillOpenInstanceRecords: 1,
        },
        outcomes: {
          aggregateComplete: false,
          evaluatedOutcomeRecords: 2,
          distinctDecisionIds: 1,
          distinctSampleGroupIds: 1,
        },
      },
    ],
    detailSource,
    page,
    pageSize: 25,
    totalDetailRecords: detailSource === 'outcomes' ? 2 : 8,
    hasMore: detailSource === 'outcomes' && page === 0,
    items: [{ candidate_id: 'candidate-1', decision_id: 'decision-1' }],
  };
}

function scoutFunnelEnvelope(data: ReturnType<typeof scoutFunnelPayload>) {
  return {
    datasetVersion: 1,
    source: 'learning.scout_decision_funnel_fanout',
    requested: {
      window: data.window,
      groupBy: data.groupBy,
      detailSource: data.detailSource,
      page: data.page,
      pageSize: data.pageSize,
    },
    coverage: {
      complete: false,
      targetWorkers: 3,
      respondedWorkers: 2,
      failedWorkers: 1,
      incompleteWorkers: 1,
      incompleteStrategies: [
        { strategy: 'scout-b', populations: ['evaluatedOutcomes'] },
      ],
    },
    byStrategy: {
      'scout-a': { status: 200, data },
      'scout-b': { status: 200, data: { ...data, groups: [] } },
      'scout-c': { status: 503, data: null, error: 'worker unavailable' },
    },
    workerErrors: [
      { strategy: 'scout-c', status: 503, error: 'worker unavailable' },
    ],
  };
}

function persistedFunnelPayload() {
  const window = (
    name: '1h' | '24h' | '7d',
    status: 'complete' | 'partial' | 'unknown',
  ) => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    completeness: {
      status,
      missingOpportunityIdentityCount: status === 'unknown' ? null : 2,
      missingDecisionIdentityCount: status === 'unknown' ? null : 3,
      missingOrderIdentityCount: status === 'unknown' ? null : 4,
      missingFillIdentityCount: status === 'unknown' ? null : 5,
      missingRejectionIdentityCount: status === 'unknown' ? null : 6,
      queueLossCount: status === 'unknown' ? null : 0,
      sourceRecordLimitReached: status === 'partial',
    },
    metrics: {
      uniqueOpportunities: status === 'unknown' ? null : 3,
      evaluatedDecisions: 5,
      orderAttempts: status === 'partial' ? null : 2,
      acceptedOrders: 1,
      actualFills: 1,
      partiallyFilledOrders: 1,
      strategyRejections: 1,
      orderRejections: 1,
    },
    linkedLifecycle:
      name === '24h'
        ? {
            identity:
              'canonical_decision_id:v1 + strategy; trade_id:v1 for position lifecycle',
            sourceSignalEvents: 8,
            strategyEvaluations: 12,
            strategyGateBlockedEvaluations: 7,
            executionPreflightBlockedEvaluations: 2,
            positionsOpened: 2,
            positionsClosed: 1,
            blockerCountsMayOverlap: true,
          }
        : undefined,
  });
  const routine = (name: '1h' | '24h' | '7d') => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    coverageStartMs: 1_799_990_000_000,
    source: 'auto_trader.audit.memory',
    durability: 'transient',
    completeness: {
      status: 'partial',
      missingOpportunityIdentityCount: 1,
      identityOverflowCount: 0,
      droppedAggregateCount: 0,
      historyDurable: false,
    },
    metrics: {
      routineEvaluations: 12,
      durableRowsSuppressed: 12,
      uniqueOpportunities: 3,
      repeatedEvaluations: null,
    },
    groups: [
      {
        bucketStartMs: 1_799_999_940_000,
        symbol: 'BTC-USDT',
        strategy: 'live-momentum',
        phase: 'neutral_probe',
        evaluationCount: 12,
        uniqueOpportunities: 3,
        repeatedEvaluations: null,
        missingOpportunityIdentityCount: 1,
        identityOverflowCount: 0,
      },
    ],
  });
  return {
    schemaVersion: 2,
    source: 'auto_trader.audit',
    asOfMs: 1_800_000_000_000,
    windows: [
      window('1h', 'unknown'),
      window('24h', 'partial'),
      window('7d', 'complete'),
    ],
    routineDiagnostics: [routine('1h'), routine('24h'), routine('7d')],
  };
}

function activityOrder(
  overrides: Partial<AutoTraderOrder> = {},
): AutoTraderOrder {
  return {
    timestamp: 1_800_000_000_000,
    symbol: 'AVAX-USDT',
    side: 'buy',
    order_type: 'limit',
    purpose: 'signal',
    quantity: 1,
    filled_quantity: 0,
    status: 'expired_or_cancelled',
    realized_pnl: 0,
    ...overrides,
  };
}

describe('buildAutoTraderDiagnosticRows', () => {
  it('groups gate hits, computes readiness and expands details', () => {
    const rows = buildAutoTraderDiagnosticRows(
      [
        {
          symbol: 'ETH-USDT',
          direction: 'long',
          gate: 'Spread',
          count: 2,
          last_detail: 'wide',
          distance_to_pass: 0.5,
        },
        {
          symbol: 'ETH-USDT',
          direction: 'long',
          gate: 'Volume',
          count: 1,
          last_detail: 'low',
          distance_to_pass: 0.25,
        },
        {
          symbol: 'BTC-USDT',
          direction: 'short',
          gate: 'Readiness',
          count: 1,
          last_detail: 'ready',
          distance_to_pass: 0,
        },
      ],
      new Set(['ETH-USDT:long']),
    );

    assert.deepEqual(
      rows.map((row) => row.kind),
      ['symbol', 'symbol', 'gate', 'gate'],
    );
    const btc = rows[0];
    assert.equal(btc.kind, 'symbol');
    if (btc.kind !== 'symbol') return;
    assert.equal(btc.readinessScore, 100);
    assert.equal(btc.expanded, false);
    const eth = rows[1];
    assert.equal(eth.kind, 'symbol');
    if (eth.kind !== 'symbol') return;
    assert.equal(eth.distance, 0.5);
    assert.equal(eth.readinessScore, 57);
    assert.equal(eth.expanded, true);
  });

  it('treats missing distances as a full readiness penalty', () => {
    const [row] = buildAutoTraderDiagnosticRows(
      [
        {
          symbol: 'SOL-USDT',
          direction: 'long',
          gate: 'Liquidity',
          count: 1,
          last_detail: 'missing',
          distance_to_pass: null,
        },
      ],
      new Set(),
    );
    assert.equal(row.kind, 'symbol');
    if (row.kind === 'symbol') {
      assert.equal(row.distance, null);
      assert.equal(row.readinessScore, 50);
    }
  });
});

describe('AutoTraderDiagnosticsModel', () => {
  it('classifies blocked candidates from explicit stage and selected eligibility evidence', () => {
    const candidate: FunnelCandidate = {
      decisionId: 'blocked-1',
      symbol: 'BTC-USDT',
      strategy: 'trend-50-200',
      stage: 'strategy_rejected',
      observed: {},
      required: {},
      checks: {},
      evidenceContract: null,
      reasons: ['BTC close below SMA200'],
      selectionMode: null,
      strictEligibility: true,
      exploratoryEligibility: null,
    };
    assert.equal(
      candidateFunnelDisposition(candidate, 'strictEligibility'),
      'blocked',
      'an explicit rejection stage takes precedence over eligibility metadata',
    );
    assert.equal(candidateBlockerLabel(candidate), 'BTC close below SMA200');
    assert.equal(
      candidateFunnelDisposition(
        { ...candidate, stage: 'selected', strictEligibility: true },
        'strictEligibility',
      ),
      'not_blocked',
    );
    assert.equal(
      candidateFunnelDisposition(
        { ...candidate, stage: 'prepared_candidate', strictEligibility: null },
        'strictEligibility',
      ),
      'unknown',
    );
  });

  it('parses persisted loss watermarks from the bounded audit stage without treating them as decisions', () => {
    const observedAtMs = 1_800_000_000_000;
    const window = (windowMs: number) => {
      const fromMs = observedAtMs - windowMs;
      return {
        window_ms: windowMs,
        from_ms: fromMs,
        dropped_events: 2,
        coalesced_decisions: 3,
        complete: true,
        coverage_start_ms: fromMs,
        history_truncated_through_ms: null,
      };
    };
    const event = {
      stage: 'decision_queue_loss_watermark',
      timestamp: observedAtMs,
      decision_audit_loss_watermark: {
        observed_at_ms: observedAtMs,
        queue_started_at_ms: observedAtMs - 10 * 24 * 60 * 60 * 1_000,
        retained_loss_events: 5,
        retained_loss_history_capacity: 65_536,
        history_truncated_through_ms: null,
        one_hour: window(60 * 60 * 1_000),
        twenty_four_hours: window(24 * 60 * 60 * 1_000),
        seven_days: window(7 * 24 * 60 * 60 * 1_000),
      },
    };
    const parsed = parsePersistedDecisionAuditLossWatermarkPage(
      { items: [event] },
      observedAtMs + 1_000,
    );
    assert.equal(parsed?.status, 'available');
    assert.equal(parsed?.watermark.oneHour.droppedEvents, 2);
    assert.equal(parsed?.watermark.oneHour.coalescedDecisions, 3);
    assert.equal(
      parsePersistedDecisionAuditLossWatermarkPage(
        { items: [{ ...event, stage: 'decision' }] },
        observedAtMs + 1_000,
      ),
      null,
    );
  });

  it('loads the bounded persisted loss event independently and retains stale data on API failure', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const observedAtMs = 1_800_000_000_000;
    const fromMs = observedAtMs - 60 * 60 * 1_000;
    const event = {
      stage: 'decision_queue_loss_watermark',
      timestamp: observedAtMs,
      decision_audit_loss_watermark: {
        observed_at_ms: observedAtMs,
        queue_started_at_ms: fromMs - 1,
        retained_loss_events: 5,
        retained_loss_history_capacity: 65_536,
        history_truncated_through_ms: null,
        one_hour: {
          window_ms: 60 * 60 * 1_000,
          from_ms: fromMs,
          dropped_events: 3,
          coalesced_decisions: 2,
          complete: true,
          coverage_start_ms: fromMs,
          history_truncated_through_ms: null,
        },
        twenty_four_hours: {
          window_ms: 24 * 60 * 60 * 1_000,
          from_ms: observedAtMs - 24 * 60 * 60 * 1_000,
          dropped_events: 3,
          coalesced_decisions: 2,
          complete: false,
          coverage_start_ms: fromMs - 1,
          history_truncated_through_ms: null,
        },
        seven_days: {
          window_ms: 7 * 24 * 60 * 60 * 1_000,
          from_ms: observedAtMs - 7 * 24 * 60 * 60 * 1_000,
          dropped_events: 3,
          coalesced_decisions: 2,
          complete: false,
          coverage_start_ms: fromMs - 1,
          history_truncated_through_ms: null,
        },
      },
    };
    let fail = false;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => observedAtMs + 1_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => new Response('{}'),
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () =>
        fail
          ? new Response('', { status: 503 })
          : new Response(JSON.stringify({ items: [event] })),
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.status,
      'available',
    );
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.data?.watermark
        .oneHour.droppedEvents,
      3,
    );
    fail = true;
    await model.refreshPersistedDecisionAuditLossWatermark();
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.status,
      'stale',
    );
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.data
        ?.sourceTimestampMs,
      observedAtMs,
    );
    model.stop();
  });

  it('parses canonical funnel populations without conflating zero and unknown', () => {
    const payload = persistedFunnelPayload();
    const parsed = parsePersistedAutoTraderFunnelSnapshot(payload);
    assert.ok(parsed);
    const oneHour = parsed.windows.find((row) => row.window === '1h');
    assert.equal(oneHour?.completeness.status, 'unknown');
    assert.equal(oneHour?.metrics.uniqueOpportunities, null);
    assert.equal(oneHour?.completeness.queueLossCount, null);
    const day = parsed.windows.find((row) => row.window === '24h');
    assert.equal(day?.completeness.status, 'partial');
    assert.equal(day?.completeness.missingDecisionIdentityCount, 3);
    assert.equal(day?.completeness.missingOrderIdentityCount, 4);
    assert.equal(day?.completeness.missingFillIdentityCount, 5);
    assert.equal(day?.completeness.missingRejectionIdentityCount, 6);
    assert.equal(day?.completeness.sourceRecordLimitReached, true);
    assert.equal(day?.metrics.orderAttempts, null);
    assert.equal(day?.metrics.actualFills, 1);
    assert.equal(day?.linkedLifecycle?.sourceSignalEvents, 8);
    assert.equal(day?.linkedLifecycle?.strategyGateBlockedEvaluations, 7);
    assert.equal(day?.linkedLifecycle?.blockerCountsMayOverlap, true);
    const week = parsed.windows.find((row) => row.window === '7d');
    assert.equal(week?.completeness.status, 'complete');
    assert.equal(week?.metrics.orderAttempts, 2);
    assert.equal(week?.completeness.queueLossCount, 0);
    const routine = parsed.routineDiagnostics?.find(
      (row) => row.window === '24h',
    );
    assert.equal(routine?.durability, 'transient');
    assert.equal(routine?.metrics.routineEvaluations, 12);
    assert.equal(routine?.metrics.uniqueOpportunities, 3);
    assert.equal(routine?.metrics.repeatedEvaluations, null);
    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({ ...payload, schemaVersion: 1 }),
      null,
    );
    const selectedWindow = parsePersistedAutoTraderFunnelSnapshot({
      ...payload,
      windows: [payload.windows[1]!],
    });
    assert.deepEqual(
      selectedWindow?.windows.map((row) => row.window),
      ['24h'],
    );
    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({
        ...payload,
        windows: [
          {
            ...payload.windows[0],
            metrics: { ...payload.windows[0]!.metrics, acceptedOrders: -1 },
          },
          ...payload.windows.slice(1),
        ],
      }),
      null,
    );
  });

  it('parses QEPR completed-candle evidence separately from funnel populations', () => {
    const payload = {
      ...persistedFunnelPayload(),
      qeprCompletedCandleActivity: {
        status: 'available',
        source: 'auto_trader.qepr_observation_records',
        asOfMs: 1_800_000_000_000,
        activePortfolioRevisionId: 'portfolio-r7',
        workerPollIntervalMs: 60_000,
        timeWindowCountsStatus:
          'unavailable_latest_retained_rows_are_not_rolling_counts',
        items: [
          {
            candidateId: 'DAY001',
            configurationHash: 'sha256:day001',
            portfolioRevisionId: 'portfolio-r7',
            state: 'persisted_completed_candle_evaluation',
            symbol: 'BTCUSDT',
            timeframe: '1d',
            evaluatedAtMs: 1_799_999_999_000,
            signalCloseTimeMs: 1_799_900_000_000,
            sourceCandleIdentity: 'btc-day-7',
            entryConditionsMet: false,
            regimeConditionsMet: true,
            eligible: false,
            gateEvidence: [{ gateId: 'entry_conditions', outcome: 'fail' }],
          },
        ],
      },
    };
    const parsed = parsePersistedAutoTraderFunnelSnapshot(payload);
    assert.equal(
      parsed?.qeprCompletedCandleActivity?.items[0]?.candidateId,
      'DAY001',
    );
    assert.equal(
      parsed?.qeprCompletedCandleActivity?.items[0]?.eligible,
      false,
    );
    assert.equal(parsed?.windows[0]?.metrics.evaluatedDecisions, 5);
    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({
        ...payload,
        qeprCompletedCandleActivity: {
          ...payload.qeprCompletedCandleActivity,
          items: [
            {
              ...payload.qeprCompletedCandleActivity.items[0],
              evaluatedAtMs: -1,
            },
          ],
        },
      })?.qeprCompletedCandleActivity,
      null,
    );
  });

  it('keeps opportunities, multiple decisions, order outcomes, fills and queue loss as separate metrics', () => {
    const payload = persistedFunnelPayload();
    payload.windows[1]!.metrics = {
      uniqueOpportunities: 2,
      evaluatedDecisions: 4,
      orderAttempts: 3,
      acceptedOrders: 1,
      actualFills: 2,
      partiallyFilledOrders: 1,
      strategyRejections: 1,
      orderRejections: 1,
    };
    payload.windows[1]!.completeness = {
      status: 'partial',
      missingOpportunityIdentityCount: 1,
      missingDecisionIdentityCount: 2,
      missingOrderIdentityCount: 0,
      missingFillIdentityCount: 0,
      missingRejectionIdentityCount: 0,
      queueLossCount: 3,
      sourceRecordLimitReached: false,
    };
    const parsed = parsePersistedAutoTraderFunnelSnapshot(payload);
    const day = parsed?.windows.find((row) => row.window === '24h');
    assert.deepEqual(day?.metrics, {
      uniqueOpportunities: 2,
      evaluatedDecisions: 4,
      orderAttempts: 3,
      acceptedOrders: 1,
      actualFills: 2,
      partiallyFilledOrders: 1,
      strategyRejections: 1,
      orderRejections: 1,
    });
    assert.equal(day?.completeness.missingOpportunityIdentityCount, 1);
    assert.equal(day?.completeness.missingDecisionIdentityCount, 2);
    assert.equal(day?.completeness.sourceRecordLimitReached, false);
    assert.equal(day?.completeness.queueLossCount, 3);
  });

  it('parses retained-window evidence-gain coverage separately from page summaries', () => {
    const complete = parseLearningEvidenceGainWindow(evidenceGainsResponse());
    assert.ok(complete);
    assert.equal(complete.complete, true);
    assert.equal(complete.latestPersistedEventAtMs, 1_799_999_000_000);
    assert.equal(complete.recordCount, 1);
    assert.equal(complete.summary.independentlyAcceptedGainRecords, 1);
    assert.match(complete.scope, /not all ScoutOutcome events/);
    assert.deepEqual(complete.recentRecords[0], {
      recordId: 'gain-record-1',
      outcomeEventId: 'outcome-1',
      evidenceRequestId: 'request-1',
      evidenceRequestAttempt: 2,
      evidenceCohortId: 'BTC-USDT|live-momentum|profile:profile-1',
      requestProfileId: 'profile-1',
      coverageProfileId: 'profile-1',
      sourceProfileId: 'profile-1',
      sourceProfileVersion: 5,
      requestProfileVersion: 5,
      observedAtMs: 1_800_000_000_300,
      coverageBeforeStatus: 'stale',
      coverageAfterStatus: 'fresh',
      sampleCountBefore: 8,
      sampleCountAfter: 10,
      effectiveSampleSizeBefore: 7.25,
      effectiveSampleSizeAfter: 8.5,
      effectiveSampleDelta: 1.25,
      newCoverageObserved: true,
      costStatus: 'complete',
      reconciliationStatus: 'reconciled',
      eligibilityStatus: 'accepted',
      blockedReasons: [],
    });

    const legacy = parseLearningEvidenceGainWindow(
      evidenceGainsResponse({
        records: [
          evidenceGainRecord({
            schema_version: 2,
            effective_sample_size_before: null,
            effective_sample_size_after: null,
            coverage_profile_id: null,
            coverage_source_profile_version: null,
            profile_version: null,
            eligibility_status: 'blocked',
            cost_status: 'unknown',
            reconciliation_status: 'unknown',
            blocked_reasons: ['legacy_unlinked_accepted_record'],
            coverage_blocked_reasons: ['coverage_incomplete'],
          }),
        ],
      }),
    );
    assert.equal(legacy?.recentRecords[0]?.effectiveSampleDelta, null);
    assert.equal(legacy?.recentRecords[0]?.requestProfileVersion, null);
    assert.equal(legacy?.recentRecords[0]?.coverageProfileId, null);
    assert.deepEqual(legacy?.recentRecords[0]?.blockedReasons, [
      'legacy_unlinked_accepted_record',
      'coverage_incomplete',
    ]);

    assert.equal(
      parseLearningEvidenceGainWindow(
        evidenceGainsResponse({
          records: [evidenceGainRecord({ effective_sample_size_after: -1 })],
        }),
      ),
      null,
    );

    const partial = parseLearningEvidenceGainWindow(
      evidenceGainsResponse({
        total_count: 2,
        returned_count: 1,
        omitted_count: 1,
        summary_record_count: 2,
        retained_window_summary_complete: false,
        retained_window_summary_status: 'retention_overflowed',
        retention_overflowed: true,
      }),
    );
    assert.equal(partial?.complete, false);
    assert.equal(partial?.latestPersistedEventAtMs, 1_799_999_000_000);
    assert.equal(partial?.coverageStatus, 'retention_overflowed');
    assert.equal(
      parseLearningEvidenceGainWindow(
        evidenceGainsResponse({ retained_window_summary_complete: false }),
      ),
      null,
    );
  });

  it('parses only strategy-rejection audit records and marks the row cap', () => {
    const parsed = parseStrategyRejectionAuditRecords({
      items: [
        {
          stage: 'strategy_rejection',
          decision_id: 'decision-1',
          timestamp: 1_800_000_000_000,
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          reason: 'BTC trend gate rejected',
          entry_gate: {
            observed: { close: 60_000 },
            thresholds: { sma200: 72_000 },
          },
        },
        { stage: 'decision', decision_id: 'other-stage' },
      ],
    });
    assert.deepEqual(parsed, {
      records: [
        {
          recordKey: 'decision-1',
          decisionId: 'decision-1',
          timestampMs: 1_800_000_000_000,
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          reason: 'BTC trend gate rejected',
          entryGate: {
            observed: { close: 60_000 },
            thresholds: { sma200: 72_000 },
          },
        },
      ],
      capped: false,
    });
    assert.equal(parseStrategyRejectionAuditRecords({}), null);
    assert.equal(
      parseStrategyRejectionAuditRecords({
        items: Array.from({ length: STRATEGY_REJECTION_AUDIT_LIMIT }, () => ({
          stage: 'strategy_rejection',
        })),
      })?.capped,
      true,
    );
  });

  it('validates the separate Scout durable-funnel DTO and preserves incomplete coverage', () => {
    const parsed = parseScoutDecisionFunnel(
      scoutFunnelEnvelope(scoutFunnelPayload()),
    );
    assert.equal(parsed?.source, 'learning.scout_decision_funnel_fanout');
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.populations.planner
        .selectedExpandedCandidateRecords,
      1,
    );
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.populations.evaluatedOutcomes
        .truncated,
      true,
    );
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.populations.simulatedInstances
        .stillOpenInstanceRecords,
      1,
    );
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.groups[0]?.instances
        .aggregateComplete,
      true,
    );
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.groups[0]?.outcomes
        .aggregateComplete,
      false,
    );
    assert.equal(parsed?.coverage.failedWorkers, 1);
    assert.deepEqual(parsed?.coverage.incompleteStrategies, [
      { strategy: 'scout-b', populations: ['evaluatedOutcomes'] },
    ]);
    assert.equal(parsed?.workerErrors[0]?.strategy, 'scout-c');
    assert.equal(
      parsed?.byStrategy['scout-a']?.data?.populations.marketGeneratedSignals
        .available,
      false,
    );
    assert.equal(parseScoutDecisionFunnel({ source: 'scout_records' }), null);
  });

  it('loads the retained Learning evidence-gain window and keeps its completeness visible on failures', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const requests: string[] = [];
    let responseMode: 'complete' | 'overflow' | 'failure' = 'complete';
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => new Response('{}'),
      async (path) => {
        requests.push(path);
        if (responseMode === 'failure')
          return new Response('', { status: 503 });
        return new Response(
          JSON.stringify(
            responseMode === 'overflow'
              ? evidenceGainsResponse({
                  total_count: 2,
                  returned_count: 1,
                  omitted_count: 1,
                  summary_record_count: 2,
                  retained_window_summary_complete: false,
                  retained_window_summary_status: 'retention_overflowed',
                  retention_overflowed: true,
                })
              : evidenceGainsResponse(),
          ),
        );
      },
    );

    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.learningEvidenceGains.status, 'available');
    assert.equal(model.state$.value.learningEvidenceGains.data?.complete, true);
    assert.deepEqual(requests, ['/learning/evidence-gains?limit=25']);

    responseMode = 'overflow';
    await model.refreshLearningEvidenceGains();
    assert.equal(
      model.state$.value.learningEvidenceGains.data?.complete,
      false,
    );
    assert.equal(
      model.state$.value.learningEvidenceGains.data?.summary
        .independentlyAcceptedGainRecords,
      1,
    );
    assert.equal(
      model.state$.value.learningEvidenceGains.data?.omittedRecentRecords,
      1,
      'recent detail is paged while the retained summary continues to cover both records',
    );

    responseMode = 'failure';
    await model.refreshLearningEvidenceGains();
    assert.equal(model.state$.value.learningEvidenceGains.status, 'stale');
    assert.equal(
      model.state$.value.learningEvidenceGains.data?.complete,
      false,
    );
    assert.match(model.state$.value.learningEvidenceGains.error ?? '', /503/);
    model.stop();
  });

  it('loads the bounded persisted decision-queue watermark and keeps its last sample stale on failure', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const observedAtMs = 1_800_000_000_000;
    const queueStartedAtMs = observedAtMs - 10 * 24 * 60 * 60 * 1_000;
    const windowPayload = (windowMs: number) => {
      const fromMs = observedAtMs - windowMs;
      return {
        window_ms: windowMs,
        from_ms: fromMs,
        dropped_events: 2,
        coalesced_decisions: 3,
        complete: true,
        coverage_start_ms: fromMs,
        history_truncated_through_ms: null,
      };
    };
    let fail = false;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => observedAtMs,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => new Response('{}'),
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => {
        if (fail) return new Response('', { status: 503 });
        return new Response(
          JSON.stringify({
            items: [
              {
                stage: 'decision_queue_loss_watermark',
                timestamp: observedAtMs,
                decision_audit_loss_watermark: {
                  observed_at_ms: observedAtMs,
                  queue_started_at_ms: queueStartedAtMs,
                  retained_loss_events: 5,
                  retained_loss_history_capacity: 65_536,
                  history_truncated_through_ms: null,
                  one_hour: windowPayload(60 * 60 * 1_000),
                  twenty_four_hours: windowPayload(24 * 60 * 60 * 1_000),
                  seven_days: windowPayload(7 * 24 * 60 * 60 * 1_000),
                },
              },
            ],
          }),
        );
      },
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    const loaded = model.state$.value.persistedDecisionAuditLossWatermark;
    assert.equal(loaded.status, 'available');
    assert.equal(loaded.data?.watermark.oneHour.complete, true);
    assert.equal(loaded.data?.watermark.oneHour.droppedEvents, 2);
    assert.equal(loaded.data?.watermark.oneHour.coalescedDecisions, 3);

    fail = true;
    await model.refreshPersistedDecisionAuditLossWatermark();
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.status,
      'stale',
    );
    assert.equal(
      model.state$.value.persistedDecisionAuditLossWatermark.data
        ?.sourceTimestampMs,
      observedAtMs,
    );
    model.stop();
  });

  it('reads evidence-gain records through UI Read Service rather than Learning or Scout RPC', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const learningRequests: string[] = [];
    const scoutWorkerRequests: string[] = [];
    const uiReadRequests: string[] = [];
    setLearningRpcRequesterForTests(async (method, path) => {
      learningRequests.push(`${method} ${path}`);
      return new Response(JSON.stringify(evidenceGainsResponse()));
    });
    setUiReadRequesterForTests(async (url) => {
      uiReadRequests.push(url);
      return new Response(JSON.stringify(evidenceGainsResponse()));
    });
    setScoutWorkerRpcRequesterForTests(async (method, path) => {
      scoutWorkerRequests.push(`${method} ${path}`);
      return new Response('{}');
    });
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => new Response('{}'),
      undefined,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.deepEqual(learningRequests, []);
    assert.deepEqual(scoutWorkerRequests, []);
    assert.deepEqual(uiReadRequests, [
      '/api/ui/v1/learning/evidence-gains?limit=25',
    ]);
    assert.equal(model.state$.value.learningEvidenceGains.status, 'available');
    model.stop();
  });

  it('loads Scout source windows, grouping, paged details and no Learning joins through its own Model state', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const requests: string[] = [];
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async (path) => {
        requests.push(path);
        const params = new URLSearchParams(path.split('?')[1]);
        const window = params.get('window') as 'latest' | '1h' | '24h' | '7d';
        const groupBy = params.get('group_by') as
          | 'symbol'
          | 'strategy'
          | 'pair';
        const detailSource = params.get('detail_source') as
          | 'planner_candidates'
          | 'instances'
          | 'outcomes';
        return new Response(
          JSON.stringify(
            scoutFunnelEnvelope(
              scoutFunnelPayload({
                window,
                groupBy,
                detailSource,
                page: Number(params.get('page')),
              }),
            ),
          ),
        );
      },
    );
    model.start();
    model.setFunnelSourceMode('scout');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.scoutDecisionFunnel.status, 'available');
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.populations.planner.requests,
      4,
    );
    assert.match(requests[0]!, /\/decision-funnel\?/);
    assert.match(requests[0]!, /detail_source=planner_candidates/);
    model.selectScoutFunnelPopulation('scout-a', 'instances');
    assert.equal(
      model.state$.value.funnelView.scoutSelectedStrategy,
      'scout-a',
    );
    assert.equal(model.state$.value.funnelView.scoutDetailSource, 'instances');
    assert.equal(model.state$.value.funnelView.scoutPage, 0);
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.match(requests.at(-1)!, /detail_source=instances/);

    model.setFunnelTimeRange('24h');
    model.setFunnelDimension('pair');
    model.setScoutFunnelDetailSource('outcomes');
    model.setScoutFunnelPage(2);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const latestRequest = new URLSearchParams(requests.at(-1)!.split('?')[1]);
    assert.equal(latestRequest.get('window'), '24h');
    assert.equal(latestRequest.get('group_by'), 'pair');
    assert.equal(latestRequest.get('detail_source'), 'outcomes');
    assert.equal(latestRequest.get('page'), '2');
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.groupBy,
      'pair',
    );
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.populations.evaluatedOutcomes.distinctDecisionIds,
      1,
    );
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.items[0]?.candidate_id,
      'candidate-1',
    );
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.populations.learningAcceptedExcludedAndEffectiveGain.available,
      false,
    );
    model.stop();
  });

  it('routes the default Diagnostics Scout funnel reader through UI Read Service', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const requests: string[] = [];
    setUiReadRequesterForTests(async (url) => {
      requests.push(url);
      const parsed = new URL(url, 'http://ui-read.test');
      if (parsed.pathname === '/api/ui/v1/scout/decision-funnel') {
        return new Response(
          JSON.stringify(
            scoutFunnelEnvelope(
              scoutFunnelPayload({
                window: parsed.searchParams.get('window') as
                  | 'latest'
                  | '1h'
                  | '24h'
                  | '7d',
                groupBy: parsed.searchParams.get('group_by') as
                  | 'symbol'
                  | 'strategy'
                  | 'pair',
                detailSource: parsed.searchParams.get('detail_source') as
                  | 'planner_candidates'
                  | 'instances'
                  | 'outcomes',
                page: Number(parsed.searchParams.get('page')),
              }),
            ),
          ),
        );
      }
      return new Response('{}');
    });
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response('{"items":[]}'),
      undefined,
      async () => new Response('{}'),
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response('{}'),
    );
    model.start();
    model.setFunnelSourceMode('scout');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.scoutDecisionFunnel.status, 'available');
    assert.ok(
      requests.some((url) =>
        url.startsWith('/api/ui/v1/scout/decision-funnel?'),
      ),
    );
    model.stop();
  });

  it('coalesces rapid Scout funnel filter changes into one latest request', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const requests: string[] = [];
    let resolveFirst: ((response: Response) => void) | undefined;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_000,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async (path) => {
        requests.push(path);
        if (requests.length === 1)
          return new Promise<Response>((resolve) => {
            resolveFirst = resolve;
          });
        const params = new URLSearchParams(path.split('?')[1]);
        return new Response(
          JSON.stringify(
            scoutFunnelEnvelope(
              scoutFunnelPayload({
                window: params.get('window') as 'latest' | '1h' | '24h' | '7d',
                groupBy: params.get('group_by') as
                  | 'symbol'
                  | 'strategy'
                  | 'pair',
                detailSource: params.get('detail_source') as
                  | 'planner_candidates'
                  | 'instances'
                  | 'outcomes',
                page: Number(params.get('page')),
              }),
            ),
          ),
        );
      },
      async () => new Response('{}'),
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response(JSON.stringify({ items: [] })),
    );

    model.start();
    model.setFunnelSourceMode('scout');
    assert.equal(requests.length, 1);
    model.setFunnelTimeRange('24h');
    model.setFunnelDimension('pair');
    model.setScoutFunnelDetailSource('outcomes');
    model.setScoutFunnelPage(2);
    assert.equal(
      requests.length,
      1,
      'view changes must not start overlapping expensive worker fanouts',
    );

    resolveFirst?.(
      new Response(JSON.stringify(scoutFunnelEnvelope(scoutFunnelPayload()))),
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(requests.length, 2);
    const latestQuery = new URLSearchParams(requests[1]!.split('?')[1]);
    assert.equal(latestQuery.get('window'), '24h');
    assert.equal(latestQuery.get('group_by'), 'pair');
    assert.equal(latestQuery.get('detail_source'), 'outcomes');
    assert.equal(latestQuery.get('page'), '2');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.scoutDecisionFunnel.data?.byStrategy['scout-a']?.data
        ?.window,
      '24h',
    );
    model.stop();
  });

  it('loads canonical AutoTrader audit summary windows and retains stale data on refresh failure', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    let summaryMode: 'ok' | 'error' = 'ok';
    let summaryAsOf = 1_800_000_000_000;
    let summaryCalls = 0;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_500,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => {
        summaryCalls++;
        if (summaryMode === 'error')
          throw new Error('summary route unavailable');
        const payload = persistedFunnelPayload();
        payload.asOfMs = summaryAsOf;
        return new Response(JSON.stringify(payload));
      },
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.funnelView.timeRange, '24h');
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.status,
      'available',
    );
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.data?.windows.find(
        (window) => window.window === '24h',
      )?.metrics.evaluatedDecisions,
      5,
    );

    const callsBeforeLastCycle = summaryCalls;
    model.setFunnelTimeRange('last_cycle');
    await model.refreshPersistedAutoTraderFunnel();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(summaryCalls, callsBeforeLastCycle);
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));

    summaryMode = 'error';
    const retainedSummary = model.state$.value.persistedAutoTraderFunnel.data;
    await model.refreshPersistedAutoTraderFunnel();
    assert.equal(model.state$.value.persistedAutoTraderFunnel.status, 'stale');
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.data,
      retainedSummary,
    );
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.error,
      'summary route unavailable',
    );

    summaryMode = 'ok';
    summaryAsOf += 60_000;
    await model.refreshPersistedAutoTraderFunnel();
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.status,
      'available',
    );
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.data?.asOfMs,
      summaryAsOf,
    );
    model.stop();
  });

  it('fetches the default canonical funnel from the UI Read Service, not Insights', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const paths: string[] = [];
    setUiReadRequesterForTests(async (path) => {
      paths.push(path);
      if (path.startsWith('/api/ui/v1/autotrader/funnel?window='))
        return new Response(JSON.stringify(persistedFunnelPayload()));
      return new Response(JSON.stringify({ items: [] }));
    });
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      Date.now,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      undefined,
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.funnelView.timeRange, '24h');
    assert.ok(paths.includes('/api/ui/v1/autotrader/funnel?window=24h'));
    assert.ok(paths.every((path) => !path.toLowerCase().includes('insights')));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.status,
      'available',
    );
    model.stop();
  });

  it('keeps unavailable persisted summary distinct from a supported zero count', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      Date.now,
      () => 1 as unknown as ReturnType<typeof setInterval>,
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => new Response('not found', { status: 404 }),
      async () => new Response('{}'),
    );
    model.start();
    model.setFunnelTimeRange('7d');
    await new Promise((resolve) => setTimeout(resolve, 0));
    const persisted = model.state$.value.persistedAutoTraderFunnel;
    assert.equal(persisted.status, 'unavailable');
    assert.equal(persisted.data, null);
    assert.equal(persisted.error, 'HTTP 404');
    model.stop();
  });

  it('uses a 60s Scout refresh cadence and skips timer ticks while a fetch is in flight', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const callbacks: Array<() => void> = [];
    const intervals: number[] = [];
    let requests = 0;
    let resolveFirst: ((response: Response) => void) | undefined;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      Date.now,
      (callback, intervalMs) => {
        callbacks.push(callback);
        intervals.push(intervalMs);
        return callbacks.length as unknown as ReturnType<typeof setInterval>;
      },
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => {
        requests++;
        if (requests === 1)
          return new Promise<Response>((resolve) => {
            resolveFirst = resolve;
          });
        return new Response(
          JSON.stringify(scoutFunnelEnvelope(scoutFunnelPayload())),
        );
      },
      undefined,
      undefined,
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    model.setFunnelSourceMode('scout');
    assert.equal(requests, 1);
    assert.equal(intervals[2], 60_000);
    assert.equal(intervals[3], 30_000);
    callbacks[2]!();
    assert.equal(requests, 1);
    resolveFirst?.(
      new Response(JSON.stringify(scoutFunnelEnvelope(scoutFunnelPayload()))),
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    callbacks[2]!();
    assert.equal(requests, 2);
    model.stop();
  });

  it('loads durable rejection records through the selected timestamp window', async () => {
    const fixture = diagnosticsSourceFixture();
    const scoutFixture = diagnosticsScoutSourceFixture();
    const callbacks: Array<() => void> = [];
    let fetchedUrl = '';
    let omitDecisionId: string | null = null;
    const model = new AutoTraderDiagnosticsModel(
      fixture.source,
      () => 1_800_000_000_000,
      (callback) => {
        callbacks.push(callback);
        return callbacks.length as unknown as ReturnType<typeof setInterval>;
      },
      () => {},
      scoutFixture.source,
      async (path) => {
        fetchedUrl = path;
        return new Response(
          JSON.stringify({
            items: [
              ...Array.from({ length: 120 }, (_, index) => ({
                stage: 'strategy_rejection',
                decision_id: `decision-${index}`,
                timestamp: 1_799_999_999_000 - index,
                symbol: 'BTC-USDT',
                strategy: 'trend-50-200',
                reason: 'BTC trend gate rejected',
              })).filter((row) => row.decision_id !== omitDecisionId),
            ],
          }),
        );
      },
      undefined,
      undefined,
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.match(fetchedUrl, /stage=strategy_rejection/);
    assert.match(fetchedUrl, /since=1799913600000/);
    assert.equal(model.state$.value.strategyRejectionAudit.status, 'available');
    assert.equal(model.state$.value.strategyRejectionAudit.records.length, 120);
    assert.equal(model.state$.value.strategyRejectionAudit.capped, false);
    assert.equal(model.state$.value.funnelHistory.length, 0);
    assert.equal(model.state$.value.strategyRejectionAuditVisibleLimit, 50);
    assert.equal(callbacks.length, 6);
    model.setFunnelTimeRange('1h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.match(fetchedUrl, /since=1799996400000/);
    const selected = model.state$.value.strategyRejectionAudit.records[0]!;
    model.selectStrategyRejectionAuditRecord(selected.recordKey);
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord?.recordKey,
      selected.recordKey,
      'decision selected before range transitions',
    );
    model.setStrategyRejectionAuditTab('timeline');
    for (const range of ['24h', '1h'] as const) {
      model.setFunnelTimeRange(range);
      await new Promise((resolve) => setTimeout(resolve, 0));
      assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
      assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
      assert.equal(
        model.state$.value.selectedStrategyRejectionAuditRecord?.recordKey,
        selected.recordKey,
        `selected record retained in ${range}`,
      );
    }
    model.setFunnelTimeRange('last_cycle');
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord as unknown,
      null,
      'cycle view does not expose a decision from a different range',
    );
    model.setFunnelTimeRange('1h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord?.recordKey,
      selected.recordKey,
      `returning to a rolling range restores the inspector when the decision is present: ${JSON.stringify({ selected, range: model.state$.value.funnelView.timeRange, status: model.state$.value.strategyRejectionAudit.status, first: model.state$.value.strategyRejectionAudit.records[0], current: model.state$.value.selectedStrategyRejectionAuditRecord })}`,
    );
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    model.setFunnelTimeRange('last_cycle');
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord?.recordKey,
      selected.recordKey,
      `24h inspector restore: ${JSON.stringify({ range: model.state$.value.funnelView.timeRange, status: model.state$.value.strategyRejectionAudit.status, first: model.state$.value.strategyRejectionAudit.records[0], current: model.state$.value.selectedStrategyRejectionAuditRecord })}`,
    );
    omitDecisionId = selected.decisionId;
    model.setFunnelTimeRange('1h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord as unknown,
      null,
      'inspector closes when selected decision is absent from refreshed range data',
    );
    omitDecisionId = null;
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    model.closeStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, false);
    assert.equal(model.state$.value.selectedStrategyRejectionAuditRecord, null);
    model.toggleStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    model.loadMoreStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditVisibleLimit, 100);
    model.selectStrategyRejectionAuditRecord(selected.recordKey);
    const selectedAfterToggle = model.state$.value
      .selectedStrategyRejectionAuditRecord as { recordKey: string } | null;
    assert.equal(selectedAfterToggle?.recordKey, selected.recordKey);
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'checks');
    model.setStrategyRejectionAuditTab('timeline');
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
    model.selectStrategyRejectionAuditRecord('another-record');
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'checks');
    model.setStrategyRejectionAuditTab('evidence');
    model.closeStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, false);
    assert.equal(model.state$.value.selectedStrategyRejectionAuditRecord, null);
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'checks');
    model.toggleStrategyRejectionAudit();
    model.selectStrategyRejectionAuditRecord(selected.recordKey);
    model.setStrategyRejectionAuditTab('timeline');
    omitDecisionId = selected.decisionId;
    model.setFunnelTimeRange('1h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    assert.equal(model.state$.value.strategyRejectionAuditTab, 'timeline');
    assert.equal(model.state$.value.selectedStrategyRejectionAuditRecord, null);
    model.stop();
  });

  it('bounds cycle history, deduplicates by cycle identity and includes latest', () => {
    const history = Array.from({ length: 69 }, (_, index) =>
      funnelCycle(`cycle-${index}`, index),
    );
    const latest = funnelCycle('cycle-68', 70);
    const result = boundedFunnelHistory(history, latest);
    assert.equal(result.length, 35);
    assert.equal(result.at(-1)?.timestampMs, 70);

    const source = new AutoTraderModel();
    source.state$.next({
      ...source.state$.value,
      entryDiagnosticHistory: history,
      latestEntryDiagnostic: latest,
    });
    const model = new AutoTraderDiagnosticsModel(source);
    assert.equal(model.state$.value.availableFromApiCount, 69);
    assert.equal(model.state$.value.displayedCycleCount, 35);
  });

  it('keeps under-cap history count and displayed count distinct from completeness', () => {
    const history = [funnelCycle('one', 1), funnelCycle('two', 2)];
    const source = new AutoTraderModel();
    source.state$.next({
      ...source.state$.value,
      entryDiagnosticHistory: history,
      latestEntryDiagnostic: history[1],
    });
    const model = new AutoTraderDiagnosticsModel(source);
    assert.equal(model.state$.value.availableFromApiCount, 2);
    assert.equal(model.state$.value.displayedCycleCount, 2);
  });

  it('groups recorded candidate rows without inventing eligibility or modes', () => {
    const cycle = funnelCycle('c1', 10, [
      {
        decisionId: 'd1',
        symbol: 'BTC-USDT',
        strategy: 'trend-50-200',
        stage: 'rejected',
        observed: { edge: 0.1 },
        required: { edge: 0.2 },
        checks: { edge: false },
        evidenceContract: null,
        reasons: ['edge below threshold'],
        selectionMode: null,
        strictEligibility: null,
        exploratoryEligibility: false,
      },
      {
        decisionId: 'd2',
        symbol: 'BTC-USDT',
        strategy: 'trend-50-200',
        stage: 'selected',
        observed: {},
        required: {},
        checks: {},
        evidenceContract: null,
        reasons: [],
        selectionMode: 'exploratory',
        strictEligibility: false,
        exploratoryEligibility: true,
      },
    ]);
    const records = candidateFunnelRecords([cycle]);
    const groups = groupCandidateFunnelRecords(records, 'symbol_strategy');
    assert.equal(groups.length, 1);
    assert.equal(groups[0].records.length, 2);
    assert.equal(
      groups[0].records.filter(
        (row) => row.candidate.strictEligibility === true,
      ).length,
      0,
    );
    assert.equal(
      groups[0].records.filter(
        (row) => row.candidate.strictEligibility === false,
      ).length,
      1,
    );
    assert.equal(
      groups[0].records.filter((row) => row.candidate.strictEligibility == null)
        .length,
      1,
    );
  });

  it('filters AutoTrader candidate details by exact profile ID and reported policy', () => {
    const records = candidateFunnelRecords([
      funnelCycle('c1', 10, [
        {
          decisionId: 'strict-profile-a',
          profileId: 'profile-a',
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          stage: 'selected',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: 'strict',
          strictEligibility: true,
          exploratoryEligibility: false,
        },
        {
          decisionId: 'exploratory-profile-a',
          profileId: 'profile-a',
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          stage: 'selected',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: 'exploratory',
          strictEligibility: false,
          exploratoryEligibility: true,
        },
        {
          decisionId: 'unknown-profile-policy',
          profileId: null,
          symbol: 'ETH-USDT',
          strategy: 'range-breakout',
          stage: 'rejected',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: null,
          strictEligibility: null,
          exploratoryEligibility: null,
        },
      ]),
    ]);

    const strictProfile = filterCandidateFunnelRecords(records, {
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: 'profile-a',
      policyFilter: 'strict',
    });
    assert.deepEqual(
      strictProfile.map(({ candidate }) => candidate.decisionId),
      ['strict-profile-a'],
    );
    const unknownPolicy = filterCandidateFunnelRecords(records, {
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: '',
      policyFilter: 'unknown',
    });
    assert.deepEqual(
      unknownPolicy.map(({ candidate }) => candidate.decisionId),
      ['unknown-profile-policy'],
    );
  });

  it('keeps unknown mode unclassified in AutoTrader cycles and separates explicit Scout records', () => {
    const cycles = [
      funnelCycle('old', 1_000_000, [
        {
          decisionId: 'old-scout',
          symbol: 'BTC-USDT',
          strategy: 's1',
          stage: 'scout_evaluated',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: 'Scout',
        },
      ]),
      funnelCycle('recent', 9_000_000, [
        {
          decisionId: 'recent-auto',
          symbol: 'ETH-USDT',
          strategy: 's2',
          stage: 'rejected',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: 'strict',
        },
        {
          decisionId: 'recent-unknown',
          symbol: 'SOL-USDT',
          strategy: 's3',
          stage: 'candidate',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          selectionMode: null,
        },
      ]),
    ];

    const latestAuto = filterFunnelCycles(
      cycles,
      'auto_trader',
      'latest',
      10_000_000,
    );
    assert.deepEqual(
      latestAuto.map((cycle) => cycle.cycleId),
      ['recent'],
    );
    assert.deepEqual(
      latestAuto[0].candidateDetails?.map((candidate) => candidate.decisionId),
      ['recent-auto', 'recent-unknown'],
    );
    const scout = filterFunnelCycles(cycles, 'scout', '7d', 10_000_000);
    assert.deepEqual(
      scout.map((cycle) => cycle.cycleId),
      ['old', 'recent'],
    );
    assert.deepEqual(
      scout.flatMap(
        (cycle) =>
          cycle.candidateDetails?.map((candidate) => candidate.decisionId) ??
          [],
      ),
      ['old-scout'],
    );
    assert.deepEqual(
      filterFunnelCycles(cycles, 'scout', '1h', 10_000_000).map(
        (cycle) => cycle.cycleId,
      ),
      ['recent'],
    );
  });

  it('drills a reported strategy-candidate count into its later terminal candidate detail', () => {
    const cycle = funnelCycle('cycle-42', 42, [
      {
        decisionId: 'decision-1',
        symbol: 'BTC-USDT',
        strategy: 'trend-50-200',
        stage: 'strategy_rejected',
        observed: { btc_close: 60_000 },
        required: { btc_sma200: 70_000 },
        checks: { btc_trend: false },
        evidenceContract: null,
        reasons: ['BTC below strategy gate'],
        measurements: [
          {
            gateId: 'btc_trend',
            observed: 60_000,
            comparator: '>=',
            required: 70_000,
            unit: 'USD',
            passed: false,
          },
        ],
      },
    ]);
    const details = candidateDetailsForReportedStage(
      candidateFunnelRecords([cycle]),
      'Strategy candidates',
    );
    assert.equal(details.records.length, 1);
    assert.equal(details.records[0].candidate.stage, 'strategy_rejected');
    assert.match(details.matchRule, /All retained candidate details/);
    assert.match(details.matchRule, /later terminal stage/);
    assert.equal(
      candidateDetailsForReportedStage(
        candidateFunnelRecords([cycle]),
        'Selected',
      ).records.length,
      0,
    );
  });

  it('owns group expansion and publishes updated rows when toggled', () => {
    const source = new AutoTraderModel();
    source.state$.next({
      ...source.state$.value,
      symbolGateHits: [
        {
          symbol: 'BTC-USDT',
          direction: 'long',
          gate: 'Liquidity',
          count: 1,
          last_detail: 'thin book',
          distance_to_pass: 0.2,
        },
      ],
    });
    const model = new AutoTraderDiagnosticsModel(source);
    const observedCounts: number[] = [];
    model.state$.subscribe((state) =>
      observedCounts.push(state.diagnosticRows.length),
    );

    assert.equal(model.state$.value.symbolGroupCount, 1);
    assert.equal(model.state$.value.diagnosticRows.length, 1);
    model.toggleGroup('BTC-USDT', 'long');
    assert.equal(model.state$.value.diagnosticRows.length, 2);
    assert.equal(model.state$.value.diagnosticRows[0].kind, 'symbol');
    assert.equal(model.state$.value.diagnosticRows[0].expanded, true);
    assert.deepEqual(observedCounts, [1, 2]);

    model.toggleGroup('BTC-USDT', 'long');
    assert.equal(model.state$.value.diagnosticRows.length, 1);
  });

  it('owns source mode, time range and stage drilldown controls per instance', () => {
    const first = new AutoTraderDiagnosticsModel();
    const second = new AutoTraderDiagnosticsModel();
    first.setFunnelSourceMode('scout');
    first.setFunnelTimeRange('24h');
    first.selectFunnelStageForCycle('cycle-a', 'Strategy candidates');
    assert.equal(first.state$.value.funnelView.sourceMode, 'scout');
    assert.equal(first.state$.value.funnelView.timeRange, '24h');
    assert.equal(
      first.state$.value.funnelView.selectedStage,
      'Strategy candidates',
    );
    assert.equal(first.state$.value.funnelView.cycleFilter, 'cycle-a');
    first.selectFunnelStageForCycle('cycle-a', 'Strategy candidates');
    assert.equal(first.state$.value.funnelView.selectedStage, null);
    assert.equal(second.state$.value.funnelView.sourceMode, 'auto_trader');
    assert.equal(second.state$.value.funnelView.timeRange, '24h');
    first.stop();
    second.stop();
  });

  it('preserves funnel navigation and filters when changing its time range', () => {
    const model = new AutoTraderDiagnosticsModel();
    model.setFunnelTab('heatmap');
    model.setFunnelDimension('symbol');
    model.setSymbolFilter('BTC-USDT');
    model.setStrategyFilter('trend-50-200');
    model.setPolicyFilter('exploratory');
    model.setCycleFilter('cycle-7');

    for (const range of ['last_cycle', '1h', '24h'] as const) {
      model.setFunnelTimeRange(range);
      const view = model.state$.value.funnelView;
      assert.equal(view.timeRange, range);
      assert.equal(view.tab, 'heatmap');
      assert.equal(view.dimension, 'symbol');
      assert.equal(view.symbolFilter, 'BTC-USDT');
      assert.equal(view.strategyFilter, 'trend-50-200');
      assert.equal(view.policyFilter, 'exploratory');
      assert.equal(view.cycleFilter, 'cycle-7');
    }
    model.stop();
  });

  it('owns funnel navigation and filters independently per widget model', () => {
    const first = new AutoTraderDiagnosticsModel(
      diagnosticsSourceFixture().source,
    );
    const second = new AutoTraderDiagnosticsModel(
      diagnosticsSourceFixture().source,
    );
    first.setFunnelTab('heatmap');
    first.setFunnelDimension('pair');
    first.setEligibilityMode('exploratoryEligibility');
    first.setSymbolFilter('BTC-USDT');
    first.setStrategyFilter('trend-50-200');
    first.setProfileIdFilter('profile-v2');
    first.setPolicyFilter('exploratory');
    first.setCycleFilter('cycle-a');
    assert.deepEqual(first.state$.value.funnelView, {
      tab: 'heatmap',
      dimension: 'pair',
      eligibilityMode: 'exploratoryEligibility',
      sourceMode: 'auto_trader',
      timeRange: '24h',
      symbolFilter: 'BTC-USDT',
      strategyFilter: 'trend-50-200',
      profileIdFilter: 'profile-v2',
      policyFilter: 'exploratory',
      cycleFilter: 'cycle-a',
      selectedStage: null,
      scoutDetailSource: 'planner_candidates',
      scoutPage: 0,
    });
    assert.deepEqual(second.state$.value.funnelView, {
      tab: 'funnel',
      dimension: 'strategy',
      eligibilityMode: 'strictEligibility',
      sourceMode: 'auto_trader',
      timeRange: '24h',
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: '',
      policyFilter: 'all',
      cycleFilter: 'all',
      selectedStage: null,
      scoutDetailSource: 'planner_candidates',
      scoutPage: 0,
    });
  });

  it('preserves all selected AutoTrader Funnel state through heatmap-to-funnel round trips', () => {
    const model = new AutoTraderDiagnosticsModel(
      diagnosticsSourceFixture().source,
    );
    model.setFunnelSourceMode('auto_trader');
    model.setFunnelTimeRange('24h');
    model.setFunnelDimension('pair');
    model.setEligibilityMode('exploratoryEligibility');
    model.setSymbolFilter('BTC-USDT');
    model.setStrategyFilter('live-momentum');
    model.setProfileIdFilter('profile-v2');
    model.setPolicyFilter('exploratory');
    model.setCycleFilter('cycle-42');
    model.selectFunnelStageForCycle('cycle-42', 'Eligible candidates');
    model.setFunnelTab('heatmap');

    const heatmapView = { ...model.state$.value.funnelView };
    assert.deepEqual(heatmapView, {
      tab: 'heatmap',
      dimension: 'pair',
      eligibilityMode: 'exploratoryEligibility',
      sourceMode: 'auto_trader',
      timeRange: '24h',
      symbolFilter: 'BTC-USDT',
      strategyFilter: 'live-momentum',
      profileIdFilter: 'profile-v2',
      policyFilter: 'exploratory',
      cycleFilter: 'cycle-42',
      selectedStage: 'Eligible candidates',
      scoutDetailSource: 'planner_candidates',
      scoutPage: 0,
    });

    model.setFunnelTab('funnel');
    assert.deepEqual(model.state$.value.funnelView, {
      ...heatmapView,
      tab: 'funnel',
    });

    model.setFunnelTab('heatmap');
    assert.deepEqual(model.state$.value.funnelView, heatmapView);
    model.stop();
  });

  it('owns the freshness clock lifecycle and disposes its interval once', () => {
    const fixture = diagnosticsSourceFixture();
    const scoutFixture = diagnosticsScoutSourceFixture();
    const callbacks: Array<() => void> = [];
    const cancelled: Array<ReturnType<typeof setInterval>> = [];
    let nowMs = 1_000;
    const model = new AutoTraderDiagnosticsModel(
      fixture.source,
      () => nowMs,
      (callback) => {
        callbacks.push(callback);
        return callbacks.length as unknown as ReturnType<typeof setInterval>;
      },
      (timer) => cancelled.push(timer),
      scoutFixture.source,
      async () => new Response(JSON.stringify({ items: [] })),
      undefined,
      undefined,
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
      async () => new Response(JSON.stringify({ items: [] })),
    );
    assert.equal(model.state$.value.nowMs, 1_000);
    model.start();
    model.start();
    assert.equal(fixture.starts, 1);
    assert.equal(scoutFixture.starts, 1);
    assert.equal(callbacks.length, 6);
    scoutFixture.source.state$.next({
      ...scoutFixture.source.state$.value,
      updatedAt: 4_000,
      loading: false,
    });
    assert.equal(
      model.state$.value.downstreamRuntime.scoutWorkerOutcomes.available,
      true,
    );
    nowMs = 6_000;
    callbacks[0]();
    assert.equal(model.state$.value.nowMs, 6_000);
    model.stop();
    model.stop();
    assert.equal(fixture.stops, 1);
    assert.equal(scoutFixture.stops, 1);
    assert.deepEqual(cancelled, [1, 2, 3, 4, 5, 6]);
  });

  it('owns signal-order drilldown selection and projects matching source rows', () => {
    const fixture = diagnosticsSourceFixture();
    const scoutFixture = diagnosticsScoutSourceFixture();
    const nowMs = 1_800_000_000_000;
    fixture.source.state$.next({
      ...fixture.source.state$.value,
      loading: false,
      activitySnapshotState: 'fresh',
      activitySnapshotGeneratedAtMs: nowMs - 1_000,
      activitySnapshotAgeMs: 1_000,
      orders: [
        activityOrder({
          timestamp: nowMs - 1_000,
          status: 'filled',
          filled_quantity: 1,
          decision_id: 'filled-decision',
        }),
        activityOrder({
          timestamp: nowMs - 2_000,
          status: 'expired_or_cancelled',
          decision_id: 'expired-decision',
        }),
      ],
    });
    const model = new AutoTraderDiagnosticsModel(
      fixture.source,
      () => nowMs,
      (callback) => setInterval(callback, 60_000),
      (timer) => clearInterval(timer),
      scoutFixture.source,
    );

    assert.equal(model.state$.value.selectedActivityOrderFilter, null);
    assert.equal(
      model.state$.value.downstreamRuntime.autoTraderReturnedOrders
        .latestSuccessfulSignalOrder?.decisionId,
      'filled-decision',
    );
    model.selectActivityOrderFilter('filled');
    assert.equal(model.state$.value.selectedActivityOrderFilter, 'filled');
    assert.deepEqual(
      model.state$.value.downstreamRuntime.autoTraderReturnedOrders.matchingRows.map(
        (row) => row.decisionId,
      ),
      ['filled-decision'],
    );
    model.selectActivityOrderFilter('filled');
    assert.equal(model.state$.value.selectedActivityOrderFilter, null);
    assert.deepEqual(
      model.state$.value.downstreamRuntime.autoTraderReturnedOrders
        .matchingRows,
      [],
    );
  });

  it('renders explicit zero activity outcome buckets as measured zero', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        activitySnapshotState: 'fresh',
        activitySnapshotGeneratedAtMs: nowMs - 1_000,
        activitySnapshotAgeMs: 1_000,
        closedTradeOutcomeCountsAvailable: true,
        closedTradeWins: 0,
        closedTradeLosses: 0,
        closedTradeFlat: 0,
      },
      nowMs,
    );

    assert.equal(runtime.autoTraderActivity.status, 'available');
    assert.deepEqual(runtime.autoTraderActivity.closedOutcomeCounts, {
      wins: 0,
      losses: 0,
      flat: 0,
    });
    assert.equal(
      runtime.autoTraderActivity.closedOutcomeUnavailableReason,
      undefined,
    );
  });

  it('marks retained AutoTrader activity rows stale without poisoning PM position status', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        activitySnapshotState: 'stale',
        activitySnapshotGeneratedAtMs: nowMs - 90 * 60 * 1_000,
        activitySnapshotAgeMs: 90 * 60 * 1_000,
        activitySnapshotLastAttemptAtMs: nowMs - 5_000,
        orders: [activityOrder({ timestamp: nowMs - 90 * 60 * 1_000 })],
        openPositionSymbols: ['AVAX-USDT'],
        ledgerOpenPositionSymbols: ['BTC-USDT'],
      },
      nowMs,
    );

    assert.equal(runtime.autoTraderReturnedOrders.status, 'stale');
    assert.match(runtime.autoTraderReturnedOrders.freshness, /Stale.*1h ago/);
    assert.equal(runtime.autoTraderReturnedOrders.returnedRowCount, 1);
    assert.equal(runtime.autoTraderActivity.status, 'stale');
    assert.equal(runtime.autoTraderActivity.openSymbolCount, null);
    assert.equal(runtime.positionManagement.status, 'available');
    assert.equal(runtime.positionManagement.openSymbolCount, 1);
    assert.match(
      runtime.positionManagement.freshness,
      /separate Position Management route/,
    );
  });

  it('keeps AutoTrader activity and Position Management separate when refresh is stale', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        error: 'latest AutoTrader refresh failed',
        openPositionSymbols: ['BTC-USDT', 'BTC-USDT'],
        ledgerOpenPositionSymbols: ['BTC-USDT', 'ETH-USDT'],
        closedTradeWins: 2,
        closedTradeLosses: 0,
        closedTradeFlat: 0,
      },
      nowMs,
    );

    assert.equal(runtime.autoTraderActivity.status, 'stale');
    assert.match(
      runtime.autoTraderActivity.freshness,
      /Stale AutoTrader activity snapshot/,
    );
    assert.equal(runtime.autoTraderActivity.openSymbolCount, null);
    assert.equal(runtime.autoTraderActivity.closedOutcomeCounts, null);
    assert.match(
      runtime.autoTraderActivity.closedOutcomeUnavailableReason ?? '',
      /refresh failed/,
    );
    assert.equal(runtime.positionManagement.status, 'stale');
    assert.equal(runtime.positionManagement.openSymbolCount, null);
  });

  it('projects only typed Scout outcomes and Learning status populations', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const scoutState = {
      ...autoTraderScoutModel.state$.value,
      summary: {
        all: {
          total: 12,
          open: 3,
          resolved: 9,
          wins: 4,
          losses: 3,
          flats: 1,
          unavailable: 1,
        },
        live: {
          total: 6,
          open: 2,
          resolved: 4,
          wins: 2,
          losses: 1,
          flats: 0,
          unavailable: 1,
        },
      },
      updatedAt: nowMs - 5_000,
      loading: false,
      coverage: { complete: false, status: 'incomplete' },
      workerErrors: [{ strategy: 'scout-a', status: 504, error: 'timeout' }],
    };
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        scoutOpenPositions: 2,
        scoutLearningSamples: 7,
        scoutLearningWinRate: 0.57,
        scoutLearningRealizedPnl: 1.25,
      },
      nowMs,
      scoutState,
    );

    assert.equal(runtime.scoutWorkerOutcomes.available, true);
    assert.equal(runtime.scoutWorkerOutcomes.stale, false);
    assert.equal(runtime.scoutWorkerOutcomes.all?.total, 12);
    assert.equal(runtime.scoutWorkerOutcomes.live?.total, 6);
    assert.deepEqual(runtime.scoutWorkerOutcomes.coverage, {
      complete: false,
      status: 'incomplete',
    });
    assert.equal(runtime.scoutWorkerOutcomes.workerErrors.length, 1);
    assert.match(runtime.scoutWorkerOutcomes.freshness, /5s ago/);
    assert.equal(runtime.learningScoutStatus.activeSamples, 2);
    assert.equal(runtime.learningScoutStatus.learningSamples, 7);
    assert.equal(runtime.learningScoutStatus.winRate, 0.57);
    assert.equal(runtime.learningScoutStatus.realizedPnlUsd, 1.25);
    assert.match(runtime.learningScoutStatus.freshness, /no as-of timestamp/i);
  });

  it('keeps untyped and zero-default Scout sources unavailable and marks failed outcomes stale', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const missing = projectDownstreamRuntime(base, nowMs);
    assert.equal(missing.scoutWorkerOutcomes.available, false);
    assert.equal(missing.scoutWorkerOutcomes.all, null);
    assert.match(
      missing.scoutWorkerOutcomes.unavailableReason ?? '',
      /typed response/,
    );
    assert.equal(missing.learningScoutStatus.available, false);
    assert.equal(missing.learningScoutStatus.activeSamples, null);
    assert.match(
      missing.learningScoutStatus.unavailableReason ?? '',
      /zero and missing response cannot be distinguished/,
    );

    const stale = {
      ...autoTraderScoutModel.state$.value,
      updatedAt: nowMs - 60_000,
      loading: false,
      error: 'Scout worker request timed out',
    };
    const runtime = projectDownstreamRuntime(base, nowMs, stale);
    assert.equal(runtime.scoutWorkerOutcomes.available, true);
    assert.equal(runtime.scoutWorkerOutcomes.stale, true);
    assert.match(runtime.scoutWorkerOutcomes.freshness, /last successful/);

    const staleLearning = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        scoutLearningSamples: 2,
        error: 'AutoTrader refresh failed',
      },
      nowMs,
    );
    assert.equal(staleLearning.learningScoutStatus.available, true);
    assert.equal(staleLearning.learningScoutStatus.stale, true);
    assert.match(
      staleLearning.learningScoutStatus.freshness,
      /potentially stale/,
    );
  });

  it('counts returned AutoTrader signal orders in the selected and rolling 24h windows', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const orders = [
      activityOrder({
        timestamp: nowMs - 2 * 60 * 60 * 1000,
        status: 'filled',
        filled_quantity: 1,
      }),
      ...Array.from({ length: 5 }, (_, index) =>
        activityOrder({
          timestamp: nowMs - (index + 3) * 60 * 60 * 1000,
        }),
      ),
      activityOrder({
        timestamp: nowMs - 60 * 60 * 1000,
        purpose: 'stop-loss',
        status: 'filled',
        filled_quantity: 1,
      }),
      activityOrder({
        timestamp: nowMs - 25 * 60 * 60 * 1000,
        status: 'filled',
        filled_quantity: 1,
      }),
      activityOrder({ timestamp: Number.NaN }),
    ];
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        activitySnapshotState: 'fresh',
        activitySnapshotGeneratedAtMs: nowMs - 1_000,
        activitySnapshotAgeMs: 1_000,
        orders,
      },
      nowMs,
      undefined,
      '24h',
    );
    const snapshot = runtime.autoTraderReturnedOrders;

    assert.equal(snapshot.status, 'available');
    assert.equal(snapshot.selectedRange, '24h');
    assert.equal(snapshot.returnedRowCount, 9);
    assert.equal(snapshot.selectedRangeRowCount, 7);
    assert.equal(snapshot.signalOrderRowCount, 6);
    assert.equal(snapshot.signalFilledOrderCount, 1);
    assert.equal(snapshot.signalTerminalUnfilledOrderCount, 5);
    assert.equal(snapshot.otherPurposeRowCount, 1);
    assert.deepEqual(snapshot.otherPurposeCounts, [
      { purpose: 'stop-loss', count: 1 },
    ]);
    assert.equal(snapshot.missingTimestampRowCount, 1);
    assert.equal(snapshot.rolling24h.signalOrderRowCount, 6);
    assert.equal(snapshot.rolling24h.signalFilledOrderCount, 1);
    assert.equal(snapshot.rolling24h.signalTerminalUnfilledOrderCount, 5);
    assert.equal(snapshot.rowCap, null);
    assert.equal(snapshot.coverage, 'unknown');
  });
});
