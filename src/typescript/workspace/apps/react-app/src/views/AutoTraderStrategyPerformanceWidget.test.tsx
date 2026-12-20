import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import { projectAuditPerformanceByStrategy } from '../models/AutoTraderStrategyPerformanceModel';

let viteServer: ViteDevServer;
let StrategyPerformanceWidget: typeof import('./AutoTraderStrategyPerformanceWidget').AutoTraderStrategyPerformanceWidget;
let strategyDetailTabs: typeof import('./AutoTraderStrategyPerformanceWidget').STRATEGY_DETAIL_TABS;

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
  strategyDetailTabs = module.STRATEGY_DETAIL_TABS;
});

after(async () => {
  await viteServer?.close();
});

describe('Strategy Performance dashboard title', () => {
  it('keeps catalogue/global navigation separate from selected-strategy sections', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-navigation-fixture',
      }),
    );
    const navigationIndex = html.indexOf(
      'aria-label="Strategy performance views"',
    );
    const summaryIndex = html.indexOf(
      'aria-label="Strategy performance summary"',
    );

    assert.notEqual(navigationIndex, -1);
    assert.ok(navigationIndex < summaryIndex);
    assert.match(html, />Strategy catalogue<\/button>/);
    assert.match(html, />Coverage<\/button>/);
    assert.match(html, />Recent history<\/button>/);
    assert.doesNotMatch(html, /Strategy detail<\/button>/);
    assert.doesNotMatch(html, /Trade history<\/button>/);
    assert.doesNotMatch(html, /Learned exit policies/);
  });

  it('defines one ordered contextual hierarchy for a selected strategy', () => {
    assert.deepEqual(
      strategyDetailTabs.map(({ id, label }) => [id, label]),
      [
        ['overview', 'Overview'],
        ['trades', 'Trade history'],
        ['evidence', 'Evidence'],
      ],
    );
  });

  it('keeps configured daily strategies visible without returned outcomes', () => {
    const rows = projectAuditPerformanceByStrategy(
      [],
      ['live-momentum', 'donchian-55-btc200', 'donchian-20-btc200-hold3'],
    );

    assert.deepEqual(
      rows.map((row) => [row.strategy, row.closedAuditRows]),
      [
        ['donchian-20-btc200-hold3', 0],
        ['donchian-55-btc200', 0],
        ['live-momentum', 0],
      ],
    );
    assert.equal(rows[0].metrics.netPnlUsd, null);
  });

  it('keeps the source status while leaving the dashboard frame as the title', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-title-fixture',
      }),
    );

    assert.match(html, /aria-label="Strategy performance"/);
    assert.match(html, /aria-label="Strategy performance period"/);
    assert.match(html, /<option value="7d" selected="">Last 7 days<\/option>/);
    assert.match(html, /<option value="90d">Last 90 days<\/option>/);
    assert.match(html, /<option value="ytd">Year to date \(UTC\)<\/option>/);
    assert.match(html, /<option value="custom">Custom dates \(UTC\)<\/option>/);
    assert.match(html, /Refreshing outcomes|closed audit rows|Scout outcomes/);
    assert.doesNotMatch(html, /<strong>Strategy Performance<\/strong>/);
  });

  it('keeps custom UTC date inputs hidden by default', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-custom-period',
      }),
    );
    assert.doesNotMatch(html, /Strategy performance custom start date UTC/);
  });

  it('shows descriptive audit metrics and keeps certificate-only metrics unavailable', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-unavailable-reasons',
      }),
    );

    assert.match(html, /Reconciled net P&amp;L/);
    assert.match(html, /Validated win rate/);
    assert.match(html, /not an independent fill-and-fee reconciliation/);
    assert.match(html, /closed audit rows/);
  });

  it('provides catalogue actions to inspect a strategy without fabricating outcomes', () => {
    const html = renderToStaticMarkup(
      createElement(StrategyPerformanceWidget, {
        widgetId: 'strategy-performance-catalogue-drilldown',
      }),
    );

    assert.match(html, /Strategy catalogue and returned performance evidence/);
    assert.match(html, /aria-label="Search strategies"/);
    assert.match(html, /aria-label="Strategy catalogue status"/);
    assert.match(html, /aria-label="Strategy catalogue market"/);
    assert.match(html, /View .* strategy details/);
    assert.match(html, /aria-label="Search strategies"/);
    assert.match(html, /aria-label="Strategy catalogue market"/);
    assert.match(html, /aria-label="Strategy catalogue status"/);
    assert.match(html, /Reconciled net P&amp;L/);
    assert.match(html, /Validated win rate/);
  });
});
