import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  getHistoricalCandles,
  setCandleHistoryRequesterForTests,
  type HistoricalCandleRequest,
} from './feed_handlers_rsocket';

afterEach(() => setCandleHistoryRequesterForTests());

describe('FeedHandlers historical candles', () => {
  it('forwards chart interval, range and older cursor through the shared route client', async () => {
    let received: HistoricalCandleRequest | undefined;
    setCandleHistoryRequesterForTests(async (request) => {
      received = request;
      return {
        schema_version: 1,
        source: 'FeedHandlers',
        interval: request.interval,
        start_time_ms: request.startTimeMs,
        end_time_ms: request.endTimeMs,
        older_cursor_open_time_ms: request.olderThanOpenTimeMs ?? null,
        fetched_at_ms: 10,
        candles: { [request.symbol]: [] },
      };
    });
    const result = await getHistoricalCandles({
      exchange: 'binance',
      symbol: 'BTCUSDT',
      interval: '15m',
      startTimeMs: 1_000,
      endTimeMs: 2_000,
      olderThanOpenTimeMs: 1_500,
      limit: 100,
    });
    assert.deepEqual(received, {
      exchange: 'binance',
      symbol: 'BTCUSDT',
      interval: '15m',
      startTimeMs: 1_000,
      endTimeMs: 2_000,
      olderThanOpenTimeMs: 1_500,
      limit: 100,
    });
    assert.equal(result.older_cursor_open_time_ms, 1_500);
  });
});
