import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  exponentialMovingAverage,
  simpleMovingAverage,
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

  it('calculates close-based EMA using the conventional 2/(period+1) weight', () => {
    assert.deepEqual(exponentialMovingAverage(bars, 3), [10, 11, 12.5, 14.25]);
  });
});
