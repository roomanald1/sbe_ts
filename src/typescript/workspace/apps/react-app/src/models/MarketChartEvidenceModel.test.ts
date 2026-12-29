import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type {
  DecisionExplorerState,
  PersistedQeprCompletedCandleActivity,
} from './AutoTraderDiagnosticsModel';
import type { PaperExchangeFillEvidence } from './OrdersPositionsWidgetModel';
import {
  limitMarketChartMarkersForDisplay,
  projectMarketChartEvidence,
} from './MarketChartEvidenceModel';

const emptyDecisions = (): DecisionExplorerState => ({
  status: 'available',
  items: [],
  page: {
    pageSize: 100,
    hasMore: false,
    nextCursor: null,
    totalMatching: 0,
    totalStatus: 'known',
  },
  completeness: {
    partial: false,
    queryTruncated: false,
    missingSourceEvidence: false,
    scanCap: false,
  },
  gateEvidence: null,
  selectedRowId: null,
});

const emptyFills = (): PaperExchangeFillEvidence => ({
  sourceStatus: 'available',
  sourceEpoch: 'epoch-2',
  retrievedAtMs: 2_000,
  windowStartMs: 1_000,
  items: [],
  totalMatching: 0,
  totalStatus: 'complete',
  hasMore: false,
  nextCursor: null,
  scanTruncated: false,
  scannedRows: 0,
  scanLimit: 100,
  pageLimit: 100,
});

const emptyActivity = (): PersistedQeprCompletedCandleActivity => ({
  status: 'available',
  source: 'auto_trader.qepr_observation_records',
  asOfMs: 2_000,
  activePortfolioRevisionId: 'portfolio-r7',
  workerPollIntervalMs: 5_000,
  timeWindowCountsStatus: 'complete',
  items: [],
});

describe('Market chart source evidence projection', () => {
  it('distinguishes loading, unavailable, partial, and complete-empty sources', () => {
    const decisions = emptyDecisions();
    decisions.items = [];
    const result = projectMarketChartEvidence({
      decisions,
      observations: { status: 'unavailable', detail: 'Read Service 503' },
      fills: { status: 'available', data: emptyFills() },
    });
    assert.equal(result.coverage.decisions.status, 'available-empty');
    assert.equal(result.coverage.decisions.completeness, 'complete');
    assert.equal(result.coverage.observations.status, 'unavailable');
    assert.equal(result.coverage.fills.status, 'available-empty');

    const partial = emptyDecisions();
    partial.completeness!.partial = true;
    partial.page!.totalStatus = 'unknown';
    const partialFills = emptyFills();
    partialFills.sourceStatus = 'partial';
    partialFills.totalStatus = 'partial';
    const partialResult = projectMarketChartEvidence({
      decisions: partial,
      observations: { status: 'loading' },
      fills: { status: 'available', data: partialFills },
    });
    assert.equal(partialResult.coverage.decisions.status, 'partial');
    assert.equal(partialResult.coverage.observations.status, 'loading');
    assert.equal(partialResult.coverage.fills.status, 'partial');
  });

  it('preserves exact decision timestamp, explicit identity, and rejection class', () => {
    const decisions = emptyDecisions();
    decisions.items = [
      {
        rowId: 'decision-row-1',
        timestampMs: 1_250,
        event: {
          stage: 'strategy_rejection',
          symbol: 'BTC-USDT',
          decision_id: 'decision-7',
          opportunity_id: 'opp-9',
          strategy_id: 'mean-reversion-v2',
          strategy_name: 'Mean reversion',
          configuration_hash: 'cfg-abc',
          portfolio_revision_id: 'portfolio-r8',
          source_candle_identity: 'BTC-USDT/1h/1200000',
          price: 101.25,
        },
      },
    ];
    const result = projectMarketChartEvidence({
      decisions,
      observations: { status: 'available', data: emptyActivity() },
      fills: { status: 'available', data: emptyFills() },
    });
    const marker = result.markers[0]!;
    assert.equal(marker.kind, 'admission-rejection');
    assert.equal(marker.timestampMs, 1_250);
    assert.equal(marker.price, 101.25);
    assert.deepEqual(marker.strategyId, {
      status: 'known',
      value: 'mean-reversion-v2',
    });
    assert.deepEqual(marker.configurationHash, {
      status: 'known',
      value: 'cfg-abc',
    });
    assert.deepEqual(marker.portfolioRevisionId, {
      status: 'known',
      value: 'portfolio-r8',
    });
    assert.deepEqual(marker.sourceCandleIdentity, {
      status: 'known',
      value: 'BTC-USDT/1h/1200000',
    });
    assert.deepEqual(marker.decisionId, {
      status: 'known',
      value: 'decision-7',
    });
  });

  it('keeps a source-backed fill at its exact price/time and leaves absent candle identity unknown', () => {
    const fills = emptyFills();
    fills.items = [
      {
        sourceCursor: 44,
        executionId: 'fill-3',
        orderId: 'order-5',
        symbol: 'ETH-USDT',
        side: 'buy',
        quantity: 0.25,
        price: 2_345.67,
        timestampMs: 1_234,
        quoteEvidence: null,
        executionOrigin: 'paper_exchange',
      },
    ];
    const result = projectMarketChartEvidence({
      decisions: emptyDecisions(),
      observations: { status: 'available', data: emptyActivity() },
      fills: { status: 'available', data: fills },
    });
    const marker = result.markers[0]!;
    assert.equal(marker.kind, 'actual-fill');
    assert.equal(marker.timestampMs, 1_234);
    assert.equal(marker.price, 2_345.67);
    assert.deepEqual(marker.orderId, { status: 'known', value: 'order-5' });
    assert.deepEqual(marker.executionId, { status: 'known', value: 'fill-3' });
    assert.deepEqual(marker.sourceCandleIdentity, { status: 'unknown' });
    assert.deepEqual(marker.provenance.sourceCursor, {
      status: 'known',
      value: 44,
    });
  });

  it('keeps fills visible when a high-volume decision kind reaches the display cap', () => {
    const rejection = projectMarketChartEvidence({
      decisions: {
        ...emptyDecisions(),
        items: [
          {
            rowId: 'decision-seed',
            timestampMs: 1,
            event: { stage: 'strategy_rejection', symbol: 'BTC-USDT' },
          },
        ],
      },
      observations: { status: 'unavailable', detail: 'not queried' },
      fills: { status: 'available', data: emptyFills() },
    }).markers[0]!;
    const fills = emptyFills();
    fills.items = [
      {
        sourceCursor: 1,
        executionId: 'fill-seed',
        orderId: 'order-seed',
        symbol: 'BTC-USDT',
        side: 'buy',
        quantity: 1,
        price: 100,
        timestampMs: 2,
        quoteEvidence: null,
        executionOrigin: 'paper_exchange',
      },
    ];
    const fill = projectMarketChartEvidence({
      decisions: emptyDecisions(),
      observations: { status: 'unavailable', detail: 'not queried' },
      fills: { status: 'available', data: fills },
    }).markers[0]!;
    const projected = limitMarketChartMarkersForDisplay(
      [
        ...Array.from({ length: 130 }, (_, index) => ({
          ...rejection,
          id: `rejection-${index}`,
          timestampMs: index,
        })),
        ...Array.from({ length: 99 }, (_, index) => ({
          ...fill,
          id: `fill-${index}`,
          timestampMs: 200 + index,
        })),
      ],
      120,
    );
    assert.equal(
      projected.markers.filter((marker) => marker.kind === 'actual-fill')
        .length,
      99,
    );
    assert.equal(
      projected.markers.filter(
        (marker) => marker.kind === 'admission-rejection',
      ).length,
      120,
    );
    assert.equal(projected.omittedCount, 10);
  });

  it('keeps persisted completed-candle evaluation identity and does not call it executable', () => {
    const activity = emptyActivity();
    activity.items = [
      {
        candidateId: 'candidate-8',
        configurationHash: 'candidate-cfg',
        portfolioRevisionId: 'portfolio-r9',
        state: 'persisted_completed_candle_evaluation',
        observationId: 'observation-2',
        symbol: 'BTC-USDT',
        timeframe: '1h',
        evaluatedAtMs: 1_800,
        signalCloseTimeMs: 1_700,
        sourceCandleIdentity: 'btc-1h-candle-17',
        entryConditionsMet: true,
        regimeConditionsMet: true,
        eligible: true,
        gateEvidence: [],
      },
    ];
    const result = projectMarketChartEvidence({
      decisions: emptyDecisions(),
      observations: { status: 'available', data: activity },
      fills: { status: 'available', data: emptyFills() },
    });
    const marker = result.markers[0]!;
    assert.equal(marker.kind, 'eligible-candidate');
    assert.equal(marker.timestampMs, 1_700);
    assert.deepEqual(marker.opportunityId, {
      status: 'known',
      value: 'candidate-8',
    });
    assert.deepEqual(marker.sourceCandleIdentity, {
      status: 'known',
      value: 'btc-1h-candle-17',
    });
    assert.deepEqual(marker.strategyId, { status: 'unknown' });
  });
});
