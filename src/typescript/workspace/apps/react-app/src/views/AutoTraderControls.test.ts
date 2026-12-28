import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { readFileSync } from 'node:fs';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import { AutoTraderModel } from '../models/AutoTraderModel';

let viteServer: ViteDevServer;
let ControlsSummary: typeof import('./AutoTraderGlobalControlsSummary').AutoTraderGlobalControlsSummary;
let AutoTraderView: typeof import('./AutoTrader').AutoTrader;
let ReadinessSummary: typeof import('./AutoTrader').AutoTraderReadinessSummary;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const summary = await viteServer.ssrLoadModule(
    '/src/views/AutoTraderGlobalControlsSummary.tsx',
  );
  const view = await viteServer.ssrLoadModule('/src/views/AutoTrader.tsx');
  ControlsSummary =
    summary.AutoTraderGlobalControlsSummary as typeof ControlsSummary;
  AutoTraderView = view.AutoTrader as typeof AutoTraderView;
  ReadinessSummary = view.AutoTraderReadinessSummary as typeof ReadinessSummary;
});

after(async () => {
  await viteServer?.close();
});

describe('AutoTrader Controls & Safety', () => {
  it('renders source-backed global constraints and profile-owned safety without universal exit defaults', () => {
    const base = new AutoTraderModel().state$.value;
    const state = {
      ...base,
      loading: false,
      availableNotional: 996.5,
      dailyNotionalLimit: '1250',
      serverDailyNotionalLimit: 1000,
      maxOrderNotional: '100',
      dailyRealizedLossLimit: '10',
      maxOpenPositions: '20',
      serverExplorationPercent: 2,
      auditHealthy: true,
      auditFailureLatched: false,
    };
    const before = { ...state };
    const html = renderToStaticMarkup(
      createElement(ControlsSummary, {
        state,
      }),
    );
    assert.match(html, /Global risk limits/);
    assert.match(html, /Available capital[\s\S]*?\$996\.50/);
    assert.match(html, /Daily notional limit[\s\S]*?\$1,000(?!\.\d)/);
    assert.match(html, /Max order[\s\S]*?\$100(?!\.\d)/);
    assert.match(html, /Daily loss limit[\s\S]*?\$10(?!\.\d)/);
    assert.match(html, /Max positions[\s\S]*?20/);
    assert.match(html, /Exploration[\s\S]*?2%/);
    assert.doesNotMatch(html, /Learned exit polic|View learned policies/i);
    assert.match(html, /Audit[\s\S]*?OK/);
    assert.match(html, /Safety latch[\s\S]*?Clear/);
    assert.doesNotMatch(html, /stop loss|take profit/i);
    assert.doesNotMatch(html, /per.strategy budget/i);
    assert.deepEqual(
      state,
      before,
      'rendering controls must not mutate settings',
    );
  });

  it('keeps learned-policy views out of Controls parameters and gives settings dialogs readable space', () => {
    const dialogs = readFileSync(
      new URL('./AutoTraderDialogs.tsx', import.meta.url),
      'utf8',
    );
    const styles = readFileSync(
      new URL('../styles/trade_controls.css', import.meta.url),
      'utf8',
    );
    const autoTraderStyles = readFileSync(
      new URL('../styles/autotrader.css', import.meta.url),
      'utf8',
    );
    assert.match(dialogs, /Service decision parameters/);
    assert.match(
      dialogs,
      /Trading strategies · \{state\.strategies\.length\} selected/,
    );
    assert.match(
      dialogs,
      /Scout eligibility · \{state\.scoutStrategies\.length\} selected/,
    );
    assert.match(
      dialogs,
      /isUnavailableNumericInput\(state\.scoutMaxActivePositions\)/,
    );
    assert.match(
      dialogs,
      /isUnavailableNumericInput\(state\.maxConcurrentScoutSamples\)/,
    );
    assert.doesNotMatch(
      dialogs,
      /Learned symbol and strategy profiles|contexts\.map\(\(profile\)/,
    );
    assert.match(
      styles,
      /\.auto-trader-parameters-popup\s*\{\s*width:\s*min\(1040px/,
    );
    assert.match(
      styles,
      /\.auto-trader-settings-popup\s*\{[^}]*width:\s*min\(1120px/,
    );
    assert.match(styles, /\.auto-trader-limits label\s*\{[^}]*font: 700 12px/s);
    assert.match(
      styles,
      /\.auto-trader-settings-section\s*>\s*summary\s*\{[^}]*min-height: 48px/s,
    );
    assert.match(
      autoTraderStyles,
      /\.auto-trader-limits\s+\.auto-trader-strategy-options\s+\.auto-trader-promotion-approval\s*\{[^}]*grid-column: 1 \/ -1/s,
    );
  });

  it('uses warning states when audit persistence is degraded or the safety latch is set', () => {
    const state = {
      ...new AutoTraderModel().state$.value,
      auditHealthy: false,
      auditFailureLatched: true,
    };
    const html = renderToStaticMarkup(
      createElement(ControlsSummary, {
        state,
      }),
    );
    assert.match(html, /Audit[\s\S]*?Degraded/);
    assert.match(html, /Safety latch[\s\S]*?Set/);
  });

  it('does not present bootstrap state as effective runtime limits while loading', () => {
    const html = renderToStaticMarkup(
      createElement(ControlsSummary, {
        state: new AutoTraderModel().state$.value,
      }),
    );
    assert.match(html, /Available capital[\s\S]*?Unavailable/);
    assert.match(html, /Daily notional limit[\s\S]*?Unavailable/);
    assert.doesNotMatch(html, /\$1,000/);
  });

  it('keeps master control and entry-only pause distinct and paper-only', () => {
    const html = renderToStaticMarkup(createElement(AutoTraderView));
    assert.match(html, /Paper execution/);
    assert.match(html, /Connecting/);
    assert.match(html, /Enable AutoTrader/);
    assert.match(html, /Entry pause unavailable/);
    assert.doesNotMatch(html, />LIVE</);
    assert.doesNotMatch(html, /Go live/);
    assert.doesNotMatch(html, /View learned policies|Learned exit policies/i);
  });

  it('shows source-backed readiness facts without inventing an aggregate ready state', () => {
    const state = {
      ...new AutoTraderModel().state$.value,
      loading: false,
      enabled: true,
      entriesPaused: false,
      auditHealthy: true,
      auditFailureLatched: false,
    };
    const html = renderToStaticMarkup(
      createElement(ReadinessSummary, { state }),
    );
    assert.match(html, /Overall readiness/);
    assert.match(html, /aggregate readiness result/);
    assert.match(html, /Master control[\s\S]*?Enabled/);
    assert.match(html, /New entries[\s\S]*?Allowed/);
    assert.match(html, /Audit safety[\s\S]*?No audit hold reported/);
    assert.doesNotMatch(html, /\bReady\b/);
  });

  it('reflows readiness facts for a narrow dashboard grid tile', () => {
    const styles = readFileSync(
      new URL('../styles/auto_trader_readiness.css', import.meta.url),
      'utf8',
    );
    assert.match(
      styles,
      /\.auto-trader-section\s*\{[^}]*container-name:\s*auto-trader-controls;[^}]*container-type:\s*inline-size;/s,
    );
    assert.match(
      styles,
      /@container auto-trader-controls \(max-width:\s*560px\)\s*\{[\s\S]*?\.auto-trader-readiness-card\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\);[\s\S]*?\.auto-trader-readiness-facts > div:last-child\s*\{[^}]*grid-column:\s*1 \/ -1;/,
    );
  });

  it('marks last-reported status as potentially stale after status refresh failure', () => {
    const state = {
      ...new AutoTraderModel().state$.value,
      loading: false,
      enabled: true,
      entriesPaused: true,
      autoTraderStatusLastSuccessAtMs: 100,
      autoTraderStatusRefreshError: 'status unavailable',
    };
    const html = renderToStaticMarkup(
      createElement(ReadinessSummary, { state }),
    );
    assert.match(html, /latest status refresh failed/i);
    assert.match(html, /Last reported Enabled/);
    assert.match(html, /Last reported Paused/);
  });
});
