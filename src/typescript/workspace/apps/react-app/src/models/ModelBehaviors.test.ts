import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { AutoTraderModel } from './AutoTraderModel';
import { AutoTraderOutcomesModel } from './AutoTraderOutcomesModel';
import { PriceChangeChartModel } from './PriceChangeChartModel';
import { TradeTicketModel } from './TradeTicketModel';
import type { Connection } from '../connection';
import { setInsightsRpcRequesterForTests } from '../insights_rsocket';
import { setInstrumentListRequesterForTests } from '../feed_handlers_rsocket';
import { setAutoTraderRpcRequesterForTests } from '../auto_trader_rsocket';
import { setScoutWorkerRpcRequesterForTests } from '../learning_rsocket';

async function withFetch(impl: typeof fetch, run: () => Promise<void>) {
  const original = globalThis.fetch;
  globalThis.fetch = impl;
  setAutoTraderRpcRequesterForTests(async (method, path, body) =>
    globalThis.fetch(path, {
      method,
      body: body === undefined ? undefined : JSON.stringify(body),
    }),
  );
  try {
    await run();
  } finally {
    globalThis.fetch = original;
    setAutoTraderRpcRequesterForTests();
  }
}
function response(body: unknown, ok = true, status = 200) {
  return {
    ok,
    status,
    json: async () => body,
    text: async () => '',
  } as Response;
}

describe('AutoTraderModel', () => {
  it('selects strategies without creating legacy zero budget gates', () => {
    const model = new AutoTraderModel();
    model.setStrategies([
      'donchian-55-btc200',
      'live-momentum',
      'trend-50-200',
      'dated-futures-carry',
    ]);
    assert.equal(model.state$.value.strategies.length, 4);
    assert.equal('dailyStrategyBudgets' in model.state$.value, false);
    assert.equal('intradayStrategyBudgets' in model.state$.value, false);
    model.setStrategyParameter('BTC-USDT:live-momentum:lookback', 12);
    assert.equal(
      model.state$.value.strategyParameterOverrides[
        'BTC-USDT:live-momentum:lookback'
      ],
      12,
    );
    model.setStrategyParameter('BTC-USDT:live-momentum:lookback');
    assert.equal(
      model.state$.value.strategyParameterOverrides[
        'BTC-USDT:live-momentum:lookback'
      ],
      undefined,
    );
    model.stop();
  });
});

describe('AutoTraderOutcomesModel', () => {
  it('adds and removes close confirmations and clears them after a failed close', async () => {
    await withFetch(
      async () => response('risk gate denied', false, 409),
      async () => {
        const model = new AutoTraderOutcomesModel();
        model.requestClose('BTC-USDT');
        assert.equal(
          model.state$.value.confirmingCloseSymbols.has('BTC-USDT'),
          true,
        );
        model.cancelClose('BTC-USDT');
        assert.equal(
          model.state$.value.confirmingCloseSymbols.has('BTC-USDT'),
          false,
        );
        model.requestClose('BTC-USDT');
        await model.confirmClose('BTC-USDT');
        assert.equal(model.state$.value.closingSymbols.has('BTC-USDT'), false);
        assert.equal(
          model.state$.value.confirmingCloseSymbols.has('BTC-USDT'),
          false,
        );
        assert.equal(model.state$.value.error, 'Close IOC failed (HTTP 409)');
        model.stop();
      },
    );
  });
});

describe('PriceChangeChartModel', () => {
  it('uses controlled selection callbacks and ignores nonpositive resize values', () => {
    const selections: string[] = [];
    const model = new PriceChangeChartModel({
      changes: { ticks: [], histories: new Map() },
      initialSymbol: 'BTC-USDT',
      onSymbolChange: (symbol) => selections.push(symbol),
    });
    model.selectSymbol('ETH-USDT');
    assert.deepEqual(selections, ['ETH-USDT']);
    assert.equal(model.getSnapshot().chartSize.width, 900);
    model.setChartSize(600, 200);
    assert.deepEqual(model.getSnapshot().chartSize, {
      width: 600,
      height: 200,
    });
    model.updateProps({
      changes: { ticks: [], histories: new Map() },
      selectedSymbol: 'SOL-USDT',
      onSymbolChange: (symbol) => selections.push(symbol),
    });
    assert.deepEqual(selections, ['ETH-USDT']);
  });
});

describe('AutoTraderModel refresh', () => {
  it('maps server limits, ledger positions, order PnL, and bounded entry-cycle diagnostics', async () => {
    setInsightsRpcRequesterForTests(async () => response({ items: [] }));
    const scoutWorkerRequests: Array<{ method: string; path: string }> = [];
    setScoutWorkerRpcRequesterForTests(async (method, path) => {
      scoutWorkerRequests.push({ method, path });
      return method === 'GET' && path === '/configuration'
        ? response({
            strategies: ['live-momentum'],
            max_active_samples: 12,
            max_active_positions: 4,
          })
        : response({
            active_samples: 0,
            learning_samples: 0,
            realized_pnl_usd: 0,
          });
    });
    const diagnostic = {
      cycleId: 'entry-cycle-1',
      timestampMs: 1_800_000_000_000,
      timestampBasis: 'auto_trader_observed_at',
      outcome: 'candidates_rejected',
      rawSignalCount: 2,
      allowedSignalCount: 2,
      strategyCandidateCount: 2,
      freshDirectionalCandidateCount: 1,
      staleCandidateCount: 0,
      nonDirectionalCandidateCount: 1,
      positionBlockedCandidateCount: 0,
      strategyRejectedCandidateCount: 1,
      evidencePresentCandidateCount: 1,
      eligibleCandidateCount: null,
      rejectedCandidateCount: 1,
      selectedCandidateCount: 0,
      orderAttemptCount: 0,
      submittedOrderCount: 0,
      fillConfirmed: false,
      primaryGateId: 'btc_trend',
      primaryBlocker: 'BTC below strategy gate',
      candidateCoverage: {
        state: 'complete',
        retained: 2,
        observed: 2,
        truncated: false,
      },
      candidateDetails: [
        {
          decisionId: 'decision-1',
          workerEventId: 'event-1',
          workerEventTimestampMs: 1_800_000_000_000,
          profileId: 'profile-1',
          symbol: 'BTC-USDT',
          strategy: 'trend-50-200',
          stage: 'selection_rejected',
          selectionMode: null,
          strictEligibility: null,
          exploratoryEligibility: null,
          observed: { close: 60_000 },
          required: { sma200: 70_000 },
          checks: { btc_trend: false },
          evidenceContract: null,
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
          reasons: ['BTC below strategy gate'],
        },
      ],
      detail: 'Selection did not run.',
    };
    const status = {
      enabled: true,
      strategies: ['trend-50-200'],
      max_order_notional: 250,
      daily_notional_limit: 500,
      daily_strategy_notional_limit: 500,
      daily_strategy_budgets: [
        {
          strategy: 'trend-50-200',
          base_budget: 3000,
          effective_budget: 3000,
          used_notional: 0,
          learning_multiplier: 1,
          learning_samples: 0,
          realized_pnl: 0,
        },
      ],
      daily_realized_loss_limit: 50,
      exploration_percent: 15,
      max_open_positions: 8,
      max_intraday_open_positions: 4,
      max_daily_open_positions: 6,
      capitalAllocation: {
        version: 'v1',
        model: 'shared_pool',
        poolLimit: 500,
        used: 0,
        reserved: 0,
        available: 500,
        rows: [
          {
            strategy: 'trend-50-200',
            symbol: 'BTC-USDT',
            horizon: 'daily',
            effectiveAllocation: 0,
            reserved: 0,
            used: 0,
            utilization: 0,
            evidenceEligible: null,
            state: 'cold_start',
            reason: 'No eligible evidence yet',
          },
        ],
      },
      max_entries_per_auto_position: 2,
      stop_loss_percent: 1,
      take_profit_percent: 2,
      vwap_duration_minutes: 20,
      vwap_participation_percent: 15,
      limit_offset_bps: 3,
      trigger_offset_bps: 4,
      trailing_distance_percent: 0.2,
      used_notional_today: 40,
      available_notional: 460,
      latest_entry_diagnostic: diagnostic,
      entry_diagnostic_history: [diagnostic],
      entry_diagnostic_history_retention: {
        basis: 'bounded_cycle_count',
        maximumCycles: 100,
        observedCycles: 1,
        timeWindowMs: null,
        oldestTimestampMs: 1_800_000_000_000,
        newestTimestampMs: 1_800_000_000_000,
      },
    };
    const activity = {
      orders: [{ symbol: 'BTC-USDT', realized_pnl: 2 }],
      open_position_symbols: ['BTC-USDT'],
      exit_learning_samples: 3,
      learning_samples: 5,
      realized_pnl_by_quote: { USD: 4 },
      unrealized_pnl_by_quote: { USD: 1 },
    };
    await withFetch(
      async (url) => {
        const path = String(url);
        if (path === '/positions/auto-trader') return response(status);
        if (path === '/positions/auto-trader/activity')
          return response(activity);
        if (path === '/positions?source=auto')
          return response({ positions: [{ symbol: 'BTC-USDT', quantity: 1 }] });
        return response({ items: [] });
      },
      async () => {
        const model = new AutoTraderModel();
        (model as any).usdRates = { USDT: 1 };
        await model.refresh();
        assert.ok(
          scoutWorkerRequests.some(
            (request) =>
              request.method === 'GET' && request.path === '/configuration',
          ),
          'Scout configuration reads use the coordinator worker-route API',
        );
        assert.ok(
          scoutWorkerRequests.some(
            (request) => request.method === 'GET' && request.path === '/status',
          ),
          'Scout runtime status uses the coordinator worker-route API',
        );
        assert.equal(model.state$.value.loading, false);
        assert.equal(model.state$.value.enabled, true);
        assert.deepEqual(model.state$.value.strategies, ['trend-50-200']);
        assert.equal(model.state$.value.dailyNotionalLimit, '500');
        assert.equal('dailyStrategyBudgets' in model.state$.value, false);
        assert.equal(
          model.state$.value.capitalAllocation?.rows[0].effectiveAllocation,
          0,
        );
        assert.equal(
          model.state$.value.capitalAllocation?.rows[0].evidenceEligible,
          null,
        );
        assert.equal(model.state$.value.maxDailyOpenPositions, '6');
        assert.equal(model.state$.value.availableNotional, 460);
        assert.equal(
          model.state$.value.latestEntryDiagnostic?.eligibleCandidateCount,
          null,
        );
        assert.equal(model.state$.value.entryDiagnosticHistory.length, 1);
        assert.equal(
          model.state$.value.entryDiagnosticHistory[0]?.cycleId,
          'entry-cycle-1',
        );
        assert.equal(
          model.state$.value.entryDiagnosticHistoryRetention?.basis,
          'bounded_cycle_count',
        );
        assert.equal(
          model.state$.value.entryDiagnosticHistoryRetention?.maximumCycles,
          100,
        );
        assert.deepEqual(model.state$.value.ledgerOpenPositionSymbols, [
          'BTC-USDT',
        ]);
        assert.equal(model.state$.value.orders[0].realized_pnl_usd, 2);
        assert.equal(model.state$.value.realizedPnl, 4);
        model.stop();
      },
    );
    setScoutWorkerRpcRequesterForTests();
    setInsightsRpcRequesterForTests();
  });
});

describe('TradeTicketModel submission', () => {
  it('rejects a nonpositive quantity without posting an order', async () => {
    let instrumentRequests = 0;
    setInstrumentListRequesterForTests(async () => {
      instrumentRequests += 1;
      return { symbols: [], instruments: [] };
    });
    await withFetch(
      async () => response({}),
      async () => {
        const model = new TradeTicketModel({
          symbol: 'TEST-TICKET',
          initialSide: 'buy',
          connection: {} as Connection,
        });
        model.setQuantity('0');
        await model.submit();
        assert.equal(instrumentRequests, 1);
        assert.equal(model.state$.value.busy, false);
        assert.equal(model.state$.value.quantity, '0');
        model.stop();
      },
    );
    setInstrumentListRequesterForTests();
  });
});
