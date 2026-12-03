import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import { AutoTraderModel } from '../models/AutoTraderModel';
import { autoTraderScoutModel } from '../models/AutoTraderScoutModel';
import type {
  FunnelCycle,
  PersistedAutoTraderFunnelState,
  PersistedOpportunityIdentityStatus,
  ScoutDecisionFunnelState,
  LearningEvidenceGainState,
  PersistedDecisionAuditLossWatermarkState,
  DecisionFunnelViewState,
} from '../models/AutoTraderDiagnosticsModel';
import { projectDownstreamRuntime } from '../models/AutoTraderDiagnosticsModel';

let viteServer: ViteDevServer;
let DecisionFunnelPanel: typeof import('./AutoTraderDiagnostics').DecisionFunnelPanel;
let BtcRegimeSourceLabel: typeof import('./AutoTraderDiagnostics').BtcRegimeSourceLabel;
let drillCandidateHeatmapCell: typeof import('./AutoTraderDiagnostics').drillCandidateHeatmapCell;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/AutoTraderDiagnostics.tsx',
  );
  DecisionFunnelPanel =
    module.DecisionFunnelPanel as typeof DecisionFunnelPanel;
  BtcRegimeSourceLabel =
    module.BtcRegimeSourceLabel as typeof BtcRegimeSourceLabel;
  drillCandidateHeatmapCell =
    module.drillCandidateHeatmapCell as typeof drillCandidateHeatmapCell;
});

after(async () => {
  await viteServer?.close();
});

function cycle(candidateDetails: FunnelCycle['candidateDetails']): FunnelCycle {
  return {
    cycleId: 'cycle-42',
    timestampMs: 1_800_000_000_000,
    outcome: 'candidates_rejected',
    rawSignalCount: 2,
    allowedSignalCount: 2,
    strategyCandidateCount: 2,
    eligibleCandidateCount: 2,
    rejectedCandidateCount: 1,
    selectedCandidateCount: 1,
    orderAttemptCount: 1,
    submittedOrderCount: 1,
    fillConfirmed: false,
    primaryBlocker: 'capital unavailable',
    detail: '',
    candidateCoverage: {
      state: 'partial',
      retained: 2,
      observed: 3,
      truncated: true,
    },
    candidateDetails,
  };
}

function learningEvidenceGainState(
  complete: boolean,
): LearningEvidenceGainState {
  return {
    status: 'available',
    fetchedAtMs: 1_800_000_000_000,
    data: {
      asOfMs: 1_800_000_000_000,
      recordCount: 12,
      complete,
      coverageStatus: complete ? 'complete' : 'retention_overflowed',
      scope:
        'all currently retained evidence-gain records matching since_ms, independent of page cursor; not all ScoutOutcome events',
      retentionLimit: 10_000,
      retentionOverflowed: !complete,
      summary: {
        observedFreshCoverageTransitions: 8,
        effectiveSampleDeltaKnownRecords: 7,
        observedPositiveEffectiveSampleGainRecords: 5,
        observedPositiveEffectiveSampleDelta: 3.25,
        independentlyAcceptedGainRecords: 2,
        independentlyAcceptedEffectiveSampleDelta: 1.5,
        blockedOrUnreconciledRecords: 10,
      },
      recentRecords: [
        {
          recordId: 'gain-accepted',
          outcomeEventId: 'outcome-accepted',
          evidenceRequestId: 'request-accepted',
          evidenceRequestAttempt: 2,
          evidenceCohortId: 'BTC-USDT|live-momentum|profile:profile-1',
          requestProfileId: 'profile-1',
          coverageProfileId: 'profile-1',
          sourceProfileId: 'profile-1',
          sourceProfileVersion: 5,
          requestProfileVersion: 5,
          observedAtMs: 1_800_000_000_000,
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
        },
        {
          recordId: 'gain-observed-v4',
          outcomeEventId: 'outcome-observed-v4',
          evidenceRequestId: 'request-observed-v4',
          evidenceRequestAttempt: 1,
          evidenceCohortId: 'BTC-USDT|live-momentum|profile:profile-1',
          requestProfileId: 'profile-1',
          coverageProfileId: 'profile-1',
          sourceProfileId: 'profile-1',
          sourceProfileVersion: 4,
          requestProfileVersion: 4,
          observedAtMs: 1_799_999_998_000,
          coverageBeforeStatus: 'missing',
          coverageAfterStatus: 'partial',
          sampleCountBefore: null,
          sampleCountAfter: 2,
          effectiveSampleSizeBefore: null,
          effectiveSampleSizeAfter: 0.5,
          effectiveSampleDelta: null,
          newCoverageObserved: false,
          costStatus: 'pending',
          reconciliationStatus: 'unreconciled',
          eligibilityStatus: 'blocked',
          blockedReasons: ['cost_pending'],
        },
        {
          recordId: 'gain-blocked-legacy',
          outcomeEventId: 'outcome-blocked',
          evidenceRequestId: null,
          evidenceRequestAttempt: null,
          evidenceCohortId: null,
          requestProfileId: null,
          coverageProfileId: null,
          sourceProfileId: null,
          sourceProfileVersion: null,
          requestProfileVersion: null,
          observedAtMs: 1_799_999_999_000,
          coverageBeforeStatus: 'unknown',
          coverageAfterStatus: 'partial',
          sampleCountBefore: null,
          sampleCountAfter: null,
          effectiveSampleSizeBefore: null,
          effectiveSampleSizeAfter: null,
          effectiveSampleDelta: null,
          newCoverageObserved: false,
          costStatus: 'unknown',
          reconciliationStatus: 'unreconciled',
          eligibilityStatus: 'blocked',
          blockedReasons: ['missing_cost_lineage'],
        },
      ],
      omittedRecentRecords: 9,
    },
  };
}

function persistedDecisionLossWatermarkState(
  complete: boolean,
  status: PersistedDecisionAuditLossWatermarkState['status'] = 'available',
): PersistedDecisionAuditLossWatermarkState {
  const observedAtMs = 1_800_000_000_000;
  const window = (windowMs: number) => {
    const fromMs = observedAtMs - windowMs;
    return {
      windowMs,
      fromMs,
      droppedEvents: 3,
      coalescedDecisions: 2,
      complete,
      coverageStartMs: complete ? fromMs : fromMs + 1_000,
      historyTruncatedThroughMs: null,
    };
  };
  return {
    status,
    fetchedAtMs: observedAtMs,
    data: {
      status: status === 'stale' ? 'stale' : 'available',
      sourceTimestampMs: observedAtMs,
      sampleAgeMs: 1_000,
      staleAfterMs: 900_000,
      watermark: {
        observedAtMs,
        queueStartedAtMs: complete
          ? observedAtMs - 10 * 24 * 60 * 60 * 1_000
          : observedAtMs - 60 * 60 * 1_000 + 1_000,
        retainedLossEvents: 5,
        retainedLossHistoryCapacity: 65_536,
        historyTruncatedThroughMs: null,
        oneHour: window(60 * 60 * 1_000),
        twentyFourHours: window(24 * 60 * 60 * 1_000),
        sevenDays: window(7 * 24 * 60 * 60 * 1_000),
      },
    },
  };
}

function scoutFunnelState(empty = false): ScoutDecisionFunnelState {
  const available = !empty;
  const state: ScoutDecisionFunnelState = {
    status: 'available',
    fetchedAtMs: 1_800_000_000_000,
    data: {
      datasetVersion: 1,
      source: 'learning.scout_decision_funnel_fanout',
      requested: {
        window: 'latest',
        groupBy: 'strategy',
        detailSource: 'planner_candidates',
        page: 0,
        pageSize: 25,
      },
      coverage: {
        complete: empty,
        targetWorkers: 1,
        respondedWorkers: 1,
        failedWorkers: 0,
        incompleteWorkers: available ? 1 : 0,
        incompleteStrategies: available
          ? [{ strategy: 'trend-50-200', populations: ['evaluatedOutcomes'] }]
          : [],
      },
      byStrategy: {
        'trend-50-200': {
          status: 200,
          data: {
            datasetVersion: 1,
            source: 'scout_records',
            window: 'latest',
            requestedSinceMs: null,
            generatedAtMs: 1_800_000_000_000,
            groupBy: 'strategy',
            populations: {
              planner: {
                requests: available ? 4 : 0,
                candidateRecords: available ? 8 : 0,
                inputCandidateRecords: available ? 4 : 0,
                expandedCandidateRecords: available ? 4 : 0,
                callerMarkedEligibleExpandedCandidateRecords: available ? 2 : 0,
                selectedExpandedCandidateRecords: available ? 1 : 0,
                notSelectedExpandedCandidateRecords: available ? 3 : 0,
                selectedAuditDecisionIds: available ? 1 : 0,
                malformedRecords: 0,
                complete: true,
                truncated: false,
                scannedRequests: available ? 4 : 0,
                scannedRows: available ? 4 : 0,
                payloadBytes: available ? 4_096 : 0,
                oversizedRows: 0,
                byteBudgetExhausted: false,
              },
              simulatedInstances: {
                records: available ? 1 : 0,
                distinctDecisionIds: available ? 1 : 0,
                evaluatedInstanceRecords: 0,
                stillOpenInstanceRecords: available ? 1 : 0,
                malformedRecords: 0,
                complete: true,
                truncated: false,
                scannedRows: available ? 1 : 0,
                payloadBytes: available ? 1_024 : 0,
                oversizedRows: 0,
                byteBudgetExhausted: false,
              },
              evaluatedOutcomes: {
                records: available ? 2 : 0,
                distinctDecisionIds: available ? 1 : 0,
                distinctSampleGroupIds: available ? 1 : 0,
                malformedRecords: 0,
                complete: !available,
                truncated: available,
                scannedRows: available ? 2 : 0,
                payloadBytes: available ? 2_048 : 0,
                oversizedRows: 0,
                byteBudgetExhausted: false,
              },
              marketGeneratedSignals: {
                available: false,
                reason: 'not_persisted_in_scout_search_ledger',
              },
              physicalPositionsAndFills: {
                available: false,
                reason:
                  'Scout instance and outcome records are not PM or Paper fills',
              },
              learningAcceptedExcludedAndEffectiveGain: {
                available: false,
                reason:
                  'Learning event disposition is not durably exposed by Strategy',
              },
            },
            groups: available
              ? [
                  {
                    key: 'trend-50-200',
                    symbol: 'BTC-USDT',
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
                ]
              : [],
            detailSource: 'planner_candidates',
            page: 0,
            pageSize: 25,
            totalDetailRecords: available ? 8 : 0,
            hasMore: false,
            items: available
              ? [
                  {
                    request_id: 'request-1',
                    candidate_id: 'candidate-1',
                    symbol: 'BTC-USDT',
                    strategy: 'trend-50-200',
                    stage: 'expanded',
                    selection_result: 'selected',
                    caller_marked_eligible: true,
                    selection_reasons: ['eligible'],
                  },
                ]
              : [],
          },
        },
      },
      workerErrors: [],
    },
  };
  if (available && state.data) {
    const first = state.data.byStrategy['trend-50-200']!;
    const firstData = first.data!;
    state.data.coverage.targetWorkers = 3;
    state.data.coverage.respondedWorkers = 2;
    state.data.coverage.failedWorkers = 1;
    state.data.byStrategy['risk-adjusted-monthly-momentum'] = {
      status: 200,
      data: {
        ...firstData,
        populations: {
          ...firstData.populations,
          planner: {
            ...firstData.populations.planner,
            requests: 1,
            candidateRecords: 1,
            inputCandidateRecords: 1,
            expandedCandidateRecords: 0,
            callerMarkedEligibleExpandedCandidateRecords: 0,
            selectedExpandedCandidateRecords: 0,
            notSelectedExpandedCandidateRecords: 0,
            selectedAuditDecisionIds: 0,
            scannedRequests: 1,
          },
        },
        groups: [],
        totalDetailRecords: 1,
        items: [],
      },
    };
    state.data.byStrategy['scout-timeout'] = {
      status: 503,
      data: null,
      error: 'worker timeout',
    };
    state.data.workerErrors = [
      { strategy: 'scout-timeout', status: 503, error: 'worker timeout' },
    ];
  }
  return state;
}

function persistedFunnelState(
  status: PersistedAutoTraderFunnelState['status'] = 'available',
): PersistedAutoTraderFunnelState {
  const definition = (stageFamily: string, supported = true) => ({
    stageFamily,
    population: `${stageFamily} persisted audit rows`,
    sourceStagePattern: stageFamily,
    supported,
    definition: `One stored source audit row for ${stageFamily}.`,
  });
  const count = (
    stageFamily: string,
    values: Partial<{
      symbol: string | null;
      strategy: string | null;
      reasonCode: string | null;
      count: number;
    }> = {},
  ) => {
    const count = values.count ?? 2;
    const identityUnavailable =
      stageFamily === 'strategy_evaluation' ||
      stageFamily === 'other' ||
      count === 0;
    return {
      stageFamily,
      symbol: values.symbol ?? null,
      strategy: values.strategy ?? null,
      reasonCode: values.reasonCode ?? null,
      count,
      knownDistinctOpportunityCount: identityUnavailable ? null : 1,
      opportunityIdentityStatus: (identityUnavailable
        ? 'unavailable'
        : 'partial') as PersistedOpportunityIdentityStatus,
      opportunityIdentityAvailableEventCount: identityUnavailable ? 0 : 1,
      opportunityIdentityUnavailableEventCount: identityUnavailable
        ? count
        : count - 1,
    };
  };
  const window = (name: '1h' | '24h' | '7d') => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    captureStatus: 'stored_source_records_complete' as const,
    opportunityIdentityCaptureStatus: 'partial' as const,
    stageCounts: [
      count('strategy_rejection'),
      count('entry', { count: 0 }),
      count('strategy_evaluation', { count: 88 }),
    ],
    symbolCounts: [count('strategy_rejection', { symbol: 'XRP-USDT' })],
    strategyCounts: [
      count('strategy_rejection', {
        strategy: 'risk-adjusted-trend-portfolio',
      }),
    ],
    symbolStrategyCounts: [
      count('strategy_rejection', {
        symbol: 'XRP-USDT',
        strategy: 'risk-adjusted-trend-portfolio',
      }),
    ],
    reasonCounts: [
      count('strategy_rejection', { reasonCode: 'btc_trend_gate' }),
    ],
    truncated: true,
    omittedGroupsByDimension: { symbol: 2 },
    decisionAuditLossWatermark: {
      status: 'complete' as const,
      sourceTimestampMs: 1_800_000_000_000,
      sampleAgeMs: 0,
      staleAfterMs: 900_000,
      observedAtMs: 1_800_000_000_000,
      queueStartedAtMs: 1_700_000_000_000,
      sourceWindowDurationMs:
        name === '24h'
          ? 24 * 60 * 60 * 1_000
          : name === '7d'
            ? 7 * 24 * 60 * 60 * 1_000
            : 60 * 60 * 1_000,
      sourceWindowStartMs:
        1_800_000_000_000 -
        (name === '24h'
          ? 24 * 60 * 60 * 1_000
          : name === '7d'
            ? 7 * 24 * 60 * 60 * 1_000
            : 60 * 60 * 1_000),
      sourceWindowCoverageStartMs:
        1_800_000_000_000 -
        (name === '24h'
          ? 24 * 60 * 60 * 1_000
          : name === '7d'
            ? 7 * 24 * 60 * 60 * 1_000
            : 60 * 60 * 1_000),
      sourceWindowEndMs: 1_800_000_000_000,
      droppedEvents: 3,
      coalescedDecisions: 2,
      sourceWindowComplete: true,
      retainedLossEvents: 5,
      retainedLossHistoryCapacity: 65_536,
      retainedLossHistoryTruncatedThroughMs: null,
      sourceWindowHistoryTruncatedThroughMs: null,
    },
  });
  const data = {
    schemaVersion: 1 as const,
    source: 'insights.auto_trader_audit' as const,
    captureStatus: 'per_window' as const,
    upstreamCompleteness: 'unknown' as const,
    completeFromMs: 1_799_000_000_000,
    retainedFromMs: 1_799_000_000_000,
    opportunityIdentityCompleteFromMs: 1_799_500_000_000,
    opportunityIdentityRetainedFromMs: 1_799_500_000_000,
    asOfMs: 1_800_000_000_000,
    stageDefinitions: [
      definition('strategy_rejection'),
      definition('entry'),
      definition('strategy_evaluation'),
      definition('other', false),
    ],
    windows: [window('1h'), window('24h'), window('7d')],
  };
  const page = {
    schemaVersion: 1 as const,
    source: 'insights.auto_trader_audit' as const,
    captureStatus: 'stored_source_records_complete' as const,
    upstreamCompleteness: 'unknown' as const,
    completeFromMs: 1_799_000_000_000,
    retainedFromMs: 1_799_000_000_000,
    opportunityIdentityCompleteFromMs: 1_799_500_000_000,
    opportunityIdentityRetainedFromMs: 1_799_500_000_000,
    opportunityIdentityCaptureStatus: 'partial' as const,
    window: '24h' as const,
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
          reason: 'BTC close below SMA200',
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
  };
  return {
    status,
    data,
    fetchedAtMs: status === 'available' ? 1_800_000_000_000 : null,
    selectedDetail: {
      stageFamily: 'strategy_rejection',
      symbol: 'XRP-USDT',
      strategy: 'risk-adjusted-trend-portfolio',
      label: 'strategy_rejection · XRP-USDT / risk-adjusted-trend-portfolio',
    },
    detailStatus: 'available',
    detailPage: page,
  };
}

describe('DecisionFunnelPanel', () => {
  it('shows source-specific unavailable filter dimensions in cycle, persisted and Scout modes', () => {
    const viewState = (
      sourceMode: DecisionFunnelViewState['sourceMode'],
      timeRange: DecisionFunnelViewState['timeRange'],
    ): DecisionFunnelViewState => ({
      tab: 'funnel',
      dimension: 'symbol',
      eligibilityMode: 'strictEligibility',
      sourceMode,
      timeRange,
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: '',
      policyFilter: 'all',
      cycleFilter: 'all',
      selectedStage: null,
      scoutDetailSource: 'planner_candidates',
      scoutPage: 0,
    });
    const render = (
      sourceMode: DecisionFunnelViewState['sourceMode'],
      timeRange: DecisionFunnelViewState['timeRange'],
    ) =>
      renderToStaticMarkup(
        createElement(DecisionFunnelPanel, {
          nowMs: 1_800_000_000_000,
          cycles: [cycle([])],
          viewState: viewState(sourceMode, timeRange),
          ...(sourceMode === 'auto_trader' && timeRange !== 'latest'
            ? { persistedAutoTraderFunnel: persistedFunnelState() }
            : {}),
          ...(sourceMode === 'scout'
            ? { scoutDecisionFunnel: scoutFunnelState() }
            : {}),
        }),
      );

    const cycleMarkup = render('auto_trader', 'latest');
    assert.match(
      cycleMarkup,
      /Exchange, profile version, direction and horizon are not present in this cycle detail source/,
    );
    assert.match(
      cycleMarkup,
      /Counts are independent stage reports; no conversion is inferred/,
    );
    const persistedMarkup = render('auto_trader', '24h');
    assert.match(
      persistedMarkup,
      /Persisted Insights provides symbol and strategy groups only; exchange, profile\/version, direction, horizon and policy filters are unavailable from this source/,
    );
    assert.match(
      persistedMarkup,
      /Stage families are independent and may be non-monotonic; the producer defines no shared denominator/,
    );
    const scoutMarkup = render('scout', 'latest');
    assert.match(
      scoutMarkup,
      /The typed Scout response supports symbol and strategy grouping; exchange, profile\/version, direction, horizon and policy filters are unavailable from this contract/,
    );
    assert.match(
      scoutMarkup,
      /Worker populations may be non-monotonic and are not reconciled to one common denominator/,
    );
    assert.match(
      scoutMarkup,
      /Planner, instance and outcome populations are independent producer record sets; they may be non-monotonic and define no shared denominator/,
    );
  });

  it('keeps stale, truncated, measured-zero, missing and unavailable states distinct by source', () => {
    const viewState = (
      sourceMode: DecisionFunnelViewState['sourceMode'],
      timeRange: DecisionFunnelViewState['timeRange'],
    ): DecisionFunnelViewState => ({
      tab: 'funnel',
      dimension: 'strategy',
      eligibilityMode: 'strictEligibility',
      sourceMode,
      timeRange,
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: '',
      policyFilter: 'all',
      cycleFilter: 'all',
      selectedStage: null,
      scoutDetailSource: 'planner_candidates',
      scoutPage: 0,
    });

    const staleCycle = cycle([]);
    const autoTraderMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [staleCycle],
        nowMs: staleCycle.timestampMs + 24 * 60 * 60 * 1_000,
        viewState: viewState('auto_trader', 'latest'),
      }),
    );
    assert.match(autoTraderMarkup, /Stale · last update/);
    assert.match(
      autoTraderMarkup,
      /partial; 2 retained of 3 observed; truncated/,
    );
    assert.match(
      autoTraderMarkup,
      /No candidate detail rows for these filters\. This does not mean zero signals were generated/,
    );

    const persisted = persistedFunnelState('stale');
    const persistedWindow = persisted.data!.windows.find(
      (window) => window.window === '24h',
    )!;
    persistedWindow.captureStatus = 'partial';
    persistedWindow.stageCounts = [
      { ...persistedWindow.stageCounts[0]!, count: 0 },
    ];
    const persistedMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: viewState('auto_trader', '24h'),
        persistedAutoTraderFunnel: persisted,
      }),
    );
    assert.match(persistedMarkup, /Stale persisted Insights summary/);
    assert.match(persistedMarkup, /Stored-source coverage[\s\S]*?Partial/);
    assert.match(persistedMarkup, /strategy_rejection[\s\S]*?<td>0<\/td>/);
    assert.match(persistedMarkup, /No stored row · partial window/);

    const scout = scoutFunnelState();
    scout.status = 'stale';
    scout.error = 'worker refresh failed';
    const scoutMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        scoutDecisionFunnel: scout,
        viewState: viewState('scout', 'latest'),
      }),
    );
    assert.match(scoutMarkup, /Scout source stale/);
    assert.match(scoutMarkup, /Stale coordinator snapshot/);
    assert.match(scoutMarkup, /lower bound \/ incomplete/);
    assert.match(scoutMarkup, /scan cap reached/);

    const unavailableScoutMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: viewState('scout', 'latest'),
      }),
    );
    assert.match(unavailableScoutMarkup, /Scout durable source unavailable/);
    assert.doesNotMatch(
      unavailableScoutMarkup,
      /0 planner_candidates source records in this query window/,
    );
  });

  it('labels retained Learning evidence-gain summaries complete or retention-overflowed and keeps them outside the Scout funnel', () => {
    const completeHtml = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        learningEvidenceGains: learningEvidenceGainState(true),
      }),
    );
    assert.match(completeHtml, /Learning evidence gains · retained records/);
    assert.match(completeHtml, /Complete for currently retained records/);
    assert.match(completeHtml, /Independently accepted gain records[\s\S]*?2/);
    assert.match(completeHtml, /Accepted effective-sample delta[\s\S]*?1\.500/);
    assert.match(completeHtml, /Latest Learning coverage transitions/);
    assert.match(completeHtml, /request-accepted/);
    assert.match(completeHtml, /stale → fresh/);
    assert.match(completeHtml, /effective sample delta[\s\S]*?1\.250/);
    assert.match(
      completeHtml,
      /Request-profile versions observed \(not publication evidence\)/,
    );
    assert.match(completeHtml, /profile-1: v4 → v5/);
    assert.match(completeHtml, /Blocked or unreconciled/);
    assert.match(completeHtml, /missing_cost_lineage/);
    assert.match(completeHtml, /effective sample delta[\s\S]*?Unavailable/);
    assert.match(
      completeHtml,
      /Profile version lineage[\s\S]*?Unavailable \(legacy identity\)/,
    );
    assert.match(
      completeHtml,
      /Showing 3 recent records; 9 older records omitted/,
    );
    assert.match(completeHtml, /not all ScoutOutcome events/);
    assert.doesNotMatch(
      completeHtml,
      /Learning accepted outcomes \/ effective gain/,
    );

    const partialHtml = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        learningEvidenceGains: learningEvidenceGainState(false),
      }),
    );
    assert.match(
      partialHtml,
      /Partial · retention overflowed the 10,000-record cap/,
    );
    assert.doesNotMatch(partialHtml, /Complete for currently retained records/);

    const noAccepted = learningEvidenceGainState(true);
    noAccepted.data!.summary.independentlyAcceptedGainRecords = 0;
    noAccepted.data!.summary.independentlyAcceptedEffectiveSampleDelta = null;
    const noAcceptedHtml = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        learningEvidenceGains: noAccepted,
      }),
    );
    assert.match(
      noAcceptedHtml,
      /Accepted effective-sample delta<\/dt><dd[^>]*>No accepted delta yet<\/dd>/,
    );
    assert.doesNotMatch(
      noAcceptedHtml,
      /Accepted effective-sample delta<\/dt><dd[^>]*>Unavailable<\/dd>/,
    );
  });

  it('renders persisted audit windows and exact detail separately from the latest cycle', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        viewState: {
          tab: 'funnel',
          dimension: 'pair',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'auto_trader',
          timeRange: '24h',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
        persistedAutoTraderFunnel: persistedFunnelState(),
        persistedDecisionAuditLossWatermark:
          persistedDecisionLossWatermarkState(true),
      }),
    );
    assert.match(markup, /Insights audit event populations by stage family/);
    assert.match(markup, /Upstream completeness is Unknown/);
    assert.match(markup, /Complete for stored Insights source rows/);
    assert.match(markup, /Insights stored watermark · 24h/);
    assert.match(markup, /Exact for the reported source window/);
    assert.match(markup, /Total source omissions[\s\S]*?5/);
    assert.match(markup, /strategy_rejection persisted audit rows/);
    assert.match(markup, /Known distinct opportunities/);
    assert.match(markup, /At least 1 known · lower bound/);
    assert.match(
      markup,
      /strategy_evaluation persisted audit rows[\s\S]*?88<\/td><td>Unavailable · identity not supported<small>0 identified · 88 unidentified event rows/,
    );
    assert.match(
      markup,
      /<th scope="row">entry<\/th><td>entry persisted audit rows · One stored source audit row for entry\.<\/td><td>entry<\/td><td>0<\/td><td>Unavailable · identity not supported/,
    );
    assert.match(markup, /Unsupported/);
    assert.match(markup, /XRP-USDT · risk-adjusted-trend-portfolio/);
    assert.match(markup, /btc_trend_gate/);
    assert.match(markup, /decision-7/);
    assert.match(markup, /strategy-insight:v1:event-7 · v1/);
    assert.match(
      markup,
      /Loaded detail rows do not establish an affected-opportunity total/,
    );
    assert.match(markup, /59923\.1 &gt; 71871 USD · failed/);
    assert.match(markup, /Group results are capped\. Omitted groups: symbol 2/);
    assert.doesNotMatch(markup, /Latest cycle decision funnel/);
    assert.doesNotMatch(markup, /Conversion/);
  });

  it('keeps strategy evaluation opportunity identity unavailable in detail rows', () => {
    const state = persistedFunnelState();
    state.selectedDetail = {
      stageFamily: 'strategy_evaluation',
      label: 'strategy_evaluation audit records',
    };
    state.detailPage = {
      ...state.detailPage!,
      opportunityIdentityCaptureStatus: 'unavailable',
      records: [
        {
          ...state.detailPage!.records[0]!,
          decisionId: 'evaluation-88',
          sourceStage: 'strategy:evaluation',
          stageFamily: 'strategy_evaluation',
          opportunityId: null,
          opportunityIdentityVersion: null,
          reasonCode: 'evaluation_completed',
        },
      ],
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: {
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
        },
        persistedAutoTraderFunnel: state,
      }),
    );
    assert.match(
      markup,
      /Opportunity identity unavailable outside stored-source coverage/,
    );
    assert.match(markup, /evaluation-88/);
    assert.match(markup, /Unavailable<\/td>/);
    assert.doesNotMatch(markup, /evaluation-88[\s\S]*strategy-insight:v1/);
  });

  it('labels complete distinct opportunity counts exact only for stored rows', () => {
    const state = persistedFunnelState();
    const selectedWindow = state.data!.windows.find(
      (item) => item.window === '24h',
    )!;
    selectedWindow.opportunityIdentityCaptureStatus =
      'stored_source_records_complete';
    const rejection = selectedWindow.stageCounts[0]!;
    rejection.knownDistinctOpportunityCount = 1;
    rejection.opportunityIdentityStatus = 'complete';
    rejection.opportunityIdentityAvailableEventCount = 2;
    rejection.opportunityIdentityUnavailableEventCount = 0;
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: {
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
        },
        persistedAutoTraderFunnel: state,
      }),
    );
    assert.match(markup, /1 · exact for stored rows/);
    assert.match(markup, /2 identified · 0 unidentified event rows/);
  });

  it('does not render zero counts when a persisted source is unavailable', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'auto_trader',
          timeRange: '1h',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
        persistedAutoTraderFunnel: {
          ...persistedFunnelState('unavailable'),
          data: null,
          error: 'HTTP 404',
        },
      }),
    );
    assert.match(
      markup,
      /Persisted Insights audit summary unavailable · HTTP 404/,
    );
    assert.match(markup, /Counts are unavailable, not zero/);
    assert.doesNotMatch(markup, /Stored records[\s\S]*?>0</);
    assert.doesNotMatch(markup, /No entry-cycle report is available/);
  });

  it('shows status transport failure separately from retained cycle counts', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        nowMs: 1_800_000_000_000,
        cycles: [cycle([])],
        autoTraderStatusRefreshError: 'WebSocket opening handshake timed out',
      }),
    );
    assert.match(
      markup,
      /aria-label="AutoTrader status request unavailable"[\s\S]*Status request unavailable · WebSocket opening handshake timed out · retained report is not evidence of zero activity/,
    );
    assert.match(markup, /Raw signals[\s\S]*?2/);
    assert.match(markup, /Strategy candidates[\s\S]*?2/);
    assert.match(markup, /Strategy candidates[\s\S]*?2/);
    assert.doesNotMatch(markup, /No entry-cycle report is available/);
  });

  it('renders source queue-loss counts with exact or partial process coverage', () => {
    const nowMs = 1_800_000_000_000;
    const completeWindow = {
      windowMs: 60 * 60 * 1_000,
      fromMs: nowMs - 60 * 60 * 1_000,
      droppedEvents: 2,
      coalescedDecisions: 3,
      complete: true,
      coverageStartMs: 0,
      historyTruncatedThroughMs: null,
    };
    const watermark = {
      observedAtMs: nowMs,
      queueStartedAtMs: 0,
      retainedLossEvents: 5,
      retainedLossHistoryCapacity: 65_536,
      historyTruncatedThroughMs: null,
      oneHour: completeWindow,
      twentyFourHours: {
        ...completeWindow,
        windowMs: 24 * 60 * 60 * 1_000,
        fromMs: nowMs - 24 * 60 * 60 * 1_000,
      },
      sevenDays: {
        ...completeWindow,
        windowMs: 7 * 24 * 60 * 60 * 1_000,
        fromMs: nowMs - 7 * 24 * 60 * 60 * 1_000,
      },
    };
    const base = new AutoTraderModel().state$.value;
    const completeRuntime = projectDownstreamRuntime(
      { ...base, decisionAuditLossWatermark: watermark },
      nowMs,
    );
    const completeMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime: completeRuntime,
      }),
    );
    assert.match(completeMarkup, /Decision audit producer loss · 1h/);
    assert.match(
      completeMarkup,
      /Exact for the timestamped decision-queue window/,
    );
    assert.match(completeMarkup, /Total omitted audit events[\s\S]*?5/);
    assert.match(
      completeMarkup,
      /Execution-queue losses are reported separately/,
    );

    const partialRuntime = projectDownstreamRuntime(
      {
        ...base,
        decisionAuditLossWatermark: {
          ...watermark,
          queueStartedAtMs: nowMs - 1,
          oneHour: {
            ...completeWindow,
            droppedEvents: 1,
            coalescedDecisions: 0,
            complete: false,
            coverageStartMs: nowMs - 1,
          },
        },
      },
      nowMs,
    );
    const partialMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime: partialRuntime,
      }),
    );
    assert.match(
      partialMarkup,
      /Partial process-local coverage; counts are a known lower bound/,
    );
    assert.match(partialMarkup, /decision queue coverage from/);
  });

  it('renders supported all-zero daily activity outcomes without marking them unavailable', () => {
    const nowMs = 1_800_000_000_000;
    const base = new AutoTraderModel().state$.value;
    const downstreamRuntime = projectDownstreamRuntime(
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
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        downstreamRuntime,
        nowMs,
      }),
    );

    assert.match(
      markup,
      /Closed outcome counters · today[\s\S]*0 wins \/ 0 losses \/ 0 flat/,
    );
  });

  it('renders the persisted producer watermark with stale and partial source states', () => {
    const completeMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
        persistedDecisionAuditLossWatermark:
          persistedDecisionLossWatermarkState(true),
      }),
    );
    assert.match(completeMarkup, /Insights stored watermark · 1h/);
    assert.match(completeMarkup, /Exact for the reported source window/);
    assert.match(completeMarkup, /Total source omissions[\s\S]*?5/);
    assert.match(completeMarkup, /does not establish complete market-event/);

    const partialMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
        persistedDecisionAuditLossWatermark:
          persistedDecisionLossWatermarkState(false),
      }),
    );
    assert.match(
      partialMarkup,
      /Partial source coverage; reported counts are a known lower bound/,
    );

    const staleMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
        persistedDecisionAuditLossWatermark:
          persistedDecisionLossWatermarkState(true, 'stale'),
      }),
    );
    assert.match(staleMarkup, /Stale persisted watermark/);
  });

  it('renders a compact cumulative funnel with source attribution details', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        nowMs: 1_800_000_000_000,
        cycles: [
          cycle([
            {
              decisionId: 'decision-7',
              workerEventId: 'event-9',
              profileId: 'profile-v2',
              symbol: 'BTC-USDT',
              strategy: 'trend-50-200',
              stage: 'selected',
              observed: { edge_bps: 3 },
              required: { edge_bps: 5 },
              checks: { edge: false },
              evidenceContract: null,
              measurements: [
                {
                  gateId: 'net_edge',
                  observed: 3,
                  comparator: '>=',
                  required: 5,
                  unit: 'bps',
                  passed: false,
                },
              ],
              reasons: ['net edge below required threshold'],
              selectionMode: 'exploratory',
              strictEligibility: false,
              exploratoryEligibility: true,
            },
            {
              decisionId: 'decision-8',
              symbol: 'ETH-USDT',
              strategy: 'range-breakout',
              stage: 'rejected',
              observed: {},
              required: {},
              checks: {},
              evidenceContract: null,
              reasons: ['market data stale', 'spread unavailable'],
              selectionMode: null,
              strictEligibility: null,
              exploratoryEligibility: null,
            },
          ]),
        ],
      }),
    );
    assert.match(markup, /Decision funnel/);
    assert.match(
      markup,
      /class="operator-panel__body operator-panel__body--flow"/,
    );
    const headlineMetrics = markup.match(
      /<dl class="operator-metrics" aria-label="Cumulative retained cycle totals">([\s\S]*?)<\/dl>/,
    )?.[1];
    assert.match(
      headlineMetrics ?? '',
      /Raw signals[\s\S]*Fresh directional[\s\S]*Eligible \(reported\)[\s\S]*Selected[\s\S]*Submitted/,
    );
    assert.match(
      markup,
      /Totals across 1\/1 retained reports · retention metadata unavailable/,
    );
    assert.match(markup, /partial; 2 retained of 3 observed; truncated/);
    assert.match(markup, /Raw signals[\s\S]*?2/);
    assert.match(markup, /Market events[\s\S]*?Unavailable/);
    assert.match(markup, /Strategy evaluations[\s\S]*?Unavailable/);
    assert.match(markup, /Strict-eligible candidates[\s\S]*?Unavailable/);
    assert.match(markup, /Exploratory-eligible candidates[\s\S]*?Unavailable/);
    assert.match(markup, /Risk\/capital eligibility[\s\S]*?Unavailable/);
    assert.match(markup, /Reconciled trade outcomes[\s\S]*?Unavailable/);
    assert.match(markup, /Eligible[\s\S]*?2/);
    assert.match(
      markup,
      /<summary>Latest-cycle definitions and execution detail<\/summary>/,
    );
    assert.match(markup, /<th scope="col">Total<\/th>/);
    assert.match(markup, /Most common blocker[\s\S]*market data stale/);
    assert.doesNotMatch(markup, /No common opportunity denominator/);
    assert.match(
      markup,
      /Not measured by this AutoTrader source; raw signals are not market-event totals/,
    );
    assert.match(
      markup,
      /Not measured by this AutoTrader source; emitted candidate counts are not total evaluations/,
    );
    assert.match(markup, /Most common blocker[\s\S]*market data stale/);
    assert.doesNotMatch(markup, /<th[^>]*>cycle-42<\/th>/);
    assert.match(markup, /Cycle identity<\/dt><dd>cycle-42/);
    assert.match(markup, /BTC-USDT · trend-50-200/);
    assert.match(markup, /observed 3 bps &gt;= 5 bps · failed/);
    assert.match(markup, /Reported reasons \(unordered\)/);
    assert.match(markup, /Decision funnel time range/);
    assert.match(markup, /Group candidates by/);
    assert.match(markup, /aria-label="Filter by profile ID"/);
    assert.match(markup, /<option value="profile-v2">profile-v2<\/option>/);
    assert.match(markup, /aria-label="Filter by selection policy"/);
    assert.match(markup, /Unknown \/ unclassified/);
    assert.match(
      markup,
      /Exchange, profile version, direction and horizon are not present in this cycle detail source/,
    );
    assert.match(markup, /Failed measurement · net_edge/);
    assert.match(markup, /One candidate may contribute multiple records/);
    assert.match(markup, /aria-label="Drill into Strategy candidates"/);
  });

  it('distinguishes no reports from a report with zero candidate details', () => {
    const zeroRows = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
      }),
    );
    const unavailable = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, { cycles: [] }),
    );
    assert.match(zeroRows, /No candidate detail rows for these filters/);
    assert.match(zeroRows, /Raw signals[\s\S]*?2/);
    assert.match(unavailable, /No entry-cycle report is available/);
    assert.match(unavailable, /Stage counts are unavailable, not zero/);
    assert.match(unavailable, /Missing AutoTrader funnel instrumentation/);
    assert.match(unavailable, /Unavailable · no cycle report/);
    assert.match(unavailable, /absence does not establish zero activity/);
    assert.match(unavailable, /Fresh directional[\s\S]*?—/);
    assert.match(
      unavailable,
      /Totals across 0\/0 retained reports · retention metadata unavailable/,
    );
  });

  it('renders durable 1h rejection records as a separate source with gate evidence', () => {
    const records = Array.from({ length: 1_000 }, (_, index) => ({
      recordKey: `${index}:decision-${index}:${1_799_999_999_000 - index}`,
      decisionId: `durable-decision-${String(index).padStart(6, '0')}-id`,
      timestampMs: 1_799_999_999_000 - index,
      symbol: 'BTC-USDT',
      strategy: 'trend-50-200',
      reason: 'BTC trend gate rejected',
      entryGate: {
        observed: { close: 60_000 },
        required: { sma200: 72_000 },
        checks: { btc_trend: false },
      },
    }));
    const audit = {
      status: 'available' as const,
      fetchedAtMs: 1_800_000_000_000,
      capped: true,
      records,
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
        strategyRejectionAudit: audit,
        strategyRejectionAuditExpanded: true,
        strategyRejectionAuditVisibleLimit: 50,
      }),
    );
    const selectedMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        strategyRejectionAudit: audit,
        strategyRejectionAuditExpanded: true,
        strategyRejectionAuditVisibleLimit: 50,
        selectedStrategyRejectionAuditRecord: records[0]!,
        onSelectStrategyRejectionAuditRecord: () => {},
      }),
    );
    assert.match(markup, /Strategy rejection audit · retained 1h/);
    assert.match(markup, /operator-panel__body--flow/);
    assert.match(
      markup,
      /1,000 audit records returned · 1,000 distinct stored audit IDs/,
    );
    assert.match(
      markup,
      /distinct affected opportunities unavailable \(phase records are not deduplicated\)/,
    );
    assert.match(markup, /24h and 7d rejection totals are unavailable/);
    assert.match(markup, /response limit 1,000 reached; total may be higher/);
    assert.match(markup, /Showing 50 of 1,000 returned records/);
    assert.match(markup, /Show next 50 records/);
    assert.match(markup, /role="dialog" aria-modal="true"/);
    assert.match(markup, /trade-popup-backdrop/);
    const auditTable = markup.match(
      /<table class="operator-compact-table" aria-label="Durable strategy rejection records retained for one hour">([\s\S]*?)<\/table>/,
    )?.[1];
    assert.equal((auditTable?.match(/<tr>/g) ?? []).length, 51);
    assert.match(markup, /durable-dec…\d+-id/);
    assert.doesNotMatch(auditTable ?? '', /<details|<summary/);
    assert.match(selectedMarkup, /role="dialog" aria-modal="true"/);
    assert.match(
      selectedMarkup,
      /aria-label="Durable strategy rejection audit details"/,
    );
    assert.match(
      markup,
      /aria-label="Inspect audit record durable-decision-000000-id"/,
    );
    assert.doesNotMatch(markup, /durable-decision-000999-id/);
    assert.match(
      selectedMarkup,
      /Exact stored audit ID:[\s\S]*?durable-decision-000000-id/,
    );
    assert.match(selectedMarkup, /&quot;sma200&quot;: 72000/);
    assert.match(selectedMarkup, /Back to rejection records/);
    assert.match(
      markup,
      /aria-label="Durable strategy rejection records retained for one hour"/,
    );
    assert.doesNotMatch(
      selectedMarkup,
      /aria-label="Durable strategy rejection records retained for one hour"/,
    );
    assert.match(markup, /not a cycle-stage total or funnel denominator/);
  });

  it('renders source-separated Scout populations, group totals, explicit unavailable stages and records', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        scoutDecisionFunnel: scoutFunnelState(),
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'scout',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
      }),
    );
    assert.match(markup, /Scout source partial/);
    assert.match(
      markup,
      /Coordinator coverage: 2 of 3 workers responded · 1 failed · 1 source-incomplete/,
    );
    assert.match(markup, /Scout worker request failures/);
    assert.match(markup, /scout-timeout[\s\S]*?worker timeout/);
    assert.match(markup, /risk-adjusted-monthly-momentum/);
    assert.match(
      markup,
      /aria-label="Inspect planner candidate records for trend-50-200"/,
    );
    assert.match(
      markup,
      /aria-label="Inspect simulated Scout instances for trend-50-200"/,
    );
    assert.match(
      markup,
      /aria-label="Inspect evaluated Scout outcome events for trend-50-200"/,
    );
    assert.match(markup, /aria-controls="scout-details-trend-50-200"/);
    assert.match(markup, /Planner input candidate records[\s\S]*?4/);
    assert.match(
      markup,
      /Evaluated outcome event records[\s\S]*?2 \/ 1 distinct decision IDs/,
    );
    assert.match(markup, /4,096 payload bytes/);
    assert.match(markup, /0 oversized/);
    assert.match(markup, /byte budget not exhausted/);
    assert.match(markup, /Scout worker trend-50-200 records by strategy/);
    assert.match(markup, /BTC-USDT · trend-50-200/);
    assert.match(markup, /4 \/ 4 \/ 2 \/ 1/);
    assert.match(markup, /8 source records · page 1 of 1/);
    assert.match(markup, /candidate-1/);
    assert.match(
      markup,
      /Market-generated signals[\s\S]*?not_persisted_in_scout_search_ledger/,
    );
    assert.match(
      markup,
      /Scout assignment events[\s\S]*?not a durable assignment lifecycle count/,
    );
    assert.match(
      markup,
      /Physical positions and fills[\s\S]*?not PM or Paper fills/,
    );
    assert.match(
      markup,
      /Learning acceptance, exclusion and effective gain[\s\S]*?not durably exposed/,
    );
    assert.match(markup, /24h source window/);
    assert.doesNotMatch(
      markup,
      /Scout · explicitly attributed only|Strategy outcomes · all/,
    );
    assert.match(markup, /BTC-USDT · trend-50-200/);
  });

  it('distinguishes a genuine zero Scout query from an unavailable source', () => {
    const emptyScout = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs: 1_800_000_000_000,
        scoutDecisionFunnel: scoutFunnelState(true),
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'scout',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
      }),
    );
    const missingSource = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'scout',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
      }),
    );
    assert.match(emptyScout, /Scout source complete/);
    assert.match(
      emptyScout,
      /Planner input candidate records<\/th><td>0<\/td>/,
    );
    assert.match(
      emptyScout,
      /0 planner_candidates source records in this query window/,
    );
    assert.match(missingSource, /Scout durable source unavailable/);
    assert.doesNotMatch(missingSource, /0 planner input candidate records/);
  });

  it('shows persisted event populations for a selected window instead of summing retained cycles', () => {
    const latest = cycle([]);
    const earlier = {
      ...cycle([]),
      cycleId: 'cycle-41',
      timestampMs: latest.timestampMs - 60_000,
      rawSignalCount: 7,
      allowedSignalCount: 5,
      eligibleCandidateCount: null,
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [earlier, latest],
        nowMs: latest.timestampMs,
        persistedAutoTraderFunnel: persistedFunnelState(),
        viewState: {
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
        },
      }),
    );
    assert.match(
      markup,
      /Persisted Insights audit event populations by stage family/,
    );
    assert.match(markup, /24h stored audit events/);
    assert.match(markup, /strategy_rejection persisted audit rows/);
    assert.doesNotMatch(markup, /Latest cycle decision funnel/);
    assert.doesNotMatch(markup, /Per-cycle reports in selected range/);
    assert.doesNotMatch(
      markup,
      /Counts remain attached to each producer report/,
    );
  });

  it('shows later terminal candidate rows when drilling from strategy candidates', () => {
    const candidateCycle = cycle([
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
      },
    ]);
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [candidateCycle],
        nowMs: candidateCycle.timestampMs,
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'auto_trader',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: candidateCycle.cycleId,
          selectedStage: 'Strategy candidates',
        },
      }),
    );
    assert.match(
      markup,
      /All retained candidate details from the selected cycle/,
    );
    assert.match(markup, /strategy_rejected/);
    assert.match(markup, /Observed and required values/);
    assert.match(markup, /btc_close/);
    assert.doesNotMatch(
      markup,
      /No retained candidate detail satisfies this rule/,
    );
  });

  it('renders downstream source populations separately and keeps Scout quality distinct', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const downstreamRuntime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        decisionQuality: {
          ...base.decisionQuality,
          decision_samples: 8,
          completed_trade_samples: 2,
          history_truncated: true,
          scout_filled_entry_samples: 0,
          scout_completed_trade_samples: 0,
        },
        executionQuality: {
          ...base.executionQuality,
          order_samples: 5,
          filled_order_samples: 3,
          measured_fill_samples: 2,
          response_latency_samples: 2,
          history_truncated: true,
          last_updated_at: nowMs - 120_000,
        },
        openPositionSymbols: ['BTC-USDT'],
        ledgerOpenPositionSymbols: ['BTC-USDT'],
        closedTradeWins: 1,
        error: undefined,
      },
      nowMs,
    );
    const autoTraderHtml = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime,
      }),
    );
    const scoutHtml = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime,
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'scout',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
      }),
    );

    assert.match(autoTraderHtml, /Insights · AutoTrader decision quality/);
    assert.match(autoTraderHtml, /Insights · execution quality/);
    assert.match(autoTraderHtml, /AutoTrader activity/);
    assert.match(autoTraderHtml, /Position Management/);
    assert.match(autoTraderHtml, /History truncation[\s\S]*?truncated/);
    assert.match(autoTraderHtml, /Market events[\s\S]*?Unavailable/);
    assert.match(autoTraderHtml, /Raw signals[\s\S]*?2/);
    assert.match(autoTraderHtml, /Strategy evaluations[\s\S]*?Unavailable/);
    assert.match(autoTraderHtml, /As of 2m ago/);
    assert.doesNotMatch(autoTraderHtml, /conversion rate|reconciled Learning/i);
    assert.match(scoutHtml, /Scout durable source unavailable/);
    assert.doesNotMatch(
      scoutHtml,
      /AutoTrader activity|Position Management|Insights · execution quality|Learning samples|Strategy outcomes · all/,
    );
  });

  it('renders Strategy outcomes and Learning status as separate Scout sources', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const scoutResponse = {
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
    const downstreamRuntime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        scoutOpenPositions: 2,
        scoutLearningSamples: 7,
        scoutLearningWinRate: 0.57,
        scoutLearningRealizedPnl: 1.25,
      },
      nowMs,
      scoutResponse,
    );
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        nowMs,
        downstreamRuntime,
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'scout',
          timeRange: 'latest',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
      }),
    );

    assert.match(markup, /Scout durable source unavailable/);
    assert.doesNotMatch(markup, /12|Learning samples|Strategy outcomes · all/);
  });

  it('renders the AutoTrader activity 24h signal-order population separately from cycle and Insights counts', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const signalOrder = (
      timestamp: number,
      status: string,
      filled: number,
    ) => ({
      timestamp,
      symbol: 'AVAX-USDT',
      side: 'buy',
      order_type: 'limit',
      purpose: 'signal',
      strategy: 'live-order-flow',
      decision_id: status === 'filled' ? 'avax-entry-decision' : 'avx-retry',
      quantity: 1,
      filled_quantity: filled,
      status,
      realized_pnl: 0,
      average_price: status === 'filled' ? 39.25 : undefined,
    });
    const downstreamRuntime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        activitySnapshotState: 'fresh',
        activitySnapshotGeneratedAtMs: nowMs - 1_000,
        activitySnapshotAgeMs: 1_000,
        orders: [
          signalOrder(nowMs - 2 * 60 * 60 * 1000, 'filled', 1),
          ...Array.from({ length: 5 }, (_, index) =>
            signalOrder(
              nowMs - (index + 3) * 60 * 60 * 1000,
              'expired_or_cancelled',
              0,
            ),
          ),
          {
            ...signalOrder(nowMs - 60 * 60 * 1000, 'filled', 1),
            purpose: 'stop-loss',
          },
        ],
      },
      nowMs,
      undefined,
      '24h',
      'filled',
    );
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime,
        selectedActivityOrderFilter: 'filled',
      }),
    );

    assert.match(markup, /Signal-purpose filled orders[\s\S]*?>1</);
    assert.match(markup, /Signal-purpose terminal unfilled[\s\S]*?>5</);
    assert.match(
      markup,
      /Rolling 24h signal orders · rows \/ filled \/ terminal unfilled[\s\S]*?6 \/ 1 \/ 5/,
    );
    assert.match(markup, /Row cap \/ coverage[\s\S]*?Unknown/);
    assert.match(markup, /AutoTrader activity · returned order rows/);
    assert.match(markup, /Not reconciled to this cycle count/);
    assert.match(markup, /Insights · execution quality/);
    assert.match(markup, /Matching activity order rows · fully filled/);
    assert.match(markup, /AVAX-USDT[\s\S]*live-order-flow/);
    assert.match(markup, /2027-01-15T06:00:00.000Z/);
    assert.match(markup, /filled · Filled/);
    assert.match(markup, /1 \/ 1/);
    assert.match(markup, /39.25/);
    assert.match(markup, /avax-entry-decision/);
    assert.match(markup, /Latest successful signal-order transition/);
    assert.match(markup, /AutoTrader activity row timestamp/);
    assert.match(markup, /returned-row coverage unknown/);
  });

  it('labels stale AutoTrader rows and last transitions without labeling PM positions stale', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = Date.parse('2027-01-15T08:00:00.000Z');
    const runtime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
        activitySnapshotState: 'stale',
        activitySnapshotGeneratedAtMs: nowMs - 90 * 60 * 1_000,
        activitySnapshotAgeMs: 90 * 60 * 1_000,
        orders: [
          {
            timestamp: nowMs - 90 * 60 * 1_000,
            symbol: 'AVAX-USDT',
            side: 'sell',
            order_type: 'limit',
            purpose: 'signal',
            strategy: 'live-vwap-dislocation',
            decision_id: 'old-filled-order',
            quantity: 1,
            filled_quantity: 1,
            average_price: 6.496,
            status: 'filled',
            realized_pnl: 0,
          },
        ],
        openPositionSymbols: ['AVAX-USDT'],
        ledgerOpenPositionSymbols: ['BTC-USDT'],
      },
      nowMs,
      undefined,
      'latest',
      'filled',
    );
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [cycle([])],
        nowMs,
        downstreamRuntime: runtime,
        selectedActivityOrderFilter: 'filled',
      }),
    );

    assert.match(markup, /Stale AutoTrader activity snapshot/);
    assert.match(markup, /Stale activity snapshot/);
    assert.match(markup, /Stale snapshot · AVAX-USDT/);
    assert.equal(runtime.positionManagement.status, 'available');
    assert.equal(runtime.autoTraderActivity.openSymbolCount, null);
  });

  it('reports strict and exploratory eligible counts only with complete candidate detail coverage', () => {
    const completeCycle = {
      ...cycle([
        {
          decisionId: 'strict-yes',
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          stage: 'strategy_candidate',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          strictEligibility: true,
          exploratoryEligibility: false,
        },
        {
          decisionId: 'explore-yes',
          symbol: 'ETH-USDT',
          strategy: 'range-breakout',
          stage: 'strategy_candidate',
          observed: {},
          required: {},
          checks: {},
          evidenceContract: null,
          reasons: [],
          strictEligibility: false,
          exploratoryEligibility: true,
        },
      ]),
      candidateCoverage: {
        state: 'complete',
        retained: 2,
        observed: 2,
        truncated: false,
      },
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [completeCycle],
        nowMs: completeCycle.timestampMs,
      }),
    );

    assert.match(markup, /Strict-eligible candidates[\s\S]*?>1</);
    assert.match(markup, /Exploratory-eligible candidates[\s\S]*?>1</);
    assert.match(markup, /Risk\/capital eligibility[\s\S]*?Unavailable/);
  });

  it('renders an unmeasured eligible count as a dash with bounded retention metadata', () => {
    const unmeasured = {
      ...cycle([]),
      eligibleCandidateCount: null,
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [unmeasured],
        availableFromApiCount: 2,
        displayedCycleCount: 1,
        nowMs: unmeasured.timestampMs,
        historyRetention: {
          basis: 'bounded_cycle_count',
          maximumCycles: 100,
          observedCycles: 2,
          timeWindowMs: null,
          oldestTimestampMs: 1_799_999_000_000,
          newestTimestampMs: unmeasured.timestampMs,
        },
      }),
    );
    assert.match(markup, /Eligible \(reported\)[\s\S]*?—/);
    assert.match(markup, /Eligible candidates[\s\S]*?Unmeasured/);
    assert.match(markup, /1 cycle reports retained locally from 2 API reports/);
    assert.match(markup, /maximum 100, observed 2; no time-window guarantee/);
    assert.doesNotMatch(markup, />null</);
    assert.doesNotMatch(markup, /Eligible candidates[\s\S]*?>0</);
  });

  it('shows strict or exploratory classification coverage without treating unknowns as failures', () => {
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        initialTab: 'heatmap',
        nowMs: 1_800_000_000_000,
        cycles: [
          cycle([
            {
              decisionId: 'decision-a',
              workerEventId: 'event-a',
              symbol: 'BTC-USDT',
              strategy: 'momentum',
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
              decisionId: 'decision-b',
              symbol: 'BTC-USDT',
              strategy: 'momentum',
              stage: 'rejected',
              observed: {},
              required: {},
              checks: {},
              evidenceContract: null,
              reasons: [],
              selectionMode: null,
              strictEligibility: false,
              exploratoryEligibility: null,
            },
            {
              decisionId: 'decision-c',
              symbol: 'ETH-USDT',
              strategy: 'momentum',
              stage: 'prepared_candidate',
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
        ],
      }),
    );
    assert.match(
      markup,
      /aria-label="Symbol and strategy eligibility heatmap"/,
    );
    assert.match(markup, /1\/2/);
    assert.match(markup, /data-eligibility="unknown"/);
    assert.match(markup, /no classifiable records/);
    assert.match(markup, /Exploratory/);
    assert.doesNotMatch(markup, /100% · 1\/1/);
  });

  it('renders exact candidate drill cells for every heatmap dimension and disables unknown populations', () => {
    const candidates: NonNullable<FunnelCycle['candidateDetails']> = [
      {
        decisionId: 'kept-btc-momentum',
        profileId: 'profile-kept',
        symbol: 'BTC-USDT',
        strategy: 'live-momentum',
        stage: 'strategy_candidate',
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
        decisionId: 'wrong-profile-btc-momentum',
        profileId: 'profile-other',
        symbol: 'BTC-USDT',
        strategy: 'live-momentum',
        stage: 'strategy_candidate',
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
        decisionId: 'wrong-policy-btc-momentum',
        profileId: 'profile-kept',
        symbol: 'BTC-USDT',
        strategy: 'live-momentum',
        stage: 'strategy_candidate',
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
        decisionId: 'kept-eth-momentum',
        profileId: 'profile-kept',
        symbol: 'ETH-USDT',
        strategy: 'live-momentum',
        stage: 'strategy_candidate',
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
        decisionId: 'kept-btc-book',
        profileId: 'profile-kept',
        symbol: 'BTC-USDT',
        strategy: 'live-order-book',
        stage: 'strategy_candidate',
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
        decisionId: 'unknown-symbol-momentum',
        profileId: 'profile-kept',
        symbol: '',
        strategy: 'live-momentum',
        stage: 'strategy_candidate',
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
        decisionId: 'btc-unknown-strategy',
        profileId: 'profile-kept',
        symbol: 'BTC-USDT',
        strategy: null,
        stage: 'strategy_candidate',
        observed: {},
        required: {},
        checks: {},
        evidenceContract: null,
        reasons: [],
        selectionMode: 'strict',
        strictEligibility: true,
        exploratoryEligibility: false,
      },
    ];
    const olderCycle = {
      ...cycle([
        {
          ...candidates[0],
          decisionId: 'older-cycle-btc-momentum',
        },
      ]),
      cycleId: 'cycle-older',
      timestampMs: 1_799_999_000_000,
    };
    const selectedCycle = cycle(candidates);
    const commonViewState: DecisionFunnelViewState = {
      tab: 'heatmap',
      dimension: 'symbol',
      eligibilityMode: 'strictEligibility',
      sourceMode: 'auto_trader',
      timeRange: '24h',
      symbolFilter: 'BTC-USDT',
      strategyFilter: 'live-momentum',
      profileIdFilter: 'profile-kept',
      policyFilter: 'strict',
      cycleFilter: selectedCycle.cycleId,
      selectedStage: 'Eligible candidates',
    };

    for (const dimension of ['symbol', 'strategy', 'pair'] as const) {
      const markup = renderToStaticMarkup(
        createElement(DecisionFunnelPanel, {
          cycles: [olderCycle, selectedCycle],
          nowMs: selectedCycle.timestampMs,
          viewState: { ...commonViewState, dimension },
          onSetSymbolFilter: () => {},
          onSetStrategyFilter: () => {},
          onSetTab: () => {},
        }),
      );
      assert.match(
        markup,
        /data-drill-symbol="BTC-USDT" data-drill-strategy="live-momentum"/,
        `${dimension} heatmap should expose the exact observed pair`,
      );
      assert.match(
        markup,
        /data-drill-symbol="ETH-USDT" data-drill-strategy="live-momentum"/,
        `${dimension} heatmap should keep other symbols visible despite funnel filters`,
      );
      assert.match(
        markup,
        /data-drill-symbol="BTC-USDT" data-drill-strategy="live-order-book"/,
        `${dimension} heatmap should keep other strategies visible despite funnel filters`,
      );
      assert.doesNotMatch(markup, /aria-label="Filter by symbol"/);
      assert.doesNotMatch(markup, /aria-label="Filter by strategy"/);
      assert.match(markup, /0\/1/);
      assert.match(markup, /aria-disabled="true"/);
      assert.match(
        markup,
        /This cell cannot drill into an exact candidate population/i,
      );
      assert.doesNotMatch(markup, /data-drill-symbol="Unknown symbol"/);
      assert.doesNotMatch(markup, /wrong-profile-btc-momentum/);
      assert.doesNotMatch(markup, /wrong-policy-btc-momentum/);
      assert.doesNotMatch(markup, /older-cycle-btc-momentum/);
    }

    const latestCycleHeatmap = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [olderCycle, selectedCycle],
        nowMs: selectedCycle.timestampMs,
        viewState: {
          ...commonViewState,
          timeRange: 'latest',
          cycleFilter: 'all',
        },
        onSetSymbolFilter: () => {},
        onSetStrategyFilter: () => {},
        onSetTab: () => {},
      }),
    );
    assert.match(
      latestCycleHeatmap,
      /All 2 retained reports; top totals use the same scope\./,
    );
    assert.match(
      latestCycleHeatmap,
      /data-drill-symbol="BTC-USDT" data-drill-strategy="live-momentum"/,
      'latest-cycle mode keeps the historical symbol/strategy pair in the matrix',
    );
    assert.match(latestCycleHeatmap, /0\/2/);
  });

  it('shows retained-cycle totals and candidate counts when eligibility is unclassified', () => {
    const candidate = {
      decisionId: 'candidate-1',
      symbol: 'BTC-USDT',
      strategy: 'live-momentum',
      profileId: 'profile-1',
      stage: 'strategy_candidate',
      observed: {},
      required: {},
      checks: {},
      evidenceContract: null,
      reasons: [],
      selectionMode: 'strict',
    } satisfies NonNullable<FunnelCycle['candidateDetails']>[number];
    const olderCycle = {
      ...cycle([candidate]),
      cycleId: 'cycle-older',
      timestampMs: 1_799_999_000_000,
      rawSignalCount: 3,
      freshDirectionalCandidateCount: 2,
      eligibleCandidateCount: 4,
      selectedCandidateCount: 2,
      submittedOrderCount: 2,
    };
    const latestCycle = {
      ...cycle([candidate]),
      cycleId: 'cycle-latest',
      rawSignalCount: 2,
      freshDirectionalCandidateCount: 1,
      eligibleCandidateCount: 2,
      selectedCandidateCount: 1,
      submittedOrderCount: 1,
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [olderCycle, latestCycle],
        nowMs: latestCycle.timestampMs,
        viewState: {
          tab: 'heatmap',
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
        },
      }),
    );

    assert.match(
      markup,
      /aria-label="Cumulative retained cycle totals"[\s\S]*Raw signals[\s\S]*?>5</,
    );
    assert.match(markup, /Fresh directional[\s\S]*?>3</);
    assert.match(markup, /Eligible \(reported\)[\s\S]*?>6</);
    assert.match(markup, /Selected[\s\S]*?>3</);
    assert.match(markup, /Submitted[\s\S]*?>3</);
    assert.match(markup, /Stage totals sum 2 retained cycle reports/);
    assert.match(
      markup,
      /title="0 blocked \/ 0 classified; 2 unclassified of 2 candidate records/,
    );
  });

  it('colors retained strategy cells by cumulative block status and names the dominant blocker', () => {
    const blockedBtc = {
      decisionId: 'btc-block-1',
      symbol: 'BTC-USDT',
      strategy: 'trend-50-200',
      profileId: 'profile-1',
      stage: 'strategy_rejected',
      observed: {},
      required: {},
      checks: {},
      evidenceContract: null,
      reasons: ['BTC close below SMA200'],
      selectionMode: 'strict',
      strictEligibility: true,
    } satisfies NonNullable<FunnelCycle['candidateDetails']>[number];
    const blockedEth = {
      ...blockedBtc,
      decisionId: 'eth-block-1',
      symbol: 'ETH-USDT',
      reasons: ['No walk-forward edge'],
    };
    const progressedEth = {
      ...blockedBtc,
      decisionId: 'eth-selected',
      symbol: 'ETH-USDT',
      stage: 'selected',
      reasons: [],
    };
    const earlier = {
      ...cycle([blockedBtc]),
      cycleId: 'cycle-older',
      timestampMs: 1_799_999_000_000,
    };
    const latest = {
      ...cycle([blockedBtc, blockedEth, progressedEth]),
      cycleId: 'cycle-latest',
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [earlier, latest],
        nowMs: latest.timestampMs,
        viewState: {
          tab: 'heatmap',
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
        },
        onSetSymbolFilter: () => {},
        onSetStrategyFilter: () => {},
        onSetTab: () => {},
      }),
    );

    assert.match(markup, /All 2 retained reports/);
    assert.match(
      markup,
      /aria-label="Cumulative retained cycle totals"[\s\S]*Raw signals[\s\S]*?>4</,
    );
    assert.match(markup, /data-eligibility="blocked"/);
    assert.match(markup, /data-eligibility="mixed"/);
    assert.match(markup, /Dominant blocker/);
    assert.match(markup, /BTC close below SMA200 · 2/);
    assert.match(markup, /2 blocked \/ 2 classified/);
  });

  it('drills only exact source-backed keys and preserves unrelated funnel filters', () => {
    const selected: DecisionFunnelViewState = {
      tab: 'heatmap',
      dimension: 'pair',
      eligibilityMode: 'exploratoryEligibility',
      sourceMode: 'auto_trader',
      timeRange: '7d',
      symbolFilter: 'previous-symbol',
      strategyFilter: 'previous-strategy',
      profileIdFilter: 'profile-kept',
      policyFilter: 'strict',
      cycleFilter: 'cycle-42',
      selectedStage: 'Eligible candidates',
    };
    const calls: string[] = [];
    const actions = {
      onSetSymbolFilter: (symbol: string) => {
        selected.symbolFilter = symbol;
        calls.push(`symbol:${symbol}`);
      },
      onSetStrategyFilter: (strategy: string) => {
        selected.strategyFilter = strategy;
        calls.push(`strategy:${strategy}`);
      },
      onSetTab: (tab: DecisionFunnelViewState['tab']) => {
        selected.tab = tab;
        calls.push(`tab:${tab}`);
      },
    };

    assert.equal(
      drillCandidateHeatmapCell(
        {
          symbol: 'BTC-USDT',
          strategy: 'live-momentum',
          sourceBacked: true,
        },
        actions,
      ),
      true,
    );
    assert.deepEqual(calls, [
      'symbol:BTC-USDT',
      'strategy:live-momentum',
      'tab:funnel',
    ]);
    assert.deepEqual(selected, {
      tab: 'funnel',
      dimension: 'pair',
      eligibilityMode: 'exploratoryEligibility',
      sourceMode: 'auto_trader',
      timeRange: '7d',
      symbolFilter: 'BTC-USDT',
      strategyFilter: 'live-momentum',
      profileIdFilter: 'profile-kept',
      policyFilter: 'strict',
      cycleFilter: 'cycle-42',
      selectedStage: 'Eligible candidates',
    });

    const previousCalls = [...calls];
    assert.equal(
      drillCandidateHeatmapCell(
        { symbol: null, strategy: 'live-momentum', sourceBacked: true },
        actions,
      ),
      false,
    );
    assert.equal(
      drillCandidateHeatmapCell(
        { symbol: 'BTC-USDT', strategy: null, sourceBacked: true },
        actions,
      ),
      false,
    );
    assert.equal(
      drillCandidateHeatmapCell(
        {
          symbol: 'BTC-USDT',
          strategy: 'live-momentum',
          sourceBacked: false,
        },
        actions,
      ),
      false,
    );
    assert.deepEqual(calls, previousCalls);
  });

  it('keeps repeated worker-event candidate rows renderable without duplicate React keys', () => {
    const duplicateCandidate: NonNullable<
      FunnelCycle['candidateDetails']
    >[number] = {
      decisionId:
        'strategy-worker-strategy-insight:v1:insights-event:v1:sha256:repeat',
      workerEventId: 'insights-event:v1:sha256:repeat',
      symbol: 'BTC-USDT',
      strategy: 'live-momentum',
      stage: 'rejected',
      observed: {},
      required: {},
      checks: {},
      evidenceContract: null,
      reasons: ['same worker event appears in overlapping retained reports'],
      selectionMode: null,
      strictEligibility: null,
      exploratoryEligibility: null,
    };
    const repeatedCycle = cycle([duplicateCandidate, duplicateCandidate]);
    const previousError = console.error;
    const errors: string[] = [];
    console.error = (...args: unknown[]) => errors.push(args.join(' '));
    try {
      renderToStaticMarkup(
        createElement(DecisionFunnelPanel, {
          nowMs: repeatedCycle.timestampMs,
          cycles: [repeatedCycle, repeatedCycle],
        }),
      );
    } finally {
      console.error = previousError;
    }
    assert.equal(
      errors.filter((error) => error.includes('same key')).length,
      0,
      errors.join('\n'),
    );
  });
});

describe('BtcRegimeSourceLabel', () => {
  it('renders the monthly rebalance anchor close timestamp', () => {
    const markup = renderToStaticMarkup(
      createElement(BtcRegimeSourceLabel, {
        diagnostic: {
          strategy: 'risk-adjusted-monthly-momentum',
          as_of_ms: 1_800_000_000_000,
          btc_close: 100,
          btc_sma: 90,
          btc_distance_percent: 11.1,
          btc_window_days: 200,
          btc_gate_required: true,
          btc_gate_passed: true,
          btc_source_close_time_ms: Date.UTC(2026, 11, 1),
          btc_source_timeframe: 'monthly_rebalance_anchor_daily',
          symbols: [],
        },
      }),
    );
    assert.match(
      markup,
      /prior completed monthly rebalance anchor \(daily close\)/,
    );
    assert.match(markup, /2026-12-01T00:00:00\.000Z/);
    assert.doesNotMatch(markup, /latest completed daily close/);
  });

  it('renders the latest completed daily close timestamp for ordinary gates', () => {
    const markup = renderToStaticMarkup(
      createElement(BtcRegimeSourceLabel, {
        diagnostic: {
          strategy: 'donchian-55-btc200',
          as_of_ms: 1_800_000_000_000,
          btc_close: 100,
          btc_sma: 90,
          btc_distance_percent: 11.1,
          btc_window_days: 200,
          btc_gate_required: true,
          btc_gate_passed: true,
          btc_source_close_time_ms: Date.UTC(2027, 0, 15, 8),
          btc_source_timeframe: 'daily',
          symbols: [],
        },
      }),
    );
    assert.match(markup, /latest completed daily close/);
    assert.match(markup, /2027-01-15T08:00:00\.000Z/);
  });
});
