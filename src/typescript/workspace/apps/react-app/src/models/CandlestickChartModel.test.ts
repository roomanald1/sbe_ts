import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { BehaviorSubject } from 'rxjs';
import {
  CandlestickChartModel,
  type HistoricalCandleLoader,
} from './CandlestickChartModel';
import type { ConnectionState } from '../connection';
import { createAnalysis } from './CandlestickDrawing';

const candle = {
  open_time_ms: 1_700_000_000_000,
  close_time_ms: 1_700_000_059_999,
  open: 100,
  high: 110,
  low: 90,
  close: 105,
  base_volume: 12,
  quote_volume: 1_200,
  trade_count: 3,
  taker_buy_base_volume: 5,
  taker_buy_quote_volume: 500,
};

const response = {
  schema_version: 1,
  source: 'FeedHandlers',
  interval: '1h',
  start_time_ms: null,
  end_time_ms: null,
  older_cursor_open_time_ms: null,
  fetched_at_ms: 1_700_000_060_000,
  candles: { BTCUSDT: [candle] },
};

function priceMessage(price: number, timestamp: number): Uint8Array {
  const bytes = new Uint8Array(56);
  const view = new DataView(bytes.buffer);
  view.setUint16(0, 48, true);
  view.setUint16(2, 1, true);
  view.setUint16(4, 1, true);
  view.setUint16(6, 9, true);
  new TextEncoder().encodeInto('BTC-USDT', bytes.subarray(8, 40));
  view.setFloat64(40, price, true);
  view.setBigUint64(48, BigInt(timestamp), true);
  return bytes;
}

describe('CandlestickChartModel', () => {
  it('loads shared historical candles and persists independent market controls', async () => {
    const requests: unknown[] = [];
    const configs: unknown[] = [];
    const loader: HistoricalCandleLoader = async (request) => {
      requests.push(request);
      return { ...response, interval: request.interval };
    };
    const model = new CandlestickChartModel({
      widgetId: 'chart-1',
      loadCandles: loader,
      onConfigChange: (config) => configs.push({ ...config }),
    });
    model.start();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(model.getSnapshot().candles[0].base_volume, 12);
    assert.equal(
      (requests[0] as { endTimeMs: number; olderThanOpenTimeMs: number })
        .olderThanOpenTimeMs,
      (requests[0] as { endTimeMs: number }).endTimeMs,
      'initial page uses the exclusive upper cursor to return the newest bars',
    );
    model.setInterval('15m');
    await new Promise((resolve) => setImmediate(resolve));
    model.setRange(Date.UTC(2026, 0, 1), Date.UTC(2026, 0, 3));
    await new Promise((resolve) => setImmediate(resolve));
    model.setInstrument('ETHUSDT');
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal((requests[1] as { interval: string }).interval, '15m');
    assert.equal((requests.at(-1) as { symbol: string }).symbol, 'ETHUSDT');
    assert.equal(
      (configs.at(-1) as { instrument: string }).instrument,
      'ETHUSDT',
    );
    model.stop();
  });

  it('edits, locks, deletes, undoes and redoes persistent drawings', () => {
    const saved: ReturnType<typeof createAnalysis>[] = [
      createAnalysis('binance', 'BTCUSDT', 'Base', 'base'),
    ];
    const model = new CandlestickChartModel({
      widgetId: 'chart-a',
      analyses: saved,
      onAnalysesChange: (next) => {
        saved.splice(0, saved.length, ...next);
      },
      loadCandles: async () => response,
    });
    const drawing = model.addDrawing('trend-line', [
      { timeMs: 1_700_000_000_000, price: 100 },
      { timeMs: 1_700_000_060_000, price: 110 },
    ])!;
    assert.equal(drawing.exchange, 'binance');
    assert.equal(drawing.instrument, 'BTCUSDT');
    assert.equal(model.getSnapshot().undoAvailable, true);
    model.toggleSelectedDrawingLock();
    const locked = saved[0].drawings[0];
    assert.equal(locked.locked, true);
    model.updateDrawing(drawing.id, (item) => ({
      ...item,
      text: 'blocked edit',
    }));
    assert.equal(saved[0].drawings[0].text, undefined);
    model.toggleSelectedDrawingLock();
    model.deleteSelectedDrawing();
    assert.equal(saved[0].drawings.length, 0);
    model.undo();
    assert.equal(saved[0].drawings.length, 1);
    model.redo();
    assert.equal(saved[0].drawings.length, 0);
  });

  it('shares named analyses by market while keeping widget selections separate', () => {
    const analysisOne = createAnalysis(
      'binance',
      'BTCUSDT',
      'Plan A',
      'plan-a',
    );
    const analysisTwo = createAnalysis(
      'binance',
      'BTCUSDT',
      'Plan B',
      'plan-b',
    );
    const shared: ReturnType<typeof createAnalysis>[] = [
      analysisOne,
      analysisTwo,
    ];
    const configUpdates: unknown[] = [];
    const modelA = new CandlestickChartModel({
      widgetId: 'widget-a',
      analyses: shared,
      onConfigChange: (config) => configUpdates.push(config),
      onAnalysesChange: (next) => {
        shared.splice(0, shared.length, ...next);
      },
      loadCandles: async () => response,
    });
    const modelB = new CandlestickChartModel({
      widgetId: 'widget-b',
      analyses: shared,
      loadCandles: async () => response,
    });
    modelA.selectAnalysis('plan-b');
    assert.equal(modelA.getSnapshot().selectedAnalysisId, 'plan-b');
    assert.equal(modelB.getSnapshot().selectedAnalysisId, 'plan-a');
    assert.equal(
      (configUpdates[0] as { selectedAnalysisId: string }).selectedAnalysisId,
      'plan-b',
    );
  });

  it('renames and deletes saved analyses without affecting another market', () => {
    const shared = [
      createAnalysis('binance', 'BTCUSDT', 'Initial', 'initial'),
      createAnalysis('binance', 'ETHUSDT', 'Other market', 'other-market'),
    ];
    const model = new CandlestickChartModel({
      widgetId: 'named-analyses',
      analyses: shared,
      onAnalysesChange: (next) => {
        shared.splice(0, shared.length, ...next);
      },
      loadCandles: async () => response,
    });
    model.renameAnalysis('BTC plan');
    model.createNamedAnalysis('Second plan');
    const second = model.getSnapshot().selectedAnalysisId;
    model.deleteSelectedAnalysis();
    assert.equal(
      shared.some((item) => item.id === second),
      false,
    );
    assert.equal(
      shared.find((item) => item.id === 'initial')?.name,
      'BTC plan',
    );
    assert.equal(
      shared.some((item) => item.id === 'other-market'),
      true,
    );
    assert.equal(model.getSnapshot().selectedAnalysisId, 'initial');
  });

  it('aggregates shared live price updates into developing candles without inventing volume', async () => {
    const data = new BehaviorSubject<unknown>(undefined);
    const connection = {
      data,
      connection_state: new BehaviorSubject<ConnectionState>('connected'),
    };
    const model = new CandlestickChartModel({
      widgetId: 'live-chart',
      connection,
      loadCandles: async () => response,
    });
    model.start();
    const timestamp = Date.now();
    data.next(priceMessage(105, timestamp));
    data.next(priceMessage(108, timestamp + 1));
    try {
      await new Promise((resolve) => setTimeout(resolve, 70));
      const live = model.getSnapshot().candles.at(-1)!;
      assert.equal(live.live, true);
      assert.equal(live.open, 105);
      assert.equal(live.high, 108);
      assert.equal(live.close, 108);
      assert.equal(live.base_volume, null);
      assert.equal(model.getSnapshot().liveConnected, true);
    } finally {
      model.stop();
    }
  });

  it('accepts every manual drawing tool with its required timestamp/price anchors', () => {
    const tools = [
      ['trend-line', 2],
      ['horizontal-line', 1],
      ['vertical-line', 1],
      ['ray', 2],
      ['fibonacci-retracement', 2],
      ['fibonacci-extension', 2],
      ['rectangle', 2],
      ['parallel-channel', 3],
      ['long-risk-reward', 3],
      ['short-risk-reward', 3],
      ['text', 1],
    ] as const;
    const model = new CandlestickChartModel({
      widgetId: 'tools',
      loadCandles: async () => response,
    });
    const anchors = [
      { timeMs: 1_700_000_000_000, price: 100 },
      { timeMs: 1_700_000_060_000, price: 110 },
      { timeMs: 1_700_000_120_000, price: 95 },
    ];
    for (const [type, count] of tools) {
      const drawing = model.addDrawing(type, anchors.slice(0, count));
      assert.equal(drawing?.type, type);
      assert.equal(drawing?.anchors.length, count);
      assert.equal(drawing?.geometryVersion, 1);
      assert.equal(drawing?.source, 'manual');
    }
  });
});
