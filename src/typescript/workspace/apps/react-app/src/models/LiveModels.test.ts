import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { AutoTraderScoutModel } from './AutoTraderScoutModel';
import { setScoutWorkerRpcRequesterForTests } from '../learning_rsocket';

async function withFetch(impl: typeof fetch, run: () => Promise<void>) {
  const original = globalThis.fetch;
  globalThis.fetch = impl;
  try {
    await run();
  } finally {
    globalThis.fetch = original;
  }
}
function jsonResponse(body: unknown) {
  return { ok: true, json: async () => body, text: async () => '' } as Response;
}
function scoutOutcomesResponse(rows: unknown[]) {
  return {
    rows,
    summary: {
      all: {
        total: rows.length,
        open: 0,
        resolved: rows.length,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
      live: {
        total: rows.length,
        open: 0,
        resolved: rows.length,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
    },
    learningRows: [],
    symbols: ['BTC-USDT'],
    learningSymbol: null,
    learningOutcomes: [],
    updatedAt: Date.now(),
    source: 'live',
    status: 'all',
    page: 0,
    pageNumber: 1,
    pageSize: 50,
    pageCount: 1,
    totalRows: rows.length,
    hasPrevious: false,
    hasNext: false,
  };
}

describe('AutoTraderScoutModel', () => {
  it('loads unavailable Scout outcomes without an entry price from Insights', async () => {
    const timestamp = Date.now();
    setScoutWorkerRpcRequesterForTests(async (_method, path) => {
      assert.match(path, /\/outcomes/);
      return jsonResponse(
        scoutOutcomesResponse([
          {
            decisionId: 'missing-entry',
            symbol: 'ETH-USDT',
            direction: 'bearish',
            strategy: 'live-trade-flow',
            strength: 0.5,
            source: 'Scout',
            exitScenario: 'strategy',
            openedAt: timestamp,
            takerFeeRate: 0,
            status: 'Outcome unavailable',
          },
        ]),
      );
    });
    await withFetch(
      async () => jsonResponse({}),
      async () => {
        const model = new AutoTraderScoutModel();
        model.start();
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
        assert.equal(model.state$.value.rows[0].status, 'Outcome unavailable');
        model.stop();
      },
    );
    setScoutWorkerRpcRequesterForTests();
  });

  it('loads the fee-aware Scout outcomes computed by Insights', async () => {
    const timestamp = Date.now();
    setScoutWorkerRpcRequesterForTests(async (_method, path) => {
      assert.match(path, /\/outcomes/);
      return jsonResponse(
        scoutOutcomesResponse([
          {
            decisionId: 'd1',
            symbol: 'BTC-USDT',
            direction: 'bullish',
            strategy: 'live-momentum',
            strength: 0.8,
            source: 'Scout',
            exitScenario: 'strategy',
            openedAt: timestamp,
            closedAt: timestamp + 300_000,
            entryPrice: 100,
            takerFeeRate: 0.002,
            status: 'Won',
            netReturnPercent: 0.5,
          },
        ]),
      );
    });
    await withFetch(
      async () => jsonResponse({}),
      async () => {
        const model = new AutoTraderScoutModel();
        model.start();
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
        const row = model.state$.value.rows[0];
        assert.equal(row.decisionId, 'd1');
        assert.equal(row.status, 'Won');
        assert.equal(row.source, 'Scout');
        assert.equal(row.netReturnPercent, 0.5);
        assert.equal(row.takerFeeRate, 0.002);
        model.stop();
      },
    );
    setScoutWorkerRpcRequesterForTests();
  });
});
