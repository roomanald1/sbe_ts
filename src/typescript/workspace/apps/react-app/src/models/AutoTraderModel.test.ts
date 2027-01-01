import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  AutoTraderModel,
  hasCompleteActivityOrders,
  hasCompleteActivityClosedOutcomeCounts,
  hasCompleteLearningControlState,
  parseAuditQueueLossWatermark,
  projectStrategyDiagnostics,
  projectAutoTraderControlState,
  projectWorkerDecisionStatus,
} from './AutoTraderModel';
import {
  setAutoTraderRpcRequesterForTests,
  setAutoTraderSocketFactoryForTests,
} from '../auto_trader_rsocket';
import { setScoutWorkerRpcRequesterForTests } from '../learning_rsocket';

describe('AutoTraderModel', () => {
  it('accepts only complete activity order arrays, including genuinely empty arrays', () => {
    assert.equal(hasCompleteActivityOrders({}), false);
    assert.equal(hasCompleteActivityOrders({ orders: null }), false);
    assert.equal(hasCompleteActivityOrders({ orders: [] }), true);
    assert.equal(
      hasCompleteActivityOrders({ orders: [{ timestamp: 1 }] }),
      true,
    );
  });
  it('keeps master enablement independent from an unavailable entry-pause field', () => {
    assert.deepEqual(projectAutoTraderControlState({ enabled: true }), {
      enabled: true,
      entriesPaused: null,
    });
    assert.deepEqual(
      projectAutoTraderControlState({ enabled: false, entries_paused: true }),
      { enabled: false, entriesPaused: true },
    );
  });

  it('marks Learning controls unavailable unless every control value is sourced', () => {
    assert.equal(hasCompleteLearningControlState({}), false);
    assert.equal(
      hasCompleteLearningControlState({
        learning_enabled: false,
        learning_observation_only: true,
        promotion_approval_mode: 'manual',
      }),
      true,
    );
    assert.equal(
      hasCompleteLearningControlState({
        learning_enabled: true,
        learning_observation_only: true,
      }),
      false,
    );
  });

  it('uses the explicit entry-pause API without changing master enablement', async () => {
    const calls: Array<{ method: string; path: string; body?: unknown }> = [];
    setAutoTraderRpcRequesterForTests(async (method, path, body) => {
      calls.push({ method, path, body });
      return new Response('{}', { status: 200 });
    });
    try {
      const model = new AutoTraderModel();
      model.state$.next({
        ...model.state$.value,
        enabled: true,
        entriesPaused: null,
      });
      model.refresh = async () => {};
      await model.setEntriesPaused(true);
      assert.deepEqual(calls, [
        {
          method: 'PUT',
          path: '/positions/auto-trader/entry-pause',
          body: { paused: true },
        },
      ]);
      assert.equal(model.state$.value.enabled, true);
      assert.equal(model.state$.value.entriesPaused, null);
      model.stop();
    } finally {
      setAutoTraderRpcRequesterForTests();
    }
  });

  it('sends Learning state changes only through the existing Learning control API', async () => {
    const calls: Array<{ method: string; path: string; body?: unknown }> = [];
    setAutoTraderRpcRequesterForTests(async (method, path, body) => {
      calls.push({ method, path, body });
      return new Response('{}', { status: method === 'PUT' ? 200 : 503 });
    });
    try {
      const model = new AutoTraderModel();
      model.refresh = async () => {};
      await model.setLearningControl(false, true, 'manual');
      assert.deepEqual(calls, [
        {
          method: 'PUT',
          path: '/positions/auto-trader/learning-control',
          body: {
            learning_enabled: false,
            observation_only: true,
            promotion_approval_mode: 'manual',
          },
        },
      ]);
      model.stop();
    } finally {
      setAutoTraderRpcRequesterForTests();
    }
  });

  it('does not publish identical successful worker decision status polls', async () => {
    const model = new AutoTraderModel();
    setAutoTraderRpcRequesterForTests(
      async () =>
        new Response(
          JSON.stringify({
            last_decision_at: 0,
            latest_symbol_entry_results: [],
            latest_strategy_blockers: [],
            latest_entry_diagnostic: null,
            entry_diagnostic_history: [],
            entry_diagnostic_history_retention: null,
          }),
        ),
    );
    let emissions = 0;
    const subscription = model.state$.subscribe(() => emissions++);
    try {
      await model.refreshWorkerDecisionStatus();
      const afterFirstSuccessfulPoll = emissions;
      await model.refreshWorkerDecisionStatus();
      assert.equal(
        emissions,
        afterFirstSuccessfulPoll,
        'an unchanged 2s status poll must not emit a new UI state',
      );
    } finally {
      subscription.unsubscribe();
      model.stop();
      setAutoTraderRpcRequesterForTests();
    }
  });

  it('preserves exact zero activity outcome buckets only when all fields exist', () => {
    assert.equal(
      hasCompleteActivityClosedOutcomeCounts({
        closed_trade_wins: 0,
        closed_trade_losses: 0,
        closed_trade_flat: 0,
      }),
      true,
    );
    assert.equal(
      hasCompleteActivityClosedOutcomeCounts({
        closed_trade_wins: 0,
        closed_trade_losses: 0,
      }),
      false,
    );
    assert.equal(
      hasCompleteActivityClosedOutcomeCounts({
        closed_trade_wins: -1,
        closed_trade_losses: 0,
        closed_trade_flat: 0,
      }),
      false,
    );
  });

  it('parses exact timestamped audit-loss windows and rejects false completeness', () => {
    const observedAtMs = 10 * 24 * 60 * 60 * 1_000;
    const window = (windowMs: number) => ({
      window_ms: windowMs,
      from_ms: observedAtMs - windowMs,
      dropped_events: 2,
      coalesced_decisions: 3,
      complete: true,
      coverage_start_ms: observedAtMs - windowMs,
      history_truncated_through_ms: null,
    });
    const source = {
      observed_at_ms: observedAtMs,
      queue_started_at_ms: 0,
      retained_loss_events: 5,
      retained_loss_history_capacity: 65_536,
      history_truncated_through_ms: null,
      one_hour: window(60 * 60 * 1_000),
      twenty_four_hours: window(24 * 60 * 60 * 1_000),
      seven_days: window(7 * 24 * 60 * 60 * 1_000),
    };
    const parsed = parseAuditQueueLossWatermark(source);
    assert.equal(parsed?.oneHour.droppedEvents, 2);
    assert.equal(parsed?.oneHour.coalescedDecisions, 3);
    assert.equal(parsed?.sevenDays.complete, true);
    assert.equal(
      parseAuditQueueLossWatermark({
        ...source,
        one_hour: { ...source.one_hour, complete: false },
      }),
      null,
    );
  });

  it('preserves distinct authoritative BTC diagnostic source anchors', () => {
    const diagnostics = projectStrategyDiagnostics([
      {
        strategy: 'risk-adjusted-monthly-momentum',
        as_of_ms: 10_000,
        btc_close: 100,
        btc_sma: 90,
        btc_distance_percent: 11.1,
        btc_window_days: 200,
        btc_gate_required: true,
        btc_gate_passed: true,
        btc_source_close_time_ms: 8_000,
        btc_source_timeframe: 'monthly_rebalance_anchor_daily',
        symbols: [],
      },
      {
        strategy: 'donchian-55-btc200',
        as_of_ms: 10_000,
        btc_close: 102,
        btc_sma: 90,
        btc_distance_percent: 13.3,
        btc_window_days: 200,
        btc_gate_required: true,
        btc_gate_passed: true,
        btc_source_close_time_ms: 9_000,
        btc_source_timeframe: 'daily',
        symbols: [],
      },
    ]);

    assert.deepEqual(
      diagnostics.map(({ btc_source_close_time_ms, btc_source_timeframe }) => [
        btc_source_close_time_ms,
        btc_source_timeframe,
      ]),
      [
        [8_000, 'monthly_rebalance_anchor_daily'],
        [9_000, 'daily'],
      ],
    );
    assert.deepEqual(projectStrategyDiagnostics(undefined), []);
  });

  it('projects fresh diagnostic reports from the lightweight authoritative status poll', () => {
    const model = new AutoTraderModel();
    const current = model.state$.value;
    const latestEntryDiagnostic = {
      cycleId: 'cycle-current',
      timestampMs: 1_900_000_000_000,
      outcome: 'candidates_rejected' as const,
      rawSignalCount: 2,
      allowedSignalCount: 2,
      strategyCandidateCount: 2,
      eligibleCandidateCount: 0,
      rejectedCandidateCount: 2,
      selectedCandidateCount: 0,
      orderAttemptCount: 0,
      submittedOrderCount: 0,
      fillConfirmed: false,
      primaryBlocker: 'Fresh authoritative blocker',
      candidateDetails: [],
      detail: 'Current cycle report',
    };
    const entryDiagnosticHistory = [latestEntryDiagnostic];
    const entryDiagnosticHistoryRetention = {
      basis: 'bounded_cycle_count',
      maximumCycles: 100,
      observedCycles: 1,
      oldestTimestampMs: latestEntryDiagnostic.timestampMs,
      newestTimestampMs: latestEntryDiagnostic.timestampMs,
    };

    const projected = projectWorkerDecisionStatus(current, {
      last_decision_at: latestEntryDiagnostic.timestampMs,
      latest_entry_diagnostic: latestEntryDiagnostic,
      entry_diagnostic_history: entryDiagnosticHistory,
      entry_diagnostic_history_retention: entryDiagnosticHistoryRetention,
      latest_strategy_blockers: [],
      latest_symbol_entry_results: [],
    });

    assert.ok(projected);
    assert.equal(projected.lastDecisionAt, latestEntryDiagnostic.timestampMs);
    assert.equal(projected.latestEntryDiagnostic?.cycleId, 'cycle-current');
    assert.deepEqual(projected.entryDiagnosticHistory, entryDiagnosticHistory);
    assert.deepEqual(
      projected.entryDiagnosticHistoryRetention,
      entryDiagnosticHistoryRetention,
    );
    assert.equal(
      projectWorkerDecisionStatus(
        { ...current, ...projected },
        {
          last_decision_at: latestEntryDiagnostic.timestampMs,
          latest_entry_diagnostic: latestEntryDiagnostic,
          entry_diagnostic_history: entryDiagnosticHistory,
          entry_diagnostic_history_retention: entryDiagnosticHistoryRetention,
          latest_strategy_blockers: [],
          latest_symbol_entry_results: [],
        },
      ),
      undefined,
    );
    model.stop();
  });

  it('projects the authoritative last decision timestamp independently of activity counts', () => {
    const model = new AutoTraderModel();
    const current = {
      ...model.state$.value,
      lastDecisionAt: 1_800_000_000_000,
    };
    const projected = projectWorkerDecisionStatus(current, {
      last_decision_at: 1_800_000_120_000,
    });
    assert.equal(projected?.lastDecisionAt, 1_800_000_120_000);
    assert.equal(
      projectWorkerDecisionStatus(
        { ...current, ...(projected ?? {}) },
        { last_decision_at: 1_800_000_120_000 },
      ),
      undefined,
    );
    assert.equal(
      projectWorkerDecisionStatus(current, {
        last_decision_at: null as unknown as number,
      }),
      undefined,
    );
    model.stop();
  });

  it('retains stale reports with a status error, then replaces them after recovery', async () => {
    const model = new AutoTraderModel();
    const current = model.state$.value;
    const report = (cycleId: string, timestampMs: number) => ({
      cycleId,
      timestampMs,
      outcome: 'candidates_rejected' as const,
      rawSignalCount: 1,
      allowedSignalCount: 1,
      strategyCandidateCount: 1,
      eligibleCandidateCount: 0,
      rejectedCandidateCount: 1,
      selectedCandidateCount: 0,
      orderAttemptCount: 0,
      submittedOrderCount: 0,
      fillConfirmed: false,
      primaryBlocker: `blocker-${cycleId}`,
      candidateDetails: [],
      detail: `report-${cycleId}`,
    });
    const retained = report('cycle-old', 1_800_000_000_000);
    const recovered = report('cycle-recovered', 1_900_000_000_000);
    model.state$.next({
      ...current,
      lastDecisionAt: 1_800_000_000_000,
      latestEntryDiagnostic: retained,
      entryDiagnosticHistory: [retained],
    });
    setAutoTraderRpcRequesterForTests(async () => {
      throw new Error('WebSocket opening handshake timed out');
    });
    try {
      await model.refreshWorkerDecisionStatus();
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.cycleId,
        'cycle-old',
      );
      assert.equal(model.state$.value.lastDecisionAt, 1_800_000_000_000);
      assert.equal(
        model.state$.value.autoTraderStatusRefreshError,
        'WebSocket opening handshake timed out',
      );
      assert.match(
        model.state$.value.autoTraderStatusRefreshError ?? '',
        /handshake timed out/,
      );

      setAutoTraderRpcRequesterForTests(
        async () =>
          new Response(
            JSON.stringify({
              last_decision_at: recovered.timestampMs,
              latest_entry_diagnostic: recovered,
              entry_diagnostic_history: [recovered],
              entry_diagnostic_history_retention: {
                basis: 'bounded_cycle_count',
                maximumCycles: 100,
                observedCycles: 1,
                oldestTimestampMs: recovered.timestampMs,
                newestTimestampMs: recovered.timestampMs,
              },
              latest_strategy_blockers: [],
              latest_symbol_entry_results: [],
            }),
          ),
      );
      await model.refreshWorkerDecisionStatus();
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.cycleId,
        'cycle-recovered',
      );
      assert.equal(model.state$.value.lastDecisionAt, recovered.timestampMs);
      assert.equal(model.state$.value.autoTraderStatusRefreshError, null);
      assert.ok(model.state$.value.autoTraderStatusLastSuccessAtMs);
    } finally {
      setAutoTraderRpcRequesterForTests();
      model.stop();
    }
  });

  it('retains report counts through an RSocket outage and recovers on the next status poll', async () => {
    const model = new AutoTraderModel();
    const retained = {
      cycleId: 'cycle-retained-during-outage',
      timestampMs: 1_800_000_000_000,
      outcome: 'candidates_rejected' as const,
      rawSignalCount: 4,
      allowedSignalCount: 3,
      strategyCandidateCount: 2,
      eligibleCandidateCount: 1,
      rejectedCandidateCount: 1,
      selectedCandidateCount: 0,
      orderAttemptCount: 0,
      submittedOrderCount: 0,
      fillConfirmed: false,
      primaryBlocker: 'retained-blocker',
      candidateDetails: [],
      detail: 'last authoritative report before transport outage',
    };
    const recovered = {
      ...retained,
      cycleId: 'cycle-after-automatic-reconnect',
      timestampMs: 1_900_000_000_000,
      rawSignalCount: 2,
      allowedSignalCount: 2,
      strategyCandidateCount: 1,
      rejectedCandidateCount: 1,
      primaryBlocker: 'recovered-blocker',
      detail: 'new authoritative report after reconnect',
    };
    model.state$.next({
      ...model.state$.value,
      lastDecisionAt: retained.timestampMs,
      latestEntryDiagnostic: retained,
      entryDiagnosticHistory: [retained],
    });

    let connectionAttempts = 0;
    let transportOutage = true;
    setAutoTraderRpcRequesterForTests();
    setAutoTraderSocketFactoryForTests(async () => {
      connectionAttempts += 1;
      return {
        connectionStatus: () => ({
          subscribe: (observer: {
            onSubscribe: (subscription: {
              cancel: () => void;
              request: (count: number) => void;
            }) => void;
            onNext: (status: { kind: string }) => void;
          }) => {
            observer.onSubscribe({
              cancel: () => undefined,
              request: () => undefined,
            });
            observer.onNext({ kind: 'OPEN' });
          },
        }),
        requestResponse: (payload: { data: Uint8Array }) => ({
          subscribe: (observer: {
            onComplete: (payload: { data: Uint8Array }) => void;
            onError: (error: Error) => void;
          }) => {
            const request = JSON.parse(
              Buffer.from(payload.data).toString(),
            ) as {
              method: string;
              path: string;
            };
            assert.equal(request.method, 'GET');
            assert.equal(request.path, '/positions/auto-trader');
            queueMicrotask(() => {
              if (transportOutage) {
                observer.onError(
                  new Error('AutoTrader RSocket connection closed'),
                );
                return;
              }
              observer.onComplete({
                data: Buffer.from(
                  JSON.stringify({
                    status: 200,
                    body: {
                      last_decision_at: recovered.timestampMs,
                      latest_entry_diagnostic: recovered,
                      entry_diagnostic_history: [recovered],
                      entry_diagnostic_history_retention: {
                        basis: 'bounded_cycle_count',
                        maximumCycles: 100,
                        observedCycles: 1,
                        oldestTimestampMs: recovered.timestampMs,
                        newestTimestampMs: recovered.timestampMs,
                      },
                      latest_strategy_blockers: [],
                      latest_symbol_entry_results: [],
                    },
                  }),
                ),
              });
            });
            return () => undefined;
          },
        }),
        close: () => undefined,
      };
    });

    try {
      await model.refreshWorkerDecisionStatus();
      assert.equal(
        connectionAttempts,
        2,
        'read-only GET retries on a new socket',
      );
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.cycleId,
        'cycle-retained-during-outage',
      );
      assert.equal(model.state$.value.lastDecisionAt, retained.timestampMs);
      assert.equal(model.state$.value.latestEntryDiagnostic?.rawSignalCount, 4);
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.eligibleCandidateCount,
        1,
      );
      assert.match(
        model.state$.value.autoTraderStatusRefreshError ?? '',
        /RSocket connection closed/,
      );

      // This is the next ordinary status poll; no page reload or model reset
      // occurs between the outage and the recovered authoritative response.
      transportOutage = false;
      await model.refreshWorkerDecisionStatus();
      assert.equal(connectionAttempts, 3);
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.cycleId,
        'cycle-after-automatic-reconnect',
      );
      assert.equal(model.state$.value.lastDecisionAt, recovered.timestampMs);
      assert.equal(model.state$.value.latestEntryDiagnostic?.rawSignalCount, 2);
      assert.equal(
        model.state$.value.latestEntryDiagnostic?.primaryBlocker,
        'recovered-blocker',
      );
      assert.equal(model.state$.value.autoTraderStatusRefreshError, null);
      assert.ok(model.state$.value.autoTraderStatusLastSuccessAtMs);
    } finally {
      model.stop();
      setAutoTraderRpcRequesterForTests();
      setAutoTraderSocketFactoryForTests();
    }
  });

  it('updates global risk limits without creating strategy budgets', () => {
    const model = new AutoTraderModel();
    model.setLimits('250', '2000', '25', '15', '8');
    model.setStrategies(['trend-50-200']);
    assert.equal(model.state$.value.maxOrderNotional, '250');
    assert.equal(model.state$.value.strategies.includes('trend-50-200'), true);
    assert.equal('dailyStrategyBudgets' in model.state$.value, false);
    model.stop();
  });

  it('saves global controls and position safety caps without legacy allocation maps', async () => {
    const originalFetch = globalThis.fetch;
    const calls: Array<{ method: string; path: string; body?: unknown }> = [];
    const scoutCalls: Array<{ method: string; path: string; body?: unknown }> =
      [];
    setAutoTraderRpcRequesterForTests(async (method, path, body) => {
      calls.push({ method, path, body });
      return new Response('{}', { status: method === 'PUT' ? 200 : 503 });
    });
    setScoutWorkerRpcRequesterForTests(async (method, path, body) => {
      scoutCalls.push({ method, path, body });
      if (method === 'GET' && path === '/configuration')
        return new Response(
          JSON.stringify({
            strategies: ['live-momentum'],
            max_active_samples: 12,
            max_active_positions: 4,
          }),
          { status: 200 },
        );
      if (method === 'GET' && path === '/status')
        return new Response(
          JSON.stringify({
            active_samples: 0,
            learning_samples: 0,
            realized_pnl_usd: 0,
          }),
          { status: 200 },
        );
      return new Response('{}', { status: 200 });
    });
    // saveLimits performs an authoritative post-save refresh. Keep that PM
    // read deterministic here; this test is specifically about control API
    // ownership and the Scout worker-route contract.
    globalThis.fetch = async () => new Response('{}', { status: 200 });
    try {
      const model = new AutoTraderModel();
      model.setStrategies(['trend-50-200', 'live-momentum']);
      model.setLimits('250', '2000', '25', '15', '8');
      model.setCategoryLimits({
        maxIntradayOpenPositions: '3',
        maxDailyOpenPositions: '4',
      });
      await model.saveLimits();
      const payload = calls.find(
        (call) => call.path === '/positions/auto-trader/settings',
      )?.body as Record<string, unknown>;
      assert.ok(payload);
      assert.equal(payload.max_order_notional, 250);
      assert.equal(payload.daily_notional_limit, 2000);
      assert.equal(payload.daily_realized_loss_limit, 25);
      assert.equal(payload.exploration_percent, 15);
      assert.equal(payload.max_open_positions, 8);
      assert.equal(payload.max_intraday_open_positions, 3);
      assert.equal(payload.max_daily_open_positions, 4);
      assert.equal('daily_strategy_budgets' in payload, false);
      assert.equal('intraday_strategy_budgets' in payload, false);
      assert.equal('daily_strategy_notional_limit' in payload, false);
      assert.equal('intraday_notional_limit' in payload, false);
      assert.ok(
        scoutCalls.some(
          (call) => call.method === 'POST' && call.path === '/configuration',
        ),
        'Scout configuration mutations use the worker-route API',
      );
      model.stop();
    } finally {
      globalThis.fetch = originalFetch;
      setAutoTraderRpcRequesterForTests();
      setScoutWorkerRpcRequesterForTests();
    }
  });
});
