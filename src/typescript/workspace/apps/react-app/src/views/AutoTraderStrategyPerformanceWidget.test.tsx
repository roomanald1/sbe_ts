import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';

let viteServer: ViteDevServer;
let StrategyPerformanceWidget: typeof import('./AutoTraderStrategyPerformanceWidget').AutoTraderStrategyPerformanceWidget;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/AutoTraderStrategyPerformanceWidget.tsx',
  );
  StrategyPerformanceWidget =
    module.AutoTraderStrategyPerformanceWidget as typeof StrategyPerformanceWidget;
});

after(async () => {
  await viteServer?.close();
});

describe('Strategy Performance dashboard title', () => {
  it('keeps the source status while leaving the dashboard frame as the title', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-title-fixture',
      }),
    );

    assert.match(html, /aria-label="Strategy performance"/);
    assert.match(html, /aria-label="Strategy performance period"/);
    assert.match(html, /<option value="7d" selected="">Last 7 days<\/option>/);
    assert.match(html, /Refreshing outcomes|closed audit rows|Scout outcomes/);
    assert.doesNotMatch(html, /<strong>Strategy Performance<\/strong>/);
  });

  it('explains which independent evidence each unavailable metric requires', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-unavailable-reasons',
      }),
    );

    assert.match(html, /independent closed-trade reconciliation/);
    assert.match(html, /reconciled net outcome classifications/);
    assert.match(
      html,
      /reconciled net profit and loss totals with execution costs/,
    );
    assert.match(html, /source-backed initial risk denominator/);
    assert.match(html, /closed audit rows/);
  });
});
