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

describe('Strategies screen', () => {
  it('renders a single actual-versus-backtest performance view', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-single-view',
      }),
    );

    assert.match(html, /aria-label="Strategy performance"/);
    assert.match(
      html,
      /Realized paper P&amp;L beside retrospective backtest results/,
    );
    assert.doesNotMatch(
      html,
      /Strategy performance views|Recent history|Coverage/,
    );
    assert.doesNotMatch(
      html,
      /Strategy detail|Trade history|Strategy catalogue/,
    );
  });
});
