import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import { AutoTraderModel } from '../models/AutoTraderModel';
import {
  projectLearningWidgetState,
  type EvidenceRequestsResponse,
} from '../models/AutoTraderLearningWidgetModel';
import type { LearningSummary } from '../models/AutoTraderOutcomesModel';
import { projectLearningEvidenceWidget } from '../models/LearningEvidenceWidgetModel';

let viteServer: ViteDevServer;
let LearningEvidenceView: typeof import('./LearningEvidenceWidget').LearningEvidenceView;
let EvidenceCoveragePanel: typeof import('./AutoTraderLearningWidget').EvidenceCoveragePanel;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/LearningEvidenceWidget.tsx',
  );
  LearningEvidenceView =
    module.LearningEvidenceView as typeof LearningEvidenceView;
  const learningModule = await viteServer.ssrLoadModule(
    '/src/views/AutoTraderLearningWidget.tsx',
  );
  EvidenceCoveragePanel =
    learningModule.EvidenceCoveragePanel as typeof EvidenceCoveragePanel;
});

after(async () => {
  await viteServer?.close();
});

function emptyEvidenceView() {
  const source = new AutoTraderModel().state$.value;
  return projectLearningEvidenceWidget(
    projectLearningWidgetState(source, null, undefined, false),
  );
}

function populatedEvidenceView(duplicateCohort = false) {
  const source = {
    ...new AutoTraderModel().state$.value,
    decisionParameters: {
      refreshed_at: 50_000,
      thresholds: [],
      contexts: [],
      strategy_profiles: [
        {
          symbol: 'BTC-USDT',
          strategy: 'live-momentum' as const,
          learning_samples: 0,
          realized_pnl: 0,
          parameters: [],
        },
        {
          symbol: 'ETH-USDT',
          strategy: 'live-momentum' as const,
          learning_samples: 0,
          realized_pnl: 0,
          parameters: [],
        },
      ],
      active_exit_policy: { stop_loss_percent: 1, take_profit_percent: 2 },
    },
  };
  const coverageCohort = {
    symbol: 'BTC-USDT',
    strategy: 'live-momentum',
    profile_id: 'profile-a',
    regime: 'trend',
    horizon: '5m',
    coverage_scope: 'symbol_strategy_profile_regime_horizon',
    coverage_status: 'stale',
    gap_reason: 'Effective sample size remains below evaluator requirement',
    sample_count: 12,
    effective_sample_size: 4.5,
    last_sample_timestamp_ms: 30_000,
    last_sample_age_ms: 30_000,
    regime_horizon_coverage: 'available',
  };
  const evidence: EvidenceRequestsResponse = {
    as_of_ms: 60_000,
    total_count: 1,
    omitted_count: 0,
    total_coverage_cohorts: duplicateCohort ? 2 : 1,
    omitted_coverage_cohorts: 0,
    requests: [
      {
        request: {
          symbol: 'BTC-USDT',
          strategy: 'live-momentum',
          profile_id: 'profile-a',
          regime: 'trend',
          horizon: '5m',
          status: 'completed',
          attempts: 2,
          created_at_ms: 10_000,
          updated_at_ms: 55_000,
          next_attempt_at_ms: 0,
          reason: 'Collect additional paired Scout evidence',
        },
        as_of_ms: 60_000,
        coverage_scope: 'symbol_strategy_profile_regime_horizon',
        coverage_status: 'stale',
        gap_reason: 'Effective sample size remains below evaluator requirement',
        sample_count: 12,
        effective_sample_size: 4.5,
        last_sample_timestamp_ms: 30_000,
        last_sample_age_ms: 30_000,
        regime_horizon_coverage: 'available',
      },
    ],
    coverage_cohorts: duplicateCohort
      ? [coverageCohort, { ...coverageCohort }]
      : [coverageCohort],
  };
  const summary: LearningSummary[] = [
    {
      strategy: 'live-momentum',
      learning_samples: 99,
      scout_outcome_samples: 12,
      scout_positive_rate: 0.6,
      scout_average_net_return_percent: 0.3,
      active_profile_trade_samples: 2,
      active_profile_average_net_return_percent: 0.1,
      other_profile_trade_samples: 1,
      other_profile_average_net_return_percent: -0.2,
    },
  ];
  return projectLearningEvidenceWidget(
    projectLearningWidgetState(
      source,
      summary,
      undefined,
      false,
      [],
      undefined,
      evidence,
    ),
  );
}

describe('LearningEvidenceView', () => {
  it('renders authoritative request state totals alongside bounded details', () => {
    const view = populatedEvidenceView();
    view.requestTotal = 105;
    view.omittedRequests = 104;
    view.requestStates = [
      { status: 'pending', count: 104 },
      { status: 'dispatched', count: 1 },
    ];
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'activity' }),
    );
    assert.match(html, /105 total · 104 omitted/);
    assert.match(html, /Queued/);
    assert.match(html, />104</);
    assert.match(html, /Dispatched; worker completion not reported/);
    assert.match(html, />1</);
  });

  it('renders duplicate identical coverage cohorts without React key collisions or dropping rows', () => {
    const view = populatedEvidenceView(true);
    assert.equal(view.cohorts?.length, 2);
    assert.notEqual(view.cohorts?.[0]?.id, view.cohorts?.[1]?.id);
    const errors: string[] = [];
    const originalError = console.error;
    console.error = (...args: unknown[]) =>
      errors.push(args.map(String).join(' '));
    try {
      const html = renderToStaticMarkup(
        createElement(LearningEvidenceView, { view, tab: 'evidence' }),
      );
      assert.equal(
        (html.match(/<strong>BTC-USDT · live-momentum<\/strong>/g) ?? [])
          .length,
        2,
      );
    } finally {
      console.error = originalError;
    }
    assert.doesNotMatch(errors.join('\n'), /same key|unique "key" prop/i);
  });

  it('keeps repeated acquisition cohort rows keyed by their source creation timestamp', () => {
    const shared = {
      symbol: 'BTC-USDT',
      strategy: 'live-momentum',
      profile_id: 'profile-a',
      regime: 'trend',
      horizon: '5m',
      status: 'pending',
      attempts: 1,
      updated_at_ms: 2_000,
      next_attempt_at_ms: 0,
      reason: null,
    };
    const response: EvidenceRequestsResponse = {
      as_of_ms: 3_000,
      total_count: 2,
      omitted_count: 0,
      total_coverage_cohorts: 0,
      omitted_coverage_cohorts: 0,
      coverage_cohorts: [],
      requests: [
        {
          request: { ...shared, created_at_ms: 1_000 },
          as_of_ms: 3_000,
          coverage_scope: 'symbol_strategy_profile_regime_horizon',
          coverage_status: 'missing',
          gap_reason: null,
          sample_count: 0,
          effective_sample_size: 0,
          last_sample_timestamp_ms: null,
          last_sample_age_ms: null,
          regime_horizon_coverage: 'measured',
        },
        {
          request: { ...shared, created_at_ms: 1_500 },
          as_of_ms: 3_000,
          coverage_scope: 'symbol_strategy_profile_regime_horizon',
          coverage_status: 'stale',
          gap_reason: null,
          sample_count: 0,
          effective_sample_size: 0,
          last_sample_timestamp_ms: null,
          last_sample_age_ms: null,
          regime_horizon_coverage: 'measured',
        },
      ],
    };
    const errors: string[] = [];
    const originalError = console.error;
    console.error = (...args: unknown[]) =>
      errors.push(args.map(String).join(' '));
    try {
      const html = renderToStaticMarkup(
        createElement(EvidenceCoveragePanel, { response }),
      );
      assert.equal((html.match(/BTC-USDT · live-momentum/g) ?? []).length, 2);
    } finally {
      console.error = originalError;
    }
    assert.doesNotMatch(errors.join('\n'), /same key|unique "key" prop/i);
  });

  it('renders missing contracts as unavailable rather than zero', () => {
    const view = emptyEvidenceView();
    assert.equal(view.profilesMonitored, null);
    assert.equal(view.strategiesMonitored, null);
    assert.equal(view.evidenceGaps, null);
    assert.equal(view.requestTotal, null);
    assert.equal(view.cohorts, null);
    assert.equal(view.requestStates, null);
    assert.equal(view.scoutEvidence, null);
    assert.equal(view.actualTradeEvidence, null);

    const evidenceMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'evidence' }),
    );
    const promotionMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'promotion' }),
    );
    assert.match(
      evidenceMarkup,
      /Sample counts and eligibility are not assumed to be zero/,
    );
    assert.match(promotionMarkup, /Promotion status unavailable/);
    assert.doesNotMatch(promotionMarkup, /Actual promotion count: 0/);
  });

  it('separates evidence, activity, history and unavailable promotion views', () => {
    const view = populatedEvidenceView();
    assert.equal(view.profilesMonitored, 2);
    assert.equal(view.strategiesMonitored, 1);
    assert.equal(view.evidenceGaps, 1);
    assert.equal(view.requestStates?.[0]?.status, 'completed');
    assert.equal(view.cohorts?.[0]?.rawSamples, 12);
    assert.equal(view.cohorts?.[0]?.effectiveSamples, 4.5);
    assert.equal(view.scoutEvidence?.[0]?.samples, 12);
    assert.equal(view.actualTradeEvidence?.[0]?.activeSamples, 2);
    assert.equal(view.actualTradeEvidence?.[0]?.otherSamples, 1);

    const evidenceMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'evidence' }),
    );
    const activityMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'activity' }),
    );
    const historyMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'history' }),
    );
    const promotionMarkup = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'promotion' }),
    );
    assert.match(activityMarkup, /Completed; evidence acceptance is separate/);
    assert.match(evidenceMarkup, /Raw N/);
    assert.match(evidenceMarkup, /Effective N/);
    assert.match(evidenceMarkup, /Profile-linked trade samples[\s\S]*?3/);
    assert.match(evidenceMarkup, /Reported coverage gap rows[\s\S]*?1/);
    assert.match(evidenceMarkup, /Strict ready[\s\S]*?Unavailable/);
    assert.match(evidenceMarkup, /Effective gain \/ 24h[\s\S]*?Unavailable/);
    assert.match(historyMarkup, /Reported outcomes/);
    assert.match(historyMarkup, /12/);
    assert.match(
      historyMarkup,
      /aria-label="Profile-linked actual trade outcome summaries"/i,
    );
    assert.match(historyMarkup, /not accepted independent gain/);
    assert.doesNotMatch(historyMarkup, /99 Scout outcomes/);
    assert.match(promotionMarkup, /Promotion status unavailable/);
  });

  it('marks returned gap-row counts as partial when coverage rows were omitted', () => {
    const view = populatedEvidenceView();
    view.omittedCohorts = 4;
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, { view, tab: 'evidence' }),
    );
    assert.match(
      html,
      /Returned cohort rows only; some coverage rows were omitted/,
    );
    assert.doesNotMatch(
      html,
      /data-tone="positive"><dt[^>]*>Reported coverage gap rows/,
    );
  });
});
