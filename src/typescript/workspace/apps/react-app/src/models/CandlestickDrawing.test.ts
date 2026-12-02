import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  analysisScope,
  createAnalysis,
  createDrawing,
  nearestOhlcAnchor,
  translateDrawing,
  type DeferredPriceAlertAttachment,
} from './CandlestickDrawing';

describe('candlestick drawing geometry', () => {
  it('persists stable IDs and versioned market-coordinate geometry', () => {
    const analysis = createAnalysis(
      'Binance',
      'btcusdt',
      'Intraday',
      'analysis-1',
    );
    const drawing = createDrawing(
      'trend-line',
      'binance',
      'BTCUSDT',
      [
        { timeMs: 1_000, price: 10 },
        { timeMs: 2_000, price: 20 },
      ],
      'drawing-1',
    );

    assert.equal(analysis.id, 'analysis-1');
    assert.equal(analysis.schemaVersion, 1);
    assert.equal(analysis.exchange, 'binance');
    assert.equal(drawing.id, 'drawing-1');
    assert.equal(drawing.geometryVersion, 1);
    assert.deepEqual(drawing.anchors, [
      { timeMs: 1_000, price: 10 },
      { timeMs: 2_000, price: 20 },
    ]);
    assert.equal(analysisScope('BINANCE', 'btc-usdt'), 'binance:BTC-USDT');
  });

  it('snaps to an OHLC value and translates anchors without screen coordinates', () => {
    const candle = {
      open_time_ms: 1_000,
      open: 10,
      high: 15,
      low: 8,
      close: 12,
    };
    assert.deepEqual(
      nearestOhlcAnchor({ timeMs: 1_010, price: 14.9 }, [candle]),
      {
        timeMs: 1_000,
        price: 15,
      },
    );
    const drawing = createDrawing(
      'horizontal-line',
      'binance',
      'BTCUSDT',
      [{ timeMs: 1_000, price: 12 }],
      'level-1',
    );
    assert.deepEqual(
      translateDrawing(drawing, { timeMs: 60_000, price: 2 }).anchors,
      [{ timeMs: 61_000, price: 14 }],
    );
  });

  it('keeps future alerts as data attachments to stable drawing geometry', () => {
    const attachment: DeferredPriceAlertAttachment = {
      drawingId: 'level-1',
      drawingType: 'horizontal-line',
      geometryVersion: 1,
      conditions: ['touch', 'crossing', 'breakout', 'candle-close'],
      interval: '5m',
      enabled: false,
    };
    assert.equal(attachment.drawingId, 'level-1');
    assert.deepEqual(attachment.conditions, [
      'touch',
      'crossing',
      'breakout',
      'candle-close',
    ]);
  });
});
