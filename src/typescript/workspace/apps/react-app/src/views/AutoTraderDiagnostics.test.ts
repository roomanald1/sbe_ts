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
  ScoutDecisionFunnelState,
  LearningEvidenceGainState,
  PersistedDecisionAuditLossWatermarkState,
  DecisionFunnelViewState,
  DecisionExplorerState,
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
      latestPersistedEventAtMs: 1_799_999_000_000,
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
  const window = (name: '1h' | '24h' | '7d') => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    completeness: {
      status: 'partial' as const,
      missingOpportunityIdentityCount: 1,
      missingDecisionIdentityCount: 0,
      missingOrderIdentityCount: 0,
      missingFillIdentityCount: 0,
      missingRejectionIdentityCount: 0,
      queueLossCount: 2,
      sourceRecordLimitReached: false,
    },
    metrics: {
      uniqueOpportunities: 2,
      evaluatedDecisions: 4,
      orderAttempts: 3,
      acceptedOrders: 2,
      actualFills: 1,
      partiallyFilledOrders: 1,
      strategyRejections: 2,
      orderRejections: 1,
    },
  });
  const routine = (name: '1h' | '24h' | '7d') => ({
    window: name,
    windowStartMs: 1_799_996_400_000,
    windowEndMs: 1_800_000_000_000,
    coverageStartMs: 1_799_990_000_000,
    source: 'auto_trader.audit.memory' as const,
    durability: 'transient' as const,
    completeness: {
      status: 'partial' as const,
      missingOpportunityIdentityCount: 1,
      identityOverflowCount: 0,
      droppedAggregateCount: 0,
      historyDurable: false as const,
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
    status,
    data: {
      schemaVersion: 2,
      source: 'auto_trader.audit',
      asOfMs: 1_800_000_000_000,
      windows: [window('1h'), window('24h'), window('7d')],
      routineDiagnostics: [routine('1h'), routine('24h'), routine('7d')],
    },
    fetchedAtMs: status === 'available' ? 1_800_000_000_000 : null,
  };
}

describe('DecisionFunnelPanel', () => {
  it('uses a compact canonical 24h summary and skips cycle rows by default', () => {
    const cycleCount = 1_000;
    const cycleRows = Array.from({ length: cycleCount }, (_, index) => {
      const row = {
        ...cycle([]),
        cycleId: `cycle-${index}`,
        timestampMs: 1_800_000_000_000 + index,
      };
      Object.defineProperty(row, 'candidateDetails', {
        get() {
          throw new Error('cycle candidate details should stay unmaterialized');
        },
      });
      return row;
    });
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        nowMs: 1_800_000_000_000,
        cycles: cycleRows,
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
        persistedAutoTraderFunnel: persistedFunnelState(),
      }),
    );

    assert.match(markup, /24h reported source populations/);
    assert.match(markup, /Unique opportunities/);
    assert.match(markup, /Evaluated decisions/);
    assert.match(markup, /Order attempts/);
    assert.match(markup, /Accepted orders/);
    assert.match(markup, /Actual fills/);
    assert.match(markup, /Missing opportunity identity/);
    assert.match(markup, /queue loss/);
    assert.match(markup, /Routine diagnostics \(transient\)/);
    assert.doesNotMatch(markup, /Routine evaluations/);
  });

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
          ...(sourceMode === 'auto_trader'
            ? { persistedAutoTraderFunnel: persistedFunnelState() }
            : {}),
          ...(sourceMode === 'scout'
            ? { scoutDecisionFunnel: scoutFunnelState() }
            : {}),
        }),
      );

    const cycleMarkup = render('auto_trader', 'last_cycle');
    assert.match(cycleMarkup, /Decision overview <span>· Last Cycle/);
    assert.match(
      cycleMarkup,
      /Unique opportunities[\s\S]*<strong>Unknown<\/strong>/,
    );
    assert.match(
      cycleMarkup,
      /no completed cycle with persisted start\/end boundaries is available/i,
    );
    assert.match(
      cycleMarkup,
      /cycle-specific rejection reasons are unavailable/i,
    );
    assert.doesNotMatch(
      cycleMarkup,
      /Latest cycle decision funnel|Group candidates by|cycle-42/,
    );
    const persistedMarkup = render('auto_trader', '24h');
    assert.match(
      persistedMarkup,
      /AutoTrader reports canonical funnel populations and evidence completeness; unrelated cycle filters do not apply to this source/,
    );
    assert.match(
      persistedMarkup,
      /AutoTrader funnel counts use canonical opportunity, decision and execution identities/,
    );
    const rollingMarkup = render('auto_trader', '24h');
    for (const selector of [
      'decision-funnel-window-heading',
      'decision-funnel-count-grid',
      'decision-funnel-rejection-summary',
      'decision-funnel-rejection-audit',
      'decision-funnel-details',
    ]) {
      assert.equal(
        cycleMarkup.includes(selector),
        rollingMarkup.includes(selector),
        selector,
      );
    }
    const classCount = (markup: string, name: string) =>
      (markup.match(new RegExp(`class="[^"]*${name}[^"]*"`, 'g')) ?? []).length;
    for (const className of [
      'decision-funnel-window-heading',
      'decision-funnel-count-grid',
      'decision-funnel-count-card',
      'decision-funnel-rejection-summary',
      'decision-funnel-rejection-audit',
    ]) {
      assert.equal(
        classCount(cycleMarkup, className),
        classCount(rollingMarkup, className),
        className,
      );
    }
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
    persistedWindow.completeness.status = 'partial';
    persistedWindow.metrics.acceptedOrders = 0;
    const persistedMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: viewState('auto_trader', '24h'),
        persistedAutoTraderFunnel: persisted,
      }),
    );
    assert.match(persistedMarkup, /Showing retained AutoTrader counts from/);
    assert.match(persistedMarkup, /Reporting incomplete/);
    assert.match(
      persistedMarkup,
      /<span>Accepted orders<\/span><strong>0<\/strong>/,
    );
    assert.doesNotMatch(persistedMarkup, /\d+ observed · incomplete/);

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
    assert.match(completeHtml, /latest persisted Learning event/);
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

  it('renders separate canonical AutoTrader funnel populations and incomplete-data evidence', () => {
    const state = persistedFunnelState();
    const strategyRejectionAudit = {
      status: 'available' as const,
      fetchedAtMs: 1_800_000_000_000,
      capped: false,
      records: [
        {
          recordKey: 'latest:decision-1:1799999999000',
          decisionId: 'decision-1',
          timestampMs: 1_799_999_999_000,
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          reason: 'BTC trend gate rejected',
          entryGate: { checks: { btc_trend: false } },
        },
      ],
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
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
        persistedAutoTraderFunnel: state,
        strategyRejectionAudit,
      }),
    );
    const timelineMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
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
        persistedAutoTraderFunnel: state,
        strategyRejectionAudit,
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord:
          strategyRejectionAudit.records[0]!,
        strategyRejectionAuditTab: 'timeline',
      }),
    );
    assert.match(markup, /AutoTrader causal funnel/);
    assert.match(
      markup,
      /<span>Unique opportunities<\/span><strong>2<\/strong>/,
    );
    assert.match(
      markup,
      /<span>Evaluated decisions<\/span><strong>4<\/strong>/,
    );
    assert.match(markup, /<span>Order attempts<\/span><strong>3<\/strong>/);
    assert.match(markup, /<span>Accepted orders<\/span><strong>2<\/strong>/);
    assert.match(markup, /<span>Actual fills<\/span><strong>1<\/strong>/);
    assert.match(
      markup,
      /Strategy rejection share: unavailable until this window is complete/,
    );
    assert.doesNotMatch(markup, /decision-funnel-stage-bars/);
    assert.match(
      markup,
      /<th scope="row">Partially filled orders<\/th><td>1<\/td>/,
    );
    assert.match(markup, /<span>Strategy<\/span><strong>2<\/strong>/);
    assert.match(markup, /<span>Order<\/span><strong>1<\/strong>/);
    assert.match(timelineMarkup, /aria-label="Recorded decision timeline"/);
    assert.match(timelineMarkup, /Strategy rejection recorded/);
    assert.match(markup, /Missing opportunity identity/);
    assert.match(markup, /<th scope="row">Audit queue loss<\/th><td>2<\/td>/);
    assert.match(
      markup,
      /Routine diagnostics \(transient\) · 12 evaluations · partial/,
    );
    assert.doesNotMatch(markup, /Durable rows suppressed at producer/);
    assert.doesNotMatch(markup, /Routine evaluations/);
    assert.match(markup, /no missing stage is inferred/);
    assert.match(markup, /24h window · 1 record returned/);
    assert.match(
      markup,
      /All rejection reasons by strategy · returned records/,
    );
    assert.match(markup, /trend-50-200/);
    assert.match(markup, /per-cycle grouping is unavailable/);
    assert.match(markup, /Latest 2027.* UTC/);
    assert.match(markup, /Counts are lower bounds for this reporting window/);
    assert.match(markup, /1 opportunity identities missing/);
    assert.match(markup, /2 audit events were dropped or coalesced/);
    assert.match(markup, /View decisions 1 records/);
    assert.match(markup, /separate source population/);
  });

  it('renders unknown metrics as unknown and known complete zero distinctly', () => {
    const state = persistedFunnelState();
    const window = state.data!.windows.find((row) => row.window === '24h')!;
    window.completeness.status = 'unknown';
    window.completeness.queueLossCount = null;
    window.completeness.missingOpportunityIdentityCount = null;
    window.metrics.uniqueOpportunities = null;
    window.metrics.orderAttempts = null;
    window.metrics.acceptedOrders = 0;
    window.metrics.evaluatedDecisions = 0;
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
    assert.match(markup, /Reporting status unknown/);
    assert.match(
      markup,
      /<span>Unique opportunities<\/span><strong>Unknown<\/strong>/,
    );
    assert.match(
      markup,
      /<span>Order attempts<\/span><strong>Unknown<\/strong>/,
    );
    assert.match(markup, /<span>Accepted orders<\/span><strong>0<\/strong>/);
    assert.match(markup, /No evaluated decisions were recorded in this window/);
    assert.match(markup, /not a healthy or successful funnel state/);
    assert.match(
      markup,
      /<th scope="row">Audit queue loss<\/th><td>Unknown<\/td>/,
    );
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
    assert.match(markup, /AutoTrader funnel unavailable · HTTP 404/);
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
    assert.match(completeMarkup, /AutoTrader stored watermark · 1h/);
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

  it('shows only the strategy rejection share when complete matching decision identities are available', () => {
    const state = persistedFunnelState();
    const window = state.data!.windows.find((row) => row.window === '24h')!;
    window.completeness = {
      status: 'complete',
      missingOpportunityIdentityCount: 0,
      missingDecisionIdentityCount: 0,
      missingOrderIdentityCount: 0,
      missingFillIdentityCount: 0,
      missingRejectionIdentityCount: 0,
      queueLossCount: 0,
      sourceRecordLimitReached: false,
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
    assert.match(markup, /50\.0% of evaluated strategy decisions/);
    assert.match(markup, /Order-stage rates are unavailable/);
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
    assert.match(markup, /Latest window · first 1,000 returned records/);
    assert.match(markup, /operator-panel__body--flow/);
    assert.match(markup, /1,000 matching records returned · result capped/);
    assert.match(markup, /affected opportunities are not deduplicated/);
    assert.match(markup, /response limit 1,000 reached; total may be higher/);
    assert.match(markup, /sample counts, not complete totals/);
    assert.match(
      markup,
      /All rejection reasons by strategy · returned records/,
    );
    assert.match(markup, /2027.* UTC/);
    assert.match(markup, /Showing 50 of 1,000 returned records/);
    assert.match(markup, /Show next 50 records/);
    assert.match(markup, /role="dialog" aria-modal="true"/);
    assert.match(markup, /trade-popup-backdrop/);
    const auditTable = markup.match(
      /<table class="operator-compact-table" aria-label="Strategy rejection decision records for Latest">([\s\S]*?)<\/table>/,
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
      selectedMarkup,
      /aria-label="Decision rejection inspector views"/,
    );
    assert.match(selectedMarkup, /Timeline/);
    assert.match(selectedMarkup, /Market/);
    assert.match(selectedMarkup, /Evidence/);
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
      /aria-label="Strategy rejection decision records for Latest"/,
    );
    assert.doesNotMatch(
      selectedMarkup,
      /aria-label="Strategy rejection decision records for Latest"/,
    );
    assert.match(
      markup,
      /Counts are independent stage reports; no conversion is inferred/,
    );
  });

  it('keeps rejection timeline evidence to the recorded event and lazily gates market context', () => {
    const record = {
      recordKey: '0:decision-1:',
      decisionId: 'decision-1',
      timestampMs: null,
      symbol: null,
      strategy: 'trend-50-200',
      reason: 'BTC trend gate rejected',
      entryGate: null,
    };
    const audit = {
      status: 'available' as const,
      fetchedAtMs: 1_800_000_000_000,
      capped: false,
      records: [record],
    };
    const timeline = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        strategyRejectionAudit: audit,
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord: record,
        strategyRejectionAuditTab: 'timeline',
      }),
    );
    assert.match(timeline, /Recorded timeline evidence/);
    assert.match(
      timeline,
      /Timestamp unavailable · Strategy rejection recorded/,
    );
    assert.match(
      timeline,
      /Signal, intermediate gate, order, fill and position events are not included and are not inferred/,
    );
    assert.doesNotMatch(timeline, /Candlestick chart/);

    const market = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        strategyRejectionAudit: audit,
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord: record,
        strategyRejectionAuditTab: 'market',
      }),
    );
    assert.match(
      market,
      /Market candles unavailable: the stored rejection has no symbol or timestamp anchor/,
    );
    assert.doesNotMatch(market, /Candlestick chart/);

    const evidence = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        strategyRejectionAudit: audit,
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord: record,
        strategyRejectionAuditTab: 'evidence',
      }),
    );
    assert.match(evidence, /AutoTrader durable strategy-rejection audit/);
    assert.match(evidence, /configuration version/);
    assert.match(evidence, /unavailable, not inferred/);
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
    assert.match(
      markup,
      /evaluatedOutcomes \(bounded row or candidate cap reached\)/,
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

    const bounded = scoutFunnelState();
    const boundedData = bounded.data!.byStrategy['trend-50-200'].data!;
    bounded.data!.coverage.incompleteStrategies = [
      {
        strategy: 'trend-50-200',
        populations: ['planner', 'simulatedInstances'],
      },
    ];
    boundedData.populations.planner.complete = false;
    boundedData.populations.planner.truncated = true;
    boundedData.populations.planner.oversizedRows = 2;
    boundedData.populations.simulatedInstances.complete = false;
    boundedData.populations.simulatedInstances.truncated = true;
    boundedData.populations.simulatedInstances.byteBudgetExhausted = true;
    const boundedMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        scoutDecisionFunnel: bounded,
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
    assert.match(boundedMarkup, /2 oversized rows skipped/);
    assert.match(boundedMarkup, /payload byte budget exhausted/);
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
    assert.match(markup, /AutoTrader causal funnel/);
    assert.match(markup, /Unique opportunities/);
    assert.match(markup, /Order attempts/);
    assert.match(markup, /Audit queue loss/);
    assert.doesNotMatch(markup, /Latest cycle decision funnel/);
    assert.doesNotMatch(markup, /Per-cycle reports in selected range/);
    assert.doesNotMatch(
      markup,
      /Counts remain attached to each producer report/,
    );
  });

  it('keeps an expanded decision dialog present with range-scoped unavailable content on Last Cycle', () => {
    const record = {
      recordKey: '0:decision-old:1799999999000',
      decisionId: 'decision-old',
      timestampMs: 1_799_999_999_000,
      symbol: 'OLD-USDT',
      strategy: 'trend-50-200',
      reason: 'old range rejection',
      entryGate: null,
    };
    const baseView: DecisionFunnelViewState = {
      tab: 'funnel',
      dimension: 'strategy',
      eligibilityMode: 'strictEligibility',
      sourceMode: 'auto_trader',
      timeRange: 'last_cycle',
      symbolFilter: '',
      strategyFilter: '',
      profileIdFilter: '',
      policyFilter: 'all',
      cycleFilter: 'all',
      selectedStage: null,
    };
    const lastCycleMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: baseView,
        persistedAutoTraderFunnel: persistedFunnelState(),
        strategyRejectionAudit: {
          status: 'available',
          records: [record],
          fetchedAtMs: 1_800_000_000_000,
          capped: false,
        },
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord: record,
        strategyRejectionAuditTab: 'timeline',
      }),
    );
    assert.match(lastCycleMarkup, /role="dialog"/);
    assert.match(
      lastCycleMarkup,
      /Cycle-scoped decisions and rejection reasons are unavailable/,
    );
    assert.match(lastCycleMarkup, /aria-label="Filter decisions"/);
    assert.match(lastCycleMarkup, /Cycle-scoped decision records unavailable/);
    assert.match(lastCycleMarkup, /Last Cycle · source boundary unavailable/);
    assert.match(
      lastCycleMarkup,
      /Cycle-specific rejection reasons are unavailable/,
    );
    assert.doesNotMatch(lastCycleMarkup, /OLD-USDT|old range rejection/);
    assert.doesNotMatch(lastCycleMarkup, /0 returned audit records/);

    const rollingMarkup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: { ...baseView, timeRange: '1h' },
        persistedAutoTraderFunnel: persistedFunnelState(),
        strategyRejectionAudit: {
          status: 'available',
          records: [record],
          fetchedAtMs: 1_800_000_000_000,
          capped: false,
        },
        strategyRejectionAuditExpanded: true,
        selectedStrategyRejectionAuditRecord: record,
        strategyRejectionAuditTab: 'timeline',
      }),
    );
    assert.match(rollingMarkup, /DECISION RECORDS · 1H WINDOW/);
    assert.match(rollingMarkup, /OLD-USDT/);
    assert.match(rollingMarkup, /Recorded decision timeline/);
    assert.match(rollingMarkup, /aria-pressed="true"[^>]*>Timeline/);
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

  it('renders non-Insights downstream populations and keeps Scout outcomes distinct', () => {
    const base = new AutoTraderModel().state$.value;
    const nowMs = 1_800_000_000_000;
    const downstreamRuntime = projectDownstreamRuntime(
      {
        ...base,
        loading: false,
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

    assert.doesNotMatch(
      autoTraderHtml,
      /Insights · (?:AutoTrader decision|execution) quality/,
    );
    assert.match(autoTraderHtml, /AutoTrader activity/);
    assert.match(autoTraderHtml, /Position Management/);
    assert.match(autoTraderHtml, /Market events[\s\S]*?Unavailable/);
    assert.match(autoTraderHtml, /Raw signals[\s\S]*?2/);
    assert.match(autoTraderHtml, /Strategy evaluations[\s\S]*?Unavailable/);
    assert.doesNotMatch(autoTraderHtml, /conversion rate|reconciled Learning/i);
    assert.match(scoutHtml, /Scout durable source unavailable/);
    assert.doesNotMatch(
      scoutHtml,
      /AutoTrader activity|Position Management|Insights · (?:AutoTrader decision|execution) quality|Learning samples|Strategy outcomes · all/,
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
    assert.doesNotMatch(markup, /Insights · execution quality/);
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

  it('renders recorded pages separately from unknown total and exposes selected stored evidence', () => {
    const explorer: DecisionExplorerState = {
      status: 'available',
      items: [
        {
          rowId: 'r-1',
          timestampMs: Date.UTC(2026, 11, 21, 8, 15),
          event: {
            decision_id: 'decision-1',
            opportunity_id: 'opportunity-1',
            gate: 'range_probability',
            outcome: 'rejected',
            reason: 'Observed below configured threshold',
          },
        },
      ],
      page: {
        pageSize: 1,
        hasMore: true,
        nextCursor: 'opaque-next',
        totalMatching: null,
        totalStatus: 'unknown',
      },
      completeness: {
        partial: true,
        queryTruncated: false,
        missingSourceEvidence: true,
      },
      gateEvidence: {
        records: [
          {
            parentStage: 'strategy_evaluation',
            gateId: 'range_probability_floor',
            label: 'Range probability floor',
            evaluated: 4,
            passed: 1,
            failed: 2,
            deferred: 1,
            skipped: 0,
            notApplicable: 0,
            firstTerminalRejections: 2,
          },
        ],
        missingEvidenceEventCount: 12,
        coverage: 'partial',
        queryTruncated: false,
      },
      selectedRowId: 'r-1',
    };
    const markup = renderToStaticMarkup(
      createElement(DecisionFunnelPanel, {
        cycles: [],
        viewState: {
          tab: 'funnel',
          dimension: 'strategy',
          eligibilityMode: 'strictEligibility',
          sourceMode: 'auto_trader',
          timeRange: '5m',
          symbolFilter: '',
          strategyFilter: '',
          profileIdFilter: '',
          policyFilter: 'all',
          cycleFilter: 'all',
          selectedStage: null,
        },
        decisionExplorer: explorer,
      }),
    );
    assert.match(
      markup,
      /1 records returned on loaded pages · matching total not yet known/,
    );
    assert.match(markup, /Incomplete evidence: partial source coverage/);
    assert.match(markup, /Range probability floor/);
    assert.match(markup, /range_probability/);
    assert.match(markup, /class="decision-gate-stage"/);
    assert.match(markup, /<b>4<\/b><small>evaluated<\/small>/);
    assert.match(markup, /<b>1<\/b><small>passed<\/small>/);
    assert.match(markup, /<b>2<\/b><small>failed<\/small>/);
    assert.match(markup, /Load next 100 records/);
    assert.match(markup, /decision-1/);
    assert.match(markup, /Observed below configured threshold/);
  });
});
