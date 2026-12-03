import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { BehaviorSubject } from 'rxjs';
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
  parsePersistedAutoTraderFunnelDetailPage,
  parsePersistedDecisionAuditLossWatermarkPage,
  parseLearningEvidenceGainWindow,
  STRATEGY_REJECTION_AUDIT_LIMIT,
  type FunnelCycle,
  type FunnelCandidate,
  buildAutoTraderDiagnosticRows,
} from './AutoTraderDiagnosticsModel';

afterEach(() => {
  setLearningRpcRequesterForTests();
  setScoutWorkerRpcRequesterForTests();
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
          simulatedInstanceRecords: 1,
          distinctDecisionIds: 1,
          evaluatedInstanceRecords: 0,
          stillOpenInstanceRecords: 1,
        },
        outcomes: {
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
  const group = (overrides: Record<string, unknown> = {}) => {
    const fields = {
      stageFamily: 'strategy_rejection',
      symbol: null,
      strategy: null,
      reasonCode: null,
      count: 2,
      ...overrides,
    };
    const count = fields.count as number;
    const stageFamily = fields.stageFamily as string;
    const unavailable =
      stageFamily === 'strategy_evaluation' ||
      stageFamily === 'other' ||
      count === 0;
    return {
      ...fields,
      knownDistinctOpportunityCount: unavailable ? null : count === 0 ? 0 : 1,
      opportunityIdentityStatus: unavailable
        ? 'unavailable'
        : count === 0
          ? 'complete'
          : 'partial',
      opportunityIdentityAvailableEventCount: unavailable ? 0 : 1,
      opportunityIdentityUnavailableEventCount: unavailable ? count : count - 1,
    };
  };
  const window = (name: '1h' | '24h' | '7d') => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    captureStatus: 'stored_source_records_complete',
    opportunityIdentityCaptureStatus: 'partial',
    stageCounts: [
      group(),
      group({ stageFamily: 'entry', count: 0 }),
      group({ stageFamily: 'strategy_evaluation', count: 88 }),
    ],
    symbolCounts: [
      group({ symbol: 'XRP-USDT', strategy: null, reasonCode: null }),
    ],
    strategyCounts: [
      group({ symbol: null, strategy: 'risk-adjusted-trend-portfolio' }),
    ],
    symbolStrategyCounts: [
      group({ symbol: 'XRP-USDT', strategy: 'risk-adjusted-trend-portfolio' }),
    ],
    reasonCounts: [group({ reasonCode: 'btc_trend_gate' })],
    truncated: false,
    omittedGroupsByDimension: {},
  });
  return {
    schemaVersion: 1,
    source: 'insights.auto_trader_audit',
    captureStatus: 'per_window',
    upstreamCompleteness: 'unknown',
    completeFromMs: 1_799_000_000_000,
    retainedFromMs: 1_799_000_000_000,
    opportunityIdentityCompleteFromMs: 1_799_500_000_000,
    opportunityIdentityRetainedFromMs: 1_799_500_000_000,
    asOfMs: 1_800_000_000_000,
    stageDefinitions: [
      {
        stageFamily: 'strategy_evaluation',
        population: 'Persisted strategy evaluation audit records',
        sourceStagePattern: 'strategy:evaluation',
        supported: true,
        definition:
          'Distinct strategy evaluation records, separate from decisions and rejections.',
      },
      {
        stageFamily: 'strategy_rejection',
        population: 'Persisted strategy rejection audit records',
        sourceStagePattern: 'strategy_rejection',
        supported: true,
        definition: 'One source audit record per strategy rejection.',
      },
      {
        stageFamily: 'entry',
        population: 'Persisted entry audit records',
        sourceStagePattern: 'entry',
        supported: true,
        definition: 'One source audit record per entry stage.',
      },
      {
        stageFamily: 'other',
        population: 'Other persisted stages',
        sourceStagePattern: 'unknown',
        supported: false,
        definition: 'Unsupported source stage family.',
      },
    ],
    windows: [window('1h'), window('24h'), window('7d')],
  };
}

function persistedFunnelDetailPayload(overrides: Record<string, unknown> = {}) {
  return {
    schemaVersion: 1,
    source: 'insights.auto_trader_audit',
    captureStatus: 'stored_source_records_complete',
    upstreamCompleteness: 'unknown',
    completeFromMs: 1_799_000_000_000,
    retainedFromMs: 1_799_000_000_000,
    opportunityIdentityCompleteFromMs: 1_799_500_000_000,
    opportunityIdentityRetainedFromMs: 1_799_500_000_000,
    opportunityIdentityCaptureStatus: 'partial',
    window: '24h',
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    totalCount: 1,
    detailAvailableCount: 1,
    detailUnavailableCount: 0,
    detailTruncatedCount: 0,
    records: [
      {
        decisionId: 'decision-7',
        sourceStage: 'strategy_rejection',
        stageFamily: 'strategy_rejection',
        timestampMs: 1_799_999_900_000,
        symbol: 'XRP-USDT',
        strategy: 'risk-adjusted-trend-portfolio',
        opportunityId: 'strategy-insight:v1:event-7',
        opportunityIdentityVersion: 1,
        reasonCode: 'btc_trend_gate',
        detail: {
          status: 'rejected',
          reason: 'BTC close did not meet the required SMA200 threshold.',
          gates: [
            {
              gateId: 'btc_trend_gate',
              observed: 59_923.1,
              operator: '>',
              required: 71_871,
              unit: 'USD',
              status: 'failed',
            },
          ],
        },
        detailTruncated: false,
      },
    ],
    returnedCount: 1,
    nextCursor: null,
    truncated: false,
    ...overrides,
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

  it('parses persisted audit windows without converting incomplete or unsupported populations to zero', () => {
    const payload = persistedFunnelPayload();
    payload.windows[0]!.captureStatus = 'unavailable';
    payload.windows[0]!.stageCounts = [];
    payload.windows[1]!.stageCounts[1]!.count = 0;
    payload.windows[2]!.captureStatus = 'partial';
    payload.windows[2]!.truncated = true;
    payload.windows[2]!.omittedGroupsByDimension = { symbol: 3 };

    const parsed = parsePersistedAutoTraderFunnelSnapshot(payload);
    assert.ok(parsed);
    assert.equal(parsed.upstreamCompleteness, 'unknown');
    assert.equal(parsed.opportunityIdentityCompleteFromMs, 1_799_500_000_000);
    assert.equal(parsed.opportunityIdentityRetainedFromMs, 1_799_500_000_000);
    assert.equal(
      parsed.windows.find((window) => window.window === '1h')?.captureStatus,
      'unavailable',
    );
    assert.equal(
      parsed.windows.find((window) => window.window === '1h')?.stageCounts
        .length,
      0,
    );
    assert.equal(
      parsed.windows.find((window) => window.window === '24h')?.stageCounts[1]
        ?.count,
      0,
    );
    assert.equal(
      parsed.stageDefinitions.find((row) => row.stageFamily === 'other')
        ?.supported,
      false,
    );
    assert.equal(
      parsed.stageDefinitions.find(
        (row) => row.stageFamily === 'strategy_evaluation',
      )?.sourceStagePattern,
      'strategy:evaluation',
    );
    const evaluation = parsed.windows
      .find((row) => row.window === '24h')
      ?.stageCounts.find((row) => row.stageFamily === 'strategy_evaluation');
    assert.equal(evaluation?.knownDistinctOpportunityCount, null);
    assert.equal(evaluation?.opportunityIdentityStatus, 'unavailable');
    assert.equal(evaluation?.opportunityIdentityUnavailableEventCount, 88);
    assert.equal(
      parsed.windows.find((row) => row.window === '24h')
        ?.opportunityIdentityCaptureStatus,
      'partial',
    );
    assert.equal(
      parsed.windows.find((row) => row.window === '24h')
        ?.decisionAuditLossWatermark.status,
      'unavailable',
    );
    const rejection = parsed.windows
      .find((row) => row.window === '24h')
      ?.stageCounts.find((row) => row.stageFamily === 'strategy_rejection');
    assert.equal(rejection?.knownDistinctOpportunityCount, 1);
    assert.equal(rejection?.opportunityIdentityStatus, 'partial');
    assert.equal(rejection?.opportunityIdentityAvailableEventCount, 1);
    assert.equal(rejection?.opportunityIdentityUnavailableEventCount, 1);
    assert.equal(
      parsed.windows
        .find((row) => row.window === '24h')
        ?.stageCounts.find((row) => row.stageFamily === 'strategy_evaluation')
        ?.count,
      88,
    );
    assert.equal(
      parsed.windows.find((window) => window.window === '7d')?.truncated,
      true,
    );
    assert.equal(
      parsed.windows.find((window) => window.window === '7d')
        ?.omittedGroupsByDimension.symbol,
      3,
    );

    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({
        ...payload,
        upstreamCompleteness: 'complete',
      }),
      null,
    );
    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({
        ...payload,
        windows: payload.windows.slice(0, 2),
      }),
      null,
    );
    assert.equal(
      parsePersistedAutoTraderFunnelSnapshot({
        ...payload,
        opportunityIdentityCompleteFromMs: undefined,
      }),
      null,
    );
    const exactPayload = persistedFunnelPayload();
    const exactWindow = exactPayload.windows[1]!;
    exactWindow.opportunityIdentityCaptureStatus =
      'stored_source_records_complete';
    const exactRejections = exactWindow.stageCounts[0]!;
    exactRejections.knownDistinctOpportunityCount = 1;
    exactRejections.opportunityIdentityStatus = 'complete';
    exactRejections.opportunityIdentityAvailableEventCount = 2;
    exactRejections.opportunityIdentityUnavailableEventCount = 0;
    const exactParsed = parsePersistedAutoTraderFunnelSnapshot(exactPayload);
    assert.equal(
      exactParsed?.windows.find((item) => item.window === '24h')?.stageCounts[0]
        ?.opportunityIdentityStatus,
      'complete',
    );
  });

  it('parses stored decision-queue loss watermarks separately from stage counts', () => {
    const payload = persistedFunnelPayload();
    (payload.windows[0] as Record<string, unknown>).decisionAuditLossWatermark =
      {
        status: 'complete',
        sourceTimestampMs: 1_800_000_000_000,
        sampleAgeMs: 0,
        staleAfterMs: 900_000,
        observedAtMs: 1_800_000_000_000,
        queueStartedAtMs: 1_700_000_000_000,
        sourceWindowDurationMs: 3_600_000,
        sourceWindowStartMs: 1_799_996_400_000,
        sourceWindowCoverageStartMs: 1_799_996_400_000,
        sourceWindowEndMs: 1_800_000_000_000,
        droppedEvents: 3,
        coalescedDecisions: 2,
        sourceWindowComplete: true,
        retainedLossEvents: 5,
        retainedLossHistoryCapacity: 65_536,
        retainedLossHistoryTruncatedThroughMs: null,
        sourceWindowHistoryTruncatedThroughMs: null,
      };
    const parsed = parsePersistedAutoTraderFunnelSnapshot(payload);
    assert.ok(parsed);
    const window = parsed.windows.find((row) => row.window === '1h');
    assert.equal(window?.decisionAuditLossWatermark.status, 'complete');
    assert.equal(window?.decisionAuditLossWatermark.droppedEvents, 3);
    assert.equal(window?.decisionAuditLossWatermark.coalescedDecisions, 2);
    assert.equal(window?.stageCounts.length, 3);
  });

  it('parses bounded event detail with exact observed and required gate values', () => {
    const parsed = parsePersistedAutoTraderFunnelDetailPage(
      persistedFunnelDetailPayload(),
    );
    assert.ok(parsed);
    assert.equal(parsed.totalCount, 1);
    assert.equal(parsed.upstreamCompleteness, 'unknown');
    assert.equal(parsed.opportunityIdentityCaptureStatus, 'partial');
    assert.equal(parsed.opportunityIdentityCompleteFromMs, 1_799_500_000_000);
    assert.equal(
      parsed.records[0]?.opportunityId,
      'strategy-insight:v1:event-7',
    );
    assert.equal(parsed.records[0]?.opportunityIdentityVersion, 1);
    assert.deepEqual(parsed.records[0]?.detail.gates[0], {
      gateId: 'btc_trend_gate',
      observed: 59_923.1,
      operator: '>',
      required: 71_871,
      unit: 'USD',
      status: 'failed',
    });
    assert.equal(
      parsePersistedAutoTraderFunnelDetailPage({
        ...persistedFunnelDetailPayload(),
        records: [{ decisionId: 'missing detail contract' }],
      }),
      null,
    );
  });

  it('parses retained-window evidence-gain coverage separately from page summaries', () => {
    const complete = parseLearningEvidenceGainWindow(evidenceGainsResponse());
    assert.ok(complete);
    assert.equal(complete.complete, true);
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
    assert.equal(partial?.coverageStatus, 'retention_overflowed');
    assert.equal(
      parseLearningEvidenceGainWindow(
        evidenceGainsResponse({ retained_window_summary_complete: false }),
      ),
      null,
    );
  });

  it('parses strategy evaluation details as their own source family', () => {
    const payload = persistedFunnelDetailPayload();
    payload.records[0]!.sourceStage = 'strategy:evaluation';
    payload.records[0]!.stageFamily = 'strategy_evaluation';
    payload.records[0]!.reasonCode = 'evaluation_completed';
    Object.assign(payload.records[0]!, {
      opportunityId: null,
      opportunityIdentityVersion: null,
    });
    payload.opportunityIdentityCaptureStatus = 'unavailable';
    const parsed = parsePersistedAutoTraderFunnelDetailPage(payload);
    assert.equal(parsed?.records[0]?.stageFamily, 'strategy_evaluation');
    assert.equal(parsed?.records[0]?.sourceStage, 'strategy:evaluation');
    assert.equal(parsed?.records[0]?.opportunityId, null);
    assert.equal(parsed?.opportunityIdentityCaptureStatus, 'unavailable');
    const mismatchedIdentity = persistedFunnelDetailPayload();
    Object.assign(mismatchedIdentity.records[0]!, {
      opportunityIdentityVersion: null,
    });
    assert.equal(
      parsePersistedAutoTraderFunnelDetailPage(mismatchedIdentity),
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
          recordKey: '0:decision-1:1800000000000',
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
    assert.deepEqual(requests, ['/evidence-gains?limit=25']);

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

  it('reads evidence-gain records through Learning RPC rather than Scout worker fanout', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const learningRequests: string[] = [];
    const scoutWorkerRequests: string[] = [];
    setLearningRpcRequesterForTests(async (method, path) => {
      learningRequests.push(`${method} ${path}`);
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
      async () => new Response('{}'),
      undefined,
      async () => new Response(JSON.stringify({ items: [] })),
    );
    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.deepEqual(learningRequests, ['GET /evidence-gains?limit=25']);
    assert.deepEqual(scoutWorkerRequests, []);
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

  it('loads separate persisted audit windows and pages exact selected group details', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const intervalCallbacks: Array<() => void> = [];
    const detailUrls: string[] = [];
    let summaryMode: 'ok' | 'error' = 'ok';
    let summaryAsOf = 1_800_000_000_000;
    let detailPageCount = 0;
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_000_500,
      (callback) => {
        intervalCallbacks.push(callback);
        return intervalCallbacks.length as unknown as ReturnType<
          typeof setInterval
        >;
      },
      () => {},
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => {
        if (summaryMode === 'error')
          throw new Error('summary route unavailable');
        const payload = persistedFunnelPayload();
        payload.asOfMs = summaryAsOf;
        return new Response(JSON.stringify(payload));
      },
      async (path) => {
        detailUrls.push(path);
        detailPageCount++;
        if (path.includes('stage_family=strategy_evaluation')) {
          const evaluation = persistedFunnelDetailPayload();
          evaluation.records[0]!.decisionId = 'evaluation-88';
          evaluation.records[0]!.sourceStage = 'strategy:evaluation';
          evaluation.records[0]!.stageFamily = 'strategy_evaluation';
          evaluation.records[0]!.reasonCode = 'evaluation_completed';
          return new Response(JSON.stringify(evaluation));
        }
        const cursor =
          detailPageCount === 1
            ? {
                timestampMs: 1_799_999_900_000,
                decisionId: 'decision-7',
                sourceStage: 'strategy_rejection',
              }
            : null;
        const base = persistedFunnelDetailPayload({
          returnedCount: 1,
          nextCursor: cursor,
          truncated: cursor !== null,
        });
        if (detailPageCount === 2) {
          base.records[0]!.decisionId = 'decision-6';
          base.records[0]!.timestampMs = 1_799_999_800_000;
        }
        return new Response(JSON.stringify(base));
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
      )?.stageCounts[0]?.count,
      2,
    );

    model.selectPersistedFunnelGroup({
      stageFamily: 'strategy_rejection',
      symbol: 'XRP-USDT',
      strategy: 'risk-adjusted-trend-portfolio',
      label: 'strategy_rejection · XRP-USDT / risk-adjusted-trend-portfolio',
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records.length,
      1,
    );
    assert.deepEqual(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records[0]
        ?.detail.gates[0],
      {
        gateId: 'btc_trend_gate',
        observed: 59_923.1,
        operator: '>',
        required: 71_871,
        unit: 'USD',
        status: 'failed',
      },
    );
    assert.match(detailUrls[0] ?? '', /window=24h/);
    assert.match(detailUrls[0] ?? '', /stage_family=strategy_rejection/);
    assert.match(detailUrls[0] ?? '', /symbol=XRP-USDT/);
    assert.match(detailUrls[0] ?? '', /strategy=risk-adjusted-trend-portfolio/);

    model.loadMorePersistedFunnelDetails();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records.length,
      2,
    );
    assert.match(detailUrls[1] ?? '', /before_timestamp_ms=1799999900000/);
    assert.match(detailUrls[1] ?? '', /before_decision_id=decision-7/);
    assert.match(detailUrls[1] ?? '', /before_stage=strategy_rejection/);

    model.selectPersistedFunnelStage('strategy_evaluation');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.match(detailUrls[2] ?? '', /stage_family=strategy_evaluation/);
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records[0]
        ?.sourceStage,
      'strategy:evaluation',
    );
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records[0]
        ?.stageFamily,
      'strategy_evaluation',
    );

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

  it('refreshes selected detail from page one when its summary window advances and cancels stale requests across lifecycle cleanup', async () => {
    const source = diagnosticsSourceFixture();
    const scoutSource = diagnosticsScoutSourceFixture();
    const detailUrls: string[] = [];
    const cancelledTimers: Array<ReturnType<typeof setInterval>> = [];
    let summaryVersion = 0;
    let detailVersion = 0;
    let deferNextDetail = false;
    let resolveDeferredDetail: ((response: Response) => void) | undefined;
    const updatedDetail = () => {
      const payload = persistedFunnelDetailPayload();
      payload.records[0]!.timestampMs = 1_800_000_050_000;
      payload.records[0]!.strategy = 'risk-adjusted-trend-portfolio';
      return payload;
    };
    const model = new AutoTraderDiagnosticsModel(
      source.source,
      () => 1_800_000_060_000,
      (callback) => callback as unknown as ReturnType<typeof setInterval>,
      (timer) => cancelledTimers.push(timer),
      scoutSource.source,
      async () => new Response(JSON.stringify({ items: [] })),
      async () => new Response('{}'),
      async () => {
        const payload = persistedFunnelPayload();
        payload.asOfMs += summaryVersion * 60_000;
        for (const window of payload.windows)
          window.windowEndMs += summaryVersion * 60_000;
        return new Response(JSON.stringify(payload));
      },
      async (path) => {
        detailUrls.push(path);
        detailVersion++;
        if (deferNextDetail) {
          deferNextDetail = false;
          return await new Promise<Response>((resolve) => {
            resolveDeferredDetail = resolve;
          });
        }
        const payload =
          detailVersion === 1
            ? persistedFunnelDetailPayload({
                nextCursor: {
                  timestampMs: 1_799_999_900_000,
                  decisionId: 'decision-7',
                  sourceStage: 'strategy_rejection',
                },
                truncated: true,
              })
            : updatedDetail();
        if (detailVersion === 1)
          Object.assign(payload.records[0]!, { strategy: null });
        return new Response(JSON.stringify(payload));
      },
    );
    model.start();
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    const selection = {
      stageFamily: 'strategy_rejection',
      symbol: 'XRP-USDT',
      strategy: 'risk-adjusted-trend-portfolio',
      label: 'strategy_rejection · XRP-USDT / risk-adjusted-trend-portfolio',
    };
    model.selectPersistedFunnelGroup(selection);
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.records[0]
        ?.strategy,
      null,
    );
    assert.ok(
      model.state$.value.persistedAutoTraderFunnel.detailPage?.nextCursor,
    );

    summaryVersion = 1;
    deferNextDetail = true;
    await model.refreshPersistedAutoTraderFunnel();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailStatus,
      'loading',
    );
    assert.equal(model.state$.value.persistedAutoTraderFunnel.detailPage, null);
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.selectedDetail,
      selection,
    );
    assert.doesNotMatch(detailUrls[1] ?? '', /before_timestamp_ms=/);

    model.stop();
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailStatus,
      'idle',
    );
    assert.equal(model.state$.value.persistedAutoTraderFunnel.detailPage, null);
    resolveDeferredDetail?.(new Response(JSON.stringify(updatedDetail())));
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(model.state$.value.persistedAutoTraderFunnel.detailPage, null);

    model.start();
    await new Promise((resolve) => setTimeout(resolve, 0));
    await new Promise((resolve) => setTimeout(resolve, 0));
    const refreshed = model.state$.value.persistedAutoTraderFunnel;
    assert.equal(refreshed.detailStatus, 'available');
    assert.equal(refreshed.selectedDetail, selection);
    assert.equal(refreshed.detailPage?.records[0]?.decisionId, 'decision-7');
    assert.equal(
      refreshed.detailPage?.records[0]?.timestampMs,
      1_800_000_050_000,
    );
    assert.equal(
      refreshed.detailPage?.records[0]?.strategy,
      'risk-adjusted-trend-portfolio',
    );
    assert.doesNotMatch(detailUrls.at(-1) ?? '', /before_timestamp_ms=/);
    model.stop();
    assert.equal(cancelledTimers.length, 12);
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

  it('keeps a missing detail route unavailable instead of returning an empty record set', async () => {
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
      async () => new Response(JSON.stringify(persistedFunnelPayload())),
      async () => new Response('not found', { status: 404 }),
    );
    model.start();
    model.setFunnelTimeRange('24h');
    await new Promise((resolve) => setTimeout(resolve, 0));
    model.selectPersistedFunnelStage('strategy_rejection');
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailStatus,
      'unavailable',
    );
    assert.equal(model.state$.value.persistedAutoTraderFunnel.detailPage, null);
    assert.equal(
      model.state$.value.persistedAutoTraderFunnel.detailError,
      'HTTP 404',
    );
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
      async () => new Response(JSON.stringify(evidenceGainsResponse())),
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

  it('loads durable rejection records separately and keeps 1h retention explicit', async () => {
    const fixture = diagnosticsSourceFixture();
    const scoutFixture = diagnosticsScoutSourceFixture();
    const callbacks: Array<() => void> = [];
    let fetchedUrl = '';
    const model = new AutoTraderDiagnosticsModel(
      fixture.source,
      () => 1_800_000_000_000,
      (callback) => {
        callbacks.push(callback);
        return callbacks.length as unknown as ReturnType<typeof setInterval>;
      },
      () => {},
      scoutFixture.source,
      async () => {
        fetchedUrl = `/signals/auto-trader-audit?stage=strategy_rejection&limit=${STRATEGY_REJECTION_AUDIT_LIMIT}`;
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
              })),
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
    assert.equal(model.state$.value.strategyRejectionAudit.status, 'available');
    assert.equal(model.state$.value.strategyRejectionAudit.records.length, 120);
    assert.equal(model.state$.value.strategyRejectionAudit.capped, false);
    assert.equal(model.state$.value.funnelHistory.length, 0);
    assert.equal(model.state$.value.strategyRejectionAuditVisibleLimit, 50);
    assert.equal(callbacks.length, 6);
    model.toggleStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, true);
    model.loadMoreStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditVisibleLimit, 100);
    const selected = model.state$.value.strategyRejectionAudit.records[0]!;
    model.selectStrategyRejectionAuditRecord(selected.recordKey);
    assert.equal(
      model.state$.value.selectedStrategyRejectionAuditRecord?.recordKey,
      selected.recordKey,
    );
    model.closeStrategyRejectionAudit();
    assert.equal(model.state$.value.strategyRejectionAuditExpanded, false);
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
    assert.equal(second.state$.value.funnelView.timeRange, 'latest');
    first.stop();
    second.stop();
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
      timeRange: 'latest',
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
      timeRange: 'latest',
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

  it('keeps downstream sources separate and labels stale or truncated snapshots', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        error: 'latest AutoTrader refresh failed',
        decisionQuality: {
          ...base.decisionQuality,
          decision_samples: 8,
          filled_entry_samples: 3,
          unresolved_trade_samples: 2,
          unpriced_closed_trade_samples: 1,
          completed_trade_samples: 2,
          history_truncated: true,
        },
        executionQuality: {
          ...base.executionQuality,
          order_samples: 5,
          filled_order_samples: 3,
          partial_fill_samples: 1,
          unfilled_order_samples: 1,
          measured_fill_samples: 2,
          response_latency_samples: 3,
          history_truncated: true,
          last_updated_at: nowMs - 120_000,
        },
        openPositionSymbols: ['BTC-USDT', 'BTC-USDT'],
        ledgerOpenPositionSymbols: ['BTC-USDT', 'ETH-USDT'],
        closedTradeWins: 2,
        closedTradeLosses: 0,
        closedTradeFlat: 0,
      },
      nowMs,
    );

    assert.equal(runtime.insightsDecisionQuality.available, true);
    assert.equal(runtime.insightsDecisionQuality.truncation, 'truncated');
    assert.equal(
      runtime.insightsDecisionQuality.freshness.includes('not provided'),
      true,
    );
    assert.equal(runtime.insightsExecutionQuality.truncation, 'truncated');
    assert.equal(runtime.insightsExecutionQuality.freshness, 'As of 2m ago');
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
    assert.equal(runtime.scoutDecisionQuality.available, false);
    assert.match(
      runtime.scoutDecisionQuality.unavailableReason ?? '',
      /not reused/,
    );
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
    assert.equal(runtime.scoutDecisionQuality.completedTradeSamples, null);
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
