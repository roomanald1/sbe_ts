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
  const result: Array<number | undefined> = Array(candles.length).fill(
    undefined,
  );
  if (candles.length < period) return result;
  let value =
    candles.slice(0, period).reduce((sum, candle) => sum + candle.close, 0) /
    period;
  result[period - 1] = value;
  for (let index = period; index < candles.length; index += 1) {
    value = alpha * candles[index].close + (1 - alpha) * value;
    result[index] = value;
  }
  return result;
}

export type BollingerBand = { middle: number; upper: number; lower: number };

export function bollingerBands(
  candles: readonly Candle[],
  period = 20,
  deviations = 2,
): Array<BollingerBand | undefined> {
  if (!Number.isInteger(period) || period < 1)
    throw new RangeError('Bollinger period must be a positive integer');
  if (!Number.isFinite(deviations) || deviations < 0)
    throw new RangeError('Bollinger deviations must be a non-negative number');
  const averages = simpleMovingAverage(candles, period);
  return candles.map((_, index) => {
    const middle = averages[index];
    if (middle === undefined) return undefined;
    const window = candles.slice(index - period + 1, index + 1);
    const variance =
      window.reduce((sum, candle) => sum + (candle.close - middle) ** 2, 0) /
      period;
    const width = Math.sqrt(variance) * deviations;
    return { middle, upper: middle + width, lower: middle - width };
  });
}

/** Session VWAP resets at midnight UTC and is unavailable if candle volume is missing. */
export function utcSessionVwap(
  candles: readonly Candle[],
): Array<number | undefined> {
  const result: Array<number | undefined> = [];
  let session = '';
  let notional = 0;
  let volume = 0;
  let complete = true;
  for (const candle of candles) {
    const nextSession = new Date(candle.open_time_ms)
      .toISOString()
      .slice(0, 10);
    if (nextSession !== session) {
      session = nextSession;
      notional = 0;
      volume = 0;
      complete = true;
    }
    const candleVolume = candle.base_volume;
    if (
      candleVolume === null ||
      !Number.isFinite(candleVolume) ||
      candleVolume < 0
    ) {
      complete = false;
      result.push(undefined);
      continue;
    }
    if (candleVolume > 0) {
      const typicalPrice = (candle.high + candle.low + candle.close) / 3;
      notional += typicalPrice * candleVolume;
      volume += candleVolume;
    }
    result.push(complete && volume > 0 ? notional / volume : undefined);
  }
  return result;
}

export function relativeStrengthIndex(
  candles: readonly Candle[],
  period = 14,
): Array<number | undefined> {
  if (!Number.isInteger(period) || period < 1)
    throw new RangeError('RSI period must be a positive integer');
  const result: Array<number | undefined> = Array(candles.length).fill(
    undefined,
  );
  if (candles.length <= period) return result;
  let gain = 0;
  let loss = 0;
  for (let index = 1; index <= period; index += 1) {
    const change = candles[index].close - candles[index - 1].close;
    gain += Math.max(change, 0);
    loss += Math.max(-change, 0);
  }
  gain /= period;
  loss /= period;
  const rsi = () => (loss === 0 ? 100 : 100 - 100 / (1 + gain / loss));
  result[period] = rsi();
  for (let index = period + 1; index < candles.length; index += 1) {
    const change = candles[index].close - candles[index - 1].close;
    gain = (gain * (period - 1) + Math.max(change, 0)) / period;
    loss = (loss * (period - 1) + Math.max(-change, 0)) / period;
    result[index] = rsi();
  }
  return result;
}

export type MacdPoint = { macd: number; signal: number; histogram: number };

export function macdSeries(
  candles: readonly Candle[],
  fastPeriod = 12,
  slowPeriod = 26,
  signalPeriod = 9,
): Array<MacdPoint | undefined> {
  if (
    fastPeriod < 1 ||
    slowPeriod <= fastPeriod ||
    signalPeriod < 1 ||
    !Number.isInteger(fastPeriod) ||
    !Number.isInteger(slowPeriod) ||
    !Number.isInteger(signalPeriod)
  )
    throw new RangeError(
      'MACD periods must be positive integers with slow greater than fast',
    );
  const fast = exponentialMovingAverage(candles, fastPeriod);
  const slow = exponentialMovingAverage(candles, slowPeriod);
  const raw = fast.map((value, index) =>
    value === undefined || slow[index] === undefined
      ? undefined
      : value - slow[index]!,
  );
  const alpha = 2 / (signalPeriod + 1);
  const result: Array<MacdPoint | undefined> = Array(candles.length).fill(
    undefined,
  );
  const first = raw.findIndex((value) => value !== undefined);
  if (first < 0 || candles.length - first < signalPeriod) return result;
  let signal = 0;
  for (let index = first; index < first + signalPeriod; index += 1)
    signal += raw[index]!;
  signal /= signalPeriod;
  for (
    let index = first + signalPeriod - 1;
    index < candles.length;
    index += 1
  ) {
    const macd = raw[index];
    if (macd === undefined) continue;
    if (index > first + signalPeriod - 1)
      signal = alpha * macd + (1 - alpha) * signal;
    result[index] = { macd, signal, histogram: macd - signal };
  }
  return result;
}
