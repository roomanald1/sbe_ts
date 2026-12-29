import type { Candle } from './CandlestickChartModel';

export function simpleMovingAverage(
  candles: readonly Candle[],
  period: number,
): Array<number | undefined> {
  if (!Number.isInteger(period) || period < 1)
    throw new RangeError('SMA period must be a positive integer');
  const result: Array<number | undefined> = [];
  let sum = 0;
  for (let index = 0; index < candles.length; index += 1) {
    sum += candles[index].close;
    if (index >= period) sum -= candles[index - period].close;
    result.push(index + 1 >= period ? sum / period : undefined);
  }
  return result;
}

export function exponentialMovingAverage(
  candles: readonly Candle[],
  period: number,
): Array<number | undefined> {
  if (!Number.isInteger(period) || period < 1)
    throw new RangeError('EMA period must be a positive integer');
  if (!candles.length) return [];
  const alpha = 2 / (period + 1);
  const result: Array<number | undefined> = [];
  let value = candles[0].close;
  for (const [index, candle] of candles.entries()) {
    value =
      index === 0 ? candle.close : alpha * candle.close + (1 - alpha) * value;
    result.push(value);
  }
  return result;
}
