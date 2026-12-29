import { BehaviorSubject, Subscription, bufferTime, filter } from 'rxjs';
import type { Connection } from '../connection';
import {
  decodeSymbolPriceBatch,
  type SymbolPriceTick,
} from '../types/symbol_price';
import {
  getHistoricalCandles,
  type HistoricalCandle,
  type HistoricalCandleRequest,
  type HistoricalCandleResponse,
} from '../feed_handlers_rsocket';
import {
  analysisScope,
  createAnalysis,
  createDrawing,
  nearestOhlcAnchor,
  THREE_POINT_DRAWINGS,
  type CandlestickAnalysis,
  type CandlestickDrawing,
  type ChartPoint,
  type DrawingType,
} from './CandlestickDrawing';

export const CANDLE_INTERVALS = [
  '1m',
  '3m',
  '5m',
  '15m',
  '30m',
  '1h',
  '2h',
  '4h',
  '6h',
  '8h',
  '12h',
  '1d',
  '3d',
  '1w',
  '1M',
] as const;
export const CANDLE_EXCHANGES = ['binance'] as const;
export const CANDLE_SUPPORTED_INSTRUMENTS = [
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
] as const;
export const CANDLE_HISTORY_PAGE_LIMIT = 1000;
export const CANDLE_RANGE_PRESETS = [
  { value: '30m', label: 'Last 30 minutes' },
  { value: '1h', label: 'Last hour' },
  { value: '4h', label: 'Last 4 hours' },
  { value: '12h', label: 'Last 12 hours' },
  { value: '1d', label: 'Last day' },
  { value: '1w', label: 'Last week' },
  { value: '1M', label: 'Last month' },
  { value: '3M', label: 'Last 3 months' },
  { value: '6M', label: 'Last 6 months' },
  { value: '1y', label: 'Last year' },
  { value: 'custom', label: 'Custom times' },
] as const;
export type CandleRangePreset = (typeof CANDLE_RANGE_PRESETS)[number]['value'];
export type CandleInterval = (typeof CANDLE_INTERVALS)[number];

export const CANDLE_INTERVAL_MILLISECONDS: Record<CandleInterval, number> = {
  '1m': 60_000,
  '3m': 180_000,
  '5m': 300_000,
  '15m': 900_000,
  '30m': 1_800_000,
  '1h': 3_600_000,
  '2h': 7_200_000,
  '4h': 14_400_000,
  '6h': 21_600_000,
  '8h': 28_800_000,
  '12h': 43_200_000,
  '1d': 86_400_000,
  '3d': 259_200_000,
  '1w': 604_800_000,
  '1M': 2_592_000_000,
};
// FeedHandlers historical requests permit up to 1,000 records (Binance's
// exchange endpoint limit). Keep this separate from local retention so cursors always
// advance by a page the API can actually return.
const HISTORICAL_PAGE_LIMIT = CANDLE_HISTORY_PAGE_LIMIT;
const HISTORICAL_LIMIT = 500;
const MAX_HISTORY_RANGE_MS = 366 * 86_400_000;

export type Candle = Omit<HistoricalCandle, 'base_volume'> & {
  base_volume: number | null;
  live?: boolean;
};

function mergeUniqueCandles(
  existing: Candle[],
  older: HistoricalCandle[],
): Candle[] {
  const byOpenTime = new Map<number, Candle>();
  for (const candle of existing) byOpenTime.set(candle.open_time_ms, candle);
  for (const candle of older) {
    if (!byOpenTime.has(candle.open_time_ms))
      byOpenTime.set(candle.open_time_ms, {
        ...candle,
        base_volume: candle.base_volume,
      });
  }
  return [...byOpenTime.values()].sort(
    (left, right) => left.open_time_ms - right.open_time_ms,
  );
}
export type CandlestickWidgetConfig = {
  exchange?: string;
  instrument?: string;
  interval?: CandleInterval;
  rangeStartMs?: number;
  rangeEndMs?: number;
  rangePreset?: CandleRangePreset;
  selectedAnalysisId?: string;
  drawingsVisible?: boolean;
  keepDrawing?: boolean;
  tradingEvidenceVisible?: boolean;
  priceScaleMode?: 'linear' | 'logarithmic' | 'percentage';
  sma20Visible?: boolean;
  ema50Visible?: boolean;
  ema20Visible?: boolean;
  sma200Visible?: boolean;
  vwapVisible?: boolean;
  bollingerVisible?: boolean;
  oscillatorMode?: 'off' | 'rsi' | 'macd';
  syncCrosshair?: boolean;
  syncVisibleTimeRange?: boolean;
  volumeVisible?: boolean;
  atrVisible?: boolean;
  volatilityVisible?: boolean;
  patternsVisible?: boolean;
  depthVisible?: boolean;
  objectListVisible?: boolean;
};

type ChartIndicatorPreferences = Required<
  Pick<
    CandlestickWidgetConfig,
    | 'sma20Visible'
    | 'ema50Visible'
    | 'ema20Visible'
    | 'sma200Visible'
    | 'vwapVisible'
    | 'bollingerVisible'
    | 'oscillatorMode'
  >
>;

function readChartIndicatorPreferences(
  widgetId: string,
): ChartIndicatorPreferences {
  const defaults: ChartIndicatorPreferences = {
    sma20Visible: false,
    ema50Visible: false,
    ema20Visible: false,
    sma200Visible: false,
    vwapVisible: false,
    bollingerVisible: false,
    oscillatorMode: 'off',
  };
  try {
    const raw = globalThis.localStorage?.getItem(
      `candlestick-indicators:${widgetId}`,
    );
    if (!raw) return defaults;
    const parsed = JSON.parse(raw) as Partial<ChartIndicatorPreferences>;
    return {
      sma20Visible: parsed.sma20Visible === true,
      ema50Visible: parsed.ema50Visible === true,
      ema20Visible: parsed.ema20Visible === true,
      sma200Visible: parsed.sma200Visible === true,
      vwapVisible: parsed.vwapVisible === true,
      bollingerVisible: parsed.bollingerVisible === true,
      oscillatorMode:
        parsed.oscillatorMode === 'rsi' || parsed.oscillatorMode === 'macd'
          ? parsed.oscillatorMode
          : 'off',
    };
  } catch {
    return defaults;
  }
}

function writeChartIndicatorPreferences(
  widgetId: string,
  preferences: ChartIndicatorPreferences,
): void {
  try {
    globalThis.localStorage?.setItem(
      `candlestick-indicators:${widgetId}`,
      JSON.stringify(preferences),
    );
  } catch {
    // Indicator controls remain usable when browser storage is unavailable.
  }
}

function readObjectListVisibility(widgetId: string): boolean | undefined {
  try {
    const value = globalThis.localStorage?.getItem(
      `candlestick-object-list-visible:${widgetId}`,
    );
    return value === null || value === undefined ? undefined : value === 'true';
  } catch {
    return undefined;
  }
}

function writeObjectListVisibility(widgetId: string, visible: boolean): void {
  try {
    globalThis.localStorage?.setItem(
      `candlestick-object-list-visible:${widgetId}`,
      String(visible),
    );
  } catch {
    // Browser storage is optional; config callbacks still receive the change.
  }
}
export type CandleViewport = {
  startTimeMs: number;
  endTimeMs: number;
  minPrice: number;
  maxPrice: number;
};

/** SignalSnapshot structure projections. Optional identity stays unknown when absent. */
export type StructureReversalSource = {
  detector_id: string;
  result: string;
  direction: string | null;
  timeframe_ms: number;
  availability: string;
  observed_at_ms: number | null;
  level: number | null;
  sweep_extreme: number | null;
  target_level: number | null;
  occurred_at_ms: number | null;
  detected_at_ms: number | null;
  confirmed_at_ms: number | null;
  expiry_at_ms: number | null;
  opportunity_cluster_id?: string | null;
  catalogue_id?: string | null;
  opportunity_identity_version?: number | null;
  detector_version?: string | null;
  variant_id?: string | null;
  parameters_sha256?: string | null;
};
export type StructureContinuationSource = {
  detector_id: string;
  result: string;
  direction: string | null;
  timeframe_ms: number;
  availability: string;
  observed_at_ms: number | null;
  boundary_level: number | null;
  breakout_at_ms: number | null;
  retest_at_ms: number | null;
  expiry_at_ms: number | null;
  opportunity_cluster_id?: string | null;
  catalogue_id?: string | null;
  opportunity_identity_version?: number | null;
  detector_version?: string | null;
  variant_id?: string | null;
  parameters_sha256?: string | null;
};
export type StructureOccurrenceOverlay = {
  detectorId: string;
  sourceResult: string;
  direction: string | null;
  timeframeMs: number;
  availability: string;
  lifecycle: 'unknown';
  lineage: {
    status: 'known' | 'unknown';
    opportunityClusterId?: string;
    catalogueId?: string;
    identityVersion?: number;
    detectorVersion?: string;
    variantId?: string;
    parametersSha256?: string;
  };
  points: Array<{ timeMs: number; price: number; role: string }>;
  occurrenceTimeMs?: number;
  detectedAtMs?: number;
  decisionTimeMs?: number;
  observedAtMs?: number;
  expiryTimeMs?: number;
};

export function projectStructureOccurrences(
  reversals: StructureReversalSource[] = [],
  continuations: StructureContinuationSource[] = [],
): StructureOccurrenceOverlay[] {
  const lineage = (
    source: StructureReversalSource | StructureContinuationSource,
  ) => {
    const fields = {
      opportunityClusterId: source.opportunity_cluster_id ?? undefined,
      catalogueId: source.catalogue_id ?? undefined,
      identityVersion: source.opportunity_identity_version ?? undefined,
      detectorVersion: source.detector_version ?? undefined,
      variantId: source.variant_id ?? undefined,
      parametersSha256: source.parameters_sha256 ?? undefined,
    };
    const known = Boolean(
      fields.opportunityClusterId &&
        fields.catalogueId &&
        fields.identityVersion !== undefined &&
        fields.detectorVersion &&
        fields.variantId &&
        fields.parametersSha256,
    );
    return {
      status: known ? ('known' as const) : ('unknown' as const),
      ...fields,
    };
  };
  const projected: StructureOccurrenceOverlay[] = [];
  for (const source of reversals.slice(0, 64)) {
    // Only REV-SFP currently supplies price geometry; candle-pattern hypotheses
    // do not provide a source price and must not be plotted at a synthetic level.
    if (source.detector_id !== 'REV-SFP:v1') continue;
    const time = source.occurred_at_ms;
    const points =
      time == null
        ? []
        : [
            ...(source.level == null
              ? []
              : [{ timeMs: time, price: source.level, role: 'level' }]),
            ...(source.sweep_extreme == null
              ? []
              : [
                  {
                    timeMs: time,
                    price: source.sweep_extreme,
                    role: 'sweep-extreme',
                  },
                ]),
            ...(source.target_level == null
              ? []
              : [{ timeMs: time, price: source.target_level, role: 'target' }]),
          ];
    if (points.length === 0) continue;
    projected.push({
      detectorId: source.detector_id,
      sourceResult: source.result,
      direction: source.direction,
      timeframeMs: source.timeframe_ms,
      availability: source.availability,
      lifecycle: 'unknown',
      lineage: lineage(source),
      points,
      ...(source.occurred_at_ms == null
        ? {}
        : { occurrenceTimeMs: source.occurred_at_ms }),
      ...(source.detected_at_ms == null
        ? {}
        : { detectedAtMs: source.detected_at_ms }),
      ...(source.confirmed_at_ms == null
        ? {}
        : { decisionTimeMs: source.confirmed_at_ms }),
      ...(source.observed_at_ms == null
        ? {}
        : { observedAtMs: source.observed_at_ms }),
      ...(source.expiry_at_ms == null
        ? {}
        : { expiryTimeMs: source.expiry_at_ms }),
    });
  }
  for (const source of continuations.slice(0, 64)) {
    if (source.detector_id !== 'CONT-BP:v1' || source.boundary_level == null)
      continue;
    const points = [
      ...(source.breakout_at_ms == null
        ? []
        : [
            {
              timeMs: source.breakout_at_ms,
              price: source.boundary_level,
              role: 'breakout',
            },
          ]),
      ...(source.retest_at_ms == null
        ? []
        : [
            {
              timeMs: source.retest_at_ms,
              price: source.boundary_level,
              role: 'retest',
            },
          ]),
    ];
    if (points.length === 0) continue;
    projected.push({
      detectorId: source.detector_id,
      sourceResult: source.result,
      direction: source.direction,
      timeframeMs: source.timeframe_ms,
      availability: source.availability,
      lifecycle: 'unknown',
      lineage: lineage(source),
      points,
      ...(source.observed_at_ms == null
        ? {}
        : { observedAtMs: source.observed_at_ms }),
      ...(source.expiry_at_ms == null
        ? {}
        : { expiryTimeMs: source.expiry_at_ms }),
    });
  }
  return projected;
}
export type CandlestickChartState = {
  exchange: string;
  instrument: string;
  interval: CandleInterval;
  rangeStartMs: number;
  rangeEndMs: number;
  rangePreset: CandleRangePreset;
  candles: Candle[];
  historySource?: string;
  historyFetchedAtMs?: number;
  loading: boolean;
  canLoadOlder: boolean;
  error?: string;
  chartSize: { width: number; height: number };
  viewport?: CandleViewport;
  selectedAnalysisId: string;
  analyses: CandlestickAnalysis[];
  selectedDrawingId?: string;
  activeTool?: DrawingType;
  snapToOhlc: boolean;
  keepDrawing: boolean;
  drawingsVisible: boolean;
  tradingEvidenceVisible: boolean;
  priceScaleMode: 'linear' | 'logarithmic' | 'percentage';
  sma20Visible: boolean;
  ema50Visible: boolean;
  ema20Visible: boolean;
  sma200Visible: boolean;
  vwapVisible: boolean;
  bollingerVisible: boolean;
  oscillatorMode: 'off' | 'rsi' | 'macd';
  syncCrosshair: boolean;
  syncVisibleTimeRange: boolean;
  volumeVisible: boolean;
  atrVisible: boolean;
  volatilityVisible: boolean;
  patternsVisible: boolean;
  depthVisible: boolean;
  objectListVisible: boolean;
  structureOccurrences: StructureOccurrenceOverlay[];
  undoAvailable: boolean;
  redoAvailable: boolean;
  liveConnected: boolean;
  liveVolumeAvailable: false;
  replayEnabled: boolean;
  replayCursorMs?: number;
  replayPlaying: boolean;
  replaySpeed: number;
};

export type HistoricalCandleLoader = (
  request: HistoricalCandleRequest,
) => Promise<HistoricalCandleResponse>;
export type LiveConnection = Pick<Connection, 'data' | 'connection_state'>;

function dateBoundary(ms: number, interval: CandleInterval): number {
  if (interval === '1M') {
    const date = new Date(ms);
    return Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), 1);
  }
  if (interval === '1w') {
    const date = new Date(ms);
    const day = (date.getUTCDay() + 3) % 7;
    return Date.UTC(
      date.getUTCFullYear(),
      date.getUTCMonth(),
      date.getUTCDate() - day,
    );
  }
  const width = CANDLE_INTERVAL_MILLISECONDS[interval];
  return Math.floor(ms / width) * width;
}

function intervalClose(openTime: number, interval: CandleInterval): number {
  if (interval === '1M') {
    const date = new Date(openTime);
    return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + 1, 1) - 1;
  }
  return openTime + CANDLE_INTERVAL_MILLISECONDS[interval] - 1;
}

function nextIntervalOpen(openTime: number, interval: CandleInterval): number {
  if (interval === '1M') {
    const date = new Date(openTime);
    return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + 1, 1);
  }
  return openTime + CANDLE_INTERVAL_MILLISECONDS[interval];
}

function previousIntervalOpen(
  openTime: number,
  interval: CandleInterval,
  count: number,
): number {
  if (interval === '1M') {
    const date = new Date(openTime);
    return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() - count, 1);
  }
  return openTime - CANDLE_INTERVAL_MILLISECONDS[interval] * count;
}

function sameInstrument(left: string, right: string): boolean {
  return (
    left.replace(/[^a-z0-9]/gi, '').toUpperCase() ===
    right.replace(/[^a-z0-9]/gi, '').toUpperCase()
  );
}

function normalizeInstrument(instrument: string): string | undefined {
  const compact = instrument.replace(/[^a-z0-9]/gi, '').toUpperCase();
  return CANDLE_SUPPORTED_INSTRUMENTS.find(
    (candidate) =>
      candidate.replace(/[^a-z0-9]/gi, '').toUpperCase() === compact,
  );
}

function validRangePreset(value: unknown): value is CandleRangePreset {
  return CANDLE_RANGE_PRESETS.some((preset) => preset.value === value);
}

function rangeStartForPreset(
  preset: Exclude<CandleRangePreset, 'custom'>,
  endMs: number,
): number {
  const date = new Date(endMs);
  switch (preset) {
    case '30m':
      return endMs - 30 * 60_000;
    case '1h':
      return endMs - 60 * 60_000;
    case '4h':
      return endMs - 4 * 60 * 60_000;
    case '12h':
      return endMs - 12 * 60 * 60_000;
    case '1d':
      return endMs - 86_400_000;
    case '1w':
      return endMs - 7 * 86_400_000;
    case '1M':
      date.setUTCMonth(date.getUTCMonth() - 1);
      return date.getTime();
    case '3M':
      date.setUTCMonth(date.getUTCMonth() - 3);
      return date.getTime();
    case '6M':
      date.setUTCMonth(date.getUTCMonth() - 6);
      return date.getTime();
    case '1y':
      date.setUTCFullYear(date.getUTCFullYear() - 1);
      return date.getTime();
  }
}

function makeViewport(
  candles: Candle[],
  requestedStartTimeMs?: number,
  requestedEndTimeMs?: number,
): CandleViewport | undefined {
  if (candles.length === 0) return undefined;
  const prices = candles.flatMap((candle) => [candle.high, candle.low]);
  const low = Math.min(...prices);
  const high = Math.max(...prices);
  const padding = Math.max((high - low) * 0.08, Math.abs(high) * 0.001);
  const interval =
    candles.length > 1
      ? Math.max(1, candles[1].open_time_ms - candles[0].open_time_ms)
      : 60_000;
  return {
    startTimeMs: Math.min(
      candles[0].open_time_ms - interval,
      requestedStartTimeMs ?? Number.POSITIVE_INFINITY,
    ),
    endTimeMs: Math.max(
      candles.at(-1)!.close_time_ms + interval,
      requestedEndTimeMs ?? Number.NEGATIVE_INFINITY,
    ),
    minPrice: low - padding,
    maxPrice: high + padding,
  };
}

export class CandlestickChartModel {
  readonly state$: BehaviorSubject<CandlestickChartState>;
  private readonly widgetId: string;
  private readonly connection?: LiveConnection;
  private readonly load: HistoricalCandleLoader;
  private onConfigChange: (config: CandlestickWidgetConfig) => void;
  private onAnalysesChange: (analyses: CandlestickAnalysis[]) => void;
  private generation = 0;
  private tickCache = new Map<string, SymbolPriceTick>();
  private subscription = new Subscription();
  private started = false;
  private undoStack: CandlestickAnalysis[][] = [];
  private redoStack: CandlestickAnalysis[][] = [];
  private previewOrigin?: CandlestickAnalysis[];
  private readonly persistedDefaultScopes = new Set<string>();
  private readonly props: { config: CandlestickWidgetConfig };
  private readonly maxCandleCloseTimeMs?: number;

  constructor(options: {
    widgetId: string;
    connection?: LiveConnection;
    config?: CandlestickWidgetConfig;
    analyses?: CandlestickAnalysis[];
    onConfigChange?: (config: CandlestickWidgetConfig) => void;
    onAnalysesChange?: (analyses: CandlestickAnalysis[]) => void;
    loadCandles?: HistoricalCandleLoader;
    maxCandleCloseTimeMs?: number;
  }) {
    this.widgetId = options.widgetId;
    const now = Date.now();
    const config = options.config ?? {};
    const exchange = CANDLE_EXCHANGES.includes(
      config.exchange as (typeof CANDLE_EXCHANGES)[number],
    )
      ? (config.exchange ?? 'binance')
      : 'binance';
    const instrument =
      normalizeInstrument(config.instrument ?? 'BTC-USDT') ?? 'BTC-USDT';
    const interval = CANDLE_INTERVALS.includes(config.interval ?? '1h')
      ? ((config.interval ?? '1h') as CandleInterval)
      : '1h';
    const rangePreset = validRangePreset(config.rangePreset)
      ? config.rangePreset
      : config.rangeStartMs !== undefined
        ? 'custom'
        : '1M';
    const rangeEndMs = config.rangeEndMs ?? now;
    const rangeStartMs =
      config.rangeStartMs ??
      rangeStartForPreset(
        rangePreset === 'custom' ? '1M' : rangePreset,
        rangeEndMs,
      );
    const scope = analysisScope(exchange, instrument);
    const marketAnalyses = (options.analyses ?? []).filter(
      (item) => analysisScope(item.exchange, item.instrument) === scope,
    );
    const selectedAnalysis =
      marketAnalyses.find((item) => item.id === config.selectedAnalysisId) ??
      marketAnalyses[0] ??
      createAnalysis(exchange, instrument, 'Analysis 1', `${scope}:default`);
    const analyses = options.analyses?.length
      ? [...options.analyses]
      : [selectedAnalysis];
    const indicatorPreferences = readChartIndicatorPreferences(
      options.widgetId,
    );
    this.connection = options.connection;
    this.maxCandleCloseTimeMs = options.maxCandleCloseTimeMs;
    this.load = options.loadCandles ?? getHistoricalCandles;
    this.onConfigChange = options.onConfigChange ?? (() => {});
    this.onAnalysesChange = options.onAnalysesChange ?? (() => {});
    this.props = { config: { ...config } };
    this.state$ = new BehaviorSubject<CandlestickChartState>({
      exchange,
      instrument,
      interval,
      rangeStartMs,
      rangeEndMs,
      rangePreset,
      candles: [],
      loading: false,
      canLoadOlder: false,
      chartSize: { width: 900, height: 420 },
      selectedAnalysisId: selectedAnalysis.id,
      analyses,
      snapToOhlc: false,
      keepDrawing: config.keepDrawing ?? false,
      drawingsVisible: config.drawingsVisible ?? true,
      tradingEvidenceVisible: config.tradingEvidenceVisible ?? true,
      priceScaleMode: config.priceScaleMode ?? 'linear',
      sma20Visible: config.sma20Visible ?? indicatorPreferences.sma20Visible,
      ema50Visible: config.ema50Visible ?? indicatorPreferences.ema50Visible,
      ema20Visible: config.ema20Visible ?? indicatorPreferences.ema20Visible,
      sma200Visible: config.sma200Visible ?? indicatorPreferences.sma200Visible,
      vwapVisible: config.vwapVisible ?? indicatorPreferences.vwapVisible,
      bollingerVisible:
        config.bollingerVisible ?? indicatorPreferences.bollingerVisible,
      oscillatorMode:
        config.oscillatorMode ?? indicatorPreferences.oscillatorMode,
      syncCrosshair: config.syncCrosshair ?? false,
      syncVisibleTimeRange: config.syncVisibleTimeRange ?? false,
      volumeVisible: config.volumeVisible ?? true,
      atrVisible: config.atrVisible ?? false,
      volatilityVisible: config.volatilityVisible ?? false,
      patternsVisible: config.patternsVisible ?? false,
      depthVisible: config.depthVisible ?? false,
      objectListVisible:
        config.objectListVisible ??
        readObjectListVisibility(options.widgetId) ??
        false,
      structureOccurrences: [],
      undoAvailable: false,
      redoAvailable: false,
      liveConnected: false,
      liveVolumeAvailable: false,
      replayEnabled: false,
      replayPlaying: false,
      replaySpeed: 1,
    });
  }

  getSnapshot = (): CandlestickChartState => this.state$.value;

  setStructureProjections(
    symbol: string,
    reversals: StructureReversalSource[],
    continuations: StructureContinuationSource[],
  ): void {
    this.patch({
      structureOccurrences: sameInstrument(symbol, this.state$.value.instrument)
        ? projectStructureOccurrences(reversals, continuations)
        : [],
    });
  }
  subscribe = (notify: () => void): (() => void) => {
    const sub = this.state$.subscribe(notify);
    return () => sub.unsubscribe();
  };

  start(): void {
    if (this.started) return;
    this.started = true;
    this.subscription = new Subscription();
    if (this.connection) {
      this.subscription.add(
        this.connection.connection_state.subscribe((status) => {
          this.patch({ liveConnected: status === 'connected' });
          if (status !== 'connected') this.tickCache.clear();
        }),
      );
      this.subscription.add(
        this.connection.data
          .pipe(
            bufferTime(50),
            filter((payloads) => payloads.length > 0),
          )
          .subscribe((payloads) => {
            const ticks: SymbolPriceTick[] = [];
            for (const payload of payloads) {
              for (const tick of decodeSymbolPriceBatch(
                payload,
                this.tickCache,
              ))
                if (sameInstrument(tick.symbol, this.state$.value.instrument))
                  ticks.push(tick);
            }
            if (ticks.length) this.acceptLiveTicks(ticks);
          }),
      );
    }
    void this.loadHistory();
  }

  stop(): void {
    ++this.generation;
    this.subscription.unsubscribe();
    this.subscription = new Subscription();
    this.started = false;
  }

  setChartSize(width: number, height: number): void {
    if (width <= 0 || height <= 0) return;
    this.patch({ chartSize: { width, height } });
  }

  startReplay(): void {
    const closed = this.state$.value.candles.filter((candle) => !candle.live);
    if (!closed.length) return;
    this.patch({
      replayEnabled: true,
      replayPlaying: false,
      replayCursorMs: closed.at(-1)!.open_time_ms,
    });
  }

  exitReplay(): void {
    this.patch({ replayEnabled: false, replayPlaying: false });
  }

  setReplayCursor(timestampMs: number): void {
    const closed = this.state$.value.candles.filter((candle) => !candle.live);
    if (!closed.length || !Number.isFinite(timestampMs)) return;
    const selected = closed.reduce((nearest, candle) =>
      Math.abs(candle.open_time_ms - timestampMs) <
      Math.abs(nearest.open_time_ms - timestampMs)
        ? candle
        : nearest,
    );
    this.patch({
      replayEnabled: true,
      replayPlaying: false,
      replayCursorMs: selected.open_time_ms,
    });
  }

  stepReplay(delta: -1 | 1): void {
    const closed = this.state$.value.candles.filter((candle) => !candle.live);
    if (!closed.length) return;
    const current = this.state$.value.replayCursorMs;
    const index =
      current === undefined
        ? closed.length - 1
        : Math.max(
            0,
            closed.findIndex((candle) => candle.open_time_ms === current),
          );
    const nextIndex = Math.max(0, Math.min(closed.length - 1, index + delta));
    this.patch({
      replayEnabled: true,
      replayPlaying: false,
      replayCursorMs: closed[nextIndex].open_time_ms,
    });
  }

  setReplayPlaying(replayPlaying: boolean): void {
    if (replayPlaying && !this.state$.value.replayEnabled) this.startReplay();
    this.patch({ replayEnabled: true, replayPlaying });
  }

  setReplaySpeed(replaySpeed: number): void {
    if (![0.25, 0.5, 1, 2, 5, 10].includes(replaySpeed)) return;
    this.patch({ replaySpeed });
  }

  setExchange(exchange: string): void {
    if (
      !CANDLE_EXCHANGES.includes(exchange as (typeof CANDLE_EXCHANGES)[number])
    )
      return;
    if (exchange === this.state$.value.exchange) return;
    const current = this.state$.value;
    const instrument =
      exchange === 'binance' ? current.instrument : current.instrument;
    this.updateMarketConfig({ exchange, instrument });
    this.resetAnalysisScope(exchange, instrument);
    void this.loadHistory();
  }

  setInstrument(instrument: string): void {
    const normalized = normalizeInstrument(instrument);
    if (!normalized || normalized === this.state$.value.instrument) return;
    const exchange = this.state$.value.exchange;
    this.updateMarketConfig({ instrument: normalized });
    this.resetAnalysisScope(exchange, normalized);
    void this.loadHistory();
  }

  setInterval(interval: CandleInterval): void {
    if (!CANDLE_INTERVALS.includes(interval)) return;
    this.updateConfig({ interval });
    this.patch({ interval, viewport: undefined });
    void this.loadHistory();
  }

  setRangePreset(preset: CandleRangePreset): void {
    if (!validRangePreset(preset)) return;
    const current = this.state$.value;
    if (preset === 'custom') {
      this.updateConfig({ rangePreset: preset });
      this.patch({ rangePreset: preset });
      return;
    }
    const rangeEndMs = Date.now();
    const rangeStartMs = rangeStartForPreset(preset, rangeEndMs);
    this.updateConfig({ rangePreset: preset, rangeStartMs, rangeEndMs });
    this.patch({
      rangePreset: preset,
      rangeStartMs,
      rangeEndMs,
      viewport: undefined,
    });
    if (current.rangePreset !== preset || current.rangeStartMs !== rangeStartMs)
      void this.loadHistory();
  }

  setRange(startMs: number, endMs: number): void {
    if (
      !Number.isFinite(startMs) ||
      !Number.isFinite(endMs) ||
      startMs >= endMs
    )
      return;
    const boundedStart = Math.max(startMs, endMs - MAX_HISTORY_RANGE_MS);
    const rangeStartMs = boundedStart;
    const rangeEndMs = endMs;
    if (rangeStartMs >= rangeEndMs) return;
    this.updateConfig({ rangePreset: 'custom', rangeStartMs, rangeEndMs });
    this.patch({
      rangePreset: 'custom',
      rangeStartMs,
      rangeEndMs,
      viewport: undefined,
    });
    void this.loadHistory();
  }

  async loadOlder(): Promise<void> {
    const current = this.state$.value;
    const first = current.candles[0];
    if (!first || current.loading) return;
    const endTimeMs = first.open_time_ms;
    const startTimeMs = Math.max(
      dateBoundary(current.rangeStartMs, current.interval),
      previousIntervalOpen(endTimeMs, current.interval, HISTORICAL_PAGE_LIMIT),
    );
    if (startTimeMs >= endTimeMs) {
      this.patch({ canLoadOlder: false });
      return;
    }
    this.patch({ loading: true, error: undefined });
    try {
      const rangeEndMs =
        this.maxCandleCloseTimeMs === undefined
          ? nextIntervalOpen(
              dateBoundary(current.rangeEndMs, current.interval),
              current.interval,
            )
          : dateBoundary(
              Math.min(current.rangeEndMs, this.maxCandleCloseTimeMs),
              current.interval,
            );
      const response = await this.load({
        exchange: 'binance',
        symbol: current.instrument.replace(/[^a-z0-9]/gi, '').toUpperCase(),
        interval: current.interval,
        startTimeMs,
        endTimeMs: rangeEndMs,
        olderThanOpenTimeMs: first.open_time_ms,
        limit: HISTORICAL_PAGE_LIMIT,
      });
      const older = (
        response.candles[
          current.instrument.replace(/[^a-z0-9]/gi, '').toUpperCase()
        ] ?? []
      ).filter(
        (item) =>
          this.maxCandleCloseTimeMs === undefined ||
          item.close_time_ms <= this.maxCandleCloseTimeMs,
      );
      const candles = mergeUniqueCandles(current.candles, older);
      const madeProgress =
        candles.length > current.candles.length &&
        candles[0]?.open_time_ms < first.open_time_ms;
      this.patch({
        candles,
        viewport: makeViewport(
          candles,
          dateBoundary(current.rangeStartMs, current.interval),
          nextIntervalOpen(
            dateBoundary(current.rangeEndMs, current.interval),
            current.interval,
          ),
        ),
        loading: false,
        canLoadOlder:
          madeProgress &&
          response.older_cursor_open_time_ms !== null &&
          response.older_cursor_open_time_ms < first.open_time_ms &&
          response.older_cursor_open_time_ms > startTimeMs,
        historySource: response.source,
        historyFetchedAtMs: response.fetched_at_ms,
      });
    } catch (error) {
      this.patch({
        loading: false,
        error:
          error instanceof Error
            ? error.message
            : 'Unable to load older candles',
      });
    }
  }

  selectAnalysis(analysisId: string): void {
    const current = this.state$.value;
    const selected = current.analyses.find((item) => item.id === analysisId);
    if (!selected) return;
    this.updateConfig({ selectedAnalysisId: analysisId });
    this.patch({
      selectedAnalysisId: analysisId,
      selectedDrawingId: undefined,
    });
  }

  setAnalyses(analyses: CandlestickAnalysis[]): void {
    const current = this.state$.value;
    if (
      current.analyses === analyses ||
      (current.analyses.length === analyses.length &&
        current.analyses.every((item, index) => item === analyses[index]))
    )
      return;
    const scope = analysisScope(current.exchange, current.instrument);
    const scoped = analyses.filter(
      (item) => analysisScope(item.exchange, item.instrument) === scope,
    );
    const selected =
      scoped.find((item) => item.id === current.selectedAnalysisId) ??
      scoped[0];
    this.patch({
      analyses,
      ...(selected ? { selectedAnalysisId: selected.id } : {}),
    });
  }

  setPersistenceCallbacks(
    onConfigChange: (config: CandlestickWidgetConfig) => void,
    onAnalysesChange: (analyses: CandlestickAnalysis[]) => void,
  ): void {
    this.onConfigChange = onConfigChange;
    this.onAnalysesChange = onAnalysesChange;
  }

  syncConfig(config: CandlestickWidgetConfig): void {
    const current = this.state$.value;
    const exchange = CANDLE_EXCHANGES.includes(
      config.exchange as (typeof CANDLE_EXCHANGES)[number],
    )
      ? (config.exchange ?? current.exchange)
      : current.exchange;
    const instrument =
      normalizeInstrument(config.instrument ?? current.instrument) ??
      current.instrument;
    const interval = CANDLE_INTERVALS.includes(
      config.interval ?? current.interval,
    )
      ? ((config.interval ?? current.interval) as CandleInterval)
      : current.interval;
    const rangeStartMs = config.rangeStartMs ?? current.rangeStartMs;
    const rangeEndMs = config.rangeEndMs ?? current.rangeEndMs;
    const rangePreset = validRangePreset(config.rangePreset)
      ? config.rangePreset
      : config.rangeStartMs !== undefined
        ? 'custom'
        : current.rangePreset;
    const changed =
      exchange !== current.exchange ||
      instrument !== current.instrument ||
      interval !== current.interval ||
      rangeStartMs !== current.rangeStartMs ||
      rangeEndMs !== current.rangeEndMs ||
      rangePreset !== current.rangePreset;
    const selectedAnalysisId =
      config.selectedAnalysisId ?? current.selectedAnalysisId;
    const drawingsVisible = config.drawingsVisible ?? current.drawingsVisible;
    const keepDrawing = config.keepDrawing ?? current.keepDrawing;
    const tradingEvidenceVisible =
      config.tradingEvidenceVisible ?? current.tradingEvidenceVisible;
    const priceScaleMode = config.priceScaleMode ?? current.priceScaleMode;
    const sma20Visible = config.sma20Visible ?? current.sma20Visible;
    const ema50Visible = config.ema50Visible ?? current.ema50Visible;
    const ema20Visible = config.ema20Visible ?? current.ema20Visible;
    const sma200Visible = config.sma200Visible ?? current.sma200Visible;
    const vwapVisible = config.vwapVisible ?? current.vwapVisible;
    const bollingerVisible =
      config.bollingerVisible ?? current.bollingerVisible;
    const oscillatorMode = config.oscillatorMode ?? current.oscillatorMode;
    const syncCrosshair = config.syncCrosshair ?? current.syncCrosshair;
    const syncVisibleTimeRange =
      config.syncVisibleTimeRange ?? current.syncVisibleTimeRange;
    const volumeVisible = config.volumeVisible ?? current.volumeVisible;
    const atrVisible = config.atrVisible ?? current.atrVisible;
    const volatilityVisible =
      config.volatilityVisible ?? current.volatilityVisible;
    const patternsVisible = config.patternsVisible ?? current.patternsVisible;
    const depthVisible = config.depthVisible ?? current.depthVisible;
    this.props.config = { ...config };
    if (
      !changed &&
      selectedAnalysisId === current.selectedAnalysisId &&
      drawingsVisible === current.drawingsVisible &&
      keepDrawing === current.keepDrawing &&
      tradingEvidenceVisible === current.tradingEvidenceVisible &&
      priceScaleMode === current.priceScaleMode &&
      sma20Visible === current.sma20Visible &&
      ema50Visible === current.ema50Visible &&
      ema20Visible === current.ema20Visible &&
      sma200Visible === current.sma200Visible &&
      vwapVisible === current.vwapVisible &&
      bollingerVisible === current.bollingerVisible &&
      oscillatorMode === current.oscillatorMode &&
      syncCrosshair === current.syncCrosshair &&
      syncVisibleTimeRange === current.syncVisibleTimeRange &&
      volumeVisible === current.volumeVisible &&
      atrVisible === current.atrVisible &&
      volatilityVisible === current.volatilityVisible &&
      patternsVisible === current.patternsVisible &&
      depthVisible === current.depthVisible
    )
      return;
    this.patch({
      exchange,
      instrument,
      interval,
      rangeStartMs,
      rangeEndMs,
      rangePreset,
      selectedAnalysisId,
      drawingsVisible,
      keepDrawing,
      tradingEvidenceVisible,
      priceScaleMode,
      sma20Visible,
      ema50Visible,
      ema20Visible,
      sma200Visible,
      vwapVisible,
      bollingerVisible,
      oscillatorMode,
      syncCrosshair,
      syncVisibleTimeRange,
      volumeVisible,
      atrVisible,
      volatilityVisible,
      patternsVisible,
      depthVisible,
      ...(changed ? { candles: [], viewport: undefined } : {}),
    });
    if (changed) void this.loadHistory();
  }

  ensureAnalysisStore(known: CandlestickAnalysis[]): void {
    const current = this.state$.value;
    const scope = analysisScope(current.exchange, current.instrument);
    if (
      known.some(
        (item) => analysisScope(item.exchange, item.instrument) === scope,
      )
    ) {
      this.persistedDefaultScopes.add(scope);
      return;
    }
    if (this.persistedDefaultScopes.has(scope)) return;
    this.persistedDefaultScopes.add(scope);
    const analysis = createAnalysis(
      current.exchange,
      current.instrument,
      'Analysis 1',
      `${scope}:default`,
    );
    const analyses = [...known, analysis];
    this.onAnalysesChange(analyses);
    this.patch({ analyses, selectedAnalysisId: analysis.id });
  }

  createNamedAnalysis(name: string): void {
    const current = this.state$.value;
    const trimmed = name.trim();
    if (!trimmed) return;
    const analysis = createAnalysis(
      current.exchange,
      current.instrument,
      trimmed,
    );
    const analyses = [...current.analyses, analysis];
    this.publishAnalyses(analyses);
    this.selectAnalysis(analysis.id);
  }

  renameAnalysis(name: string): void {
    const trimmed = name.trim();
    if (!trimmed) return;
    const current = this.state$.value;
    this.commitDrawingEdit(
      current.analyses.map((item) =>
        item.id === current.selectedAnalysisId
          ? { ...item, name: trimmed }
          : item,
      ),
    );
  }

  deleteSelectedAnalysis(): void {
    const current = this.state$.value;
    const scoped = current.analyses.filter(
      (item) =>
        analysisScope(item.exchange, item.instrument) ===
        analysisScope(current.exchange, current.instrument),
    );
    if (scoped.length <= 1) return;
    const remaining = current.analyses.filter(
      (item) => item.id !== current.selectedAnalysisId,
    );
    const nextSelected = remaining.find(
      (item) =>
        analysisScope(item.exchange, item.instrument) ===
        analysisScope(current.exchange, current.instrument),
    );
    if (!nextSelected) return;
    this.commitDrawingEdit(remaining);
    this.updateConfig({ selectedAnalysisId: nextSelected.id });
    this.patch({
      selectedAnalysisId: nextSelected.id,
      selectedDrawingId: undefined,
    });
  }

  setActiveTool(activeTool?: DrawingType): void {
    this.patch({ activeTool });
  }
  setSnapToOhlc(snapToOhlc: boolean): void {
    this.patch({ snapToOhlc });
  }
  setDrawingsVisible(drawingsVisible: boolean): void {
    this.patch({ drawingsVisible });
    this.updateConfig({ drawingsVisible });
  }

  setKeepDrawing(keepDrawing: boolean): void {
    this.updateMarketConfig({ keepDrawing });
  }

  setTradingEvidenceVisible(tradingEvidenceVisible: boolean): void {
    this.updateMarketConfig({ tradingEvidenceVisible });
  }

  setPriceScaleMode(
    priceScaleMode: CandlestickChartState['priceScaleMode'],
  ): void {
    this.updateMarketConfig({ priceScaleMode });
  }

  setSma20Visible(sma20Visible: boolean): void {
    this.setChartIndicatorConfig({ sma20Visible });
  }

  setEma50Visible(ema50Visible: boolean): void {
    this.setChartIndicatorConfig({ ema50Visible });
  }

  setChartIndicatorConfig(config: Partial<ChartIndicatorPreferences>): void {
    this.updateMarketConfig(config);
    const state = this.state$.value;
    writeChartIndicatorPreferences(this.widgetId, {
      sma20Visible: state.sma20Visible,
      ema50Visible: state.ema50Visible,
      ema20Visible: state.ema20Visible,
      sma200Visible: state.sma200Visible,
      vwapVisible: state.vwapVisible,
      bollingerVisible: state.bollingerVisible,
      oscillatorMode: state.oscillatorMode,
    });
  }

  setCrosshairSync(syncCrosshair: boolean): void {
    this.updateMarketConfig({ syncCrosshair });
  }

  setVisibleTimeRangeSync(syncVisibleTimeRange: boolean): void {
    this.updateMarketConfig({ syncVisibleTimeRange });
  }

  setObjectListVisible(objectListVisible: boolean): void {
    this.updateMarketConfig({ objectListVisible });
    writeObjectListVisibility(this.widgetId, objectListVisible);
  }

  setIndicatorVisible(
    indicator:
      | 'volumeVisible'
      | 'atrVisible'
      | 'volatilityVisible'
      | 'patternsVisible'
      | 'depthVisible',
    visible: boolean,
  ): void {
    this.updateMarketConfig({ [indicator]: visible });
  }
  selectDrawing(selectedDrawingId?: string): void {
    this.patch({ selectedDrawingId });
  }

  addDrawing(
    type: DrawingType,
    anchors: ChartPoint[],
  ): CandlestickDrawing | undefined {
    const current = this.state$.value;
    const count = THREE_POINT_DRAWINGS.has(type)
      ? 3
      : type === 'horizontal-line' ||
          type === 'vertical-line' ||
          type === 'text'
        ? 1
        : 2;
    if (anchors.length !== count) return undefined;
    const marketAnchors = current.snapToOhlc
      ? anchors.map((point) => nearestOhlcAnchor(point, current.candles))
      : anchors;
    const drawing = createDrawing(
      type,
      current.exchange,
      current.instrument,
      marketAnchors,
    );
    const analyses = current.analyses.map((item) =>
      item.id === current.selectedAnalysisId
        ? { ...item, drawings: [...item.drawings, drawing] }
        : item,
    );
    this.commitDrawingEdit(analyses);
    this.patch({ selectedDrawingId: drawing.id });
    return drawing;
  }

  updateDrawing(
    drawingId: string,
    update: (drawing: CandlestickDrawing) => CandlestickDrawing,
    allowLocked = false,
  ): void {
    const current = this.state$.value;
    const active = current.analyses.find(
      (item) => item.id === current.selectedAnalysisId,
    );
    const found = active?.drawings.find((item) => item.id === drawingId);
    if (!found || (found.locked && !allowLocked)) return;
    const analyses = current.analyses.map((item) =>
      item.id === current.selectedAnalysisId
        ? {
            ...item,
            drawings: item.drawings.map((drawing) =>
              drawing.id === drawingId ? update(drawing) : drawing,
            ),
          }
        : item,
    );
    this.commitDrawingEdit(analyses);
  }

  previewDrawing(
    drawingId: string,
    update: (drawing: CandlestickDrawing) => CandlestickDrawing,
  ): void {
    const current = this.state$.value;
    const active = current.analyses.find(
      (item) => item.id === current.selectedAnalysisId,
    );
    const found = active?.drawings.find((item) => item.id === drawingId);
    if (!found || found.locked) return;
    this.previewOrigin ??= current.analyses;
    this.patch({
      analyses: current.analyses.map((item) =>
        item.id === current.selectedAnalysisId
          ? {
              ...item,
              drawings: item.drawings.map((drawing) =>
                drawing.id === drawingId ? update(drawing) : drawing,
              ),
            }
          : item,
      ),
    });
  }

  commitPreview(): void {
    if (!this.previewOrigin) return;
    this.undoStack.push(this.previewOrigin);
    if (this.undoStack.length > 100) this.undoStack.shift();
    this.redoStack = [];
    this.previewOrigin = undefined;
    this.onAnalysesChange(this.state$.value.analyses);
    this.patch({ undoAvailable: true, redoAvailable: false });
  }

  cancelPreview(): void {
    if (!this.previewOrigin) return;
    const analyses = this.previewOrigin;
    this.previewOrigin = undefined;
    this.patch({ analyses });
  }

  deleteSelectedDrawing(): void {
    const current = this.state$.value;
    if (!current.selectedDrawingId) return;
    const id = current.selectedDrawingId;
    this.commitDrawingEdit(
      current.analyses.map((item) =>
        item.id === current.selectedAnalysisId
          ? {
              ...item,
              drawings: item.drawings.filter((drawing) => drawing.id !== id),
            }
          : item,
      ),
    );
    this.patch({ selectedDrawingId: undefined });
  }

  duplicateSelectedDrawing(): void {
    const current = this.state$.value;
    const active = current.analyses.find(
      (item) => item.id === current.selectedAnalysisId,
    );
    const selected = active?.drawings.find(
      (item) => item.id === current.selectedDrawingId,
    );
    if (!selected) return;
    const offset = Math.max(
      1,
      CANDLE_INTERVAL_MILLISECONDS[current.interval] * 2,
    );
    const duplicate: CandlestickDrawing = {
      ...selected,
      id: globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`,
      anchors: selected.anchors.map((anchor) => ({
        timeMs: anchor.timeMs + offset,
        price: anchor.price,
      })),
      locked: false,
    };
    this.commitDrawingEdit(
      current.analyses.map((item) =>
        item.id === current.selectedAnalysisId
          ? { ...item, drawings: [...item.drawings, duplicate] }
          : item,
      ),
    );
    this.patch({ selectedDrawingId: duplicate.id });
  }

  toggleSelectedDrawingLock(): void {
    const id = this.state$.value.selectedDrawingId;
    if (id)
      this.updateDrawing(
        id,
        (drawing) => ({ ...drawing, locked: !drawing.locked }),
        true,
      );
  }

  setAllDrawingsLocked(locked: boolean): void {
    const current = this.state$.value;
    const analysis = current.analyses.find(
      (item) => item.id === current.selectedAnalysisId,
    );
    if (
      !analysis?.drawings.length ||
      analysis.drawings.every((item) => item.locked === locked)
    )
      return;
    this.commitDrawingEdit(
      current.analyses.map((item) =>
        item.id === current.selectedAnalysisId
          ? {
              ...item,
              drawings: item.drawings.map((drawing) => ({
                ...drawing,
                locked,
              })),
            }
          : item,
      ),
    );
  }

  toggleSelectedDrawingVisibility(): void {
    const id = this.state$.value.selectedDrawingId;
    if (id)
      this.updateDrawing(
        id,
        (drawing) => ({ ...drawing, visible: !drawing.visible }),
        true,
      );
  }

  undo(): void {
    const previous = this.undoStack.pop();
    if (!previous) return;
    this.redoStack.push(this.state$.value.analyses);
    this.publishAnalyses(previous);
  }

  redo(): void {
    const next = this.redoStack.pop();
    if (!next) return;
    this.undoStack.push(this.state$.value.analyses);
    this.publishAnalyses(next);
  }

  setViewport(viewport?: CandleViewport): void {
    this.patch({
      viewport: viewport ?? makeViewport(this.state$.value.candles),
    });
  }

  private async loadHistory(): Promise<void> {
    const generation = ++this.generation;
    const current = this.state$.value;
    this.patch({ loading: true, error: undefined });
    try {
      const symbol = current.instrument
        .replace(/[^a-z0-9]/gi, '')
        .toUpperCase();
      const endTimeMs =
        this.maxCandleCloseTimeMs === undefined
          ? nextIntervalOpen(
              dateBoundary(current.rangeEndMs, current.interval),
              current.interval,
            )
          : dateBoundary(
              Math.min(current.rangeEndMs, this.maxCandleCloseTimeMs),
              current.interval,
            );
      const startTimeMs = Math.max(
        dateBoundary(current.rangeStartMs, current.interval),
        previousIntervalOpen(
          endTimeMs,
          current.interval,
          HISTORICAL_PAGE_LIMIT,
        ),
      );
      // A short trade may open and close inside the same candle bucket. The
      // backend requires a strict range before its exclusive cursor.
      const progressingStartTimeMs =
        startTimeMs < endTimeMs
          ? startTimeMs
          : previousIntervalOpen(endTimeMs, current.interval, 1);
      const response = await this.load({
        exchange: 'binance',
        symbol,
        interval: current.interval,
        startTimeMs: progressingStartTimeMs,
        endTimeMs,
        olderThanOpenTimeMs: endTimeMs,
        limit: HISTORICAL_PAGE_LIMIT,
      });
      if (generation !== this.generation) return;
      const historical = mergeUniqueCandles(
        [],
        (response.candles[symbol] ?? []).filter(
          (item) =>
            this.maxCandleCloseTimeMs === undefined ||
            item.close_time_ms <= this.maxCandleCloseTimeMs,
        ),
      );
      const candles = this.mergeLiveCandle(historical);
      this.patch({
        candles,
        viewport: makeViewport(
          candles,
          dateBoundary(current.rangeStartMs, current.interval),
          nextIntervalOpen(
            dateBoundary(current.rangeEndMs, current.interval),
            current.interval,
          ),
        ),
        loading: false,
        canLoadOlder:
          response.older_cursor_open_time_ms !== null &&
          response.older_cursor_open_time_ms < endTimeMs &&
          response.older_cursor_open_time_ms >
            dateBoundary(current.rangeStartMs, current.interval),
        historySource: response.source,
        historyFetchedAtMs: response.fetched_at_ms,
      });
    } catch (error) {
      if (generation !== this.generation) return;
      this.patch({
        loading: false,
        error:
          error instanceof Error ? error.message : 'Unable to load candles',
      });
    }
  }

  private mergeLiveCandle(candles: Candle[]): Candle[] {
    const latest = [...this.tickCache.values()].find((tick) =>
      sameInstrument(tick.symbol, this.state$.value.instrument),
    );
    if (!latest) return candles;
    return this.upsertLiveCandle(candles, latest);
  }

  private acceptLiveTicks(ticks: SymbolPriceTick[]): void {
    const current = this.state$.value;
    if (current.replayEnabled) return;
    const matching = ticks.filter((tick) =>
      sameInstrument(tick.symbol, current.instrument),
    );
    if (!matching.length) return;
    const interval = current.interval;
    const groups = new Map<number, SymbolPriceTick[]>();
    for (const tick of matching) {
      const openTime = dateBoundary(tick.receivedAt, interval);
      const group = groups.get(openTime) ?? [];
      group.push(tick);
      groups.set(openTime, group);
    }
    let candles = current.candles;
    for (const [, group] of [...groups].sort(([a], [b]) => a - b))
      candles = this.upsertLiveCandle(candles, group.at(-1)!, group);
    if (candles !== current.candles) this.patch({ candles });
  }

  private upsertLiveCandle(
    candles: Candle[],
    tick: SymbolPriceTick,
    batch: SymbolPriceTick[] = [tick],
  ): Candle[] {
    const current = this.state$.value;
    const openTime = dateBoundary(tick.receivedAt, current.interval);
    const closeTime = intervalClose(openTime, current.interval);
    const next = [...candles];
    const existingIndex = next.findIndex(
      (item) => item.open_time_ms === openTime,
    );
    const previous = existingIndex >= 0 ? next[existingIndex] : undefined;
    const batchHigh = Math.max(...batch.map((item) => item.price));
    const batchLow = Math.min(...batch.map((item) => item.price));
    if (previous) {
      if (
        previous.close === tick.price &&
        batchHigh <= previous.high &&
        batchLow >= previous.low
      )
        return candles;
      next[existingIndex] = {
        ...previous,
        high: Math.max(previous.high, batchHigh),
        low: Math.min(previous.low, batchLow),
        close: tick.price,
        live: true,
      };
    } else {
      next.push({
        open_time_ms: openTime,
        close_time_ms: closeTime,
        open: batch[0].price,
        high: batchHigh,
        low: batchLow,
        close: tick.price,
        base_volume: null,
        quote_volume: 0,
        trade_count: 0,
        live: true,
      });
      next.sort((a, b) => a.open_time_ms - b.open_time_ms);
    }
    return next.slice(-HISTORICAL_LIMIT - 1);
  }

  private resetAnalysisScope(exchange: string, instrument: string): void {
    const scope = analysisScope(exchange, instrument);
    const all = this.state$.value.analyses;
    const analyses = all.filter(
      (item) => analysisScope(item.exchange, item.instrument) === scope,
    );
    const selected = analyses[0] ?? createAnalysis(exchange, instrument);
    const next = analyses.length ? all : [...all, selected];
    if (!analyses.length) this.onAnalysesChange(next);
    this.updateConfig({ selectedAnalysisId: selected.id });
    this.patch({
      analyses: next,
      selectedAnalysisId: selected.id,
      selectedDrawingId: undefined,
      candles: [],
      viewport: undefined,
    });
  }

  private updateMarketConfig(update: Partial<CandlestickWidgetConfig>): void {
    this.updateConfig(update);
    this.patch(update as Partial<CandlestickChartState>);
  }

  private updateConfig(update: Partial<CandlestickWidgetConfig>): void {
    this.props.config = { ...this.props.config, ...update };
    this.onConfigChange(this.props.config);
  }

  private commitDrawingEdit(analyses: CandlestickAnalysis[]): void {
    this.undoStack.push(this.state$.value.analyses);
    if (this.undoStack.length > 100) this.undoStack.shift();
    this.redoStack = [];
    this.publishAnalyses(analyses);
  }

  private publishAnalyses(analyses: CandlestickAnalysis[]): void {
    this.onAnalysesChange(analyses);
    this.patch({
      analyses,
      undoAvailable: this.undoStack.length > 0,
      redoAvailable: this.redoStack.length > 0,
    });
  }

  private patch(update: Partial<CandlestickChartState>): void {
    this.state$.next({ ...this.state$.value, ...update });
  }
}
