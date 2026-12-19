import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import { AutoTraderScoutModel } from '../models/AutoTraderScoutModel';

let viteServer: ViteDevServer;
let ScoutOutcomesPanel: typeof import('./ScoutOutcomesWidget').ScoutOutcomesPanel;
let ScoutOutcomeEvidence: typeof import('./ScoutOutcomesWidget').ScoutOutcomeEvidence;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/ScoutOutcomesWidget.tsx',
  );
  ScoutOutcomesPanel = module.ScoutOutcomesPanel as typeof ScoutOutcomesPanel;
  ScoutOutcomeEvidence =
    module.ScoutOutcomeEvidence as typeof ScoutOutcomeEvidence;
});

after(async () => {
  await viteServer?.close();
});

describe('Scout outcomes widget', () => {
  it('shows only source-backed outcome status and avoids bootstrap zero counts', () => {
    const model = new AutoTraderScoutModel();
    const html = renderToStaticMarkup(
      createElement(ScoutOutcomesPanel, { model, state: model.state$.value }),
    );
    assert.doesNotMatch(html, /Candidate funnel:/);
    assert.doesNotMatch(html, /decision gate\/check trace/i);
    assert.doesNotMatch(html, /Outcome rows[\s\S]*?0/);
  });

  it('renders existing Scout outcome, coverage and pagination evidence', () => {
    const model = new AutoTraderScoutModel();
    const base = model.state$.value;
    const state = {
      ...base,
      loading: false,
      updatedAt: 1_800_000_000_000,
      summary: {
        ...base.summary,
        live: { ...base.summary.live, total: 1, open: 0, resolved: 1, wins: 1 },
      },
      rows: [
        {
          decisionId: 'outcome-1',
          symbol: 'BTC-USDT',
          strategy: 'momentum',
          source: 'Scout' as const,
          exitScenario: 'strategy' as const,
          direction: 'bullish' as const,
          strength: 0.8,
          openedAt: 1_799_999_000_000,
          closedAt: 1_800_000_000_000,
          takerFeeRate: 0.001,
          status: 'Won' as const,
          netReturnPercent: 0.25,
          horizonMarkouts: {
            '1m': {
              netReturnPercent: 0.25,
              bestFavorablePercent: 0.4,
              worstAdversePercent: -0.1,
              scoutPathEvidence: { status: 'incomplete' },
            },
          },
        },
      ],
      totalRows: 1,
      pageCount: 1,
      pageNumber: 1,
      coverage: {
        complete: false,
        status: 'partial',
        respondedWorkers: 1,
        targetWorkers: 2,
        failedWorkers: 1,
      },
      hasPrevious: false,
      hasNext: false,
    };
    const html = renderToStaticMarkup(
      createElement(ScoutOutcomesPanel, { model, state }),
    );
    assert.match(html, /BTC-USDT · momentum/);
    assert.match(html, /Won/);
    assert.match(html, /up to 100 rows per worker/);
    assert.match(html, /summary counts cover the full retained Scout history/);
    assert.match(html, /Worker coverage: partial · 1 \/ 2 workers responded/);
    assert.match(html, /0\.25%/);
    assert.match(html, /disabled=""[^>]*>Previous/);
    const evidenceHtml = renderToStaticMarkup(
      createElement(ScoutOutcomeEvidence, { row: state.rows[0]! }),
    );
    assert.match(evidenceHtml, /scout horizon markouts/i);
    assert.match(evidenceHtml, /incomplete/);
  });
});
