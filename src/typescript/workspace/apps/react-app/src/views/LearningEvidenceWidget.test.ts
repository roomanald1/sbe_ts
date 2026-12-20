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
import {
  LearningEvidenceWidgetModel,
  projectLearningEvidenceWidget,
} from '../models/LearningEvidenceWidgetModel';

let viteServer: ViteDevServer;
let LearningEvidenceView: typeof import('./LearningEvidenceWidget').LearningEvidenceView;
let TradeCandleInspector: typeof import('./TradeCandleInspector').TradeCandleInspector;
let tradeOutcomeCandleInterval: typeof import('./TradeCandleInspector').tradeOutcomeCandleInterval;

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
  const candleInspector = await viteServer.ssrLoadModule(
    '/src/views/TradeCandleInspector.tsx',
  );
  TradeCandleInspector =
    candleInspector.TradeCandleInspector as typeof TradeCandleInspector;
  tradeOutcomeCandleInterval =
    candleInspector.tradeOutcomeCandleInterval as typeof tradeOutcomeCandleInterval;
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
  it('keeps opportunity candle inspection unavailable when the source has no exact event timestamp', () => {
    const markup = renderToStaticMarkup(
      createElement(TradeCandleInspector, {
        sourceLabel: 'Opportunity decision',
        outcome: {
          rowId: 'cycle-1:decision-1',
          decisionId: 'decision-1',
          symbol: 'BTC-USDT',
        },
      }),
    );
    assert.match(markup, /Decision-time candles unavailable/);
    assert.match(markup, /cycle-1:decision-1/);
    assert.match(markup, /decision-1/);
    assert.doesNotMatch(markup, /<svg/);
  });

  it('renders combined excursion view with exchange candles and separate authoritative trade markers', () => {
    const markup = renderToStaticMarkup(
      createElement(TradeCandleInspector, {
        initialView: 'combined',
        sourceLabel: 'Trade excursion',
        outcome: {
          rowId: 'trade-row-1',
          tradeId: 'trade-1',
          symbol: 'BTC-USDT',
          openedAt: 1_000,
          closedAt: 2_000,
          observationEndAt: 3_000,
          entryPrice: 100,
          exitPrice: 100.4,
          originalMfeAtMs: 1_500,
          originalMfePrice: 101,
          originalMfePercent: 1,
          originalMaeAtMs: 1_700,
          originalMaePrice: 99,
          originalMaePercent: -1,
          extendedMfeAtMs: 2_500,
          extendedMfePrice: 101.2,
          extendedMfePercent: 1.2,
          extendedMaePercent: -0.8,
          evidenceStatusLabel: 'interrupted · process_restart_interrupted',
        },
      }),
    );
    assert.match(markup, /Trade \+ observation/);
    assert.match(
      markup,
      /Combined entry-to-exit and extended-observation timeline/,
    );
    assert.match(markup, /Exchange OHLCV is market context only/);
    assert.match(markup, /Observation evidence: interrupted/);
    assert.match(markup, /candlestick chart/);
    assert.match(markup, /Original MFE/);
    assert.match(markup, /1\.000%/);
    assert.match(markup, /Extended MAE/);
    assert.doesNotMatch(markup, /continuousPricePath|quote path samples/);
  });

  it('shows authoritative excursion metrics without inventing extrema coordinates when timestamps are unavailable', () => {
    const markup = renderToStaticMarkup(
      createElement(TradeCandleInspector, {
        initialView: 'combined',
        outcome: {
          rowId: 'open-trade-1',
          tradeId: 'trade-1',
          symbol: 'BTC-USDT',
          openedAt: 1_000,
          entryPrice: 100,
          originalMfePercent: 1.25,
          originalMaePercent: -0.45,
        },
      }),
    );
    assert.match(markup, /1\.250% · exact timestamp unavailable/);
    assert.match(markup, /-0\.450% · exact timestamp unavailable/);
    assert.doesNotMatch(markup, /data-inspection-event="originalMfe"/);
  });

  it('selects a candle interval that covers the trade lifetime within the exchange page limit', () => {
    assert.equal(tradeOutcomeCandleInterval(20 * 86_400_000), '1h');
    assert.equal(tradeOutcomeCandleInterval(366 * 86_400_000), '1d');
  });

  it('offers sample-time candles for timestamped Learning cohorts without changing aggregate claims', () => {
    const markup = renderToStaticMarkup(
      createElement(LearningEvidenceView, {
        view: populatedEvidenceView(),
        tab: 'evidence',
      }),
    );
    assert.match(markup, /Inspect sample-time candles/);
    assert.match(markup, /<th>Last sample<\/th>/);
    assert.doesNotMatch(markup, /<svg/);
  });

  it('keeps legacy activity requests out of the compact Learning widget', () => {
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
    assert.match(html, /Evidence requests[\s\S]*?105/);
    assert.match(html, /Omitted requests[\s\S]*?104/);
    assert.match(html, /Evidence coverage by profile/);
    assert.doesNotMatch(html, /Learning request activity/);
    assert.doesNotMatch(html, /Dispatched; worker completion not reported/);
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
    assert.match(promotionMarkup, /Promotion lifecycle/);
    assert.match(promotionMarkup, /Promotion request/);
    assert.match(promotionMarkup, /Promotion activation unavailable/);
    assert.match(
      promotionMarkup,
      /No readiness, approval, or activation is inferred/,
    );
    assert.doesNotMatch(promotionMarkup, /Actual promotion count: 0/);
  });

  it('keeps Learning compact to evidence and promotion states', () => {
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
    assert.match(activityMarkup, /Evidence coverage by profile/);
    assert.doesNotMatch(
      activityMarkup,
      /Completed; evidence acceptance is separate/,
    );
    assert.match(evidenceMarkup, /Raw N/);
    assert.match(evidenceMarkup, /Effective N/);
    assert.match(evidenceMarkup, /Profile-linked trade samples[\s\S]*?3/);
    assert.match(evidenceMarkup, /Reported coverage gap rows[\s\S]*?1/);
    assert.doesNotMatch(evidenceMarkup, /Strict ready/);
    assert.doesNotMatch(evidenceMarkup, /Effective gain \/ 24h/);
    assert.match(historyMarkup, /Evidence coverage by profile/);
    assert.match(promotionMarkup, /Promotion lifecycle/);
    assert.match(promotionMarkup, /Progress unavailable/);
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

  it('does not display fallback Learning control defaults as backend state', () => {
    const view = emptyEvidenceView();
    const controlState = new AutoTraderModel().state$.value;
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, {
        view,
        controlState,
      }),
    );
    assert.match(html, /Learning control state unavailable/);
    assert.match(html, /No default state is inferred/);
    assert.doesNotMatch(html, /Backend-reported Learning[\s\S]*?Disabled/);
    assert.doesNotMatch(html, /Enable Learning/);
  });

  it('shows only complete backend Learning controls and model-owned confirmation state', () => {
    const view = emptyEvidenceView();
    const widgetModel = new LearningEvidenceWidgetModel();
    const widgetState = {
      ...widgetModel.state$.value,
      pendingControlChange: { observationOnly: false },
    };
    const controlState = {
      ...new AutoTraderModel().state$.value,
      learningControlAvailable: true,
      learningEnabled: true,
      learningObservationOnly: true,
      promotionApprovalMode: 'automatic' as const,
      loading: false,
    };
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, {
        view,
        state: widgetState,
        controlState,
        onSetPendingControlChange: () => undefined,
      }),
    );
    assert.match(html, /Backend-reported Learning[\s\S]*?Enabled/);
    assert.match(html, /Policy application[\s\S]*?Observation only/);
    assert.match(
      html,
      /Promotion approval[\s\S]*?Automatic · backend-reported/,
    );
    assert.match(html, /requested, acknowledged,[\s\S]*?effective transitions/);
    assert.match(html, /Disable Learning/);
    assert.match(html, /current automatic promotion approval remains enabled/i);
    assert.doesNotMatch(html, /Enable automatic promotion/);
  });

  it('shows real evidence counts and blockers without treating them as promotion eligibility', () => {
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, {
        view: populatedEvidenceView(),
        tab: 'promotion',
      }),
    );

    assert.match(html, /Coverage evidence reported/);
    assert.match(html, /1 returned coverage cohorts · 1 reported gap rows/);
    assert.match(
      html,
      /Promotion thresholds and pass\/fail results are not exposed/,
    );
    assert.match(html, /No per-profile promotion request records are exposed/);
    assert.match(
      html,
      /Effective sample size remains below evaluator requirement/,
    );
    assert.match(html, /Review evidence and blockers/);
    assert.doesNotMatch(
      html,
      /Ready for promotion|Eligible for promotion|\d+%/i,
    );
  });

  it('labels the approval setting as configuration, not an approved promotion', () => {
    const controlState = {
      ...new AutoTraderModel().state$.value,
      learningControlAvailable: true,
      learningEnabled: true,
      learningObservationOnly: true,
      promotionApprovalMode: 'manual' as const,
    };
    const html = renderToStaticMarkup(
      createElement(LearningEvidenceView, {
        view: emptyEvidenceView(),
        tab: 'promotion',
        controlState,
      }),
    );

    assert.match(html, /Observation only/);
    assert.match(html, /Manual approval mode configured/);
    assert.match(
      html,
      /Per-promotion decision, approver, and approval timestamp are not reported/,
    );
    assert.match(html, /Promotion activation unavailable/);
    assert.doesNotMatch(html, /Approved by|Activated profile v\d+/);
  });
});
