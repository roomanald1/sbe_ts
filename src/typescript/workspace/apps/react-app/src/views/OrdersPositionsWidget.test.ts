import { after, before, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer, type ViteDevServer } from 'vite';
import type { AutoTraderOutcome } from '../models/AutoTraderOutcomesModel';
import type { OrdersPositionsState } from '../models/OrdersPositionsWidgetModel';
import {
  projectOpenPositionBreakevenMove,
  projectOpenPositionPnlMarkers,
  projectPositionStructureOverlay,
  projectScoutOutcomes,
} from '../models/OrdersPositionsWidgetModel';

let viteServer: ViteDevServer;
let Panel: typeof import('./OrdersPositionsWidget').OrdersPositionsPanel;
let ClosedTradeStructureEvidence: typeof import('./OrdersPositionsWidget').ClosedTradeStructureEvidence;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/OrdersPositionsWidget.tsx',
  );
  Panel = module.OrdersPositionsPanel as typeof Panel;
  ClosedTradeStructureEvidence =
    module.ClosedTradeStructureEvidence as typeof ClosedTradeStructureEvidence;
});
after(async () => {
  await viteServer?.close();
});

const emptyState: OrdersPositionsState = {
  population: 'autotrader',
  loading: false,
  pmAvailable: false,
  outcomesLoading: false,
  operationalSummary: null,
  positions: [],
  closedPositions: [],
  scoutRows: [],
  scoutProjection: projectScoutOutcomes([]),
  scoutSource: 'all',
  scoutStatus: 'open',
  scoutPage: 0,
  scoutPageSize: 50,
  scoutPageCount: 0,
  scoutTotalRows: 0,
  scoutHasPrevious: false,
  scoutHasNext: false,
  scoutWorkerErrors: [],
  scoutWorkerTimings: [],
  scoutLoading: false,
  scoutUpdatedAtMs: null,
  scoutCounts: { open: 0, completed: 0 },
  scoutOpenByStrategy: [],
  activityOrders: [],
  history: {
    orders: [],
    barrierOrders: [],
    activeOrders: [],
    activeBarrierOrders: [],
    terminalPaths: [],
    hasMoreOrders: null,
    hasMoreBarrierOrders: null,
    nextOrdersCursor: null,
    nextBarrierOrdersCursor: null,
    executionPathsTruncated: null,
  },
  fetchedAtMs: null,
};

function position(
  overrides: Partial<AutoTraderOutcome> = {},
): AutoTraderOutcome {
  return {
    rowId: 'open:BTC-USDT:trend',
    status: 'Open',
    decisionId: 'decision-1',
    symbol: 'BTC-USDT',
    side: 'buy',
    openedAt: 1_000,
    decisionAt: 1_000,
    quantity: 1,
    signedQuantity: 1,
    entryPrice: 100,
    pnl: 0,
    entryFees: 0,
    estimatedExitFeeRate: 0,
    estimatedExitSlippageBps: 0,
    pnlQuoteCurrency: 'USDT',
    strategy: 'trend-50-200',
    direction: 'bullish',
    strength: null,
    scout: false,
    source: 'unknown',
    components: {},
    ...overrides,
  };
}

function render(
  state: OrdersPositionsState,
  initialTab?: 'positions' | 'active' | 'protection' | 'history' | 'closed',
) {
  return renderToStaticMarkup(
    createElement(Panel, { state, nowMs: 2_000, initialTab }),
  );
}

describe('OrdersPositionsPanel compact operator redesign', () => {
  it('renders exact order identity details in the active-order columns', () => {
    const html = render(
      {
        ...emptyState,
        history: {
          ...emptyState.history,
          activeOrders: [
            {
              id: 'order-1',
              symbol: 'ADA-USDT',
              status: 'resting',
              timestamp: 1_000,
            },
          ],
        },
        activityOrders: [
          {
            timestamp: 1_000,
            symbol: 'ADA-USDT',
            execution_order_id: 'order-1',
            side: 'buy',
            order_type: 'PostOnlyLimit',
            submitted_limit_price: 0.42,
            quantity: 12.5,
            filled_quantity: 2.5,
            status: 'resting',
          },
        ],
      },
      'active',
    );

    assert.match(html, /ADA-USDT[\s\S]*?BUY/);
    assert.match(html, /PostOnlyLimit/);
    assert.match(html, />0\.42</);
    assert.match(html, /2\.5 \/ 12\.5/);
    assert.match(html, /resting/);
  });

  it('labels persisted structure markers with decision-time lifecycle and hindsight provenance', () => {
    const html = renderToStaticMarkup(
      createElement(ClosedTradeStructureEvidence, {
        overlay: {
          status: 'known',
          lifecycle: 'confirmed',
          hindsight: 'not_provided',
          basis: 'decision_time',
          policyReferenceStatus: 'known',
          geometryStatus: 'complete',
          direction: 'bearish',
          timeframe: '1m',
          attribution: {
            schemaVersion: 'structure_attribution:v1',
            catalogueId: 'REV-SFP',
            detectorId: 'REV-SFP:v1',
            detectorVersion: 'REV-SFP:v1',
            variantId: 'sweep-reclaim',
            parametersSha256: `sha256:${'a'.repeat(64)}`,
            opportunityClusterId: 'cluster-9',
          },
          policyReference: { policyId: 'policy-1', policyVersion: 3 },
          points: [
            { timestamp: 900, price: 95, role: 'sweep extreme' },
            { timestamp: 950, price: 90, role: 'target' },
          ],
          decisionAtMs: 1_000,
          occurrenceTimeMs: 900,
          confirmedAtMs: 950,
          expiryAtMs: 2_000,
        },
      }),
    );
    assert.match(
      html,
      /Structure evidence known; bearish \/ 1m; geometry complete at decision time/,
    );
    assert.match(html, /setup provenance, not a fill/);
    assert.match(html, /Lifecycle confirmed, hindsight not_provided/);
    assert.match(html, /Policy policy-1 v3 \(known\)/);
    assert.match(html, /Catalogue REV-SFP/);
    assert.match(html, /detector version REV-SFP:v1/);
    assert.match(html, /variant sweep-reclaim/);
    assert.match(html, /opportunity cluster-9/);
    assert.match(html, /parameters SHA-256 sha256:a{64}/);
    assert.match(html, /Occurred 1970-01-01T00:00:00.900Z/);
    assert.match(html, /detected unavailable/);
    assert.match(html, /confirmed 1970-01-01T00:00:00.950Z/);
    assert.match(html, /expiry 1970-01-01T00:00:02.000Z/);
    assert.match(html, /decision 1970-01-01T00:00:01.000Z/);
  });

  it('renders source-measured harmonic metrics as decision-time provenance, not chart geometry', () => {
    const html = renderToStaticMarkup(
      createElement(ClosedTradeStructureEvidence, {
        overlay: {
          status: 'known',
          lifecycle: 'confirmed',
          hindsight: 'not_provided',
          basis: 'decision_time',
          policyReferenceStatus: 'known',
          geometryStatus: 'complete',
          attribution: {
            detectorId: 'HARM-ABCD:v1',
            catalogueId: 'HARM-ABCD',
          },
          points: [],
          harmonicEvidence: {
            measuredRatios: [{ name: 'cd_ab', value: 1.02 }],
            ratioResiduals: [{ name: 'cd_ab_to_equal_leg', value: 0.02 }],
            completionZone: { lower: 84.5, upper: 86.25, atr: 0.35 },
          },
        },
      }),
    );
    assert.match(
      html,
      /Harmonic measurements \(source-confirmed by decision\)/,
    );
    assert.match(html, /ratios cd_ab 1\.020/);
    assert.match(html, /residuals cd_ab_to_equal_leg 0\.020/);
    assert.match(html, /candidate completion zone 84\.5–86\.25 \(0\.35 ATR\)/);
    assert.doesNotMatch(html, /harmonic.*pivot line/i);
  });

  it('renders missing structure provenance as unavailable without drawing geometry', () => {
    const html = renderToStaticMarkup(
      createElement(ClosedTradeStructureEvidence, {
        overlay: {
          status: 'unknown',
          lifecycle: 'unknown',
          hindsight: 'not_provided',
          basis: 'decision_time',
          policyReferenceStatus: 'unknown',
          geometryStatus: 'unavailable',
          points: [],
        },
      }),
    );
    assert.match(
      html,
      /Structure evidence unknown; direction unavailable \/ timeframe unavailable; geometry unavailable at decision time/,
    );
    assert.match(html, /Structure attribution is partial or unavailable/);
    assert.doesNotMatch(html, /causal pivot points shown/);
    assert.doesNotMatch(html, /invalidation anchor|pivot \d+|sweep extreme/);
  });

  it('labels a post-decision invalidation separately from the decision-time state', () => {
    const html = renderToStaticMarkup(
      createElement(ClosedTradeStructureEvidence, {
        overlay: {
          status: 'known',
          lifecycle: 'confirmed',
          subsequentLifecycle: { state: 'invalidated', atMs: 1_500 },
          hindsight: 'not_provided',
          basis: 'decision_time',
          policyReferenceStatus: 'unknown',
          geometryStatus: 'complete',
          points: [],
          decisionAtMs: 1_000,
          invalidatedAtMs: 1_500,
        },
      }),
    );
    assert.match(html, /Lifecycle confirmed, hindsight not_provided/);
    assert.match(html, /Later source lifecycle invalidated at/);
    assert.match(html, /invalidated 1970-01-01T00:00:01.500Z/);
  });

  it('projects only pivots confirmed by entry and marks expired source geometry stale', () => {
    const sourced = position({
      openedAt: 1_000,
      structureAttribution: {
        schemaVersion: 'structure_attribution:v1',
        catalogueId: 'CLASS-DOUBLE',
        detectorId: 'CLASS-DOUBLE:v1',
        detectorVersion: 'CLASS-DOUBLE:v1',
        variantId: 'default',
        parametersSha256: `sha256:${'a'.repeat(64)}`,
        opportunityClusterId: 'op1-0123456789abcdef0123456789abcdef',
        armRole: 'context',
        context: {
          timeframe: '60000ms',
          direction: 'bearish',
          occurred_at_ms: 100,
          detected_at_ms: 700,
          confirmed_at_ms: 950,
          expiry_at_ms: 2_000,
          target_level: 80,
          structure_pattern_geometry: {
            detector_id: 'CLASS-DOUBLE:v1',
            observed_at_ms: 950,
            pivots: [
              [100, 90],
              [200, 95],
              [300, 88],
              [400, 96],
            ],
            pivot_detection_at_ms: [500, 600, 700, 800],
            pivot_confirmation_at_ms: [600, 650, 750, 850],
            invalidation_anchor_index: 3,
            invalidation_level: 96,
            target_level: 80,
            occurred_at_ms: 100,
            detected_at_ms: 700,
            confirmed_at_ms: 950,
            expiry_at_ms: 2_000,
          },
        },
      },
    });
    const overlay = projectPositionStructureOverlay(sourced);
    assert.equal(overlay?.status, 'known');
    assert.equal(overlay?.basis, 'decision_time');
    assert.equal(overlay?.geometryStatus, 'complete');
    assert.deepEqual(
      overlay?.points.map(({ role }) => role),
      [
        'pivot 1',
        'pivot 2',
        'pivot 3',
        'invalidation anchor',
        'invalidation level',
        'target',
      ],
    );
    assert.equal(overlay?.points[3].timestamp, 400);
    assert.equal(overlay?.confirmedAtMs, 950);
    assert.equal(overlay?.direction, 'bearish');
    assert.equal(overlay?.timeframe, '60000ms');
    assert.equal(overlay?.hindsight, 'not_provided');

    const laterFormation = projectPositionStructureOverlay({
      ...sourced,
      structureAttribution: {
        ...sourced.structureAttribution!,
        context: {
          ...sourced.structureAttribution!.context!,
          confirmed_at_ms: 1_100,
          structure_pattern_geometry: {
            ...sourced.structureAttribution!.context!
              .structure_pattern_geometry!,
            confirmed_at_ms: 1_100,
          },
        },
      },
    });
    assert.equal(laterFormation?.status, 'unknown');
    assert.equal(laterFormation?.geometryStatus, 'unavailable');
    assert.deepEqual(laterFormation?.points, []);

    const stale = projectPositionStructureOverlay({
      ...sourced,
      structureAttribution: {
        ...sourced.structureAttribution!,
        context: {
          ...sourced.structureAttribution!.context!,
          expiry_at_ms: 999,
          structure_pattern_geometry: {
            ...sourced.structureAttribution!.context!
              .structure_pattern_geometry!,
            expiry_at_ms: 999,
          },
        },
      },
    });
    assert.equal(stale?.status, 'stale');
    assert.equal(stale?.lifecycle, 'expired');
    assert.equal(stale?.geometryStatus, 'unavailable');
    assert.deepEqual(stale?.points, []);

    const unknown = projectPositionStructureOverlay(position());
    assert.equal(unknown?.status, 'unknown');
    assert.equal(unknown?.geometryStatus, 'unavailable');
    assert.deepEqual(unknown?.points, []);
  });

  it('hides confirmation after decision but before first fill and fails closed without decision time', () => {
    const sourced = position({
      decisionAt: 1_000,
      openedAt: 1_200,
      structureAttribution: {
        schemaVersion: 'structure_attribution:v1',
        catalogueId: 'REV-SFP',
        detectorId: 'REV-SFP:v1',
        detectorVersion: 'REV-SFP:v1',
        variantId: 'sweep-reclaim',
        parametersSha256: `sha256:${'a'.repeat(64)}`,
        opportunityClusterId: 'cluster-9',
        armRole: 'primary',
        context: {
          occurred_at_ms: 900,
          confirmed_at_ms: 1_100,
          direction: 'bullish',
          timeframe: '1m',
          structure_pattern_geometry: {
            pivots: [[950, 90]],
            pivot_detection_at_ms: [1_050],
            pivot_confirmation_at_ms: [1_100],
            confirmed_at_ms: 1_100,
          },
        },
      },
    });
    const overlay = projectPositionStructureOverlay(sourced);
    assert.equal(overlay?.status, 'unknown');
    assert.equal(overlay?.geometryStatus, 'unavailable');
    assert.deepEqual(overlay?.points, []);
    const missingDecision = projectPositionStructureOverlay(
      position({ ...sourced, decisionAt: undefined }),
    );
    assert.equal(missingDecision?.status, 'unknown');
    assert.equal(missingDecision?.geometryStatus, 'unavailable');
    assert.deepEqual(missingDecision?.points, []);
  });

  it('keeps the panel body as the only table scrollport so expanded details preserve sticky headers', () => {
    const styles = readFileSync(
      new URL('../styles/autotrader.css', import.meta.url),
      'utf8',
    );
    const tableScrollRule = styles.match(
      /\.orders-positions-redesign \.operator-compact-table-scroll\s*\{([^}]*)\}/s,
    )?.[1];

    assert.ok(tableScrollRule);
    assert.doesNotMatch(tableScrollRule, /overflow\s*:/);
    assert.doesNotMatch(tableScrollRule, /overflow-[xy]\s*:/);
  });

  it('uses readable V36 summary cards and a compact two-column layout', () => {
    const styles = readFileSync(
      new URL('../styles/autotrader.css', import.meta.url),
      'utf8',
    );
    assert.match(
      styles,
      /\.orders-positions-redesign \.operator-metric\s*\{[^}]*min-height:\s*76px;[^}]*border-radius:\s*8px;/s,
    );
    assert.match(
      styles,
      /@container orders-positions \(max-width: 560px\)\s*\{[\s\S]*?\.orders-positions-redesign \.operator-metrics,[\s\S]*?grid-template-columns:\s*repeat\(2, minmax\(0, 1fr\)\)/,
    );
    assert.match(
      styles,
      /\.orders-positions-redesign \.operator-tabs__item\s*\{[^}]*min-height:\s*38px;/s,
    );
  });

  it('shows the compact summary, open/closed navigation and explicit empty state', () => {
    const html = render({
      ...emptyState,
      pmAvailable: true,
      fetchedAtMs: 1_000,
    });
    assert.doesNotMatch(html, /operator-panel__header|operator-panel__title/);
    assert.match(html, /<h1>Orders &amp; Positions<\/h1>/);
    assert.doesNotMatch(html, /Paper ledger ·/);
    assert.match(html, /Orders and positions summary/);
    assert.match(html, /No open positions reported/);
    assert.doesNotMatch(html, /Gross \/ net unrealised P&amp;L/);
  });

  it('does not present unavailable position evidence as confirmed zero activity', () => {
    const html = render({
      ...emptyState,
      outcomesError: 'AutoTrader positions unavailable',
    });
    assert.match(html, /Positions unavailable · latest refresh failed/);
    assert.match(
      html,
      /Position data unavailable; an empty result is not confirmed/,
    );
    assert.match(html, /Unavailable/);
    assert.doesNotMatch(html, /No open positions reported/);
  });

  it('isolates Scout lifecycle rows and summaries from PM and AutoTrader fields', () => {
    const scoutRows = [
      {
        decisionId: 'scout-open',
        symbol: 'SCOUT-OPEN',
        strategy: 'scout-a',
        source: 'Scout' as const,
        exitScenario: 'tight' as const,
        direction: 'bullish' as const,
        strength: 1,
        openedAt: 1_000,
        durationLabel: '2h 3m',
        durationMs: 7_380_000,
        status: 'Open' as const,
        simulated: true,
        takerFeeRate: 0,
      },
      {
        decisionId: 'scout-done',
        symbol: 'SCOUT-DONE',
        strategy: 'scout-b',
        source: 'Scout' as const,
        exitScenario: 'wide' as const,
        direction: 'bearish' as const,
        strength: 1,
        openedAt: 1_100,
        closedAt: 1_900,
        status: 'Won' as const,
        netReturnPercent: 1.25,
        simulated: true,
        takerFeeRate: 0,
        horizonMarkouts: { '1m': { netReturnPercent: 1 } },
      },
    ];
    const html = render({
      ...emptyState,
      pmAvailable: true,
      fetchedAtMs: 9_999,
      operationalSummary: {
        grossExposureUsd: 1234,
        netUnrealizedUsd: 22,
        protectionExceptionCount: 3,
      } as never,
      positions: [position({ symbol: 'LEAK-AUTO', scout: false })],
      scoutRows,
      scoutProjection: projectScoutOutcomes(scoutRows),
      scoutCounts: { open: 1, completed: 1 },
      scoutOpenByStrategy: [{ strategy: 'live-momentum', count: 1 }],
      scoutUpdatedAtMs: 2_000,
      population: 'scouts',
    });
    assert.doesNotMatch(html, /Scout outcomes ·/);
    assert.match(html, /Open Scout outcomes/);
    assert.match(html, /Mean visible reported net return/);
    assert.match(html, /Open Scout outcomes[\s\S]*?1/);
    assert.match(html, /Open Scout strategies[\s\S]*?live-momentum[\s\S]*?1/);
    assert.match(html, /Resolved Scout outcomes[\s\S]*?1/);
    assert.match(html, /SCOUT-OPEN/);
    assert.match(html, /Open duration 2h 3m/);
    assert.match(
      html,
      /Current mark and open return were not provided by the Scout outcome producer/,
    );
    assert.doesNotMatch(
      html,
      /LEAK-AUTO|Exposure|Net unrealised|Protection exceptions|Paper ledger/,
    );
    assert.doesNotMatch(html, /\$1,234|\$22\.00/);
  });

  it('renders resolved Scout outcomes with source timestamps, exit scenario and reported markout horizons', () => {
    const html = render(
      {
        ...emptyState,
        scoutRows: [
          {
            decisionId: 'scout-1',
            symbol: 'SCOUT-BTC',
            strategy: 'scout-trend',
            source: 'Scout',
            exitScenario: 'strategy',
            direction: 'bullish',
            strength: 1,
            openedAt: 1_000,
            closedAt: 1_800,
            status: 'Won',
            netReturnPercent: 0.625,
            simulated: true,
            takerFeeRate: 0,
            durationLabel: '13 minutes',
            durationMs: 780_000,
            horizonMarkouts: {
              '1m': {
                horizonSeconds: 60,
                netReturnPercent: 0.5,
                grossReturnPercent: 0.7,
                executionCostPercent: 0.2,
                bestFavorablePercent: 0.8,
                worstAdversePercent: -0.1,
                timeToPositiveNetSeconds: 5,
                postExitNetReturnPercent: -0.2,
                observedAt: 1_800,
                takerFeeRate: 0.001,
                scoutPathEvidence: {
                  schema_version: 1,
                  status: 'complete',
                  source: 'insights.executable_book_path',
                  executable_side: 'bid',
                  sample_count: 12,
                  maximum_gap_ms: 900,
                  maximum_favorable_excursion_percent: 0.85,
                  maximum_adverse_excursion_percent: -0.12,
                },
                executablePathComparisonEligible: true,
                executableMaximumFavorableExcursionPercent: 0.85,
                executableMaximumAdverseExcursionPercent: -0.12,
              },
              '5m': {
                horizonSeconds: 300,
                netReturnPercent: 0.625,
              },
            },
          },
        ],
        population: 'scouts',
        scoutProjection: projectScoutOutcomes([
          {
            decisionId: 'scout-1',
            symbol: 'SCOUT-BTC',
            strategy: 'scout-trend',
            source: 'Scout',
            exitScenario: 'strategy',
            direction: 'bullish',
            strength: 1,
            openedAt: 1_000,
            closedAt: 1_800,
            status: 'Won',
            netReturnPercent: 0.625,
            simulated: true,
            takerFeeRate: 0,
            durationLabel: '13 minutes',
            durationMs: 780_000,
            horizonMarkouts: {
              '1m': {
                horizonSeconds: 60,
                netReturnPercent: 0.5,
                grossReturnPercent: 0.7,
                executionCostPercent: 0.2,
                bestFavorablePercent: 0.8,
                worstAdversePercent: -0.1,
                timeToPositiveNetSeconds: 5,
                postExitNetReturnPercent: -0.2,
                observedAt: 1_800,
                takerFeeRate: 0.001,
                scoutPathEvidence: {
                  schema_version: 1,
                  status: 'complete',
                  source: 'insights.executable_book_path',
                  executable_side: 'bid',
                  sample_count: 12,
                  maximum_gap_ms: 900,
                  maximum_favorable_excursion_percent: 0.85,
                  maximum_adverse_excursion_percent: -0.12,
                },
                executablePathComparisonEligible: true,
                executableMaximumFavorableExcursionPercent: 0.85,
                executableMaximumAdverseExcursionPercent: -0.12,
              },
              '5m': {
                horizonSeconds: 300,
                netReturnPercent: 0.625,
              },
            },
          },
        ]),
      },
      'closed',
    );
    assert.match(html, /SCOUT-BTC/);
    assert.match(html, /strategy/);
    assert.match(html, /0\.625%/);
    assert.match(html, /Opened \/ evaluated/);
    assert.match(html, /1m \(60s\), 5m \(300s\)/);
    assert.match(html, /0\.5% \/ 0\.7%/);
    assert.match(html, /Executable path complete/);
    assert.match(html, /12 samples/);
    assert.match(html, /executable MFE 0\.85%/);
    assert.match(html, /executable MAE -0\.12%/);
    assert.match(html, /Evaluated \/ closed/);
    assert.doesNotMatch(html, /Exposure|Protection exceptions|PM unavailable/);
  });

  it('labels producer-omitted Scout outcome and path fields as unavailable', () => {
    const scoutRows = [
      {
        decisionId: 'scout-outcome-unavailable',
        symbol: 'SCOUT-ETH',
        strategy: 'live-momentum',
        source: 'Scout' as const,
        exitScenario: 'strategy' as const,
        direction: 'unknown' as const,
        strength: 0,
        openedAt: 1_000,
        status: 'Outcome unavailable' as const,
        takerFeeRate: 0.001,
      },
      {
        decisionId: 'scout-path-omitted',
        symbol: 'SCOUT-SOL',
        strategy: 'scout-trend',
        source: 'Scout' as const,
        exitScenario: 'strategy' as const,
        direction: 'bullish' as const,
        strength: 0.8,
        openedAt: 2_000,
        closedAt: 3_000,
        status: 'Won' as const,
        netReturnPercent: 0.25,
        takerFeeRate: 0.001,
        horizonMarkouts: {
          '1m': { horizonSeconds: 60, netReturnPercent: 0.25 },
        },
      },
    ];
    const html = render(
      {
        ...emptyState,
        scoutRows,
        scoutProjection: projectScoutOutcomes(scoutRows),
        population: 'scouts',
      },
      'closed',
    );

    assert.match(
      html,
      /No return was supplied; a separate expiry timestamp is not included/,
    );
    assert.match(html, /Exit price is not included in the Scout outcome row/);
    assert.match(
      html,
      /No markout horizons were returned by the Scout producer/,
    );
    assert.match(
      html,
      /Executable path evidence was not included by the Scout outcome producer/,
    );
  });

  it('keeps summary totals distinct from the resolved page and exposes page navigation and partial worker errors', () => {
    const html = render(
      {
        ...emptyState,
        population: 'scouts',
        scoutCounts: { open: 1286, completed: 6748 },
        scoutStatus: 'closed',
        scoutPage: 0,
        scoutPageSize: 50,
        scoutPageCount: 6,
        scoutTotalRows: 254,
        scoutHasPrevious: false,
        scoutHasNext: true,
        scoutCoverage: {
          complete: false,
          status: 'incomplete',
          targetWorkers: 18,
          respondedWorkers: 17,
          failedWorkers: 1,
        },
        scoutWorkerErrors: [
          { strategy: 'live-order-book', status: 503, error: 'timeout' },
        ],
        scoutWorkerTimings: [
          { strategy: 'live-momentum', elapsedMs: 42 },
          { strategy: 'live-order-book', elapsedMs: 619 },
          { strategy: 'invalid-timing', elapsedMs: Number.NaN },
        ],
      },
      'closed',
    );

    assert.match(html, /Resolved Scout outcomes[\s\S]*?6748/);
    assert.match(
      html,
      /No resolved Scout outcome rows returned on page 1 of 6/,
    );
    assert.match(
      html,
      /No rows on this page · 254 closed outcomes · page 1 of 6/,
    );
    assert.match(html, /Next outcomes page/);
    assert.match(html, /Previous outcomes page/);
    assert.match(html, /17 of 18 workers responded/);
    assert.match(html, /live-order-book/);
    assert.match(
      html,
      /Worker request durations · live-order-book 619 ms; live-momentum 42 ms/,
    );
    assert.doesNotMatch(html, /invalid-timing/);

    const failedHtml = render(
      {
        ...emptyState,
        population: 'scouts',
        scoutError: 'Scout outcome workers timed out: live-order-book',
        scoutCoverage: {
          complete: false,
          status: 'incomplete',
          targetWorkers: 1,
          respondedWorkers: 0,
          failedWorkers: 1,
        },
        scoutWorkerErrors: [
          {
            strategy: 'live-order-book',
            status: 503,
            error: 'connection closed after timeout',
          },
        ],
      },
      'closed',
    );
    assert.match(
      failedHtml,
      /live-order-book \(503\): connection closed after timeout/,
    );

    const resolvedPageRetryFailureHtml = render(
      {
        ...emptyState,
        population: 'scouts',
        scoutStatus: 'closed',
        scoutCounts: { open: 1, completed: 2 },
        scoutError:
          'Resolved Scout rows unavailable after a bounded retry (2 reported): worker timeout',
        scoutCoverage: {
          complete: false,
          status: 'incomplete',
          targetWorkers: 1,
          respondedWorkers: 0,
          failedWorkers: 1,
        },
        scoutWorkerErrors: [
          { strategy: 'live-momentum', status: 503, error: 'timeout' },
        ],
      },
      'closed',
    );
    assert.match(
      resolvedPageRetryFailureHtml,
      /Resolved Scout outcomes[\s\S]*?2/,
    );
    assert.match(
      resolvedPageRetryFailureHtml,
      /Scout outcomes unavailable · Resolved Scout rows unavailable after a bounded retry/,
    );
    assert.doesNotMatch(
      resolvedPageRetryFailureHtml,
      /No resolved Scout outcomes for this source and date range/,
    );
  });

  it('does not present empty resolved details as zero when summary coverage is incomplete', () => {
    const html = render(
      {
        ...emptyState,
        population: 'scouts',
        scoutStatus: 'closed',
        scoutCounts: { open: 3, completed: 8 },
        scoutTotalRows: 0,
        scoutRows: [],
        scoutProjection: projectScoutOutcomes([]),
        scoutCoverage: {
          complete: false,
          status: 'incomplete',
          targetWorkers: 18,
          respondedWorkers: 18,
          failedWorkers: 0,
        },
        scoutWorkerErrors: [],
      },
      'closed',
    );

    assert.match(html, /Resolved Scout outcomes[\s\S]*?8/);
    assert.match(
      html,
      /Incomplete Scout outcome coverage · 18 of 18 workers responded; The response marks coverage incomplete without per-worker error details\./,
    );
    assert.match(
      html,
      /No resolved rows returned for this filter; the Scout summary still reports 8 completed or unavailable outcomes\. The empty result does not confirm zero resolved records\./,
    );
    assert.doesNotMatch(
      html,
      /No resolved Scout outcomes for this source and date range\./,
    );
  });

  it('renders compact sortable open rows with unavailable numbers and expandable identifiers', () => {
    const html = render({
      ...emptyState,
      positions: [
        position({
          entryPolicy: 'exploratory',
          entryProfileId: 'btc-trend-v2',
          entryProfileVersion: 2,
        }),
      ],
    });
    assert.match(html, /aria-label="Open positions"/);
    assert.match(html, /Symbol/);
    assert.match(html, /Strategy/);
    assert.match(html, /aria-sort="ascending"/);
    assert.match(html, /BTC-USDT/);
    assert.match(html, /trend-50-200/);
    assert.match(html, /Entry value/);
    assert.match(html, /Mode/);
    assert.match(html, /Explore/);
    assert.doesNotMatch(html, /—\s*<small> entry notional<\/small>/);
    assert.match(html, /class="operator-net-pnl"/);
    assert.match(html, /net return unavailable/);
    assert.match(html, /Break-even price unavailable/);
    assert.match(html, /Net unrealised/);
    assert.match(html, /Protection exceptions/);
    assert.match(html, /<summary>Expand \/ copy<\/summary>/);
    assert.match(html, /Entry notional/);
    assert.match(
      html,
      /No exact Position Management trade identity linked; symbol-only match withheld/,
    );
    assert.match(html, /Holding duration/);
    assert.match(html, /Symbol \/ strategy[\s\S]*?BTC-USDT \/ trend-50-200/);
    assert.doesNotMatch(html, /More closed trade details/);
    assert.match(html, /decision-1/);
    assert.match(html, /btc-trend-v2 \/ — \/ exploratory/);
    assert.doesNotMatch(html, /Position context for BTC-USDT/);
    assert.match(html, /Executable mark[\s\S]*?—/);
  });

  it('plots only selected protection and exact PM trigger while withholding a missing executable close mark', () => {
    const row = position({
      selectedStopLossPercent: 0.4,
      selectedTakeProfitPercent: 0.9,
      selectedStopLossSource: 'validated_exit_policy',
      selectedTakeProfitSource: 'validated_exit_policy',
      currentEffectiveStopLossPercent: 0.4,
      currentEffectiveTakeProfitPercent: 0.9,
      currentThresholdCompatibility: false,
      exitParameterProvenance: {
        profit_protection: {
          source: 'validated_exit_policy',
          activation_percent: 0.15,
          activation_price: 100.2874,
          activation_price_basis: 'net_return_after_entry_and_profit_exit_fees',
          giveback_percent: 0.1,
          minimum_lock_percent: 0.02,
        },
      },
      entryPrice: 100,
      entryProfileId: 'profile-a',
      entryProfileVersion: 4,
      currentPmBarrier: {
        id: 'barrier-a',
        status: 'armed',
        trigger_price: 99.58,
        profile_id: 'profile-a',
        profile_version: 4,
        trigger_adjustments: [
          {
            reason: 'trailing-stop',
            expected_trigger_price: 99.5,
            new_trigger_price: 99.58,
            adjusted_at_ms: 1_500,
          },
        ],
      },
      operationalPosition: {
        symbol: 'BTC-USDT',
        quantity: 0.35,
        average_entry_price: 100,
        realized_pnl: 0,
        entry_fees: 0.02,
        fees_paid: 0.02,
        estimated_exit_fee_rate: 0.001,
        last_trade_timestamp: 1_000,
        canonical_trade_ids: ['trade-btc'],
        quote_currency: 'USDT',
        entry_value_usd: 35,
        entry_value_quote: 35,
        entry_fees_quote: -0.02,
        projected_exit_fee_rate: 0.001,
        breakeven_price: 100.16,
        executable_close_side: 'bid',
        executable_mark: 100.32,
        mark_age_ms: 250,
        mark_source_system: 'paper_exchange.market_data_cache',
        mark_source_epoch: 'pex-market-epoch-6',
        mark_source_cursor: 91,
        mark_source_record_id: 'mark-123',
        gross_unrealized_quote: 0.112,
        net_unrealized_quote: 0.08,
        net_unrealized_usd: 0.08,
        gross_exposure_usd: 35.112,
        signed_exposure_usd: 35.112,
        net_edge_vs_breakeven_percent: 0.32,
        exit_fee_schedule_ledger_epoch: 'pex-ledger-4',
        exit_fee_schedule_ledger_high_water_cursor: 812,
        exit_fee_schedule_source_epoch: 'pex-fees-epoch-7',
        exit_fee_schedule_source_cursor: 799,
        exit_fee_schedule_source_record_id: 'fee-schedule-record-22',
        valuation_status: 'complete',
        protection_status: 'active',
        protection_exception: false,
        protection_markers: [
          {
            barrier_id: 'barrier-a',
            order_kind: 'trailing-stop',
            status: 'armed',
            trigger_price: 99.58,
            projected_net_return_percent: -0.42,
          },
        ],
      },
    });
    const html = render({ ...emptyState, positions: [row] });
    assert.match(html, /\$35\.000<small> entry notional<\/small>/);
    assert.match(html, /PM trailing-stop/);
    assert.match(html, /operator-net-pnl__marker is-entry/);
    assert.match(html, /Entry<\/span>/);
    assert.match(html, /Current entry-price move \+0\.32%/);
    assert.match(html, /background-color:var\(--ink\)/);
    assert.match(html, /width:3px;height:14px;background-color:var\(--ink\)/);
    assert.match(html, /width:1px;height:14px;background-color:var\(--ink\)/);
    assert.match(html, /style="color:var\(--ink\);font-weight:700"/);
    assert.match(html, /Close now \+0\.32% · \+\$0\.080/);
    assert.match(html, /operator-net-pnl__fill is-positive/);
    assert.match(html, /background-color:var\(--green\)/);
    assert.match(html, /TP \+1\.06% · net target \+0\.90%/);
    assert.match(
      html,
      /PP activation level \+0\.29% · net activation \+0\.15%/,
    );
    assert.match(html, /Break-even 100\.16 USDT/);
    assert.match(html, /background-color:var\(--ink\)/);
    assert.match(html, /operator-net-pnl__breakeven-dot/);
    assert.match(
      html,
      /Executable mark[\s\S]*?bid 100\.32 USDT · 250 ms old · mark-123/,
    );
    assert.match(
      html,
      /Executable source[\s\S]*?paper_exchange\.market_data_cache \/ pex-market-epoch-6 \/ 91 \/ mark-123/,
    );
    assert.match(
      html,
      /Gross \/ net unrealised[\s\S]*?0\.112 USDT \/ 0\.08 USDT \(\$0\.080\)/,
    );
    assert.match(html, /Protection exception[\s\S]*?active/);
    const negativeHtml = render({
      ...emptyState,
      positions: [
        {
          ...row,
          operationalPosition: {
            ...row.operationalPosition!,
            net_edge_vs_breakeven_percent: -0.18,
            net_unrealized_usd: -0.004,
          },
        },
      ],
    });
    assert.match(negativeHtml, /operator-net-pnl__fill is-negative/);
    assert.match(negativeHtml, /background-color:var\(--coral\)/);
    assert.match(
      html,
      /Exit fee schedule evidence[\s\S]*?ledger pex-ledger-4 through 812 · pex-fees-epoch-7 \/ 799 \/ fee-schedule-record-22/,
    );
    assert.match(html, /barrier-a · armed · trigger 99\.58/);

    const withoutTriggerPrice = render({
      ...emptyState,
      positions: [
        {
          ...row,
          exitParameterProvenance: {
            profit_protection: {
              source: 'validated_exit_policy',
              activation_percent: 0.15,
              giveback_percent: 0.1,
              minimum_lock_percent: 0.02,
            },
          },
        },
      ],
    });
    assert.doesNotMatch(withoutTriggerPrice, /PP activation level/);
  });

  it('keeps stop adverse and target and profit-protection activation favorable for short positions', () => {
    const row = position({
      side: 'sell',
      direction: 'bearish',
      signedQuantity: -0.35,
      quantity: 0.35,
      currentEffectiveStopLossPercent: 0.4,
      currentEffectiveTakeProfitPercent: 0.9,
      currentThresholdCompatibility: false,
      exitParameterProvenance: {
        profit_protection: {
          source: 'validated_exit_policy',
          activation_percent: 0.15,
          activation_price: 99.679,
          activation_price_basis: 'net_return_after_entry_and_profit_exit_fees',
          giveback_percent: 0.1,
          minimum_lock_percent: 0.02,
        },
      },
      entryPrice: 100,
      operationalPosition: {
        symbol: 'BTC-USDT',
        quantity: -0.35,
        average_entry_price: 100,
        realized_pnl: 0,
        entry_fees: 0.02,
        fees_paid: 0.02,
        estimated_exit_fee_rate: 0.001,
        last_trade_timestamp: 1_000,
        canonical_trade_ids: ['trade-btc-short'],
        quote_currency: 'USDT',
        entry_value_usd: 35,
        entry_value_quote: 35,
        entry_fees_quote: -0.02,
        projected_exit_fee_rate: 0.001,
        breakeven_price: 99.84,
        executable_close_side: 'ask',
        executable_mark: 99.68,
        mark_age_ms: 250,
        gross_unrealized_quote: 0.112,
        net_unrealized_quote: 0.08,
        net_unrealized_usd: 0.08,
        gross_exposure_usd: 35.112,
        signed_exposure_usd: -35.112,
        net_edge_vs_breakeven_percent: 0.32,
        valuation_status: 'complete',
        protection_status: 'active',
        protection_exception: false,
        protection_markers: [],
      },
    });
    const html = render({ ...emptyState, positions: [row] });
    assert.match(html, /SL -0\.24% · net stop -0\.40%/);
    assert.match(html, /TP \+1\.06% · net target \+0\.90%/);
    assert.match(
      html,
      /PP activation level \+0\.32% · net activation \+0\.15%/,
    );
  });

  it('plots a short net take-profit beyond its fee-adjusted break-even price', () => {
    const row = position({
      side: 'sell',
      direction: 'bearish',
      signedQuantity: -1.5434995492766257,
      quantity: 1.5434995492766257,
      entryPolicy: 'exploratory',
      currentEffectiveTakeProfitPercent: 0.05,
      currentThresholdCompatibility: false,
      exitControlMode: 'protective_stop_and_target',
      operationalPosition: {
        symbol: 'TRX-USDT',
        quantity: -1.5434995492766257,
        average_entry_price: 0.29024,
        realized_pnl: 0,
        entry_fees: 0.0003583882473456383,
        fees_paid: 0.0003583882473456383,
        estimated_exit_fee_rate: 0.0008,
        last_trade_timestamp: 1_000,
        canonical_trade_ids: ['trade-trx-short'],
        quote_currency: 'USDT',
        entry_value_quote: 0.4479853091820478,
        entry_value_usd: 0.44747908578267215,
        entry_fees_quote: -0.0003583882473456383,
        projected_exit_fee_rate: 0.001,
        breakeven_price: 0.2897180899100899,
        executable_close_side: 'ask',
        executable_mark: 0.28986,
        net_edge_vs_breakeven_percent: -0.0489429437706755,
        protection_markers: [],
      } as NonNullable<AutoTraderOutcome['operationalPosition']>,
    });
    const breakevenMove = projectOpenPositionBreakevenMove(row)!;
    const takeProfit = projectOpenPositionPnlMarkers(row).find(
      (marker) => marker.kind === 'target',
    )!;

    assert.ok(breakevenMove > 0);
    assert.ok(takeProfit.value > breakevenMove);
    assert.match(takeProfit.detail ?? '', /net target \+0\.05%/);
    const html = render({ ...emptyState, positions: [row] });
    assert.match(html, /Break-even 0\.289718 USDT · \+0\.18% from entry/);
    assert.match(html, /TP \+0\.21% · net target \+0\.05%/);
    assert.match(html, /entry notional/);
  });

  it('renders the live operational DTO entry value while withholding invalid mark and fee-derived outputs', () => {
    const tradeId = 'autotrader:v1:trade:1-1795681404740534228:78';
    const row = position({
      tradeId,
      exitControlMode: 'signal_managed',
      fallbackStopLossPercent: 0.5,
      fallbackTakeProfitPercent: 0.75,
      currentEffectiveStopLossPercent: 0.5,
      currentEffectiveTakeProfitPercent: 0.75,
      quantity: 5.6857495695905344e-5,
      signedQuantity: 5.6857495695905344e-5,
      entryPrice: 61_634.4,
      operationalPosition: {
        symbol: 'BTC-USDT',
        position_identity:
          'pm-position:v1:pm-fill:v1:1795715898245-1-1795715898245817963-0:29',
        canonical_trade_ids: [tradeId],
        quantity: 5.6857495695905344e-5,
        average_entry_price: 61_634.4,
        realized_pnl: 0,
        entry_fees: 0.0012,
        fees_paid: 0.0012,
        last_trade_timestamp: 1_795_681_404_740,
        quote_currency: 'USDT',
        entry_value_quote: 3.5043776327197085,
        entry_value_usd: 3.501258736626588,
        quote_fx_rate: 0.99911,
        quote_fx_updated_at_ms: 1_795_858_383_000,
        quote_fx_source_record_id: 'fx-record-1',
        executable_close_side: null,
        executable_mark: null,
        mark_age_ms: 1_078,
        mark_source_system: 'paper_exchange.market_data_cache',
        mark_source_epoch: null,
        mark_source_cursor: null,
        mark_source_record_id: null,
        mark_updated_at_ms: 1_795_858_383_209,
        gross_unrealized_quote: null,
        net_unrealized_quote: null,
        net_unrealized_usd: null,
        net_pnl_cost_scope:
          'gross mark-to-entry less known quote-denominated entry fees and estimated taker close fee; excludes FX/reconciliation adjustments',
        entry_fees_quote: null,
        estimated_exit_fee_rate: 0,
        projected_exit_fee_rate: null,
        fee_schedule_status: 'unavailable_or_unproven',
        exit_fee_schedule_id: null,
        exit_fee_schedule_version: null,
        exit_fee_schedule_ledger_epoch: null,
        exit_fee_schedule_ledger_high_water_cursor: null,
        exit_fee_schedule_source_epoch: null,
        exit_fee_schedule_source_cursor: null,
        exit_fee_schedule_source_record_id: null,
        exit_fee_schedule_source_timestamp_ms: null,
        known_fee_fills: 0,
        unknown_fee_fills: 1,
        signed_exposure_quote: null,
        gross_exposure_quote: null,
        signed_exposure_usd: null,
        gross_exposure_usd: null,
        breakeven_price: null,
        net_edge_vs_breakeven_quote: null,
        net_edge_vs_breakeven_percent: null,
        valuation_status: 'incomplete',
        valuation_reasons: [
          'executable_mark_stale_or_unproven',
          'active_entry_fee_source_evidence_missing_or_mismatched',
          'authoritative_exit_fee_schedule_missing_ambiguous_or_stale',
          'estimated_exit_fee_rate_unavailable_or_invalid',
        ],
        protection_status: 'unknown_no_exact_barrier_link',
        protection_exception: null,
        protection_orders: [],
        protection_markers: [],
      },
    });
    const html = render({
      ...emptyState,
      positions: [row],
      operationalSummary: {
        capturedAtMs: 1_795_858_384_287,
        stale: false,
        grossExposureUsd: null,
        netUnrealizedUsd: null,
        protectionExceptionCount: null,
        valuationStatus: 'incomplete',
        valuationReasons: ['executable_mark_stale_or_unproven'],
      },
    });

    assert.match(html, /\$3\.501<small> entry notional<\/small>/);
    assert.match(html, /Executable mark unavailable · net return unavailable/);
    assert.match(html, /Break-even price unavailable/);
    assert.doesNotMatch(html, /Retry Position Management/);
    assert.match(html, /gross exposure[\s\S]*?—/i);
    assert.match(
      html,
      /Valuation evidence[\s\S]*?incomplete · executable_mark_stale_or_unproven/,
    );
    assert.match(
      html,
      /Protection exception[\s\S]*?Signal managed · no hard barrier/,
    );
    assert.match(
      html,
      /Protection orders[\s\S]*?No hard barrier configured · signal-managed exits/,
    );
    assert.match(
      html,
      /no hard downside stop is active[\s\S]*?displayed fallback percentages are not active barriers/,
    );
    assert.match(
      html,
      /Active stop \/ target[\s\S]*?None · signal-managed exit contract/,
    );
    assert.match(
      html,
      /Configured fallback stop \/ target · inactive[\s\S]*?0\.5% · inactive fallback \/ 0\.75% · inactive fallback/,
    );
    assert.match(
      html,
      /Durable barrier[\s\S]*?Not applicable · signal-managed exit contract/,
    );
    assert.doesNotMatch(html, /Effective stop \/ target/);
    assert.match(html, /Protection exceptions[\s\S]*?>Unknown<\/dd>/);
    assert.match(
      html,
      /PM count unavailable; signal-managed positions have no hard barrier, and fallback percentages are not active stops\./,
    );
    assert.match(
      html,
      /Paper execution · PM operational valuation incomplete: executable_mark_stale_or_unproven\./,
    );
    assert.match(html, /No hard barrier for 1 signal-managed position/);
    assert.doesNotMatch(html, /missing marks and evidence remain unavailable/);
    assert.match(html, /ledger — through —/);
  });

  it('renders only backend operational aggregates in the summary strip', () => {
    const html = render({
      ...emptyState,
      operationalSummary: {
        capturedAtMs: 2_000,
        grossExposureUsd: 35.112,
        netUnrealizedUsd: 0.08,
        protectionExceptionCount: 1,
        valuationStatus: 'complete',
        valuationReasons: [],
      },
    });
    assert.match(html, /Exposure[\s\S]*?\$35\.112/);
    assert.match(html, /Net unrealised[\s\S]*?\$0\.080/);
    assert.match(
      html,
      /<div class="operator-metric" data-tone="positive"><dt class="operator-metric__label">Net unrealised/,
    );
    assert.match(html, /Protection exceptions[\s\S]*?>1<\/dd>/);
    assert.match(
      html,
      /Paper execution · PM operational valuation complete\. Protection status is shown per position\./,
    );

    const negativeHtml = render({
      ...emptyState,
      operationalSummary: {
        capturedAtMs: 2_000,
        grossExposureUsd: 35.112,
        netUnrealizedUsd: -0.05,
        protectionExceptionCount: 1,
        valuationStatus: 'complete',
        valuationReasons: [],
      },
    });
    assert.match(
      negativeHtml,
      /<div class="operator-metric" data-tone="negative"><dt class="operator-metric__label">Net unrealised/,
    );

    const zeroHtml = render({
      ...emptyState,
      operationalSummary: {
        capturedAtMs: 2_000,
        grossExposureUsd: 35.112,
        netUnrealizedUsd: 0,
        protectionExceptionCount: 0,
        valuationStatus: 'complete',
        valuationReasons: [],
      },
    });
    assert.match(
      zeroHtml,
      /<div class="operator-metric" data-tone="neutral"><dt class="operator-metric__label">Net unrealised/,
    );

    const unavailableHtml = render({
      ...emptyState,
      operationalSummary: null,
    });
    assert.match(
      unavailableHtml,
      /Protection exceptions[\s\S]*?>Unavailable<\/dd>/,
    );
    assert.match(unavailableHtml, /PM operational valuation unavailable/);
  });

  it('labels signal-managed exits without inventing a fixed protective threshold', () => {
    const html = render({
      ...emptyState,
      positions: [
        position({
          exitControlMode: 'signal_managed',
          stopLossActive: false,
          takeProfitActive: false,
          selectedStopLossPercent: 0.5,
          selectedTakeProfitPercent: 0.75,
          selectedStopLossSource: 'global_fallback',
          selectedTakeProfitSource: 'global_fallback',
          currentPmBarrier: {
            id: 'signal-managed-barrier',
            status: 'armed',
            trigger_price: 99.6,
          },
        }),
      ],
    });
    assert.match(
      html,
      /no hard downside stop is active[\s\S]*?displayed fallback percentages are not active barriers/,
    );
    assert.match(
      html,
      /Selected stop \/ target[\s\S]*?Inactive · signal-managed exit contract \/ Inactive · signal-managed exit contract/,
    );
    assert.doesNotMatch(html, /SL -0\.50%|TP \+0\.75%/);
    assert.doesNotMatch(html, /PM trigger entry-price move/);
    assert.match(html, /signal-managed-barrier/);
  });

  it('renders a sortable closed-position ledger table with fees, net P&L and detailed attribution', () => {
    const closed = {
      ...position({
        rowId: 'ledger-summary:trade-1',
        status: 'Closed',
        closedAt: 1_500,
        decisionId: 'decision-closed',
        tradeId: 'trade-1',
        opportunityId: 'opp-1',
        episodeId: 'episode-1',
        netPnlUsd: 1.25,
        feesUsd: 0.03,
        totalFees: 0.03,
        entryNotionalUsd: 100,
        realizedNetReturnPercent: 1.25,
        entryProfileId: 'profile-a',
        entryProfileVersion: 3,
        executionMode: 'paper',
        entryOrderType: 'Limit',
        exitReason: 'strategy_exit',
        realizedRMultiple: 0.8,
        independentReconciliation: {
          status: 'reconciled',
          source: 'paper_exchange_receipt',
        },
        executablePricePathEvidence: {
          complete: false,
          retainedSampleCount: 2,
          totalSampleCount: 4,
        },
        extendedMfePercent: 0.92,
        extendedMaePercent: -0.18,
        extendedExcursionEvidence: {
          potential_missed_profit_percent: 0.71,
          avoided_loss_percent: 0.12,
        },
        extendedObservation: {
          status: 'collecting',
          sampleCount: 12,
          elapsedMs: 12_000,
          targetHorizonMs: 60_000,
          progressPercent: 20,
          complete: false,
          missingReasons: [],
        },
        learningIngestion: {
          status: 'acknowledged',
          eventId: 'exit-timing:trade-1',
        },
      }),
      fillDetails: [],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.doesNotMatch(html, /<h2[^>]*>Orders &amp; positions · closed<\/h2>/);
    assert.match(html, /Closed positions/);
    assert.match(html, /Net P&amp;L/);
    assert.match(html, /\$1\.250/);
    assert.match(html, /0\.03 USDT/);
    assert.match(html, /Net %/);
    assert.match(html, /R/);
    assert.match(html, /MFE/);
    assert.match(html, /MAE/);
    assert.match(html, /Ext\. MFE/);
    assert.match(html, /Ext\. MAE/);
    assert.match(html, /1\.25%/);
    assert.match(html, /0\.8R/);
    assert.match(html, /0\.92%/);
    assert.match(html, /-0\.18%/);
    assert.match(html, /12s elapsed \/ 1m target · 20% · collecting/);
    assert.match(html, /Learning ingestion/);
    assert.match(html, /acknowledged/);
    assert.match(html, /Entry through exit and extended path/);
    assert.ok(
      html.indexOf('Entry through exit and extended path') <
        html.indexOf('<details class="position-more-details">'),
    );
    assert.match(html, /Ext\. MFE/);
    assert.match(html, /potential missed profit 0\.71%/);
    assert.match(html, /avoided loss 0\.12%/);
    assert.match(
      html,
      /Combined entry-to-exit and extended-observation timeline/,
    );
    assert.match(html, /Ext\. MFE/);
    assert.match(html, /Ext\. MAE/);
    assert.match(html, /Exit/);
    assert.doesNotMatch(html, /Closed \/ evidence/);
    assert.match(
      html,
      /<time class="closed-at" aria-label="Closed at">[^<]+<\/time>/,
    );
    assert.match(html, /Net realised/);
    assert.match(html, /Net realised[\s\S]*?\$1\.250[\s\S]*?1\/1 rows/);
    assert.match(html, /Fees[\s\S]*?\$0\.030[\s\S]*?1\/1 rows/);
    assert.match(html, /aria-sort="none"/);
    assert.match(html, /aria-label="Close position details"/);
    assert.ok(
      html.includes(
        `<time class="closed-at" aria-label="Closed at">${new Date(1_500).toLocaleString()}</time>`,
      ),
    );
    assert.match(html, /profile-a \/ 3 \/ paper/);
    assert.match(html, /1\.25% · exit audit/);
    assert.match(html, /reconciled · paper_exchange_receipt/);
    assert.match(html, /0\.8R/);
    assert.match(html, /\$100\.000/);
    assert.match(html, /Limit \/ strategy_exit/);
    assert.match(html, /Realised R multiple/);
    assert.match(html, /Executable path evidence/);
    assert.match(html, /Symbol \/ strategy[\s\S]*?BTC-USDT \/ trend-50-200/);
    assert.ok(
      html.includes(
        `Opened / closed</dt><dd>${new Date(1_000).toLocaleString()} / ${new Date(1_500).toLocaleString()}`,
      ),
    );
    assert.match(html, /trade-1/);
    assert.match(html, /Incomplete executable path/);
  });

  it('shows source fill prices and fees inside closed position details', () => {
    const closed = {
      ...position({
        rowId: 'ledger-summary:filled-trade',
        status: 'Closed',
        closedAt: 1_500,
        tradeId: 'filled-trade',
      }),
      exitExecutionPrice: 101,
      fillDetails: [
        position({
          rowId: 'ledger-trade:fill-1',
          status: 'Closed',
          tradeId: 'filled-trade',
          ledgerTrade: {
            id: 'fill-1',
            symbol: 'BTC-USDT',
            side: 'buy',
            quantity: 0.5,
            execution_price: 100,
            timestamp: 1_000,
            fee: 0.025,
            fee_currency: 'USDT',
            fee_liquidity: 'maker',
          },
        }),
        position({
          rowId: 'ledger-trade:fill-2',
          status: 'Closed',
          tradeId: 'filled-trade',
          ledgerTrade: {
            id: 'fill-2',
            symbol: 'BTC-USDT',
            side: 'sell',
            quantity: 0.5,
            execution_price: 101,
            timestamp: 1_500,
            fee: 0.025,
            fee_currency: 'USDT',
            fee_liquidity: 'taker',
          },
        }),
      ],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.match(html, /Show fill prices and fees/);
    assert.match(html, /BUY 0\.5 @ 100/);
    assert.match(html, /100 \/ 101/);
    assert.match(html, /SELL 0\.5 @ 101/);
    assert.match(html, /0\.025 USDT · maker/);
    assert.match(html, /fill-1/);
  });

  it('does not fill missing extended metrics from alternate gross fields', () => {
    const closed = {
      ...position({
        rowId: 'ledger-summary:extended-no-source',
        status: 'Closed',
        closedAt: 1_500,
        extendedGrossMfePercent: 0.77,
        extendedGrossMaePercent: -0.44,
      }),
      fillDetails: [],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.doesNotMatch(html, /0\.77%|-0\.44%/);
  });

  it('keeps small nonzero USD P&L and fee values visible to three decimals', () => {
    const closed = {
      ...position({
        rowId: 'ledger-summary:small-trade',
        status: 'Closed',
        closedAt: 1_500,
        tradeId: 'small-trade',
        netPnlUsd: -0.004,
        feesUsd: 0.008,
      }),
      fillDetails: [],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.match(html, /Net realised[\s\S]*?-\$0\.004/);
    assert.match(html, /Fees[\s\S]*?\$0\.008/);
    assert.match(html, /Net P&amp;L[\s\S]*?-\$0\.004/);
  });

  it('shows complete gross executable excursion and risk eligibility only from complete sourced evidence', () => {
    const closed = {
      ...position({
        rowId: 'ledger-summary:trade-complete',
        status: 'Closed',
        closedAt: 1_500,
        netPnlUsd: -0.09,
        initialRiskEvidence: {
          eligibilityStatus: 'eligible_for_r_multiple',
          eligibleForRMultiple: true,
          quoteCurrency: 'USDT',
          quoteAmount: 0.1,
          fillIdCount: 2,
        },
        executablePricePathEvidence: {
          complete: true,
          grossExecutableMfePercent: 0.11,
          grossExecutableMaePercent: 0.55,
          retainedSampleCount: 12,
          totalSampleCount: 12,
          freshSampleCount: 12,
        },
      }),
      fillDetails: [],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.match(html, /0\.11%/);
    assert.match(html, /0\.55%/);
    assert.match(html, /Complete executable price-path evidence/);
    assert.doesNotMatch(html, /Accepted/);
  });

  it('keeps absent closed financial values unavailable instead of projecting zero', () => {
    const closed = {
      ...position({
        status: 'Closed',
        rowId: 'closed-no-net',
        closedAt: 1_500,
      }),
      fillDetails: [],
    };
    const html = render({ ...emptyState, closedPositions: [closed] }, 'closed');
    assert.match(html, /Net P&amp;L[\s\S]*?—/);
    assert.match(html, /Fees[\s\S]*?—/);
  });

  it('keeps terminal and stable order identifiers expandable in the compact order table', () => {
    const order = {
      id: 'pm-order',
      symbol: 'ETH-USDT',
      side: 'buy',
      quantity: 2,
      timestamp: 1_000,
      lifecycle: { profile_id: 'profile-eth' },
    };
    const html = render(
      {
        ...emptyState,
        pmAvailable: true,
        history: {
          ...emptyState.history,
          orders: [order],
          activeOrders: [order],
          terminalPaths: [
            { order, terminal_reason: 'cancelled', terminal_at_ms: 1_500 },
          ],
        },
      },
      'history',
    );
    assert.match(html, /Order history/);
    assert.match(html, /Order details/);
    assert.match(html, /pm-order \/ — \/ —/);
    assert.match(html, /cancelled/);
  });

  it('shows exact protective barrier rows with recovery detail instead of joining by symbol', () => {
    const barrier = {
      id: 'barrier-1',
      symbol: 'ETH-USDT',
      side: 'sell',
      order_kind: 'stop_market',
      trigger_price: 99.5,
      quantity: 2,
      status: 'armed',
      error: 'none',
    };
    const html = render(
      {
        ...emptyState,
        history: { ...emptyState.history, activeBarrierOrders: [barrier] },
      },
      'protection',
    );
    assert.match(html, /Protective barriers/);
    assert.match(html, /99\.5/);
    assert.match(html, /Barrier details/);
    assert.match(html, /barrier-1 \/ — \/ —/);
  });

  it('keeps AutoTrader-only terminal submissions separate from the PM order ledger', () => {
    const html = render(
      {
        ...emptyState,
        activityOrders: [
          {
            timestamp: 1_000,
            symbol: 'BTC-USDT',
            side: 'buy',
            execution_order_id: 'activity-1',
            decision_id: 'decision-1',
            strategy: 'trend-50-200',
            status: 'expired',
            failure_reason: 'expired_without_full_fill',
          },
        ],
      },
      'history',
    );
    assert.match(html, /AutoTrader-only terminal submissions · 1/);
    assert.match(html, /execution activity-1/);
    assert.match(html, /expired_without_full_fill/);
  });

  it('does not duplicate activity-only submissions when a PM order has the exact execution ID', () => {
    const state: OrdersPositionsState = {
      ...emptyState,
      pmAvailable: true,
      activityOrders: [
        {
          timestamp: 1_000,
          symbol: 'ETH-USDT',
          side: 'buy',
          execution_order_id: 'pm-order',
          decision_id: 'decision-1',
          status: 'cancelled',
        },
      ],
      history: {
        ...emptyState.history,
        orders: [{ id: 'pm-order', symbol: 'ETH-USDT', timestamp: 1_000 }],
        activeOrders: [],
      },
    };
    const html = render(state, 'history');
    assert.equal((html.match(/pm-order/g) ?? []).length, 1);
    assert.doesNotMatch(html, /AutoTrader-only terminal submissions/);
  });
});
