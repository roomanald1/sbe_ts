import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { BehaviorSubject } from 'rxjs';
import { createServer, type ViteDevServer } from 'vite';
import { AutoTraderExcursionsModel } from '../models/AutoTraderExcursionsModel';
import type {
  AutoTraderOutcome,
  AutoTraderOutcomesModel,
} from '../models/AutoTraderOutcomesModel';

let viteServer: ViteDevServer;
let ExcursionsPanel: typeof import('./AutoTraderExcursionsWidget').AutoTraderExcursionsPanel;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/AutoTraderExcursionsWidget.tsx',
  );
  ExcursionsPanel = module.AutoTraderExcursionsPanel as typeof ExcursionsPanel;
});
after(async () => {
  await viteServer?.close();
});

function fixture(row: AutoTraderOutcome) {
  const state$ = new BehaviorSubject({
    loading: false,
    rows: [row],
    closedLedgerRows: [] as AutoTraderOutcome[],
  });
  const outcomes = {
    state$,
    start() {},
    stop() {},
  } as unknown as AutoTraderOutcomesModel;
  const model = new AutoTraderExcursionsModel(outcomes);
  model.start();
  return model;
}

describe('Excursions actual-trade analytics', () => {
  it('retains signal-managed exit semantics and renders exchange candles with actual excursion evidence', () => {
    const row = {
      rowId: 'trade-btc',
      tradeId: 'trade-btc',
      symbol: 'BTC-USDT',
      strategy: 'risk-adjusted-monthly-momentum',
      source: 'strict',
      status: 'Open',
      openedAt: 1_000,
      entryPrice: 100,
      side: 'buy',
      quantity: 1,
      signedQuantity: 1,
      pnl: 0,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      exitControlMode: 'signal_managed',
      fallbackStopLossPercent: 0.5,
      fallbackTakeProfitPercent: 0.75,
      grossMfePercent: 0.42,
      grossMaePercent: -0.18,
      lifetimeExcursionEvidence: {
        complete: false,
        eventMetricsComplete: false,
      },
    } as unknown as AutoTraderOutcome;
    const model = fixture(row);
    model.selectTrade('trade-btc');
    model.stop();
    const markup = renderToStaticMarkup(
      createElement(ExcursionsPanel, { model, state: model.state$.value }),
    );
    assert.match(
      markup,
      /Active stop loss: None · signal-managed; no hard barrier/,
    );
    assert.match(
      markup,
      /active take profit: None · signal-managed; no hard barrier/,
    );
    assert.match(markup, /Gross MFE/);
    assert.match(markup, /0\.420%/);
    assert.match(markup, /0\.420%/);
    assert.match(markup, /exact timestamp unavailable/);
    assert.match(markup, /candlestick chart/);
    assert.doesNotMatch(
      markup,
      /durable quote path|trade replay|path samples/i,
    );
    model.stop();
  });

  it('preserves actual threshold-event evidence and cohort filtering without path acquisition UI', () => {
    const row = {
      rowId: 'trade-eth',
      tradeId: 'trade-eth',
      symbol: 'ETH-USDT',
      strategy: 'momentum',
      source: 'scout',
      scout: true,
      status: 'Closed',
      openedAt: 1_000,
      closedAt: Date.now(),
      entryPrice: 10,
      exitExecutionPrice: 10.1,
      side: 'buy',
      quantity: 1,
      signedQuantity: 1,
      pnl: 0.1,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      grossMfePercent: 1,
      grossMaePercent: -0.3,
      lifetimeExcursionEvidence: { complete: true, eventMetricsComplete: true },
      executablePricePathEvidence: {
        thresholdCrossings: [
          { thresholdType: 'take_profit', timestampMs: 1_500 },
        ],
      },
    } as unknown as AutoTraderOutcome;
    const model = fixture(row);
    model.selectTrade('trade-eth');
    model.stop();
    const markup = renderToStaticMarkup(
      createElement(ExcursionsPanel, { model, state: model.state$.value }),
    );
    assert.match(markup, /Threshold crossings/);
    assert.match(markup, /take_profit/);
    assert.match(markup, /Exchange OHLCV is market context only/);
    assert.doesNotMatch(
      markup,
      /acquisition progress|retained samples|Inspect durable path/i,
    );
    model.stop();
  });
});
