import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  bollingerBands,
  exponentialMovingAverage,
  macdSeries,
  relativeStrengthIndex,
  simpleMovingAverage,
  utcSessionVwap,
} from './MarketChartIndicators';
import type { Candle } from './CandlestickChartModel';

const bars = [10, 12, 14, 16].map((close, index) => ({
  open_time_ms: index * 60_000,
  close_time_ms: index * 60_000 + 59_999,
  open: close,
  high: close,
  low: close,
  close,
  base_volume: 1,
  quote_volume: close,
  trade_count: 1,
})) satisfies Candle[];

describe('market chart indicators', () => {
  it('calculates close-based SMA with no values before the full period', () => {
    assert.deepEqual(simpleMovingAverage(bars, 3), [
      undefined,
      undefined,
      12,
      14,
    ]);
  });

  it('seeds EMA with a full-period SMA and uses the conventional weight', () => {
    assert.deepEqual(exponentialMovingAverage(bars, 3), [
      undefined,
      undefined,
      12,
      14,
    ]);
  });

  it('calculates Bollinger bands with population standard deviation', () => {
    const bands = bollingerBands(bars, 3, 2);
    assert.equal(bands[1], undefined);
    assert.deepEqual(bands[2], {
      middle: 12,
      upper: 15.265986323710905,
      lower: 8.734013676289095,
    });
  });

  it('calculates a volume-weighted session line and resets at UTC midnight', () => {
    const sessionBars = [
      {
        ...bars[0],
        open_time_ms: Date.UTC(2026, 0, 1, 23),
        high: 12,
        low: 8,
        close: 10,
        base_volume: 2,
      },
      {
        ...bars[1],
        open_time_ms: Date.UTC(2026, 0, 1, 23, 30),
        high: 22,
        low: 18,
        close: 20,
        base_volume: 1,
      },
      {
        ...bars[2],
        open_time_ms: Date.UTC(2026, 0, 2),
        high: 32,
        low: 28,
        close: 30,
        base_volume: 1,
      },
    ];
    assert.deepEqual(utcSessionVwap(sessionBars), [10, 13.333333333333334, 30]);
    assert.deepEqual(
      utcSessionVwap([
        { ...sessionBars[0], base_volume: null },
        sessionBars[1],
      ]),
      [undefined, undefined],
    );
  });

  it('calculates Wilder RSI and leaves the warm-up period unavailable', () => {
    const rising = Array.from({ length: 16 }, (_, index) => ({
      ...bars[0],
      open_time_ms: index,
      close: 100 + index,
    }));
    const values = relativeStrengthIndex(rising, 14);
    assert.equal(values[13], undefined);
    assert.equal(values[14], 100);
    assert.equal(values[15], 100);
  });

  it('calculates MACD only after slow and signal warm-up are complete', () => {
    const longBars = Array.from({ length: 50 }, (_, index) => ({
      ...bars[0],
      open_time_ms: index,
      close: 100 + Math.sin(index / 4) * 5 + index * 0.1,
    }));
    const values = macdSeries(longBars);
    assert.equal(values[32], undefined);
    assert.ok(values[33]);
    assert.equal(values[49]!.histogram, values[49]!.macd - values[49]!.signal);
  });
});
