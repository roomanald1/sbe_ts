import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { BehaviorSubject } from 'rxjs';
import {
  CANDLE_RANGE_PRESETS,
  CANDLE_INTERVAL_MILLISECONDS,
  CANDLE_HISTORY_PAGE_LIMIT,
  CANDLE_SUPPORTED_INSTRUMENTS,
  CandlestickChartModel,
  projectStructureOccurrences,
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
  it('persists object-list visibility through the widget config', () => {
    let savedConfig: import('./CandlestickChartModel').CandlestickWidgetConfig =
      {
        instrument: 'BTC-USDT',
        objectListVisible: false,
      };
    const model = new CandlestickChartModel({
      widgetId: 'object-list-persistence',
      config: savedConfig,
      onConfigChange: (config) => {
        savedConfig = { ...config };
      },
    });

    model.setObjectListVisible(true);
    assert.equal(model.getSnapshot().objectListVisible, true);
    assert.equal(savedConfig.objectListVisible, true);

    const reloaded = new CandlestickChartModel({
      widgetId: 'object-list-persistence-reloaded',
      config: savedConfig,
    });
    assert.equal(reloaded.getSnapshot().objectListVisible, true);
    model.stop();
    reloaded.stop();
  });

  it('persists price scale, indicator and chart synchronization preferences', () => {
    let savedConfig: import('./CandlestickChartModel').CandlestickWidgetConfig =
      {};
    const model = new CandlestickChartModel({
      widgetId: 'market-chart-preferences',
      config: savedConfig,
      onConfigChange: (config) => {
        savedConfig = { ...config };
      },
    });
    model.setPriceScaleMode('percentage');
    model.setSma20Visible(true);
    model.setEma50Visible(true);
    model.setChartIndicatorConfig({
      ema20Visible: true,
      sma200Visible: true,
      vwapVisible: true,
      bollingerVisible: true,
      oscillatorMode: 'rsi',
    });
    model.setCrosshairSync(true);
    model.setVisibleTimeRangeSync(true);
    const reloaded = new CandlestickChartModel({
      widgetId: 'market-chart-preferences-reloaded',
      config: savedConfig,
    });
    assert.equal(reloaded.getSnapshot().priceScaleMode, 'percentage');
    assert.equal(reloaded.getSnapshot().sma20Visible, true);
    assert.equal(reloaded.getSnapshot().ema50Visible, true);
    assert.equal(reloaded.getSnapshot().ema20Visible, true);
    assert.equal(reloaded.getSnapshot().sma200Visible, true);
    assert.equal(reloaded.getSnapshot().vwapVisible, true);
    assert.equal(reloaded.getSnapshot().bollingerVisible, true);
    assert.equal(reloaded.getSnapshot().oscillatorMode, 'rsi');
    assert.equal(reloaded.getSnapshot().syncCrosshair, true);
    assert.equal(reloaded.getSnapshot().syncVisibleTimeRange, true);
    model.stop();
    reloaded.stop();
  });

  it('restores object-list visibility after widget reload from browser storage', () => {
    const originalStorage = Object.getOwnPropertyDescriptor(
      globalThis,
      'localStorage',
    );
    const values = new Map<string, string>();
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: {
        getItem: (key: string) => values.get(key) ?? null,
        setItem: (key: string, value: string) => {
          values.set(key, value);
        },
      } as unknown as Storage,
    });
    try {
      const model = new CandlestickChartModel({
        widgetId: 'object-list-browser-storage',
        config: {},
      });
      model.setObjectListVisible(true);
      const reloaded = new CandlestickChartModel({
        widgetId: 'object-list-browser-storage',
        config: {},
      });
      assert.equal(reloaded.getSnapshot().objectListVisible, true);
      model.stop();
      reloaded.stop();
    } finally {
      if (originalStorage)
        Object.defineProperty(globalThis, 'localStorage', originalStorage);
      else delete (globalThis as { localStorage?: Storage }).localStorage;
    }
  });

  it('persists Market indicator preferences for single-screen chart widgets', () => {
    const originalStorage = Object.getOwnPropertyDescriptor(
      globalThis,
      'localStorage',
    );
    const values = new Map<string, string>();
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: {
        getItem: (key: string) => values.get(key) ?? null,
        setItem: (key: string, value: string) => values.set(key, value),
      } as unknown as Storage,
    });
    try {
      const model = new CandlestickChartModel({
        widgetId: 'single-screen-indicator-preferences',
        config: {},
      });
      model.setChartIndicatorConfig({
        ema20Visible: true,
        sma200Visible: true,
        vwapVisible: true,
        bollingerVisible: true,
        oscillatorMode: 'macd',
      });
      const reloaded = new CandlestickChartModel({
        widgetId: 'single-screen-indicator-preferences',
        config: {},
      });
      assert.equal(reloaded.getSnapshot().ema20Visible, true);
      assert.equal(reloaded.getSnapshot().sma200Visible, true);
      assert.equal(reloaded.getSnapshot().vwapVisible, true);
      assert.equal(reloaded.getSnapshot().bollingerVisible, true);
      assert.equal(reloaded.getSnapshot().oscillatorMode, 'macd');
      model.stop();
      reloaded.stop();
    } finally {
      if (originalStorage)
        Object.defineProperty(globalThis, 'localStorage', originalStorage);
      else delete (globalThis as { localStorage?: Storage }).localStorage;
    }
  });

  it('keeps decision-time candle history at or before its authoritative cutoff and retains source metadata', async () => {
    const later = {
      ...candle,
      open_time_ms: candle.close_time_ms + 1,
      close_time_ms: candle.close_time_ms + 60_000,
      open: 105,
      high: 120,
      low: 100,
      close: 115,
    };
    let requestedEndMs = Number.POSITIVE_INFINITY;
    const model = new CandlestickChartModel({
      widgetId: 'decision-time-cutoff',
      config: {
        instrument: 'BTC-USDT',
        interval: '1m',
        rangePreset: 'custom',
        rangeStartMs: candle.open_time_ms,
        rangeEndMs: later.close_time_ms,
      },
      maxCandleCloseTimeMs: candle.close_time_ms,
      loadCandles: async (request) => {
        requestedEndMs = request.endTimeMs;
        return {
          ...response,
          interval: request.interval,
          candles: { BTCUSDT: [candle, later] },
        };
      },
    });
    model.start();
    await new Promise((resolve) => setImmediate(resolve));

    const state = model.getSnapshot();
    assert.deepEqual(
      state.candles.map((item) => item.close_time_ms),
      [candle.close_time_ms],
    );
    assert.equal(state.historySource, response.source);
    assert.equal(state.historyFetchedAtMs, response.fetched_at_ms);
    assert.ok(requestedEndMs <= candle.close_time_ms);
    model.stop();
  });

  it('restricts selection to FeedHandlers allowlisted pairs and exposes short history ranges', async () => {
    const requests: Array<{
      symbol: string;
      startTimeMs: number;
      endTimeMs: number;
    }> = [];
    const configs: Array<{
      instrument?: string;
      rangePreset?: string;
      rangeStartMs?: number;
      rangeEndMs?: number;
    }> = [];
    const model = new CandlestickChartModel({
      widgetId: 'allowlist-range',
      config: { instrument: 'ETHUSDT', interval: '1m' },
      loadCandles: async (request) => {
        requests.push(request);
        return response;
      },
      onConfigChange: (config) => configs.push(config),
    });
    assert.deepEqual(CANDLE_SUPPORTED_INSTRUMENTS, [
      'BTC-USDT',
      'ETH-USDT',
      'BNB-USDT',
      'XRP-USDT',
      'SOL-USDT',
      'ADA-USDT',
      'DOGE-USDT',
      'LTC-USDT',
      'TRX-USDT',
      'LINK-USDT',
      'BCH-USDT',
      'XLM-USDT',
      'ETC-USDT',
      'FIL-USDT',
      'AVAX-USDT',
      'DOT-USDT',
    ]);
    assert.deepEqual(
      CANDLE_RANGE_PRESETS.map(({ value }) => value),
      ['30m', '1h', '4h', '12h', '1d', '1w', '1M', '3M', '6M', '1y', 'custom'],
    );
    assert.equal(model.getSnapshot().instrument, 'ETH-USDT');
    model.setInstrument('PEPEUSDT');
    assert.equal(model.getSnapshot().instrument, 'ETH-USDT');
    model.setRangePreset('30m');
    await new Promise((resolve) => setImmediate(resolve));
    const shortRange = requests.at(-1)!;
    assert.equal(shortRange.symbol, 'ETHUSDT');
    assert.ok(shortRange.startTimeMs <= model.getSnapshot().rangeStartMs);
    assert.ok(shortRange.endTimeMs >= model.getSnapshot().rangeEndMs);
    assert.equal(
      model.getSnapshot().rangeEndMs - model.getSnapshot().rangeStartMs,
      30 * 60_000,
    );
    const start = Date.UTC(2026, 0, 2, 12, 3);
    const end = Date.UTC(2026, 0, 2, 14, 7);
    model.setRange(start, end);
    assert.equal(model.getSnapshot().rangePreset, 'custom');
    assert.equal(model.getSnapshot().rangeStartMs, start);
    assert.equal(model.getSnapshot().rangeEndMs, end);
    assert.equal(configs.at(-1)?.rangePreset, 'custom');
    assert.equal(configs.at(-1)?.instrument, 'ETHUSDT');
    model.stop();
  });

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
      'ETH-USDT',
    );
    model.stop();
  });

  it('keeps same-candle historical trade ranges strictly before the exclusive cursor and within the exchange page cap', async () => {
    const opened = Date.UTC(2026, 11, 15, 14, 10, 30);
    let requested: Record<string, number> | undefined;
    const model = new CandlestickChartModel({
      widgetId: 'short-historical-trade',
      config: {
        instrument: 'BNB-USDT',
        interval: '1m',
        rangePreset: 'custom',
        rangeStartMs: opened,
        rangeEndMs: opened + 15_000,
      },
      loadCandles: async (request) => {
        requested = request as unknown as Record<string, number>;
        return { ...response, candles: { BNBUSDT: [] } };
      },
    });
    model.start();
    await new Promise((resolve) => setImmediate(resolve));
    assert.ok(requested);
    assert.ok(requested.startTimeMs < requested.olderThanOpenTimeMs);
    assert.equal(
      requested.olderThanOpenTimeMs,
      Math.floor((opened + 15_000) / 60_000) * 60_000 + 60_000,
      'the exclusive cursor advances past the candle containing the closed-trade boundary',
    );
    assert.equal(requested.olderThanOpenTimeMs, requested.endTimeMs);
    assert.equal(requested.limit, CANDLE_HISTORY_PAGE_LIMIT);
    model.stop();
  });

  it('keeps the requested observation horizon in view when exchange candles end before the latest authoritative marker', async () => {
    const rangeStartMs = candle.open_time_ms;
    const rangeEndMs = rangeStartMs + 6 * 3_600_000;
    const model = new CandlestickChartModel({
      widgetId: 'trade-observation-horizon',
      config: {
        instrument: 'BTC-USDT',
        interval: '1h',
        rangePreset: 'custom',
        rangeStartMs,
        rangeEndMs,
      },
      loadCandles: async () => ({
        ...response,
        candles: { BTCUSDT: [candle] },
      }),
    });
    model.start();
    await new Promise((resolve) => setImmediate(resolve));
    const viewport = model.getSnapshot().viewport;
    assert.ok(viewport);
    assert.ok(viewport.startTimeMs <= rangeStartMs);
    assert.ok(viewport.endTimeMs >= rangeEndMs);
    assert.ok(
      rangeStartMs + 4 * 3_600_000 <= viewport.endTimeMs,
      'authoritative extrema later than the last completed exchange candle remain in the chart timeline',
    );
    model.stop();
  });

  it('sorts and deduplicates overlapping older pages and stops on an empty non-progressing page', async () => {
    const current = { ...candle };
    const older = {
      ...candle,
      open_time_ms: candle.open_time_ms - 3_600_000,
      close_time_ms: candle.close_time_ms - 3_600_000,
      open: 98,
      high: 109,
      low: 88,
      close: 100,
    };
    let calls = 0;
    const model = new CandlestickChartModel({
      widgetId: 'older-page-progress',
      config: {
        instrument: 'BTC-USDT',
        interval: '1h',
        rangePreset: 'custom',
        rangeStartMs: older.open_time_ms - 3 * 3_600_000,
        rangeEndMs: current.close_time_ms,
      },
      loadCandles: async () => {
        calls += 1;
        if (calls === 1)
          return {
            ...response,
            older_cursor_open_time_ms: current.open_time_ms,
            candles: { BTCUSDT: [current] },
          };
        if (calls === 2)
          return {
            ...response,
            older_cursor_open_time_ms: older.open_time_ms,
            candles: { BTCUSDT: [current, older] },
          };
        return {
          ...response,
          older_cursor_open_time_ms: null,
          candles: { BTCUSDT: [] },
        };
      },
    });
    model.start();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(model.getSnapshot().canLoadOlder, true);
    await model.loadOlder();
    assert.deepEqual(
      model.getSnapshot().candles.map((item) => item.open_time_ms),
      [older.open_time_ms, current.open_time_ms],
    );
    assert.equal(model.getSnapshot().candles.length, 2);
    assert.equal(model.getSnapshot().canLoadOlder, true);
    await model.loadOlder();
    assert.equal(model.getSnapshot().candles.length, 2);
    assert.equal(model.getSnapshot().canLoadOlder, false);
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
    assert.equal(drawing.instrument, 'BTC-USDT');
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

  it('duplicates the selected manual drawing with anchored geometry and persistence', () => {
    const saved: ReturnType<typeof createAnalysis>[] = [
      createAnalysis('binance', 'BTCUSDT', 'Base', 'base'),
    ];
    const model = new CandlestickChartModel({
      widgetId: 'chart-duplicate',
      analyses: saved,
      onAnalysesChange: (analyses) =>
        saved.splice(0, saved.length, ...analyses),
      loadCandles: async () => response,
    });
    const drawing = model.addDrawing('horizontal-line', [
      { timeMs: 1000, price: 42.5 },
    ]);
    assert.ok(drawing);
    model.duplicateSelectedDrawing();
    const duplicate = model.getSnapshot().analyses[0].drawings[1];
    assert.notEqual(duplicate.id, drawing.id);
    assert.equal(duplicate.anchors[0].price, 42.5);
    assert.equal(
      duplicate.anchors[0].timeMs,
      drawing.anchors[0].timeMs +
        CANDLE_INTERVAL_MILLISECONDS[model.getSnapshot().interval] * 2,
    );
    assert.equal(saved[0].drawings.length, 2);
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

  it('keeps replay cursor on closed bars and isolates the chart model from live ticks', async () => {
    const second = {
      ...candle,
      open_time_ms: candle.open_time_ms + CANDLE_INTERVAL_MILLISECONDS['1h'],
      close_time_ms: candle.close_time_ms + CANDLE_INTERVAL_MILLISECONDS['1h'],
      open: 105,
      high: 115,
      low: 100,
      close: 112,
    };
    const data = new BehaviorSubject<unknown>(undefined);
    const model = new CandlestickChartModel({
      widgetId: 'historical-replay-isolation',
      connection: {
        data,
        connection_state: new BehaviorSubject<ConnectionState>('connected'),
      },
      config: {
        instrument: 'BTC-USDT',
        interval: '1h',
        rangePreset: 'custom',
        rangeStartMs: candle.open_time_ms,
        rangeEndMs: second.close_time_ms,
      },
      loadCandles: async () => ({
        ...response,
        interval: '1h',
        candles: { BTCUSDT: [candle, second] },
      }),
    });
    try {
      model.start();
      await new Promise((resolve) => setImmediate(resolve));
      model.setReplayCursor(candle.open_time_ms);
      assert.equal(model.getSnapshot().replayEnabled, true);
      assert.equal(model.getSnapshot().replayCursorMs, candle.open_time_ms);
      model.stepReplay(1);
      assert.equal(model.getSnapshot().replayCursorMs, second.open_time_ms);
      const candlesBeforeLiveTick = model.getSnapshot().candles;
      data.next(priceMessage(999, Date.now()));
      await new Promise((resolve) => setTimeout(resolve, 70));
      assert.equal(model.getSnapshot().candles, candlesBeforeLiveTick);
      assert.equal(
        model.getSnapshot().candles.some((item) => item.live),
        false,
      );
      model.exitReplay();
      assert.equal(model.getSnapshot().replayEnabled, false);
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
      model.deleteSelectedDrawing();
      assert.equal(
        model
          .getSnapshot()
          .analyses.find(
            (analysis) =>
              analysis.id === model.getSnapshot().selectedAnalysisId,
          )?.drawings.length,
        0,
      );
    }
  });

  it('projects source REV-SFP and CONT-BP geometry without inventing lifecycle or lineage', () => {
    const reversal = {
      detector_id: 'REV-SFP:v1',
      result: 'match',
      direction: 'bullish',
      timeframe_ms: 60_000,
      availability: 'available',
      observed_at_ms: 1_700_000_000_500,
      level: 100,
      sweep_extreme: 95,
      target_level: 110,
      occurred_at_ms: 1_700_000_000_000,
      detected_at_ms: 1_700_000_000_200,
      confirmed_at_ms: 1_700_000_000_500,
      expiry_at_ms: null,
    };
    const continuation = {
      detector_id: 'CONT-BP:v1',
      result: 'match',
      direction: 'bullish',
      timeframe_ms: 60_000,
      availability: 'available',
      observed_at_ms: 1_700_000_001_000,
      boundary_level: 120,
      breakout_at_ms: 1_700_000_000_700,
      retest_at_ms: 1_700_000_000_900,
      expiry_at_ms: null,
      opportunity_cluster_id: 'cluster-1',
      catalogue_id: 'CONT-BP',
      opportunity_identity_version: 1,
      detector_version: 'CONT-BP:v1',
      variant_id: 'default',
      parameters_sha256: 'sha256:abc',
    };
    const projected = projectStructureOccurrences([reversal], [continuation]);
    assert.equal(projected.length, 2);
    assert.deepEqual(projected[0].points, [
      { timeMs: reversal.occurred_at_ms, price: 100, role: 'level' },
      { timeMs: reversal.occurred_at_ms, price: 95, role: 'sweep-extreme' },
      { timeMs: reversal.occurred_at_ms, price: 110, role: 'target' },
    ]);
    assert.equal(projected[0].lineage.status, 'unknown');
    assert.equal(projected[0].lifecycle, 'unknown');
    assert.equal(projected[0].decisionTimeMs, reversal.confirmed_at_ms);
    assert.equal(projected[1].lineage.opportunityClusterId, 'cluster-1');
    assert.deepEqual(
      projected[1].points.map(({ timeMs, price, role }) => ({
        timeMs,
        price,
        role,
      })),
      [
        { timeMs: continuation.breakout_at_ms, price: 120, role: 'breakout' },
        { timeMs: continuation.retest_at_ms, price: 120, role: 'retest' },
      ],
    );
    assert.equal(
      projectStructureOccurrences(
        [
          {
            ...reversal,
            detector_id: 'REV-PIN:v1',
            level: null,
            occurred_at_ms: null,
          },
        ],
        [],
      ).length,
      0,
      'price-less detector hypotheses are not plotted at synthetic prices',
    );

    const model = new CandlestickChartModel({
      widgetId: 'structure-projection',
      loadCandles: async () => response,
    });
    model.setStructureProjections('BTCUSDT', [reversal], [continuation]);
    assert.equal(model.getSnapshot().structureOccurrences.length, 2);
    model.stop();
  });
});
