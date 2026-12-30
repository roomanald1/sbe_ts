import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { useBehaviorSnapshot } from '@workspace/ui-platform';
import type { DashboardWidget } from '@workspace/ui-platform';
import type { Connection } from '../connection';
import { formatForSymbol } from '../instrument_precision';
import { decodeBookDepth, type BookDepth } from '../types/symbol_price';
import { uiReadRpc } from '../ui_read_api';
import {
  CANDLE_RANGE_PRESETS,
  CANDLE_SUPPORTED_INSTRUMENTS,
  CANDLE_INTERVALS,
  CANDLE_INTERVAL_MILLISECONDS,
  CandlestickChartModel,
  type Candle,
  type CandleViewport,
  type CandleRangePreset,
  type CandlestickWidgetConfig,
} from '../models/CandlestickChartModel';
import {
  AutoTraderOutcomesModel,
  type AutoTraderOutcome,
} from '../models/AutoTraderOutcomesModel';
import {
  parsePaperExchangeFillEvidence,
  type PaperExchangeFillEvidence,
} from '../models/OrdersPositionsWidgetModel';
import {
  limitMarketChartMarkersForDisplay,
  MARKET_CHART_DISPLAY_LIMIT_PER_KIND,
  projectMarketChartEvidence,
  type MarketChartEvidenceMarker,
  type MarketChartEvidenceQuery,
} from '../models/MarketChartEvidenceModel';
import {
  bollingerBands,
  exponentialMovingAverage,
  macdSeries,
  relativeStrengthIndex,
  simpleMovingAverage,
  utcSessionVwap,
} from '../models/MarketChartIndicators';
import type {
  DecisionExplorerPage,
  DecisionExplorerRow,
  DecisionExplorerState,
} from '../models/AutoTraderDiagnosticsModel';
import { projectPositionStructureOverlay } from '../models/OrdersPositionsWidgetModel';
import {
  THREE_POINT_DRAWINGS,
  TWO_POINT_DRAWINGS,
  type CandlestickAnalysis,
  type CandlestickDrawing,
  type ChartPoint,
  type DrawingType,
  nearestOhlcAnchor,
  DEFAULT_DRAWING_STYLE,
} from '../models/CandlestickDrawing';

type CandlestickWidgetProps = {
  widget: DashboardWidget;
  connection?: Connection;
  inspection?: boolean;
  maxCandleCloseTimeMs?: number;
  inspectionMarkers?: Array<{
    id: string;
    label: string;
    timestampMs: number;
    sourceId: string;
    price?: number;
    color?: string;
  }>;
  analyses: CandlestickAnalysis[];
  onWidgetConfigChange: (
    widgetId: string,
    config: CandlestickWidgetConfig,
  ) => void;
  onAnalysesChange: (analyses: CandlestickAnalysis[]) => void;
};

const TOOLS: { type: DrawingType; label: string }[] = [
  { type: 'trend-line', label: 'Trend line' },
  { type: 'horizontal-line', label: 'Horizontal line' },
  { type: 'vertical-line', label: 'Vertical line' },
  { type: 'ray', label: 'Ray' },
  { type: 'fibonacci-retracement', label: 'Fib retracement' },
  { type: 'fibonacci-extension', label: 'Fib extension' },
  { type: 'rectangle', label: 'Rectangle' },
  { type: 'parallel-channel', label: 'Parallel channel' },
  { type: 'long-risk-reward', label: 'Long risk/reward' },
  { type: 'short-risk-reward', label: 'Short risk/reward' },
  { type: 'text', label: 'Text' },
];

const PLOT = { left: 58, right: 18, top: 16, bottom: 166 };

type HarmonicPivot = { timeMs: number; price: number; high: boolean };
type HarmonicPattern = {
  id: string;
  name: string;
  pivots: HarmonicPivot[];
  bullish: boolean;
};

type SourceHarmonicPattern = {
  id: string;
  outcome: AutoTraderOutcome;
  pivots: Array<{ timeMs: number; price: number }>;
  geometry: NonNullable<
    NonNullable<
      NonNullable<AutoTraderOutcome['structureAttribution']>['context']
    >['structure_pattern_geometry']
  >;
  projection: NonNullable<ReturnType<typeof projectPositionStructureOverlay>>;
  chartTimeframeMatches: boolean;
};

function loadingDecisionEvidence(): DecisionExplorerState {
  return {
    status: 'loading',
    items: [],
    page: null,
    completeness: null,
    gateEvidence: null,
    selectedRowId: null,
  };
}

type DecisionEvidenceResponse = {
  items?: DecisionExplorerRow[];
  page?: DecisionExplorerPage;
  completeness?: DecisionExplorerState['completeness'];
  sourceStatus?: string;
};

function sourceEvidenceColor(kind: MarketChartEvidenceMarker['kind']): string {
  switch (kind) {
    case 'admission-rejection':
      return 'var(--coral)';
    case 'observation-only-evaluation':
      return 'var(--muted)';
    case 'eligible-candidate':
      return 'var(--green)';
    case 'actual-fill':
      return 'var(--blue-bright)';
    default:
      return 'var(--amber)';
  }
}

function evidenceIdentityText<T>(
  identity: { status: 'known'; value: T } | { status: 'unknown' },
): string {
  return identity.status === 'known'
    ? String(identity.value)
    : 'Unknown / not supplied';
}

type XabcdDefinition = {
  id: string;
  name: string;
  abXa?: [number, number];
  bcAb?: [number, number];
  bcXa?: [number, number];
  cdBc?: [number, number];
  adXa?: [number, number];
  cdXc?: [number, number];
};

// Catalogue-backed visual pattern definitions. These are chart annotations, not
// strategy signals: the live source detector currently publishes HARM-ABCD only.
const XABCD_PATTERNS: XabcdDefinition[] = [
  {
    id: 'HARM-GARTLEY',
    name: 'Gartley',
    abXa: [0.618, 0.618],
    bcAb: [0.382, 0.886],
    cdBc: [1.27, 1.618],
    adXa: [0.786, 0.786],
  },
  {
    id: 'HARM-BAT',
    name: 'Bat',
    abXa: [0.382, 0.5],
    bcAb: [0.382, 0.886],
    cdBc: [1.618, 2.618],
    adXa: [0.886, 0.886],
  },
  {
    id: 'HARM-BUTTERFLY',
    name: 'Butterfly',
    abXa: [0.786, 0.786],
    bcAb: [0.382, 0.886],
    cdBc: [1.618, 2.24],
    adXa: [1.27, 1.618],
  },
  {
    id: 'HARM-CRAB',
    name: 'Crab',
    abXa: [0.382, 0.618],
    bcAb: [0.382, 0.886],
    cdBc: [2.618, 3.618],
    adXa: [1.618, 1.618],
  },
  {
    id: 'HARM-DEEP-CRAB',
    name: 'Deep Crab',
    abXa: [0.886, 0.886],
    bcAb: [0.382, 0.886],
    cdBc: [2, 3.618],
    adXa: [1.618, 1.618],
  },
  {
    id: 'HARM-CYPHER',
    name: 'Cypher',
    abXa: [0.382, 0.618],
    bcXa: [1.272, 1.414],
    cdXc: [0.786, 0.786],
  },
  {
    id: 'HARM-SHARK',
    name: 'Shark',
    abXa: [0.5, 0.886],
    bcXa: [1.13, 1.618],
    cdXc: [0.886, 1.13],
  },
  {
    id: 'HARM-5ZERO',
    name: '5-0',
    abXa: [1.13, 1.618],
    bcAb: [1.618, 2.24],
    cdBc: [0.5, 0.5],
  },
];

function atrSeries(candles: Candle[], period = 14): Array<number | undefined> {
  const result: Array<number | undefined> = [];
  let atr: number | undefined;
  let seed = 0;
  for (let index = 0; index < candles.length; index += 1) {
    const current = candles[index];
    const previous = candles[index - 1];
    const trueRange = previous
      ? Math.max(
          current.high - current.low,
          Math.abs(current.high - previous.close),
          Math.abs(current.low - previous.close),
        )
      : current.high - current.low;
    if (index < period) {
      seed += trueRange;
      result.push(undefined);
      if (index === period - 1) {
        atr = seed / period;
        result[index] = atr;
      }
    } else {
      atr = ((atr ?? trueRange) * (period - 1) + trueRange) / period;
      result.push(atr);
    }
  }
  return result;
}

function realizedVolatilitySeries(
  candles: Candle[],
  period = 20,
): Array<number | undefined> {
  const returns = candles.map((candle, index) => {
    const previous = candles[index - 1];
    return previous && previous.close > 0 && candle.close > 0
      ? Math.log(candle.close / previous.close)
      : undefined;
  });
  return candles.map((_, index) => {
    const window = returns.slice(index - period + 1, index + 1);
    if (window.length !== period || window.some((value) => value === undefined))
      return undefined;
    const valid = window as number[];
    const mean = valid.reduce((sum, value) => sum + value, 0) / period;
    const variance =
      valid.reduce((sum, value) => sum + (value - mean) ** 2, 0) / period;
    return Math.sqrt(variance) * 100;
  });
}

function detectHarmonicPatterns(candles: Candle[]): HarmonicPattern[] {
  const radius = 3;
  const pivots: HarmonicPivot[] = [];
  for (let index = radius; index < candles.length - radius; index += 1) {
    const current = candles[index];
    const local = candles.slice(index - radius, index + radius + 1);
    const high = current.high >= Math.max(...local.map((item) => item.high));
    const low = current.low <= Math.min(...local.map((item) => item.low));
    if (high === low) continue;
    const pivot = {
      timeMs: current.open_time_ms,
      price: high ? current.high : current.low,
      high,
    };
    const previous = pivots.at(-1);
    if (previous?.high === pivot.high) {
      if (
        (pivot.high && pivot.price > previous.price) ||
        (!pivot.high && pivot.price < previous.price)
      )
        pivots[pivots.length - 1] = pivot;
    } else pivots.push(pivot);
  }

  const patterns: HarmonicPattern[] = [];
  for (let end = 4; end < pivots.length; end += 1) {
    const points = pivots.slice(end - 4, end + 1);
    const [x, a, b, c, d] = points;
    const xa = Math.abs(a.price - x.price);
    const ab = Math.abs(b.price - a.price);
    const bc = Math.abs(c.price - b.price);
    const cd = Math.abs(d.price - c.price);
    const ad = Math.abs(d.price - a.price);
    if (!xa || !ab || !bc || !cd || !ad) continue;
    if (
      !points.every(
        (point, index) => index === 0 || point.high !== points[index - 1].high,
      )
    )
      continue;
    const ratios = {
      abXa: ab / xa,
      bcAb: bc / ab,
      bcXa: bc / xa,
      cdBc: cd / bc,
      adXa: ad / xa,
      cdXc: cd / Math.abs(c.price - x.price),
    };
    for (const definition of XABCD_PATTERNS) {
      const inside = (value: number, range?: [number, number]) =>
        !range ||
        (Number.isFinite(value) &&
          value >= range[0] * 0.97 &&
          value <= range[1] * 1.03);
      const valid =
        inside(ratios.abXa, definition.abXa) &&
        inside(ratios.bcAb, definition.bcAb) &&
        inside(ratios.bcXa, definition.bcXa) &&
        inside(ratios.cdBc, definition.cdBc) &&
        inside(ratios.adXa, definition.adXa) &&
        inside(ratios.cdXc, definition.cdXc);
      if (valid)
        patterns.push({
          id: definition.id,
          name: definition.name,
          pivots: points,
          bullish: x.high && a.price < x.price,
        });
    }
  }
  // The source-backed live HARM-ABCD detector uses four confirmed alternating
  // swings, an in-range BC retracement and an approximately equal CD leg.
  for (let end = 3; end < pivots.length; end += 1) {
    const points = pivots.slice(end - 3, end + 1);
    const [a, b, c, d] = points;
    const ab = Math.abs(b.price - a.price);
    const bc = Math.abs(c.price - b.price);
    const cd = Math.abs(d.price - c.price);
    if (
      ab > 0 &&
      points.every(
        (point, index) => index === 0 || point.high !== points[index - 1].high,
      ) &&
      bc / ab >= 0.382 &&
      bc / ab <= 0.886 &&
      cd / ab >= 0.9 &&
      cd / ab <= 1.1
    ) {
      patterns.push({
        id: 'HARM-ABCD',
        name: 'ABCD',
        pivots: points,
        bullish: a.high,
      });
    }
  }
  // Three-Drive is a seven-pivot pattern rather than XABCD. Match three
  // alternating drives with approximately equal retracements and extensions.
  for (let end = 6; end < pivots.length; end += 1) {
    const points = pivots.slice(end - 6, end + 1);
    if (
      !points.every(
        (point, index) => index === 0 || point.high !== points[index - 1].high,
      )
    )
      continue;
    const drives = [
      Math.abs(points[1].price - points[0].price),
      Math.abs(points[3].price - points[2].price),
      Math.abs(points[5].price - points[4].price),
    ];
    const retracements = [
      Math.abs(points[2].price - points[1].price) / drives[0],
      Math.abs(points[4].price - points[3].price) / drives[1],
    ];
    if (
      drives[0] > 0 &&
      drives[1] > 0 &&
      drives[2] > 0 &&
      drives[1] / drives[0] >= 0.85 &&
      drives[1] / drives[0] <= 1.15 &&
      drives[2] / drives[1] >= 0.85 &&
      drives[2] / drives[1] <= 1.15 &&
      retracements.every((value) => value >= 0.382 && value <= 0.886)
    ) {
      patterns.push({
        id: 'HARM-3DRIVE',
        name: '3-Drive',
        pivots: points,
        bullish: points[0].high,
      });
    }
  }
  return patterns.slice(-8);
}

function plotDimensions(width: number, height: number) {
  return {
    width: Math.max(1, width - PLOT.left - PLOT.right),
    height: Math.max(1, height - PLOT.top - PLOT.bottom),
  };
}

function chartScales(
  width: number,
  height: number,
  viewport: CandleViewport,
  mode: 'linear' | 'logarithmic' | 'percentage' = 'linear',
  basePrice = 1,
) {
  const plot = plotDimensions(width, height);
  const toScale = (price: number) =>
    mode === 'logarithmic'
      ? Math.log(Math.max(Number.MIN_VALUE, price))
      : mode === 'percentage'
        ? (price / basePrice - 1) * 100
        : price;
  const fromScale = (value: number) =>
    mode === 'logarithmic'
      ? Math.exp(value)
      : mode === 'percentage'
        ? basePrice * (1 + value / 100)
        : value;
  const min = toScale(viewport.minPrice);
  const max = toScale(viewport.maxPrice);
  return {
    x: (timeMs: number) =>
      PLOT.left +
      ((timeMs - viewport.startTimeMs) /
        (viewport.endTimeMs - viewport.startTimeMs)) *
        plot.width,
    y: (price: number) =>
      PLOT.top + ((max - toScale(price)) / (max - min)) * plot.height,
    priceAt: (y: number) =>
      fromScale(max - ((y - PLOT.top) / plot.height) * (max - min)),
    priceAtFraction: (fraction: number) =>
      fromScale(max - fraction * (max - min)),
    priceScale: toScale,
    priceUnscale: fromScale,
    timeAt: (x: number) =>
      viewport.startTimeMs +
      ((x - PLOT.left) / plot.width) *
        (viewport.endTimeMs - viewport.startTimeMs),
    plot,
  };
}

function indicatorLinePath(
  candles: readonly Candle[],
  values: readonly (number | undefined)[],
  viewport: CandleViewport,
  scales: ReturnType<typeof chartScales>,
): string {
  return candles
    .map((candle, index) => ({ candle, value: values[index] }))
    .filter(
      ({ candle, value }) =>
        value !== undefined &&
        candle.open_time_ms >= viewport.startTimeMs &&
        candle.open_time_ms <= viewport.endTimeMs,
    )
    .map(
      ({ candle, value }, index) =>
        `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${scales.y(value!)}`,
    )
    .join(' ');
}

function drawingPoint(
  drawing: CandlestickDrawing,
  index: number,
  scales: ReturnType<typeof chartScales>,
) {
  const point = drawing.anchors[index];
  return point
    ? { x: scales.x(point.timeMs), y: scales.y(point.price) }
    : undefined;
}

function drawingMarkup(
  drawing: CandlestickDrawing,
  scales: ReturnType<typeof chartScales>,
  width: number,
): {
  path?: string;
  fill?: string;
  labels?: { x: number; y: number; text: string }[];
} {
  const p = drawing.anchors.map((anchor) => ({
    x: scales.x(anchor.timeMs),
    y: scales.y(anchor.price),
  }));
  const xMax = width - PLOT.right;
  const color = drawing.style.color;
  if (drawing.type === 'horizontal-line')
    return { path: `M ${PLOT.left} ${p[0].y} H ${xMax}` };
  if (drawing.type === 'vertical-line')
    return {
      path: `M ${p[0].x} ${PLOT.top} V ${PLOT.top + scales.plot.height}`,
    };
  if (drawing.type === 'trend-line')
    return { path: `M ${p[0].x} ${p[0].y} L ${p[1].x} ${p[1].y}` };
  if (drawing.type === 'ray') {
    const dx = p[1].x - p[0].x;
    const dy = p[1].y - p[0].y;
    if (dx === 0)
      return {
        path: `M ${p[0].x} ${p[0].y} V ${PLOT.top + scales.plot.height}`,
      };
    const endY = p[0].y + ((xMax - p[0].x) / dx) * dy;
    return { path: `M ${p[0].x} ${p[0].y} L ${xMax} ${endY}` };
  }
  if (drawing.type === 'rectangle') {
    return {
      path: `M ${p[0].x} ${p[0].y} L ${p[1].x} ${p[0].y} L ${p[1].x} ${p[1].y} L ${p[0].x} ${p[1].y} Z`,
      fill: color,
    };
  }
  if (drawing.type === 'parallel-channel') {
    const shift = p[1].y - p[0].y;
    return {
      path: `M ${p[0].x} ${p[0].y} L ${p[2].x} ${p[2].y} L ${p[2].x} ${p[2].y + shift} L ${p[0].x} ${p[0].y + shift} Z M ${p[0].x} ${p[0].y} L ${p[2].x} ${p[2].y}`,
      fill: color,
    };
  }
  if (
    drawing.type === 'long-risk-reward' ||
    drawing.type === 'short-risk-reward'
  ) {
    const entry = p[0];
    const stop = p[1];
    const target = p[2];
    const left = Math.min(entry.x, target.x);
    const right = Math.max(entry.x, target.x);
    return {
      path: `M ${left} ${entry.y} L ${right} ${entry.y} L ${right} ${stop.y} L ${left} ${stop.y} Z M ${left} ${entry.y} L ${right} ${entry.y} L ${right} ${target.y} L ${left} ${target.y} Z`,
      fill: color,
      labels: [
        { x: right - 4, y: (entry.y + stop.y) / 2, text: 'Risk' },
        { x: right - 4, y: (entry.y + target.y) / 2, text: 'Reward' },
      ],
    };
  }
  if (
    drawing.type === 'fibonacci-retracement' ||
    drawing.type === 'fibonacci-extension'
  ) {
    const ratios =
      drawing.type === 'fibonacci-retracement'
        ? [0, 0.236, 0.382, 0.5, 0.618, 0.786, 1]
        : [0, 0.618, 1, 1.272, 1.618, 2, 2.618];
    const low = drawing.anchors[0].price;
    const high = drawing.anchors[1].price;
    const delta = high - low;
    const direction =
      drawing.anchors[1].timeMs >= drawing.anchors[0].timeMs ? 1 : -1;
    return {
      path: ratios
        .map((ratio) => {
          const price =
            drawing.type === 'fibonacci-retracement'
              ? high - delta * ratio
              : high + delta * (ratio - 1) * direction;
          const y = scales.y(price);
          return `M ${Math.min(p[0].x, p[1].x)} ${y} H ${Math.max(p[0].x, p[1].x)}`;
        })
        .join(' '),
      labels: ratios.map((ratio) => {
        const price =
          drawing.type === 'fibonacci-retracement'
            ? high - delta * ratio
            : high + delta * (ratio - 1) * direction;
        return {
          x: Math.max(p[0].x, p[1].x) - 3,
          y: scales.y(price) - 3,
          text: `${(ratio * 100).toFixed(1)}%`,
        };
      }),
    };
  }
  return {
    labels: [{ x: p[0].x, y: p[0].y, text: drawing.text ?? 'Annotation' }],
  };
}

function nearestCandle(candles: Candle[], timeMs: number): Candle | undefined {
  let found: Candle | undefined;
  let distance = Number.POSITIVE_INFINITY;
  for (const candle of candles) {
    const candidate = Math.abs(candle.open_time_ms - timeMs);
    if (candidate < distance) {
      found = candle;
      distance = candidate;
    }
  }
  return found;
}

function dateTimeInput(ms: number): string {
  const date = new Date(ms);
  return new Date(ms - date.getTimezoneOffset() * 60_000)
    .toISOString()
    .slice(0, 16);
}

function formatChartTime(ms: number, visibleSpanMs: number): string {
  const options: Intl.DateTimeFormatOptions =
    visibleSpanMs >= 365 * 86_400_000
      ? { month: 'short', year: '2-digit' }
      : visibleSpanMs >= 7 * 86_400_000
        ? { day: '2-digit', month: 'short' }
        : visibleSpanMs >= 86_400_000
          ? {
              day: '2-digit',
              month: 'short',
              hour: '2-digit',
              minute: '2-digit',
              hourCycle: 'h23',
            }
          : { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' };
  return new Intl.DateTimeFormat('en-GB', {
    ...options,
    timeZone: 'UTC',
  }).format(ms);
}

export function CandlestickChartWidget({
  widget,
  connection,
  inspection = false,
  maxCandleCloseTimeMs,
  inspectionMarkers = [],
  analyses,
  onWidgetConfigChange,
  onAnalysesChange,
}: CandlestickWidgetProps) {
  const widgetId = widget.id;
  const config = useMemo(
    () => (widget.candlestickConfig ?? {}) as CandlestickWidgetConfig,
    [widget.candlestickConfig],
  );
  const model = useMemo(
    () =>
      new CandlestickChartModel({
        widgetId,
        connection,
        maxCandleCloseTimeMs,
        config,
        analyses,
        onConfigChange: (next) => onWidgetConfigChange(widgetId, next),
        onAnalysesChange,
      }),
    [widgetId],
  );
  const state = useBehaviorSnapshot(model.state$);
  const outcomesModel = useMemo(() => new AutoTraderOutcomesModel(), []);
  const outcomesState = useBehaviorSnapshot(outcomesModel.state$);
  const [decisionEvidence, setDecisionEvidence] =
    useState<DecisionExplorerState>(loadingDecisionEvidence);
  const [fillEvidence, setFillEvidence] = useState<
    MarketChartEvidenceQuery<PaperExchangeFillEvidence>
  >({ status: 'loading' });
  const [selectedTradingEvidenceId, setSelectedTradingEvidenceId] =
    useState<string>();
  const candles =
    state.replayEnabled && state.replayCursorMs !== undefined
      ? state.candles.filter(
          (candle) =>
            !candle.live && candle.open_time_ms <= state.replayCursorMs!,
        )
      : state.candles;
  const scaleBasePrice = candles[0]?.open ?? 1;
  const historyFetchedAtMs = state.historyFetchedAtMs;
  const inspectionPrices = inspection
    ? inspectionMarkers
        .map((marker) => marker.price)
        .filter(
          (price): price is number =>
            typeof price === 'number' && Number.isFinite(price),
        )
    : [];
  const inspectionPricePadding = inspectionPrices.length
    ? Math.max(
        (Math.max(...inspectionPrices) - Math.min(...inspectionPrices)) * 0.08,
        Math.abs(inspectionPrices[0]) * 0.001,
      )
    : 0;
  const viewport = state.viewport
    ? (() => {
        const replayEndMs =
          state.replayEnabled && state.replayCursorMs !== undefined
            ? state.replayCursorMs +
              CANDLE_INTERVAL_MILLISECONDS[state.interval]
            : state.viewport!.endTimeMs;
        const replayStartMs =
          state.replayEnabled && state.replayCursorMs !== undefined
            ? Math.max(
                state.rangeStartMs,
                replayEndMs -
                  (state.viewport!.endTimeMs - state.viewport!.startTimeMs),
              )
            : state.viewport!.startTimeMs;
        const visibleCandles = candles.filter(
          (candle) =>
            candle.open_time_ms >= replayStartMs &&
            candle.open_time_ms <= replayEndMs,
        );
        const replayMin = visibleCandles.length
          ? Math.min(...visibleCandles.map((candle) => candle.low))
          : state.viewport!.minPrice;
        const replayMax = visibleCandles.length
          ? Math.max(...visibleCandles.map((candle) => candle.high))
          : state.viewport!.maxPrice;
        const replayPadding = Math.max(
          (replayMax - replayMin) * 0.06,
          Math.abs(replayMax) * 0.0001,
        );
        return {
          ...state.viewport!,
          ...(state.replayEnabled
            ? {
                startTimeMs: replayStartMs,
                endTimeMs: replayEndMs,
                minPrice: replayMin - replayPadding,
                maxPrice: replayMax + replayPadding,
              }
            : {}),
          minPrice: inspectionPrices.length
            ? Math.min(
                state.replayEnabled
                  ? replayMin - replayPadding
                  : state.viewport!.minPrice,
                Math.min(...inspectionPrices) - inspectionPricePadding,
              )
            : state.replayEnabled
              ? replayMin - replayPadding
              : state.viewport!.minPrice,
          maxPrice: inspectionPrices.length
            ? Math.max(
                state.replayEnabled
                  ? replayMax + replayPadding
                  : state.viewport!.maxPrice,
                Math.max(...inspectionPrices) + inspectionPricePadding,
              )
            : state.replayEnabled
              ? replayMax + replayPadding
              : state.viewport!.maxPrice,
        };
      })()
    : undefined;
  const width = state.chartSize.width;
  const height = state.chartSize.height;
  const svgRef = useRef<SVGSVGElement>(null);
  const [draftAnchors, setDraftAnchors] = useState<ChartPoint[]>([]);
  const [drag, setDrag] = useState<{
    drawingId: string;
    start: ChartPoint;
    original: CandlestickDrawing;
    initialViewport?: CandleViewport;
    anchorIndex?: number;
  }>();
  const [analysisName, setAnalysisName] = useState('');
  const [annotationText, setAnnotationText] = useState('Annotation');
  const [hoveredTime, setHoveredTime] = useState<number>();
  const [hoveredPoint, setHoveredPoint] = useState<ChartPoint>();
  const [selectedPattern, setSelectedPattern] = useState<HarmonicPattern>();
  const [selectedSourcePattern, setSelectedSourcePattern] =
    useState<SourceHarmonicPattern>();
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number }>();
  const copiedDrawing = useRef<CandlestickDrawing | undefined>(undefined);
  const [marketDepth, setMarketDepth] = useState<BookDepth>();
  const [marketDepthError, setMarketDepthError] = useState<string>();
  const receivedSyncedRange = useRef<string | undefined>(undefined);

  useEffect(() => {
    if (!state.syncCrosshair) return;
    const receive = (event: Event) => {
      const detail = (
        event as CustomEvent<{ sourceId: string; timeMs: number | null }>
      ).detail;
      if (!detail || detail.sourceId === widgetId) return;
      setHoveredTime(detail.timeMs ?? undefined);
    };
    window.addEventListener('market-chart-crosshair', receive);
    return () => window.removeEventListener('market-chart-crosshair', receive);
  }, [state.syncCrosshair, widgetId]);

  useEffect(() => {
    if (!state.syncVisibleTimeRange || !state.viewport) return;
    const signature = [
      state.viewport.startTimeMs,
      state.viewport.endTimeMs,
      state.viewport.minPrice,
      state.viewport.maxPrice,
    ].join(':');
    if (receivedSyncedRange.current === signature) {
      receivedSyncedRange.current = undefined;
      return;
    }
    window.dispatchEvent(
      new CustomEvent('market-chart-visible-range', {
        detail: { sourceId: widgetId, viewport: state.viewport },
      }),
    );
  }, [state.syncVisibleTimeRange, state.viewport, widgetId]);

  useEffect(() => {
    if (!state.syncVisibleTimeRange) return;
    const receive = (event: Event) => {
      const detail = (
        event as CustomEvent<{ sourceId: string; viewport: CandleViewport }>
      ).detail;
      if (!detail || detail.sourceId === widgetId || !detail.viewport) return;
      const signature = [
        detail.viewport.startTimeMs,
        detail.viewport.endTimeMs,
        detail.viewport.minPrice,
        detail.viewport.maxPrice,
      ].join(':');
      const current = model.getSnapshot().viewport;
      if (
        current &&
        [
          current.startTimeMs,
          current.endTimeMs,
          current.minPrice,
          current.maxPrice,
        ].join(':') === signature
      )
        return;
      receivedSyncedRange.current = signature;
      model.setViewport(detail.viewport);
    };
    window.addEventListener('market-chart-visible-range', receive);
    return () =>
      window.removeEventListener('market-chart-visible-range', receive);
  }, [model, state.syncVisibleTimeRange, widgetId]);

  useEffect(() => {
    if (widget.collapsed) return;
    const controller = new AbortController();
    let current = true;
    setDecisionEvidence(loadingDecisionEvidence());
    setFillEvidence({ status: 'loading' });
    setSelectedTradingEvidenceId(undefined);

    const load = async () => {
      const fromMs = Math.max(0, Math.floor(state.rangeStartMs));
      const toMs = Math.max(fromMs, Math.floor(state.rangeEndMs));
      const decisionItems: DecisionExplorerRow[] = [];
      let decisionCompleteness: DecisionExplorerState['completeness'] = null;
      let decisionPage: DecisionExplorerPage | null = null;
      let decisionUnavailable: string | undefined;
      let cursor: string | null = null;
      let decisionPages = 0;
      try {
        do {
          const query = new URLSearchParams({
            from_ms: String(fromMs),
            to_ms: String(toMs),
            symbol: state.instrument,
            limit: '500',
          });
          if (cursor) query.set('cursor', cursor);
          const response = await uiReadRpc(
            `/autotrader/decisions?${query.toString()}`,
            undefined,
            controller.signal,
          );
          if (!response.ok)
            throw new Error(
              `Decision evidence unavailable (${response.status})`,
            );
          const payload = (await response.json()) as DecisionEvidenceResponse;
          if (payload.sourceStatus === 'unavailable')
            throw new Error('Decision evidence source unavailable');
          if (!Array.isArray(payload.items) || !payload.page)
            throw new Error('Decision evidence response contract unavailable');
          decisionItems.push(...payload.items);
          decisionPage = payload.page;
          const nextCompleteness = payload.completeness ?? null;
          decisionCompleteness = decisionCompleteness
            ? {
                partial:
                  decisionCompleteness.partial ||
                  Boolean(nextCompleteness?.partial),
                queryTruncated:
                  decisionCompleteness.queryTruncated ||
                  Boolean(nextCompleteness?.queryTruncated),
                missingSourceEvidence:
                  decisionCompleteness.missingSourceEvidence ||
                  Boolean(nextCompleteness?.missingSourceEvidence),
                scanCap:
                  decisionCompleteness.scanCap ?? nextCompleteness?.scanCap,
              }
            : nextCompleteness;
          decisionPages += 1;
          if (!payload.page.hasMore) break;
          if (!payload.page.nextCursor || decisionPages >= 5) {
            decisionUnavailable = undefined;
            decisionCompleteness = {
              partial: true,
              queryTruncated: true,
              missingSourceEvidence:
                decisionCompleteness?.missingSourceEvidence ?? false,
              scanCap: decisionCompleteness?.scanCap,
            };
            decisionPage = { ...payload.page, hasMore: true };
            break;
          }
          cursor = payload.page.nextCursor;
        } while (true);
        if (current) {
          setDecisionEvidence({
            status: 'available',
            items: decisionItems,
            page: decisionPage,
            completeness: decisionCompleteness,
            gateEvidence: null,
            selectedRowId: null,
            ...(decisionUnavailable ? { error: decisionUnavailable } : {}),
          });
        }
      } catch (error) {
        if (!controller.signal.aborted && current)
          setDecisionEvidence({
            ...loadingDecisionEvidence(),
            status: 'unavailable',
            error:
              error instanceof Error
                ? error.message
                : 'Decision evidence unavailable',
          });
      }

      const fillItems = new Map<
        string,
        PaperExchangeFillEvidence['items'][number]
      >();
      let fillEpoch: string | undefined;
      let fillPartial = false;
      let fillHasMore = false;
      let fillCursor: number | null = null;
      let fillRetrievedAtMs = Date.now();
      let fillScannedRows = 0;
      let fillScanLimit = 0;
      let fillPageLimit = 0;
      let fillWindowStartMs: number | null = fromMs;
      try {
        let fillPageCount = 0;
        let beforeCursor: number | null = null;
        while (fillPageCount < 5) {
          const query = new URLSearchParams({
            since_ms: String(fromMs),
            limit: '500',
          });
          if (beforeCursor !== null)
            query.set('before_cursor', String(beforeCursor));
          const response = await uiReadRpc(
            `/paper-exchange/fills?${query.toString()}`,
            undefined,
            controller.signal,
          );
          if (!response.ok)
            throw new Error(`Fill evidence unavailable (${response.status})`);
          const page = parsePaperExchangeFillEvidence(await response.json());
          if (!page)
            throw new Error('Fill evidence response contract unavailable');
          fillEpoch ??= page.sourceEpoch;
          if (fillEpoch !== page.sourceEpoch) fillPartial = true;
          fillRetrievedAtMs = page.retrievedAtMs;
          fillScannedRows += page.scannedRows;
          fillScanLimit += page.scanLimit;
          fillPageLimit = page.pageLimit;
          fillWindowStartMs = page.windowStartMs;
          for (const fill of page.items) {
            if (
              fill.timestampMs >= fromMs &&
              fill.timestampMs <= toMs &&
              fill.symbol.replace(/[^a-z0-9]/gi, '').toUpperCase() ===
                state.instrument.replace(/[^a-z0-9]/gi, '').toUpperCase()
            )
              fillItems.set(fill.executionId, fill);
          }
          fillPartial ||=
            page.sourceStatus === 'partial' ||
            page.totalStatus === 'partial' ||
            page.scanTruncated;
          fillHasMore = page.hasMore;
          fillCursor = page.nextCursor;
          fillPageCount += 1;
          if (!page.hasMore) break;
          if (page.nextCursor === null) {
            fillPartial = true;
            break;
          }
          beforeCursor = page.nextCursor;
        }
        if (fillHasMore && fillPageLimit === 500 && fillItems.size > 0) {
          // More pages than the bounded chart read can certify; keep returned fills visible as partial evidence.
          fillPartial = true;
        }
        if (current) {
          const items = [...fillItems.values()].sort(
            (left, right) => left.timestampMs - right.timestampMs,
          );
          setFillEvidence({
            status: 'available',
            data: {
              sourceStatus: fillPartial ? 'partial' : 'available',
              sourceEpoch: fillEpoch ?? 'unknown',
              retrievedAtMs: fillRetrievedAtMs,
              windowStartMs: fillWindowStartMs,
              items,
              totalMatching: fillPartial ? null : items.length,
              totalStatus: fillPartial ? 'partial' : 'complete',
              hasMore: fillHasMore,
              nextCursor: fillCursor,
              scanTruncated: fillPartial,
              scannedRows: fillScannedRows,
              scanLimit: fillScanLimit,
              pageLimit: fillPageLimit,
            },
          });
        }
      } catch (error) {
        if (!controller.signal.aborted && current)
          setFillEvidence({
            status: 'unavailable',
            detail:
              error instanceof Error
                ? error.message
                : 'Fill evidence unavailable',
          });
      }
    };

    void load();
    return () => {
      current = false;
      controller.abort();
    };
  }, [
    state.instrument,
    state.rangeEndMs,
    state.rangeStartMs,
    widget.collapsed,
  ]);

  useEffect(() => {
    if (!state.replayEnabled || !state.replayPlaying) return;
    const timer = window.setInterval(
      () => {
        const closed = model
          .getSnapshot()
          .candles.filter((candle) => !candle.live);
        const cursor = model.getSnapshot().replayCursorMs;
        if (!closed.length || cursor === closed.at(-1)?.open_time_ms) {
          model.setReplayPlaying(false);
          return;
        }
        model.stepReplay(1);
      },
      Math.max(80, 1_000 / state.replaySpeed),
    );
    return () => window.clearInterval(timer);
  }, [model, state.replayEnabled, state.replayPlaying, state.replaySpeed]);
  const sizeRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (widget.collapsed) return;
    model.start();
    return () => model.stop();
  }, [model, widget.collapsed]);
  useEffect(() => {
    if (widget.collapsed) return;
    outcomesModel.start();
    return () => outcomesModel.stop();
  }, [outcomesModel, widget.collapsed]);
  useEffect(() => model.setAnalyses(analyses), [model, analyses]);
  useEffect(() => model.ensureAnalysisStore(analyses), [model, analyses]);
  useEffect(() => {
    setMarketDepth(undefined);
    setMarketDepthError(undefined);
    if (!state.depthVisible || !connection) return;
    const key = `market-chart-depth:${widgetId}`;
    const feed = connection.openBook(key, state.instrument);
    const dataSubscription = feed.data.subscribe((raw) => {
      if (raw === undefined) {
        setMarketDepth(undefined);
        return;
      }
      const book = decodeBookDepth(raw);
      if (
        book &&
        book.symbol.replace('-', '').toUpperCase() ===
          state.instrument.replace('-', '').toUpperCase()
      )
        setMarketDepth(book);
    });
    const errorSubscription = feed.error.subscribe((error) =>
      setMarketDepthError(error),
    );
    return () => {
      dataSubscription.unsubscribe();
      errorSubscription.unsubscribe();
      connection.closeBook(key, feed);
    };
  }, [connection, state.depthVisible, state.instrument, widgetId]);
  useEffect(() => {
    model.setPersistenceCallbacks(
      (next) => onWidgetConfigChange(widgetId, next),
      onAnalysesChange,
    );
    model.syncConfig(config);
  }, [model, config, widgetId, onWidgetConfigChange, onAnalysesChange]);
  useEffect(() => {
    const element = sizeRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry)
        model.setChartSize(entry.contentRect.width, entry.contentRect.height);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [model]);
  useEffect(() => {
    const element = svgRef.current;
    if (!element) return;
    const handleWheel = (event: WheelEvent) => {
      if (!viewport || !svgRef.current) return;
      const scales = chartScales(
        width,
        height,
        viewport,
        state.priceScaleMode,
        scaleBasePrice,
      );
      event.preventDefault();
      const rect = svgRef.current.getBoundingClientRect();
      const pointerX = ((event.clientX - rect.left) / rect.width) * width;
      const factor = event.deltaY < 0 ? 0.85 : 1.18;
      const ratio =
        (pointerX - PLOT.left) / plotDimensions(width, height).width;
      const span = viewport.endTimeMs - viewport.startTimeMs;
      const nextSpan = Math.max(
        CANDLE_INTERVAL_MILLISECONDS[state.interval] * 8,
        span * factor,
      );
      const anchorTime = viewport.startTimeMs + span * ratio;
      const startTimeMs = anchorTime - nextSpan * ratio;
      const endTimeMs = startTimeMs + nextSpan;
      const minScale = scales.priceScale(viewport.minPrice);
      const maxScale = scales.priceScale(viewport.maxPrice);
      const priceSpan = maxScale - minScale;
      const nextPriceSpan = priceSpan * factor;
      const priceAtPointer = scales.priceAt(
        ((event.clientY - rect.top) / rect.height) * height,
      );
      const priceScaleAtPointer = scales.priceScale(priceAtPointer);
      const priceRatio = (priceScaleAtPointer - minScale) / priceSpan;
      const minPrice = scales.priceUnscale(
        priceScaleAtPointer - nextPriceSpan * priceRatio,
      );
      const maxPrice = scales.priceUnscale(
        priceScaleAtPointer + nextPriceSpan * (1 - priceRatio),
      );
      model.setViewport({
        startTimeMs,
        endTimeMs,
        minPrice,
        maxPrice,
      });
    };
    element.addEventListener('wheel', handleWheel, { passive: false });
    return () => element.removeEventListener('wheel', handleWheel);
  }, [
    model,
    viewport,
    state.interval,
    width,
    height,
    state.priceScaleMode,
    scaleBasePrice,
  ]);

  const scales = viewport
    ? chartScales(width, height, viewport, state.priceScaleMode, scaleBasePrice)
    : undefined;
  const activeAnalysis = state.analyses.find(
    (item) => item.id === state.selectedAnalysisId,
  );
  const marketAnalyses = analyses.filter(
    (item) =>
      item.exchange === state.exchange && item.instrument === state.instrument,
  );
  const selectedDrawing = activeAnalysis?.drawings.find(
    (item) => item.id === state.selectedDrawingId,
  );
  const manualDrawings = activeAnalysis?.drawings ?? [];
  const hasDrawings = manualDrawings.length > 0;
  const allDrawingsLocked =
    hasDrawings && manualDrawings.every((item) => item.locked);
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      const editable = !!target?.closest(
        'input, textarea, select, [contenteditable="true"], [role="textbox"]',
      );
      if (editable) return;
      const mod = event.ctrlKey || event.metaKey;
      if (mod && event.key.toLowerCase() === 'z') {
        event.preventDefault();
        event.shiftKey ? model.redo() : model.undo();
      } else if (mod && event.key.toLowerCase() === 'y') {
        event.preventDefault();
        model.redo();
      } else if (mod && event.key.toLowerCase() === 'c' && selectedDrawing) {
        event.preventDefault();
        copiedDrawing.current = selectedDrawing;
      } else if (
        mod &&
        event.key.toLowerCase() === 'v' &&
        copiedDrawing.current &&
        selectedDrawing
      ) {
        event.preventDefault();
        model.duplicateSelectedDrawing();
      } else if (event.key === 'Escape') {
        setContextMenu(undefined);
        setSelectedPattern(undefined);
        setSelectedSourcePattern(undefined);
        setDraftAnchors([]);
        model.setActiveTool(undefined);
        model.selectDrawing(undefined);
      } else if (
        (event.key === 'Delete' || event.key === 'Backspace') &&
        selectedDrawing
      ) {
        event.preventDefault();
        model.deleteSelectedDrawing();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [model, selectedDrawing]);
  const maxVolume = Math.max(
    1,
    ...candles.map((item) => item.base_volume ?? 0),
  );
  const {
    atrValues,
    volatilityValues,
    sma20Values,
    ema50Values,
    ema20Values,
    sma200Values,
    vwapValues,
    bollingerValues,
    rsiValues,
    macdValues,
  } = useMemo(
    () => ({
      atrValues: atrSeries(candles),
      volatilityValues: realizedVolatilitySeries(candles),
      sma20Values: simpleMovingAverage(candles, 20),
      ema50Values: exponentialMovingAverage(candles, 50),
      ema20Values: exponentialMovingAverage(candles, 20),
      sma200Values: simpleMovingAverage(candles, 200),
      vwapValues: utcSessionVwap(candles),
      bollingerValues: bollingerBands(candles, 20, 2),
      rsiValues: relativeStrengthIndex(candles, 14),
      macdValues: macdSeries(candles, 12, 26, 9),
    }),
    [candles],
  );
  const indicatorWarmups = [
    state.ema20Visible && candles.length > 0 && candles.length < 20
      ? 'EMA 20 warming up'
      : undefined,
    state.ema50Visible && candles.length > 0 && candles.length < 50
      ? 'EMA 50 warming up'
      : undefined,
    state.sma20Visible && candles.length > 0 && candles.length < 20
      ? 'SMA 20 warming up'
      : undefined,
    state.sma200Visible && candles.length > 0 && candles.length < 200
      ? 'SMA 200 warming up'
      : undefined,
    state.bollingerVisible && candles.length > 0 && candles.length < 20
      ? 'Bollinger Bands warming up'
      : undefined,
    state.oscillatorMode === 'rsi' && candles.length > 0 && candles.length < 15
      ? 'RSI (14) warming up'
      : undefined,
    state.oscillatorMode === 'macd' && candles.length > 0 && candles.length < 34
      ? 'MACD (12,26,9) warming up'
      : undefined,
    state.vwapVisible && candles.length > 0 && vwapValues.at(-1) === undefined
      ? 'Session VWAP unavailable: no positive volume or volume missing'
      : undefined,
  ].filter((notice): notice is string => notice !== undefined);
  const harmonicPatterns = state.patternsVisible
    ? detectHarmonicPatterns(candles)
    : [];
  const sourceHarmonicPatterns = useMemo(() => {
    if (state.replayEnabled) return [];
    const outcomes = new Map<string, AutoTraderOutcome>();
    for (const outcome of [
      ...outcomesState.rows,
      ...outcomesState.closedLedgerRows,
    ]) {
      outcomes.set(outcome.rowId, outcome);
    }
    return [...outcomes.values()]
      .flatMap((outcome): SourceHarmonicPattern[] => {
        const geometry =
          outcome.structureAttribution?.context?.structure_pattern_geometry;
        const projection = projectPositionStructureOverlay(
          outcome,
          state.instrument,
        );
        if (
          !projection ||
          projection.attribution?.detectorId !== 'HARM-ABCD:v1' ||
          geometry?.detector_id !== 'HARM-ABCD:v1' ||
          projection.geometryStatus !== 'complete' ||
          !projection.harmonicEvidence ||
          !Array.isArray(geometry.pivots) ||
          geometry.pivots.length !== 4
        )
          return [];
        const pivots = geometry.pivots.flatMap((pivot) =>
          Array.isArray(pivot) &&
          pivot.length === 2 &&
          Number.isFinite(pivot[0]) &&
          Number.isFinite(pivot[1])
            ? [{ timeMs: pivot[0], price: pivot[1] }]
            : [],
        );
        if (
          pivots.length !== 4 ||
          pivots.some(
            (pivot) =>
              pivot.timeMs < 0 ||
              pivot.price <= 0 ||
              !Number.isFinite(pivot.price),
          )
        )
          return [];
        return [
          {
            id: `${outcome.rowId}:${outcome.decisionId}`,
            outcome,
            geometry,
            projection,
            pivots,
            chartTimeframeMatches: projection.timeframe === state.interval,
          },
        ];
      })
      .sort(
        (left, right) =>
          (left.geometry.confirmed_at_ms ?? 0) -
          (right.geometry.confirmed_at_ms ?? 0),
      )
      .slice(-64);
  }, [
    outcomesState.rows,
    outcomesState.closedLedgerRows,
    state.instrument,
    state.interval,
    state.replayEnabled,
  ]);
  const tradingEvidence = useMemo(
    () =>
      projectMarketChartEvidence({
        decisions: decisionEvidence,
        observations: {
          status: 'unavailable',
          detail:
            'Completed-candle observations are exposed by candidate ID only; no chart-wide observation query is available.',
        },
        fills: fillEvidence,
      }),
    [decisionEvidence, fillEvidence],
  );
  const selectedTradingEvidence = tradingEvidence.markers.find(
    (marker) => marker.id === selectedTradingEvidenceId,
  );
  const normalizedChartSymbol = state.instrument
    .replace(/[^a-z0-9]/gi, '')
    .toUpperCase();
  const visibleTradingMarkerWindow = state.tradingEvidenceVisible
    ? limitMarketChartMarkersForDisplay(
        tradingEvidence.markers.filter(
          (marker) =>
            marker.symbol.status === 'known' &&
            marker.symbol.value.replace(/[^a-z0-9]/gi, '').toUpperCase() ===
              normalizedChartSymbol &&
            marker.timestampMs >=
              (viewport?.startTimeMs ?? state.rangeStartMs) &&
            marker.timestampMs <=
              (state.replayEnabled && state.replayCursorMs !== undefined
                ? state.replayCursorMs
                : (viewport?.endTimeMs ?? state.rangeEndMs)),
        ),
      )
    : { markers: [], omittedCount: 0 };
  const visibleTradingMarkers = visibleTradingMarkerWindow.markers;
  const currentPositionLevels = state.replayEnabled
    ? []
    : outcomesState.rows.flatMap((position) => {
        if (
          position.status === 'Closed' ||
          position.symbol.replace(/[^a-z0-9]/gi, '').toUpperCase() !==
            normalizedChartSymbol
        )
          return [];
        const levels: Array<{
          id: string;
          label: string;
          price: number;
          decisionId: string;
          strategy: string;
          orderId?: string;
        }> = [];
        if (Number.isFinite(position.entryPrice) && position.entryPrice > 0)
          levels.push({
            id: `${position.rowId}:entry`,
            label: 'Current position entry',
            price: position.entryPrice,
            decisionId: position.decisionId,
            strategy: position.strategy ?? 'Strategy unavailable',
          });
        const barriers = [
          ...(position.currentPmBarrier ? [position.currentPmBarrier] : []),
          ...(position.operationalPosition?.protection_orders ?? []),
        ];
        for (const barrier of barriers) {
          if (
            typeof barrier.trigger_price !== 'number' ||
            !Number.isFinite(barrier.trigger_price) ||
            barrier.trigger_price <= 0
          )
            continue;
          const orderKind =
            'order_kind' in barrier ? barrier.order_kind : undefined;
          const label =
            orderKind === 'take-profit'
              ? 'Current take-profit order'
              : orderKind === 'stop-loss'
                ? 'Current stop order'
                : 'Current protective order';
          levels.push({
            id: `${position.rowId}:barrier:${barrier.id ?? levels.length}`,
            label,
            price: barrier.trigger_price,
            decisionId: position.decisionId,
            strategy: position.strategy ?? 'Strategy unavailable',
            ...(barrier.id ? { orderId: barrier.id } : {}),
          });
        }
        return levels;
      });
  const positionEvidenceStatus = outcomesState.loading
    ? 'loading'
    : outcomesState.error || !outcomesState.autoTraderStatusAvailable
      ? 'unavailable'
      : currentPositionLevels.length
        ? 'available-with-levels'
        : 'available-empty';
  const xStep =
    scales && candles.length > 1
      ? scales.x(candles[1].open_time_ms) - scales.x(candles[0].open_time_ms)
      : 8;
  const candleWidth = Math.max(1, Math.min(14, xStep * 0.68));
  const priceLabelPositions = (() => {
    const top = PLOT.top + 9;
    const bottom = height - PLOT.bottom - 9;
    const gap = 20;
    const entries = (activeAnalysis?.drawings ?? [])
      .filter((drawing) => state.drawingsVisible && drawing.visible && scales)
      .flatMap((drawing) => {
        const prices: Array<{ key: string; price: number }> = [];
        const anchorPrices = (indices: number[]) =>
          indices.forEach((index) => {
            const anchor = drawing.anchors[index];
            if (anchor)
              prices.push({ key: `anchor-${index}`, price: anchor.price });
          });
        if (drawing.type === 'horizontal-line') anchorPrices([0]);
        else if (drawing.type === 'trend-line' || drawing.type === 'ray')
          anchorPrices([0, 1]);
        else if (
          drawing.type === 'long-risk-reward' ||
          drawing.type === 'short-risk-reward'
        )
          anchorPrices([0, 1, 2]);
        else if (
          (drawing.type === 'fibonacci-retracement' ||
            drawing.type === 'fibonacci-extension') &&
          drawing.anchors[0] &&
          drawing.anchors[1]
        ) {
          const ratios =
            drawing.type === 'fibonacci-retracement'
              ? [0, 0.236, 0.382, 0.5, 0.618, 0.786, 1]
              : [0, 0.618, 1, 1.272, 1.618, 2, 2.618];
          const low = drawing.anchors[0].price;
          const high = drawing.anchors[1].price;
          const delta = high - low;
          const direction =
            drawing.anchors[1].timeMs >= drawing.anchors[0].timeMs ? 1 : -1;
          ratios.forEach((ratio, index) =>
            prices.push({
              key: `fib-${index}`,
              price:
                drawing.type === 'fibonacci-retracement'
                  ? high - delta * ratio
                  : high + delta * (ratio - 1) * direction,
            }),
          );
        }
        return prices.map(({ key, price }) => ({
          id: drawing.id,
          key,
          price,
          actualY: scales!.y(price),
          labelY: Math.max(top, Math.min(bottom, scales!.y(price))),
        }));
      })
      .sort((left, right) => left.labelY - right.labelY);
    for (let index = 1; index < entries.length; index += 1)
      entries[index].labelY = Math.max(
        entries[index].labelY,
        entries[index - 1].labelY + gap,
      );
    if (entries.length && entries.at(-1)!.labelY > bottom) {
      const shift = entries.at(-1)!.labelY - bottom;
      for (const entry of entries) entry.labelY -= shift;
      for (let index = entries.length - 2; index >= 0; index -= 1)
        entries[index].labelY = Math.min(
          entries[index].labelY,
          entries[index + 1].labelY - gap,
        );
    }
    return new Map(entries.map((entry) => [`${entry.id}:${entry.key}`, entry]));
  })();

  const eventPoint = (
    event: ReactPointerEvent<SVGSVGElement>,
  ): ChartPoint | undefined => {
    if (!scales || !svgRef.current) return undefined;
    const rect = svgRef.current.getBoundingClientRect();
    const x = ((event.clientX - rect.left) / rect.width) * width;
    const y = ((event.clientY - rect.top) / rect.height) * height;
    return { timeMs: scales.timeAt(x), price: scales.priceAt(y) };
  };

  const handlePointerDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    const point = eventPoint(event);
    if (!point) return;
    setHoveredPoint(point);
    if (state.activeTool) {
      event.preventDefault();
      const anchors = [...draftAnchors, point];
      const required = THREE_POINT_DRAWINGS.has(state.activeTool)
        ? 3
        : TWO_POINT_DRAWINGS.has(state.activeTool)
          ? 2
          : 1;
      if (anchors.length >= required) {
        model.addDrawing(state.activeTool, anchors.slice(0, required));
        setDraftAnchors([]);
        if (!state.keepDrawing) model.setActiveTool(undefined);
      } else setDraftAnchors(anchors);
      return;
    }
    const target = event.target as Element;
    if (!target.closest('[data-drawing-id]')) {
      model.selectDrawing(undefined);
      if (!viewport) return;
      svgRef.current?.setPointerCapture(event.pointerId);
      setDrag({
        drawingId: '',
        start: point,
        initialViewport: viewport,
        original: {
          id: '',
          source: 'manual',
          exchange: '',
          instrument: '',
          type: 'trend-line',
          geometryVersion: 1,
          anchors: [point],
          style: { color: '', width: 1 },
          locked: false,
          visible: true,
        },
      });
    }
  };

  const beginDrawingDrag = (
    event: ReactPointerEvent<SVGElement>,
    drawing: CandlestickDrawing,
    anchorIndex?: number,
  ) => {
    if (drawing.locked || state.activeTool) return;
    event.stopPropagation();
    model.selectDrawing(drawing.id);
    const point = eventPoint(
      event as unknown as ReactPointerEvent<SVGSVGElement>,
    );
    if (!point) return;
    svgRef.current?.setPointerCapture(event.pointerId);
    setDrag({
      drawingId: drawing.id,
      start: point,
      original: drawing,
      anchorIndex,
    });
  };

  const handlePointerMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const point = eventPoint(event);
    if (!point) return;
    setHoveredTime(point.timeMs);
    if (state.syncCrosshair)
      window.dispatchEvent(
        new CustomEvent('market-chart-crosshair', {
          detail: { sourceId: widgetId, timeMs: point.timeMs },
        }),
      );
    setHoveredPoint(point);
    if (!drag) return;
    if (!drag.drawingId) {
      if (!drag.initialViewport) return;
      const deltaTime = drag.start.timeMs - point.timeMs;
      const deltaPrice = drag.start.price - point.price;
      model.setViewport({
        ...drag.initialViewport,
        startTimeMs: drag.initialViewport.startTimeMs + deltaTime,
        endTimeMs: drag.initialViewport.endTimeMs + deltaTime,
        minPrice: drag.initialViewport.minPrice + deltaPrice,
        maxPrice: drag.initialViewport.maxPrice + deltaPrice,
      });
      return;
    }
    const delta = {
      timeMs: point.timeMs - drag.start.timeMs,
      price: point.price - drag.start.price,
    };
    const resizedPoint = state.snapToOhlc
      ? nearestOhlcAnchor(point, candles)
      : point;
    model.previewDrawing(drag.drawingId, () => ({
      ...drag.original,
      anchors:
        drag.anchorIndex === undefined
          ? drag.original.anchors.map((anchor) => ({
              timeMs: anchor.timeMs + delta.timeMs,
              price: anchor.price + delta.price,
            }))
          : drag.original.anchors.map((anchor, index) =>
              index === drag.anchorIndex ? resizedPoint : anchor,
            ),
    }));
  };

  const handlePointerUp = () => {
    if (drag?.drawingId) model.commitPreview();
    setDrag(undefined);
  };

  const activeToolCount = state.activeTool
    ? THREE_POINT_DRAWINGS.has(state.activeTool)
      ? 3
      : TWO_POINT_DRAWINGS.has(state.activeTool)
        ? 2
        : 1
    : 0;
  const draftDrawing =
    state.activeTool && draftAnchors.length > 0 && hoveredPoint
      ? (() => {
          const anchors = [...draftAnchors, hoveredPoint];
          while (anchors.length < activeToolCount) anchors.push(hoveredPoint);
          return {
            id: 'drawing-preview',
            source: 'manual' as const,
            exchange: state.exchange,
            instrument: state.instrument,
            type: state.activeTool,
            geometryVersion: 1,
            anchors,
            style: DEFAULT_DRAWING_STYLE,
            locked: false,
            visible: true,
          } satisfies CandlestickDrawing;
        })()
      : undefined;

  return (
    <section className="candlestick-widget" aria-label="Candlestick chart">
      <div
        className={`candlestick-controls${inspection ? ' is-inspection' : ''}`}
      >
        <label>
          Exchange
          <select
            aria-label="Exchange"
            value={state.exchange}
            onChange={(event) => model.setExchange(event.target.value)}
          >
            <option value="binance">Binance Spot</option>
          </select>
        </label>
        <label>
          Instrument
          <select
            aria-label="Instrument"
            value={state.instrument}
            onChange={(event) => model.setInstrument(event.target.value)}
          >
            {CANDLE_SUPPORTED_INSTRUMENTS.map((symbol) => (
              <option key={symbol} value={symbol}>
                {symbol}
              </option>
            ))}
          </select>
        </label>
        <label>
          Interval
          <select
            aria-label="Interval"
            value={state.interval}
            onChange={(event) =>
              model.setInterval(
                event.target.value as (typeof CANDLE_INTERVALS)[number],
              )
            }
          >
            {CANDLE_INTERVALS.map((interval) => (
              <option key={interval} value={interval}>
                {interval}
              </option>
            ))}
          </select>
        </label>
        <label>
          History range
          <select
            aria-label="History range preset"
            value={state.rangePreset}
            onChange={(event) =>
              model.setRangePreset(event.target.value as CandleRangePreset)
            }
          >
            {CANDLE_RANGE_PRESETS.map((preset) => (
              <option key={preset.value} value={preset.value}>
                {preset.label}
              </option>
            ))}
          </select>
        </label>
        <label>
          From
          <input
            aria-label="History start time"
            type="datetime-local"
            step="60"
            value={dateTimeInput(state.rangeStartMs)}
            onChange={(event) =>
              model.setRange(Date.parse(event.target.value), state.rangeEndMs)
            }
          />
        </label>
        <label>
          To
          <input
            aria-label="History end time"
            type="datetime-local"
            step="60"
            value={dateTimeInput(state.rangeEndMs)}
            onChange={(event) =>
              model.setRange(state.rangeStartMs, Date.parse(event.target.value))
            }
          />
        </label>
        <label>
          Analysis
          <select
            aria-label="Saved analysis"
            value={state.selectedAnalysisId}
            onChange={(event) => model.selectAnalysis(event.target.value)}
          >
            {marketAnalyses.map((analysis) => (
              <option key={analysis.id} value={analysis.id}>
                {analysis.name}
              </option>
            ))}
            {!marketAnalyses.length && activeAnalysis && (
              <option value={activeAnalysis.id}>{activeAnalysis.name}</option>
            )}
          </select>
        </label>
        <input
          aria-label="New analysis name"
          value={analysisName}
          placeholder="New analysis"
          onChange={(event) => setAnalysisName(event.target.value)}
        />
        <button
          type="button"
          onClick={() => {
            model.createNamedAnalysis(analysisName);
            setAnalysisName('');
          }}
        >
          Save analysis
        </button>
        <button
          type="button"
          aria-label="Rename analysis"
          disabled={!analysisName.trim()}
          onClick={() => {
            model.renameAnalysis(analysisName);
            setAnalysisName('');
          }}
        >
          Rename analysis
        </button>
        <button
          type="button"
          aria-label="Delete analysis"
          disabled={marketAnalyses.length <= 1}
          onClick={() => model.deleteSelectedAnalysis()}
        >
          Delete analysis
        </button>
        <button
          type="button"
          aria-label="Load older candles"
          disabled={state.loading || !state.canLoadOlder}
          onClick={() => void model.loadOlder()}
        >
          Older
        </button>
        <span role="status">
          {state.loading
            ? 'Loading candles…'
            : (state.error ??
              (inspection
                ? candles.length
                  ? `${candles.length} history candles loaded`
                  : 'No candle rows returned for this time range'
                : state.liveConnected
                  ? 'Live'
                  : 'Live disconnected'))}
          {inspection && !state.loading && !state.error && (
            <>
              {' '}
              · Coverage: partial (candle history has no completeness guarantee)
            </>
          )}
        </span>
        {inspection && (
          <>
            <span>
              Source: {state.historySource ?? 'unavailable'} · fetched{' '}
              {historyFetchedAtMs !== undefined &&
              Number.isFinite(historyFetchedAtMs) &&
              historyFetchedAtMs > 0
                ? new Date(historyFetchedAtMs).toISOString()
                : 'timestamp unavailable'}
            </span>
            <button
              type="button"
              aria-label="Reset chart zoom"
              onClick={() => model.setViewport()}
            >
              Reset zoom
            </button>
          </>
        )}
      </div>
      <div
        className={`candlestick-drawing-toolbar${inspection ? ' is-inspection' : ''}`}
        aria-label="Drawing tools"
      >
        {TOOLS.map(({ type, label }) => (
          <button
            key={type}
            type="button"
            aria-pressed={state.activeTool === type}
            onClick={() => {
              setDraftAnchors([]);
              model.setActiveTool(state.activeTool === type ? undefined : type);
            }}
          >
            {label}
          </button>
        ))}
        <label>
          <input
            type="checkbox"
            checked={state.snapToOhlc}
            onChange={(event) => model.setSnapToOhlc(event.target.checked)}
          />{' '}
          Snap to OHLC
        </label>
        <label title="Keep the current drawing tool active after placing an object">
          <input
            type="checkbox"
            aria-label="Keep drawing"
            checked={state.keepDrawing}
            onChange={(event) => model.setKeepDrawing(event.target.checked)}
          />{' '}
          Keep drawing
        </label>
        {indicatorWarmups.length > 0 && (
          <span
            className="candlestick-indicator-status"
            role="status"
            aria-label="Indicator availability"
          >
            {indicatorWarmups.join(' · ')}
          </span>
        )}
        <button
          type="button"
          aria-label="Undo drawing"
          disabled={!state.undoAvailable}
          onClick={() => model.undo()}
        >
          Undo
        </button>
        <button
          type="button"
          aria-label="Redo drawing"
          disabled={!state.redoAvailable}
          onClick={() => model.redo()}
        >
          Redo
        </button>
        <button
          type="button"
          aria-expanded={state.objectListVisible}
          onClick={() => model.setObjectListVisible(!state.objectListVisible)}
        >
          Objects
        </button>
        {selectedDrawing && (
          <button
            type="button"
            onClick={() => model.duplicateSelectedDrawing()}
          >
            Duplicate
          </button>
        )}
        <button
          type="button"
          aria-label="Toggle drawings"
          aria-pressed={state.drawingsVisible}
          onClick={() => model.setDrawingsVisible(!state.drawingsVisible)}
        >
          Drawings
        </button>
        <button
          type="button"
          aria-label={
            allDrawingsLocked ? 'Unlock all drawings' : 'Lock all drawings'
          }
          aria-pressed={allDrawingsLocked}
          disabled={!hasDrawings}
          onClick={() => model.setAllDrawingsLocked(!allDrawingsLocked)}
        >
          {allDrawingsLocked ? 'Unlock all' : 'Lock all'}
        </button>
        <button
          type="button"
          aria-label="Toggle volume"
          aria-pressed={state.volumeVisible}
          onClick={() =>
            model.setIndicatorVisible('volumeVisible', !state.volumeVisible)
          }
        >
          Volume
        </button>
        <button
          type="button"
          aria-label="Toggle ATR"
          aria-pressed={state.atrVisible}
          onClick={() =>
            model.setIndicatorVisible('atrVisible', !state.atrVisible)
          }
        >
          ATR (14)
        </button>
        <button
          type="button"
          aria-label="Toggle realized volatility"
          aria-pressed={state.volatilityVisible}
          onClick={() =>
            model.setIndicatorVisible(
              'volatilityVisible',
              !state.volatilityVisible,
            )
          }
        >
          Volatility (20)
        </button>
        <label title="Use price, log-price or percentage-relative vertical coordinates">
          Price scale
          <select
            aria-label="Price scale"
            value={state.priceScaleMode}
            onChange={(event) =>
              model.setPriceScaleMode(
                event.target.value as typeof state.priceScaleMode,
              )
            }
          >
            <option value="linear">Linear</option>
            <option value="logarithmic">Logarithmic</option>
            <option value="percentage">Percentage</option>
          </select>
        </label>
        <button
          type="button"
          aria-label="Toggle SMA 20"
          aria-pressed={state.sma20Visible}
          onClick={() => model.setSma20Visible(!state.sma20Visible)}
        >
          SMA 20
        </button>
        <button
          type="button"
          aria-label="Toggle EMA 50"
          aria-pressed={state.ema50Visible}
          onClick={() => model.setEma50Visible(!state.ema50Visible)}
        >
          EMA 50
        </button>
        <button
          type="button"
          aria-label="Toggle EMA 20"
          aria-pressed={state.ema20Visible}
          onClick={() =>
            model.setChartIndicatorConfig({ ema20Visible: !state.ema20Visible })
          }
        >
          EMA 20
        </button>
        <button
          type="button"
          aria-label="Toggle SMA 200"
          aria-pressed={state.sma200Visible}
          onClick={() =>
            model.setChartIndicatorConfig({
              sma200Visible: !state.sma200Visible,
            })
          }
        >
          SMA 200
        </button>
        <button
          type="button"
          aria-label="Toggle session VWAP"
          aria-pressed={state.vwapVisible}
          onClick={() =>
            model.setChartIndicatorConfig({ vwapVisible: !state.vwapVisible })
          }
          title="Volume-weighted average price, reset at midnight UTC"
        >
          VWAP
        </button>
        <button
          type="button"
          aria-label="Toggle Bollinger Bands"
          aria-pressed={state.bollingerVisible}
          onClick={() =>
            model.setChartIndicatorConfig({
              bollingerVisible: !state.bollingerVisible,
            })
          }
          title="Bollinger Bands: 20-period SMA ± 2 standard deviations"
        >
          BB 20,2
        </button>
        <label title="Optional lower-pane momentum indicator; display only">
          Oscillator
          <select
            aria-label="Oscillator"
            value={state.oscillatorMode}
            onChange={(event) =>
              model.setChartIndicatorConfig({
                oscillatorMode: event.target
                  .value as typeof state.oscillatorMode,
              })
            }
          >
            <option value="off">Off</option>
            <option value="rsi">RSI (14)</option>
            <option value="macd">MACD (12,26,9)</option>
          </select>
        </label>
        <button
          type="button"
          aria-label="Toggle harmonic patterns"
          aria-pressed={state.patternsVisible}
          onClick={() =>
            model.setIndicatorVisible('patternsVisible', !state.patternsVisible)
          }
        >
          Harmonics
        </button>
        <button
          type="button"
          aria-label="Toggle market depth"
          aria-pressed={state.depthVisible}
          onClick={() =>
            model.setIndicatorVisible('depthVisible', !state.depthVisible)
          }
        >
          Market depth
        </button>
        <button
          type="button"
          aria-label="Toggle trading evidence overlays"
          aria-pressed={state.tradingEvidenceVisible}
          onClick={() =>
            model.setTradingEvidenceVisible(!state.tradingEvidenceVisible)
          }
        >
          Trading evidence
        </button>
        {!state.replayEnabled ? (
          <button
            type="button"
            aria-label="Start historical bar replay"
            disabled={!candles.some((candle) => !candle.live)}
            onClick={() => model.startReplay()}
          >
            Bar replay
          </button>
        ) : (
          <div
            className="candlestick-replay-controls"
            aria-label="Historical bar replay"
          >
            <strong>Replay · price-only · no strategy evaluation</strong>
            <label>
              Replay date
              <input
                aria-label="Replay date"
                type="datetime-local"
                step="60"
                value={
                  state.replayCursorMs === undefined
                    ? ''
                    : dateTimeInput(state.replayCursorMs)
                }
                onChange={(event) => {
                  const selected = Date.parse(event.target.value);
                  if (Number.isFinite(selected))
                    model.setReplayCursor(selected);
                }}
              />
            </label>
            <button
              type="button"
              aria-label="Replay previous candle"
              onClick={() => model.stepReplay(-1)}
            >
              ◀
            </button>
            <button
              type="button"
              aria-label={state.replayPlaying ? 'Pause replay' : 'Play replay'}
              onClick={() => model.setReplayPlaying(!state.replayPlaying)}
            >
              {state.replayPlaying ? 'Pause' : 'Play'}
            </button>
            <button
              type="button"
              aria-label="Replay next candle"
              onClick={() => model.stepReplay(1)}
            >
              ▶
            </button>
            <label>
              Speed
              <select
                aria-label="Replay speed"
                value={state.replaySpeed}
                onChange={(event) =>
                  model.setReplaySpeed(Number(event.target.value))
                }
              >
                {[0.25, 0.5, 1, 2, 5, 10].map((speed) => (
                  <option key={speed} value={speed}>
                    {speed}×
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              aria-label="Exit replay"
              onClick={() => model.exitReplay()}
            >
              Exit replay
            </button>
          </div>
        )}
        {selectedDrawing && (
          <>
            <label>
              Color{' '}
              <input
                aria-label="Drawing color"
                type="color"
                value={selectedDrawing.style.color}
                onChange={(event) =>
                  model.updateDrawing(selectedDrawing.id, (drawing) => ({
                    ...drawing,
                    style: { ...drawing.style, color: event.target.value },
                  }))
                }
              />
            </label>
            <label>
              Width{' '}
              <input
                aria-label="Drawing width"
                type="number"
                min="1"
                max="8"
                value={selectedDrawing.style.width}
                onChange={(event) =>
                  model.updateDrawing(selectedDrawing.id, (drawing) => ({
                    ...drawing,
                    style: {
                      ...drawing.style,
                      width: Number(event.target.value),
                    },
                  }))
                }
              />
            </label>
            <label>
              Line{' '}
              <select
                aria-label="Drawing line style"
                value={selectedDrawing.style.dash ?? 'solid'}
                onChange={(event) =>
                  model.updateDrawing(selectedDrawing.id, (drawing) => ({
                    ...drawing,
                    style: {
                      ...drawing.style,
                      dash: event.target.value as 'solid' | 'dashed' | 'dotted',
                    },
                  }))
                }
              >
                <option value="solid">Solid</option>
                <option value="dashed">Dashed</option>
                <option value="dotted">Dotted</option>
              </select>
            </label>
            <button
              type="button"
              aria-label="Lock drawing"
              onClick={() => model.toggleSelectedDrawingLock()}
            >
              {selectedDrawing.locked ? 'Unlock' : 'Lock'}
            </button>
            <button
              type="button"
              aria-label="Toggle drawing visibility"
              onClick={() => model.toggleSelectedDrawingVisibility()}
            >
              {selectedDrawing.visible ? 'Hide selected' : 'Show selected'}
            </button>
            {selectedDrawing.type === 'text' && (
              <input
                aria-label="Annotation text"
                value={selectedDrawing.text ?? annotationText}
                onChange={(event) => {
                  setAnnotationText(event.target.value);
                  model.updateDrawing(selectedDrawing.id, (drawing) => ({
                    ...drawing,
                    text: event.target.value,
                  }));
                }}
              />
            )}
            <button
              type="button"
              aria-label="Delete drawing"
              onClick={() => model.deleteSelectedDrawing()}
            >
              Delete
            </button>
          </>
        )}
        {state.activeTool && (
          <span role="status">
            Click {activeToolCount - draftAnchors.length} more anchor point
            {activeToolCount - draftAnchors.length === 1 ? '' : 's'}
          </span>
        )}
      </div>
      <div className="candlestick-chart-canvas" ref={sizeRef}>
        <svg
          ref={svgRef}
          tabIndex={0}
          role="img"
          aria-label={`${state.instrument} ${state.interval} candlestick chart`}
          viewBox={`0 0 ${width} ${height}`}
          pointerEvents="all"
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={() => {
            model.cancelPreview();
            setDrag(undefined);
          }}
          onPointerLeave={() => {
            setHoveredPoint(undefined);
            setHoveredTime(undefined);
            if (state.syncCrosshair)
              window.dispatchEvent(
                new CustomEvent('market-chart-crosshair', {
                  detail: { sourceId: widgetId, timeMs: null },
                }),
              );
          }}
        >
          <rect
            x="0"
            y="0"
            width={width}
            height={height}
            fill="var(--paper)"
            pointerEvents="none"
          />
          {viewport && scales && (
            <>
              {[0, 1, 2, 3, 4].map((i) => {
                const price = scales.priceAtFraction(i / 4);
                const y = scales.y(price);
                return (
                  <g key={i}>
                    <line
                      x1={PLOT.left}
                      x2={width - PLOT.right}
                      y1={y}
                      y2={y}
                      stroke="var(--muted)"
                    />
                    <text
                      x={PLOT.left - 7}
                      y={y + 4}
                      textAnchor="end"
                      fill="var(--ink)"
                      fontSize="11"
                    >
                      {state.priceScaleMode === 'percentage'
                        ? `${scales.priceScale(price) >= 0 ? '+' : ''}${scales.priceScale(price).toFixed(2)}%`
                        : formatForSymbol(price, state.instrument, 'price')}
                    </text>
                  </g>
                );
              })}
              <g
                data-time-axis="utc"
                aria-label="Chart dates and times in UTC"
                pointerEvents="none"
              >
                {Array.from({ length: 6 }, (_, index) => {
                  const fraction = index / 5;
                  const timeMs =
                    viewport.startTimeMs +
                    (viewport.endTimeMs - viewport.startTimeMs) * fraction;
                  const x = scales.x(timeMs);
                  const plotBottom = PLOT.top + scales.plot.height;
                  return (
                    <g key={`time-tick:${index}`}>
                      <line
                        x1={x}
                        x2={x}
                        y1={PLOT.top}
                        y2={plotBottom}
                        stroke="var(--muted)"
                        strokeWidth="1"
                        opacity=".2"
                      />
                      <line
                        x1={x}
                        x2={x}
                        y1={plotBottom}
                        y2={plotBottom + 5}
                        stroke="var(--ink)"
                      />
                      <text
                        x={x}
                        y={plotBottom + 17}
                        textAnchor={
                          index === 0 ? 'start' : index === 5 ? 'end' : 'middle'
                        }
                        fill="var(--ink)"
                        fontSize="11"
                        fontWeight="600"
                      >
                        {formatChartTime(
                          timeMs,
                          viewport.endTimeMs - viewport.startTimeMs,
                        )}
                      </text>
                    </g>
                  );
                })}
                <text
                  x={width - PLOT.right}
                  y={PLOT.top + scales.plot.height + 30}
                  textAnchor="end"
                  fill="var(--muted)"
                  fontSize="9"
                >
                  UTC
                </text>
              </g>
              {candles
                .filter(
                  (candle) =>
                    candle.open_time_ms >= viewport.startTimeMs &&
                    candle.open_time_ms <= viewport.endTimeMs,
                )
                .map((candle) => {
                  const x = scales.x(candle.open_time_ms);
                  const rising = candle.close >= candle.open;
                  const color = rising ? 'var(--green)' : 'var(--coral)';
                  const bodyY = scales.y(Math.max(candle.open, candle.close));
                  const bodyHeight = Math.max(
                    1,
                    Math.abs(scales.y(candle.open) - scales.y(candle.close)),
                  );
                  const volumeHeight =
                    !state.volumeVisible || candle.base_volume == null
                      ? 0
                      : (candle.base_volume / maxVolume) * 40;
                  return (
                    <g
                      key={`${candle.open_time_ms}:${candle.live ? 'live' : 'closed'}`}
                    >
                      <title>{`${state.instrument} · ${new Date(candle.open_time_ms).toISOString()} · O ${candle.open} H ${candle.high} L ${candle.low} C ${candle.close} · Volume ${candle.base_volume ?? 'unavailable'}${candle.live ? ' · developing' : ''}`}</title>
                      <line
                        x1={x}
                        x2={x}
                        y1={scales.y(candle.high)}
                        y2={scales.y(candle.low)}
                        stroke={color}
                        strokeWidth="1"
                      />
                      <rect
                        x={x - candleWidth / 2}
                        y={bodyY}
                        width={candleWidth}
                        height={bodyHeight}
                        fill={color}
                      />
                      {volumeHeight > 0 && (
                        <rect
                          x={x - candleWidth / 2}
                          y={height - 12 - volumeHeight}
                          width={candleWidth}
                          height={volumeHeight}
                          fill={color}
                          opacity="0.55"
                        />
                      )}
                    </g>
                  );
                })}
              {state.sma20Visible &&
                (() => {
                  const path = candles
                    .map((candle, index) => ({
                      candle,
                      value: sma20Values[index],
                    }))
                    .filter(
                      ({ candle, value }) =>
                        value !== undefined &&
                        candle.open_time_ms >= viewport.startTimeMs &&
                        candle.open_time_ms <= viewport.endTimeMs,
                    )
                    .map(
                      ({ candle, value }, index) =>
                        `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${scales.y(value!)}`,
                    )
                    .join(' ');
                  return path ? (
                    <path
                      data-indicator="sma-20"
                      d={path}
                      fill="none"
                      stroke="var(--amber)"
                      strokeWidth="1.5"
                      pointerEvents="none"
                    />
                  ) : null;
                })()}
              {state.ema50Visible &&
                (() => {
                  const path = candles
                    .map((candle, index) => ({
                      candle,
                      value: ema50Values[index],
                    }))
                    .filter(
                      ({ candle, value }) =>
                        value !== undefined &&
                        candle.open_time_ms >= viewport.startTimeMs &&
                        candle.open_time_ms <= viewport.endTimeMs,
                    )
                    .map(
                      ({ candle, value }, index) =>
                        `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${scales.y(value!)}`,
                    )
                    .join(' ');
                  return path ? (
                    <path
                      data-indicator="ema-50"
                      d={path}
                      fill="none"
                      stroke="var(--blue-bright)"
                      strokeWidth="1.5"
                      pointerEvents="none"
                    />
                  ) : null;
                })()}
              {state.ema20Visible &&
                (() => {
                  const path = indicatorLinePath(
                    candles,
                    ema20Values,
                    viewport,
                    scales,
                  );
                  return path ? (
                    <path
                      data-indicator="ema-20"
                      d={path}
                      fill="none"
                      stroke="var(--green)"
                      strokeWidth="1.5"
                      pointerEvents="none"
                    />
                  ) : null;
                })()}
              {state.sma200Visible &&
                (() => {
                  const path = indicatorLinePath(
                    candles,
                    sma200Values,
                    viewport,
                    scales,
                  );
                  return path ? (
                    <path
                      data-indicator="sma-200"
                      d={path}
                      fill="none"
                      stroke="var(--coral)"
                      strokeWidth="1.8"
                      pointerEvents="none"
                    />
                  ) : null;
                })()}
              {state.vwapVisible &&
                (() => {
                  const path = indicatorLinePath(
                    candles,
                    vwapValues,
                    viewport,
                    scales,
                  );
                  return path ? (
                    <path
                      data-indicator="session-vwap-utc"
                      d={path}
                      fill="none"
                      stroke="var(--purple, #a78bfa)"
                      strokeWidth="1.7"
                      strokeDasharray="5 2"
                      pointerEvents="none"
                    />
                  ) : null;
                })()}
              {state.bollingerVisible &&
                (() => {
                  const upper = bollingerValues.map((value) => value?.upper);
                  const middle = bollingerValues.map((value) => value?.middle);
                  const lower = bollingerValues.map((value) => value?.lower);
                  const upperPath = indicatorLinePath(
                    candles,
                    upper,
                    viewport,
                    scales,
                  );
                  const middlePath = indicatorLinePath(
                    candles,
                    middle,
                    viewport,
                    scales,
                  );
                  const lowerPath = indicatorLinePath(
                    candles,
                    lower,
                    viewport,
                    scales,
                  );
                  if (!upperPath || !lowerPath) return null;
                  return (
                    <g data-indicator="bollinger-20-2" pointerEvents="none">
                      <path
                        d={upperPath}
                        fill="none"
                        stroke="var(--muted)"
                        strokeWidth="1"
                      />
                      {middlePath && (
                        <path
                          d={middlePath}
                          fill="none"
                          stroke="var(--amber)"
                          strokeWidth="1"
                        />
                      )}
                      <path
                        d={lowerPath}
                        fill="none"
                        stroke="var(--muted)"
                        strokeWidth="1"
                      />
                    </g>
                  );
                })()}
              {currentPositionLevels.map((level) => {
                if (
                  level.price < viewport.minPrice ||
                  level.price > viewport.maxPrice
                )
                  return null;
                const y = scales.y(level.price);
                return (
                  <g
                    key={`position-level:${level.id}`}
                    data-evidence-source="current-position-snapshot"
                    pointerEvents="none"
                  >
                    <line
                      x1={PLOT.left}
                      x2={width - PLOT.right}
                      y1={y}
                      y2={y}
                      stroke="var(--blue-bright)"
                      strokeDasharray="5 4"
                      strokeWidth="1.5"
                    />
                    <text
                      x={width - PLOT.right - 4}
                      y={y - 4}
                      textAnchor="end"
                      fill="var(--blue-bright)"
                      fontSize="10"
                    >
                      {level.label} ·{' '}
                      {formatForSymbol(level.price, state.instrument, 'price')}
                    </text>
                  </g>
                );
              })}
              {visibleTradingMarkers.map((marker) => {
                const x = scales.x(marker.timestampMs);
                const hasExactPrice =
                  marker.price !== undefined &&
                  marker.price >= viewport.minPrice &&
                  marker.price <= viewport.maxPrice;
                const y = hasExactPrice
                  ? scales.y(marker.price!)
                  : PLOT.top + scales.plot.height - 5;
                const color = sourceEvidenceColor(marker.kind);
                const selected = marker.id === selectedTradingEvidenceId;
                return (
                  <g
                    key={marker.id}
                    role="button"
                    tabIndex={0}
                    aria-label={`${marker.kind.replaceAll('-', ' ')} at ${new Date(marker.timestampMs).toISOString()}${hasExactPrice ? ` price ${formatForSymbol(marker.price!, state.instrument, 'price')}` : ', exact price unavailable'}`}
                    data-evidence-source={marker.source}
                    data-evidence-kind={marker.kind}
                    onPointerDown={(event) => event.stopPropagation()}
                    onClick={(event) => {
                      event.stopPropagation();
                      model.selectDrawing(undefined);
                      setSelectedPattern(undefined);
                      setSelectedSourcePattern(undefined);
                      setSelectedTradingEvidenceId(marker.id);
                    }}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' || event.key === ' ') {
                        event.preventDefault();
                        model.selectDrawing(undefined);
                        setSelectedPattern(undefined);
                        setSelectedSourcePattern(undefined);
                        setSelectedTradingEvidenceId(marker.id);
                      }
                    }}
                    style={{ cursor: 'pointer', outline: 'none' }}
                  >
                    <title>{`${marker.kind.replaceAll('-', ' ')} · ${new Date(marker.timestampMs).toISOString()} · ${hasExactPrice ? formatForSymbol(marker.price!, state.instrument, 'price') : 'price unavailable'} · ${marker.source} · record ${marker.provenance.recordId}`}</title>
                    <circle
                      cx={x}
                      cy={y}
                      r={selected ? 7 : 5}
                      fill={color}
                      stroke="var(--paper)"
                      strokeWidth={selected ? 2.5 : 1.5}
                    />
                    <text
                      x={x}
                      y={y - 9}
                      textAnchor="middle"
                      fill={color}
                      fontSize="9"
                      fontWeight="700"
                      pointerEvents="none"
                    >
                      {marker.kind === 'actual-fill'
                        ? 'FILL'
                        : marker.kind === 'admission-rejection'
                          ? 'REJ'
                          : marker.kind === 'observation-only-evaluation'
                            ? 'OBS'
                            : marker.kind === 'eligible-candidate'
                              ? 'CAND'
                              : 'DEC'}
                    </text>
                  </g>
                );
              })}
              {state.atrVisible &&
                (() => {
                  const visible = candles
                    .map((candle, index) => ({
                      candle,
                      value: atrValues[index],
                    }))
                    .filter(
                      ({ candle, value }) =>
                        value !== undefined &&
                        candle.open_time_ms >= viewport.startTimeMs &&
                        candle.open_time_ms <= viewport.endTimeMs,
                    );
                  if (!visible.length) return null;
                  const values = visible.map((item) => item.value!);
                  const min = Math.min(...values);
                  const max = Math.max(...values);
                  const span = Math.max(max - min, max * 0.05, Number.EPSILON);
                  const top = height - 130;
                  const panelHeight = 22;
                  const path = visible
                    .map(({ candle, value }, index) => {
                      const x = scales.x(candle.open_time_ms);
                      const y =
                        top +
                        panelHeight -
                        ((value! - min) / span) * panelHeight;
                      return `${index ? 'L' : 'M'}${x},${y}`;
                    })
                    .join(' ');
                  return (
                    <g pointerEvents="none" data-indicator="atr">
                      <line
                        x1={PLOT.left}
                        x2={width - PLOT.right}
                        y1={top + panelHeight + 2}
                        y2={top + panelHeight + 2}
                        stroke="var(--muted)"
                        opacity=".45"
                      />
                      <path
                        d={path}
                        fill="none"
                        stroke="var(--amber)"
                        strokeWidth="1.5"
                      />
                      <text
                        x={PLOT.left + 3}
                        y={top + 10}
                        fill="var(--amber)"
                        fontSize="10"
                      >
                        ATR(14) {values.at(-1)?.toPrecision(4)}
                      </text>
                    </g>
                  );
                })()}
              {state.volatilityVisible &&
                (() => {
                  const visible = candles
                    .map((candle, index) => ({
                      candle,
                      value: volatilityValues[index],
                    }))
                    .filter(
                      ({ candle, value }) =>
                        value !== undefined &&
                        candle.open_time_ms >= viewport.startTimeMs &&
                        candle.open_time_ms <= viewport.endTimeMs,
                    );
                  if (!visible.length) return null;
                  const values = visible.map((item) => item.value!);
                  const min = Math.min(...values);
                  const max = Math.max(...values);
                  const span = Math.max(max - min, max * 0.05, Number.EPSILON);
                  const top = height - 101;
                  const panelHeight = 22;
                  const path = visible
                    .map(({ candle, value }, index) => {
                      const x = scales.x(candle.open_time_ms);
                      const y =
                        top +
                        panelHeight -
                        ((value! - min) / span) * panelHeight;
                      return `${index ? 'L' : 'M'}${x},${y}`;
                    })
                    .join(' ');
                  return (
                    <g
                      pointerEvents="none"
                      data-indicator="realized-volatility"
                    >
                      <line
                        x1={PLOT.left}
                        x2={width - PLOT.right}
                        y1={top + panelHeight + 2}
                        y2={top + panelHeight + 2}
                        stroke="var(--muted)"
                        opacity=".45"
                      />
                      <path
                        d={path}
                        fill="none"
                        stroke="var(--blue-bright)"
                        strokeWidth="1.5"
                      />
                      <text
                        x={PLOT.left + 3}
                        y={top + 10}
                        fill="var(--blue-bright)"
                        fontSize="10"
                      >
                        Realized vol (20) {values.at(-1)?.toFixed(3)}%
                      </text>
                    </g>
                  );
                })()}
              {state.oscillatorMode !== 'off' &&
                (() => {
                  const panelTop = height - 72;
                  const panelHeight = 20;
                  if (state.oscillatorMode === 'rsi') {
                    const values = candles.flatMap((candle, index) => {
                      const value = rsiValues[index];
                      return value !== undefined &&
                        candle.open_time_ms >= viewport.startTimeMs &&
                        candle.open_time_ms <= viewport.endTimeMs
                        ? [{ candle, value }]
                        : [];
                    });
                    const path = values
                      .map(({ candle, value }, index) => {
                        const y =
                          panelTop + panelHeight - (value! / 100) * panelHeight;
                        return `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${y}`;
                      })
                      .join(' ');
                    const current = values.at(-1)?.value;
                    return (
                      <g pointerEvents="none" data-indicator="rsi-14">
                        <line
                          x1={PLOT.left}
                          x2={width - PLOT.right}
                          y1={panelTop + panelHeight * 0.3}
                          y2={panelTop + panelHeight * 0.3}
                          stroke="var(--muted)"
                          strokeDasharray="2 3"
                          opacity=".4"
                        />
                        <line
                          x1={PLOT.left}
                          x2={width - PLOT.right}
                          y1={panelTop + panelHeight * 0.7}
                          y2={panelTop + panelHeight * 0.7}
                          stroke="var(--muted)"
                          strokeDasharray="2 3"
                          opacity=".4"
                        />
                        {path && (
                          <path
                            d={path}
                            fill="none"
                            stroke="var(--purple, #a78bfa)"
                            strokeWidth="1.5"
                          />
                        )}
                        <text
                          x={PLOT.left + 3}
                          y={panelTop + 9}
                          fill="var(--purple, #a78bfa)"
                          fontSize="10"
                        >
                          RSI (14){' '}
                          {current === undefined
                            ? 'warming up'
                            : current.toFixed(1)}
                        </text>
                      </g>
                    );
                  }
                  const values = candles.flatMap((candle, index) => {
                    const value = macdValues[index];
                    return value !== undefined &&
                      candle.open_time_ms >= viewport.startTimeMs &&
                      candle.open_time_ms <= viewport.endTimeMs
                      ? [{ candle, value }]
                      : [];
                  });
                  if (!values.length)
                    return (
                      <text
                        data-indicator="macd-12-26-9"
                        x={PLOT.left + 3}
                        y={panelTop + 12}
                        fill="var(--blue-bright)"
                        fontSize="10"
                        pointerEvents="none"
                      >
                        MACD (12,26,9) warming up
                      </text>
                    );
                  const rangeValues = values.flatMap(({ value }) => [
                    value.macd,
                    value.signal,
                    value.histogram,
                  ]);
                  const min = Math.min(0, ...rangeValues);
                  const max = Math.max(0, ...rangeValues);
                  const span = Math.max(max - min, Number.EPSILON);
                  const yFor = (value: number) =>
                    panelTop +
                    panelHeight -
                    ((value - min) / span) * panelHeight;
                  const macdPath = values
                    .map(
                      ({ candle, value }, index) =>
                        `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${yFor(value.macd)}`,
                    )
                    .join(' ');
                  const signalPath = values
                    .map(
                      ({ candle, value }, index) =>
                        `${index ? 'L' : 'M'}${scales.x(candle.open_time_ms)},${yFor(value.signal)}`,
                    )
                    .join(' ');
                  const latest = values.at(-1)?.value;
                  return (
                    <g pointerEvents="none" data-indicator="macd-12-26-9">
                      <line
                        x1={PLOT.left}
                        x2={width - PLOT.right}
                        y1={yFor(0)}
                        y2={yFor(0)}
                        stroke="var(--muted)"
                        opacity=".45"
                      />
                      {values.map(({ candle, value }) => {
                        const x = scales.x(candle.open_time_ms);
                        const zero = yFor(0);
                        const histY = yFor(value.histogram);
                        return (
                          <rect
                            key={`macd:${candle.open_time_ms}`}
                            x={x - Math.max(1, candleWidth / 3)}
                            y={Math.min(zero, histY)}
                            width={Math.max(1, candleWidth * 0.66)}
                            height={Math.max(1, Math.abs(zero - histY))}
                            fill={
                              value.histogram >= 0
                                ? 'var(--green)'
                                : 'var(--coral)'
                            }
                            opacity=".5"
                          />
                        );
                      })}
                      <path
                        d={macdPath}
                        fill="none"
                        stroke="var(--blue-bright)"
                        strokeWidth="1.2"
                      />
                      <path
                        d={signalPath}
                        fill="none"
                        stroke="var(--amber)"
                        strokeWidth="1.2"
                      />
                      <text
                        x={PLOT.left + 3}
                        y={panelTop + 9}
                        fill="var(--blue-bright)"
                        fontSize="10"
                      >
                        MACD (12,26,9) {latest?.macd.toPrecision(3)} / signal{' '}
                        {latest?.signal.toPrecision(3)}
                      </text>
                    </g>
                  );
                })()}
              {harmonicPatterns
                .filter((pattern) =>
                  pattern.pivots.some(
                    (pivot) =>
                      pivot.timeMs >= viewport.startTimeMs &&
                      pivot.timeMs <= viewport.endTimeMs,
                  ),
                )
                .map((pattern, index) => {
                  const points = pattern.pivots;
                  const path = points
                    .map(
                      (pivot, pointIndex) =>
                        `${pointIndex ? 'L' : 'M'}${scales.x(pivot.timeMs)},${scales.y(pivot.price)}`,
                    )
                    .join(' ');
                  const d = points[points.length - 1];
                  const color = pattern.bullish
                    ? 'var(--green)'
                    : 'var(--coral)';
                  return (
                    <g
                      key={`${pattern.id}:${index}:${d.timeMs}`}
                      role="button"
                      tabIndex={0}
                      aria-label={`Inspect ${pattern.bullish ? 'bullish' : 'bearish'} ${pattern.name} harmonic pattern`}
                      onClick={() => {
                        setSelectedPattern(pattern);
                        setSelectedSourcePattern(undefined);
                        model.selectDrawing(undefined);
                      }}
                      onKeyDown={(event) => {
                        if (event.key === 'Enter' || event.key === ' ') {
                          event.preventDefault();
                          setSelectedPattern(pattern);
                          setSelectedSourcePattern(undefined);
                          model.selectDrawing(undefined);
                        }
                      }}
                      data-pattern={pattern.id.toLowerCase()}
                      opacity={
                        selectedPattern &&
                        !(
                          selectedPattern.id === pattern.id &&
                          selectedPattern.pivots.at(-1)?.timeMs ===
                            pattern.pivots.at(-1)?.timeMs
                        )
                          ? 0.2
                          : 1
                      }
                    >
                      <path
                        d={path}
                        fill="none"
                        stroke={color}
                        strokeWidth="2"
                        strokeDasharray="5 3"
                      />
                      {points.map((pivot, pointIndex) => (
                        <g key={pointIndex}>
                          <circle
                            cx={scales.x(pivot.timeMs)}
                            cy={scales.y(pivot.price)}
                            r="3"
                            fill={color}
                          />
                          <text
                            x={scales.x(pivot.timeMs) + 4}
                            y={scales.y(pivot.price) - 5}
                            fill={color}
                            fontSize="10"
                          >
                            {'XABCD'[pointIndex]}
                          </text>
                        </g>
                      ))}
                      <text
                        x={scales.x(d.timeMs) + 8}
                        y={scales.y(d.price) + 12}
                        fill={color}
                        fontSize="10"
                      >
                        {pattern.bullish ? 'Bullish' : 'Bearish'} {pattern.name}
                      </text>
                    </g>
                  );
                })}
              {state.patternsVisible &&
                sourceHarmonicPatterns
                  .filter((pattern) => pattern.chartTimeframeMatches)
                  .filter((pattern) =>
                    pattern.pivots.some(
                      (pivot) =>
                        pivot.timeMs >= viewport.startTimeMs &&
                        pivot.timeMs <= viewport.endTimeMs,
                    ),
                  )
                  .map((pattern) => {
                    const points = pattern.pivots;
                    const path = points
                      .map(
                        (pivot, pointIndex) =>
                          `${pointIndex ? 'L' : 'M'}${scales.x(pivot.timeMs)},${scales.y(pivot.price)}`,
                      )
                      .join(' ');
                    const bullish = pattern.projection.direction === 'bullish';
                    const color = bullish ? 'var(--green)' : 'var(--coral)';
                    const selected = selectedSourcePattern?.id === pattern.id;
                    return (
                      <g
                        key={pattern.id}
                        role="button"
                        tabIndex={0}
                        aria-label={`Inspect source-backed ${bullish ? 'bullish' : 'bearish'} HARM-ABCD pattern`}
                        data-source-pattern="HARM-ABCD:v1"
                        opacity={
                          (selectedSourcePattern || selectedPattern) &&
                          !selected
                            ? 0.2
                            : 1
                        }
                        onClick={() => {
                          setSelectedPattern(undefined);
                          setSelectedSourcePattern(pattern);
                          model.selectDrawing(undefined);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === 'Enter' || event.key === ' ') {
                            event.preventDefault();
                            setSelectedPattern(undefined);
                            setSelectedSourcePattern(pattern);
                            model.selectDrawing(undefined);
                          }
                        }}
                      >
                        <path
                          d={path}
                          fill="none"
                          stroke={color}
                          strokeWidth={selected ? 3 : 2}
                          strokeDasharray="2 3"
                        />
                        {points.map((pivot, index) => (
                          <g key={index}>
                            <circle
                              cx={scales.x(pivot.timeMs)}
                              cy={scales.y(pivot.price)}
                              r={selected ? 5 : 4}
                              fill={color}
                              stroke="var(--paper)"
                              strokeWidth="1"
                            />
                            <text
                              x={scales.x(pivot.timeMs) + 5}
                              y={scales.y(pivot.price) - 5}
                              fill={color}
                              fontSize="10"
                            >
                              {'ABCD'[index]}
                            </text>
                          </g>
                        ))}
                        <title>{`Source-backed HARM-ABCD:v1 · ${pattern.outcome.symbol} · decision ${pattern.outcome.decisionId}`}</title>
                      </g>
                    );
                  })}
              {inspection &&
                inspectionMarkers
                  .filter(
                    (marker) =>
                      marker.timestampMs <=
                        (maxCandleCloseTimeMs ?? Number.POSITIVE_INFINITY) &&
                      marker.timestampMs >= viewport.startTimeMs &&
                      marker.timestampMs <= viewport.endTimeMs,
                  )
                  .map((marker, index) => {
                    const x = scales.x(marker.timestampMs);
                    return (
                      <g
                        key={marker.id}
                        data-inspection-event={marker.id}
                        pointerEvents="none"
                      >
                        <title>{`${marker.label} · ${new Date(marker.timestampMs).toISOString()}${marker.price === undefined ? '' : ` · ${marker.price}`} · source ${marker.sourceId}`}</title>
                        <line
                          x1={x}
                          x2={x}
                          y1={PLOT.top}
                          y2={PLOT.top + scales.plot.height}
                          stroke={marker.color ?? 'var(--ink)'}
                          strokeDasharray="4 3"
                          strokeWidth="1"
                        />
                        {typeof marker.price === 'number' &&
                          Number.isFinite(marker.price) && (
                            <circle
                              cx={x}
                              cy={scales.y(marker.price)}
                              r="4"
                              fill={marker.color ?? 'var(--amber)'}
                              stroke="var(--surface)"
                              strokeWidth="1.5"
                            />
                          )}
                        <text
                          x={x + 3}
                          y={PLOT.top + 11 + index * 12}
                          fill="var(--ink)"
                          fontSize="10"
                        >
                          {marker.label}
                        </text>
                      </g>
                    );
                  })}
              {!state.replayEnabled &&
                state.structureOccurrences
                  .slice(0, 64)
                  .map((occurrence, index) => (
                    <g
                      key={`${occurrence.detectorId}:${occurrence.lineage.opportunityClusterId ?? 'unknown'}:${index}`}
                      data-structure-occurrence={occurrence.detectorId}
                      data-lineage={occurrence.lineage.status}
                      data-lifecycle={occurrence.lifecycle}
                      pointerEvents="none"
                    >
                      {occurrence.points
                        .filter(
                          (point) =>
                            point.timeMs >= viewport.startTimeMs &&
                            point.timeMs <= viewport.endTimeMs &&
                            point.price >= viewport.minPrice &&
                            point.price <= viewport.maxPrice,
                        )
                        .map((point, pointIndex) => (
                          <circle
                            key={`${point.role}:${pointIndex}`}
                            cx={scales.x(point.timeMs)}
                            cy={scales.y(point.price)}
                            r={point.role === 'retest' ? 5 : 4}
                            fill={
                              occurrence.direction === 'bearish'
                                ? 'var(--coral)'
                                : 'var(--ink)'
                            }
                            stroke="var(--paper)"
                            strokeWidth="1.5"
                          >
                            <title>{`${occurrence.detectorId} · ${point.role} · ${occurrence.sourceResult} · lineage ${occurrence.lineage.status} · lifecycle unknown · ${new Date(point.timeMs).toISOString()} · ${point.price}`}</title>
                          </circle>
                        ))}
                    </g>
                  ))}
              {state.drawingsVisible &&
                activeAnalysis?.drawings
                  .filter((drawing) => drawing.visible)
                  .map((drawing) => {
                    const markup = drawingMarkup(drawing, scales, width);
                    const selected = drawing.id === state.selectedDrawingId;
                    return (
                      <g
                        key={drawing.id}
                        data-drawing-id={drawing.id}
                        onContextMenu={(event) => {
                          event.preventDefault();
                          model.selectDrawing(drawing.id);
                          setContextMenu({
                            x: event.clientX,
                            y: event.clientY,
                          });
                        }}
                      >
                        {markup.fill && drawing.anchors.length > 1 && (
                          <path
                            d={markup.path}
                            fill={markup.fill}
                            fillOpacity={drawing.style.fillOpacity ?? 0.12}
                            stroke="transparent"
                            strokeWidth="8"
                            pointerEvents="all"
                            onPointerDown={(event) =>
                              beginDrawingDrag(event, drawing)
                            }
                          />
                        )}
                        {markup.path && (
                          <path
                            d={markup.path}
                            fill="none"
                            stroke={drawing.style.color}
                            strokeWidth={drawing.style.width}
                            strokeDasharray={
                              drawing.style.dash === 'dashed'
                                ? '7 5'
                                : drawing.style.dash === 'dotted'
                                  ? '2 4'
                                  : undefined
                            }
                            pointerEvents="stroke"
                            onPointerDown={(event) =>
                              beginDrawingDrag(event, drawing)
                            }
                          />
                        )}
                        {markup.labels?.map((label, index) => (
                          <text
                            key={index}
                            x={label.x}
                            y={label.y}
                            textAnchor="end"
                            fill={drawing.style.color}
                            fontSize={drawing.style.fontSize ?? 12}
                            onPointerDown={(event) =>
                              beginDrawingDrag(event, drawing)
                            }
                          >
                            {label.text}
                          </text>
                        ))}
                        {[...priceLabelPositions.entries()]
                          .filter(([key]) => key.startsWith(`${drawing.id}:`))
                          .map(([key, position]) => (
                            <g key={key} pointerEvents="none">
                              {Math.abs(position.actualY - position.labelY) >
                                1 && (
                                <line
                                  x1={width - PLOT.right - 82}
                                  x2={width - PLOT.right - 78}
                                  y1={position.actualY}
                                  y2={position.labelY}
                                  stroke={drawing.style.color}
                                  strokeWidth="1"
                                />
                              )}
                              <rect
                                x={width - PLOT.right - 78}
                                y={position.labelY - 9}
                                width="76"
                                height="18"
                                rx="3"
                                fill={drawing.style.color}
                              />
                              <text
                                x={width - PLOT.right - 5}
                                y={position.labelY + 4}
                                textAnchor="end"
                                fill="var(--paper)"
                                fontSize="10"
                              >
                                {formatForSymbol(
                                  position.price,
                                  state.instrument,
                                  'price',
                                )}
                              </text>
                            </g>
                          ))}
                        {selected &&
                          drawing.anchors.map((_, index) => {
                            const point = drawingPoint(drawing, index, scales);
                            if (!point) return null;
                            return (
                              <circle
                                key={index}
                                cx={point.x}
                                cy={point.y}
                                r="5"
                                fill="var(--amber)"
                                stroke="var(--paper)"
                                strokeWidth="2"
                                onPointerDown={(event) =>
                                  beginDrawingDrag(event, drawing, index)
                                }
                              />
                            );
                          })}
                      </g>
                    );
                  })}
              {draftDrawing && (
                <g aria-hidden="true" pointerEvents="none" opacity="0.8">
                  {(() => {
                    const preview = drawingMarkup(draftDrawing, scales, width);
                    return (
                      <>
                        {preview.path && (
                          <path
                            d={preview.path}
                            fill={preview.fill ?? 'none'}
                            fillOpacity="0.08"
                            stroke="var(--amber)"
                            strokeWidth="2"
                            strokeDasharray="6 4"
                          />
                        )}
                        {preview.labels?.map((label, index) => (
                          <text
                            key={index}
                            x={label.x}
                            y={label.y}
                            fill="var(--amber)"
                            fontSize="11"
                          >
                            {label.text}
                          </text>
                        ))}
                      </>
                    );
                  })()}
                </g>
              )}
              {hoveredTime !== undefined &&
                hoveredTime >= viewport.startTimeMs &&
                hoveredTime <= viewport.endTimeMs &&
                (() => {
                  const candle = nearestCandle(candles, hoveredTime);
                  if (!candle) return null;
                  const candleIndex = candles.indexOf(candle);
                  const previous = candles[candleIndex - 1];
                  const rangePct = candle.open
                    ? ((candle.high - candle.low) / candle.open) * 100
                    : 0;
                  const changePct = previous?.close
                    ? ((candle.close - previous.close) / previous.close) * 100
                    : undefined;
                  const atr = atrValues[candleIndex];
                  const volatility = volatilityValues[candleIndex];
                  const y = PLOT.top + 14;
                  const tooltipWidth = inspection
                    ? Math.min(300, width - PLOT.left - PLOT.right - 10)
                    : 390;
                  const candleX = scales.x(candle.open_time_ms);
                  const tooltipX =
                    inspection && candleX < width / 2
                      ? width - PLOT.right - tooltipWidth - 5
                      : PLOT.left + 5;
                  return (
                    <g
                      pointerEvents="none"
                      data-testid="candle-inspection-tooltip"
                    >
                      <line
                        x1={scales.x(candle.open_time_ms)}
                        x2={scales.x(candle.open_time_ms)}
                        y1={PLOT.top}
                        y2={PLOT.top + scales.plot.height}
                        stroke="var(--ink)"
                        strokeDasharray="3 3"
                        opacity=".65"
                      />
                      {hoveredPoint && (
                        <line
                          x1={PLOT.left}
                          x2={width - PLOT.right}
                          y1={scales.y(hoveredPoint.price)}
                          y2={scales.y(hoveredPoint.price)}
                          stroke="var(--ink)"
                          strokeDasharray="3 3"
                          opacity=".55"
                        />
                      )}
                      <rect
                        x={tooltipX}
                        y={y}
                        width={tooltipWidth}
                        height={inspection ? 36 : 54}
                        rx="4"
                        fill="var(--surface)"
                        stroke="var(--border)"
                        opacity=".96"
                      />
                      <text
                        x={tooltipX + 7}
                        y={y + 14}
                        fill="var(--ink)"
                        fontSize="10"
                      >
                        {inspection
                          ? `${new Date(candle.open_time_ms).toISOString().slice(5, 16).replace('T', ' ')}Z · `
                          : `${new Date(candle.open_time_ms).toISOString()} · O `}
                        {inspection ? 'O ' : ''}
                        {formatForSymbol(
                          candle.open,
                          state.instrument,
                          'price',
                        )}{' '}
                        H{' '}
                        {formatForSymbol(
                          candle.high,
                          state.instrument,
                          'price',
                        )}{' '}
                        L{' '}
                        {formatForSymbol(candle.low, state.instrument, 'price')}{' '}
                        C{' '}
                        {formatForSymbol(
                          candle.close,
                          state.instrument,
                          'price',
                        )}
                      </text>
                      <text
                        x={tooltipX + 7}
                        y={y + 29}
                        fill="var(--ink)"
                        fontSize="10"
                      >
                        {inspection ? 'Vol ' : 'Volume '}
                        {inspection && typeof candle.base_volume === 'number'
                          ? candle.base_volume.toFixed(0)
                          : (candle.base_volume ?? '—')}{' '}
                        · Range {rangePct.toFixed(2)}% · Prev close{' '}
                        {changePct === undefined
                          ? '—'
                          : `${changePct >= 0 ? '+' : ''}${changePct.toFixed(2)}%`}
                      </text>
                      {!inspection && (
                        <text
                          x={tooltipX + 7}
                          y={y + 44}
                          fill="var(--muted)"
                          fontSize="10"
                        >
                          ATR(14) {atr?.toPrecision(4) ?? '—'} · Volatility(20){' '}
                          {volatility?.toFixed(3) ?? '—'}%
                        </text>
                      )}
                      {hoveredPoint && (
                        <text
                          x={width - PLOT.right - 4}
                          y={scales.y(hoveredPoint.price) - 4}
                          textAnchor="end"
                          fill="var(--blue-bright)"
                          fontSize="10"
                        >
                          {formatForSymbol(
                            hoveredPoint.price,
                            state.instrument,
                            'price',
                          )}
                        </text>
                      )}
                      {!inspection && (
                        <text
                          x={scales.x(candle.open_time_ms)}
                          y={PLOT.top + scales.plot.height + 14}
                          textAnchor="middle"
                          fill="var(--paper)"
                          stroke="var(--blue-bright)"
                          strokeWidth="3"
                          paintOrder="stroke"
                          fontSize="9"
                        >
                          {new Date(candle.open_time_ms)
                            .toISOString()
                            .replace('T', ' ')
                            .slice(0, 16)}
                          Z
                        </text>
                      )}
                    </g>
                  );
                })()}
            </>
          )}
          {candles.length === 0 && (
            <text
              x={width / 2}
              y={height / 2}
              textAnchor="middle"
              fill="var(--ink)"
            >
              {state.loading
                ? 'Loading historical candles…'
                : 'No candles in selected range'}
            </text>
          )}
          <rect
            x={PLOT.left}
            y={PLOT.top}
            width={width - PLOT.left - PLOT.right}
            height={Math.max(1, height - PLOT.top - PLOT.bottom)}
            fill="transparent"
            pointerEvents="none"
          />
        </svg>
      </div>
      <aside
        className="candlestick-measurements"
        aria-label="Trading evidence coverage"
      >
        <strong>Trading evidence · source-backed</strong>
        {state.replayEnabled && (
          <span>
            Replay cutoff:{' '}
            {state.replayCursorMs === undefined
              ? 'unavailable'
              : new Date(state.replayCursorMs).toISOString()}{' '}
            · evidence counts below are through this bar only.
          </span>
        )}
        <span>
          Decisions: {tradingEvidence.coverage.decisions.status} ·{' '}
          {state.replayEnabled
            ? tradingEvidence.markers.filter(
                (marker) =>
                  marker.source === 'autotrader.decisions' &&
                  marker.timestampMs <= (state.replayCursorMs ?? 0),
              ).length
            : tradingEvidence.coverage.decisions.eventCount}{' '}
          event(s)
          {tradingEvidence.coverage.decisions.detail
            ? ` · ${tradingEvidence.coverage.decisions.detail}`
            : ''}
        </span>
        <span>
          Completed-candle evaluations:{' '}
          {tradingEvidence.coverage.observations.status} ·{' '}
          {tradingEvidence.coverage.observations.detail ??
            'No chart-wide historical observation query is available.'}
        </span>
        <span>
          Paper fills: {tradingEvidence.coverage.fills.status} ·{' '}
          {state.replayEnabled
            ? tradingEvidence.markers.filter(
                (marker) =>
                  marker.source === 'paper-exchange.fills' &&
                  marker.timestampMs <= (state.replayCursorMs ?? 0),
              ).length
            : tradingEvidence.coverage.fills.eventCount}{' '}
          fill(s)
          {tradingEvidence.coverage.fills.detail
            ? ` · ${tradingEvidence.coverage.fills.detail}`
            : ''}
        </span>
        {visibleTradingMarkerWindow.omittedCount > 0 && (
          <span role="status">
            Chart marker display is capped at{' '}
            {MARKET_CHART_DISPLAY_LIMIT_PER_KIND} per evidence type;{' '}
            {visibleTradingMarkerWindow.omittedCount} older marker(s) are hidden
            from the chart only. Source records are unchanged.
          </span>
        )}
        <span>
          Current positions:{' '}
          {state.replayEnabled
            ? 'suppressed during replay; live position state is not historical evidence'
            : positionEvidenceStatus === 'available-empty'
              ? 'available, no open position levels'
              : positionEvidenceStatus === 'available-with-levels'
                ? `${currentPositionLevels.length} current level(s); not historical execution evidence`
                : positionEvidenceStatus}
        </span>
      </aside>
      {selectedTradingEvidence && (
        <aside
          className="candlestick-pattern-inspector"
          aria-label="Trading evidence details"
          data-evidence-source={selectedTradingEvidence.source}
        >
          <button
            type="button"
            aria-label="Close trading evidence inspector"
            onClick={() => setSelectedTradingEvidenceId(undefined)}
          >
            ×
          </button>
          <strong>{selectedTradingEvidence.kind.replaceAll('-', ' ')}</strong>
          <span>
            {selectedTradingEvidence.source} · record{' '}
            {selectedTradingEvidence.provenance.recordId}
          </span>
          <span>
            Timestamp:{' '}
            {new Date(selectedTradingEvidence.timestampMs).toISOString()}
          </span>
          <span>
            Exact price:{' '}
            {selectedTradingEvidence.price === undefined
              ? 'not supplied'
              : formatForSymbol(
                  selectedTradingEvidence.price,
                  state.instrument,
                  'price',
                )}
          </span>
          <span>
            Symbol: {evidenceIdentityText(selectedTradingEvidence.symbol)}
          </span>
          <span>
            Strategy ID:{' '}
            {evidenceIdentityText(selectedTradingEvidence.strategyId)} · name:{' '}
            {evidenceIdentityText(selectedTradingEvidence.strategyName)}
          </span>
          <span>
            Decision: {evidenceIdentityText(selectedTradingEvidence.decisionId)}{' '}
            · opportunity:{' '}
            {evidenceIdentityText(selectedTradingEvidence.opportunityId)}
          </span>
          <span>
            Order: {evidenceIdentityText(selectedTradingEvidence.orderId)} ·
            execution:{' '}
            {evidenceIdentityText(selectedTradingEvidence.executionId)}
          </span>
          <span>
            Configuration hash:{' '}
            {evidenceIdentityText(selectedTradingEvidence.configurationHash)}
          </span>
          <span>
            Portfolio revision:{' '}
            {evidenceIdentityText(selectedTradingEvidence.portfolioRevisionId)}
          </span>
          <span>
            Source candle identity:{' '}
            {evidenceIdentityText(selectedTradingEvidence.sourceCandleIdentity)}
          </span>
          <span>
            Only fields supplied by the source record are shown; no missing
            strategy, execution, or candle association is inferred.
          </span>
        </aside>
      )}
      {selectedDrawing && (
        <aside
          className="candlestick-measurements"
          aria-label="Drawing measurements"
        >
          <strong>
            {selectedDrawing.type.replaceAll('-', ' ')} measurements
          </strong>
          {(() => {
            const start = selectedDrawing.anchors[0];
            const end = selectedDrawing.anchors.at(-1)!;
            const difference = end.price - start.price;
            const percent = start.price ? (difference / start.price) * 100 : 0;
            const elapsed = Math.abs(end.timeMs - start.timeMs);
            const candlesBetween =
              elapsed / CANDLE_INTERVAL_MILLISECONDS[state.interval];
            const candle = nearestCandle(candles, start.timeMs);
            const atr = candle ? atrValues[candles.indexOf(candle)] : undefined;
            if (
              selectedDrawing.type === 'long-risk-reward' ||
              selectedDrawing.type === 'short-risk-reward'
            ) {
              const entry = start.price;
              const stop = selectedDrawing.anchors[1].price;
              const target = selectedDrawing.anchors[2].price;
              const risk = Math.abs(entry - stop);
              const reward = Math.abs(target - entry);
              return (
                <span>
                  Entry {formatForSymbol(entry, state.instrument, 'price')} ·
                  Stop {formatForSymbol(stop, state.instrument, 'price')} (
                  {entry ? `${((risk / entry) * 100).toFixed(2)}%` : '—'}) ·
                  Target {formatForSymbol(target, state.instrument, 'price')} (
                  {entry ? `${((reward / entry) * 100).toFixed(2)}%` : '—'}) ·
                  R:R {risk ? (reward / risk).toFixed(2) : '—'}
                </span>
              );
            }
            return (
              <span>
                Start {formatForSymbol(start.price, state.instrument, 'price')}{' '}
                · End {formatForSymbol(end.price, state.instrument, 'price')} ·
                Δ {formatForSymbol(difference, state.instrument, 'price')} (
                {percent >= 0 ? '+' : ''}
                {percent.toFixed(2)}%) · {candlesBetween.toFixed(0)} candles ·{' '}
                {elapsed >= 86_400_000
                  ? `${(elapsed / 86_400_000).toFixed(1)} days`
                  : `${(elapsed / 3_600_000).toFixed(1)} hours`}{' '}
                · ATR{' '}
                {atr ? `${(Math.abs(difference) / atr).toFixed(2)}×` : '—'}
              </span>
            );
          })()}
        </aside>
      )}
      {contextMenu && selectedDrawing && (
        <div
          className="candlestick-context-menu"
          role="menu"
          style={{ left: contextMenu.x, top: contextMenu.y }}
          onMouseLeave={() => setContextMenu(undefined)}
        >
          <button
            role="menuitem"
            onClick={() => {
              model.duplicateSelectedDrawing();
              setContextMenu(undefined);
            }}
          >
            Duplicate
          </button>
          <button
            role="menuitem"
            onClick={() => {
              model.toggleSelectedDrawingLock();
              setContextMenu(undefined);
            }}
          >
            {selectedDrawing.locked ? 'Unlock' : 'Lock'}
          </button>
          <button
            role="menuitem"
            onClick={() => {
              model.toggleSelectedDrawingVisibility();
              setContextMenu(undefined);
            }}
          >
            {selectedDrawing.visible ? 'Hide' : 'Show'}
          </button>
          <button
            role="menuitem"
            onClick={() => {
              model.deleteSelectedDrawing();
              setContextMenu(undefined);
            }}
          >
            Delete
          </button>
        </div>
      )}
      {state.objectListVisible && (
        <aside className="candlestick-object-list" aria-label="Chart objects">
          <strong>Manual drawings</strong>
          {!activeAnalysis?.drawings.length && <span>No user drawings</span>}
          {activeAnalysis?.drawings.map((drawing) => (
            <div
              key={drawing.id}
              className="candlestick-object-row"
              data-object-source="manual"
            >
              <button
                type="button"
                aria-current={drawing.id === state.selectedDrawingId}
                onClick={() => {
                  setSelectedPattern(undefined);
                  setSelectedSourcePattern(undefined);
                  model.selectDrawing(drawing.id);
                }}
              >
                {drawing.type}
                {drawing.type === 'text' ? ` · ${drawing.text ?? ''}` : ''}
              </button>
              <button
                type="button"
                aria-label={`${drawing.visible ? 'Hide' : 'Show'} ${drawing.type}`}
                onClick={() =>
                  model.updateDrawing(
                    drawing.id,
                    (item) => ({ ...item, visible: !item.visible }),
                    true,
                  )
                }
              >
                {drawing.visible ? '◉' : '○'}
              </button>
              <button
                type="button"
                aria-label={`${drawing.locked ? 'Unlock' : 'Lock'} ${drawing.type}`}
                onClick={() =>
                  model.updateDrawing(
                    drawing.id,
                    (item) => ({ ...item, locked: !item.locked }),
                    true,
                  )
                }
              >
                {drawing.locked ? '🔒' : '◇'}
              </button>
            </div>
          ))}
          <strong>Chart-derived harmonic candidates · read only</strong>
          {harmonicPatterns.map((pattern, index) => (
            <button
              key={`${pattern.id}:${index}`}
              type="button"
              aria-current={selectedPattern === pattern}
              onClick={() => {
                setSelectedPattern(pattern);
                setSelectedSourcePattern(undefined);
                model.selectDrawing(undefined);
              }}
            >
              {pattern.bullish ? 'Bullish' : 'Bearish'} {pattern.name}
            </button>
          ))}
          <strong>Source-backed HARM-ABCD · read only</strong>
          {sourceHarmonicPatterns.map((pattern) => (
            <button
              key={pattern.id}
              type="button"
              data-object-source="detector-evidence"
              aria-current={selectedSourcePattern?.id === pattern.id}
              onClick={() => {
                setSelectedPattern(undefined);
                setSelectedSourcePattern(pattern);
                model.selectDrawing(undefined);
              }}
            >
              {pattern.projection.direction ?? 'Unknown direction'} ABCD ·{' '}
              {pattern.chartTimeframeMatches
                ? ''
                : `${pattern.projection.timeframe ?? 'Unknown interval'} · `}
              {new Date(
                pattern.geometry.confirmed_at_ms ??
                  pattern.geometry.observed_at_ms ??
                  pattern.outcome.decisionAt ??
                  0,
              ).toISOString()}
            </button>
          ))}
          {!sourceHarmonicPatterns.length && (
            <span>
              {outcomesState.loading
                ? 'Loading decision-linked detector evidence…'
                : outcomesState.error
                  ? `Detector evidence unavailable: ${outcomesState.error}`
                  : 'No validated decision-linked HARM-ABCD evidence for this instrument and interval.'}
            </span>
          )}
          <strong>Strategy evidence · read only</strong>
          <span>
            {state.replayEnabled
              ? 'Suppressed during replay to avoid later detector evidence.'
              : `${state.structureOccurrences.length} structure overlays`}
          </span>
        </aside>
      )}
      {selectedPattern && (
        <aside
          className="candlestick-pattern-inspector"
          aria-label="Harmonic pattern evidence"
        >
          <button
            type="button"
            aria-label="Close pattern inspector"
            onClick={() => setSelectedPattern(undefined)}
          >
            ×
          </button>
          <strong>
            {selectedPattern.name} ·{' '}
            {selectedPattern.bullish ? 'Bullish' : 'Bearish'}
          </strong>
          <span>
            Local chart-history pattern match · not source detector evidence or
            a strategy decision
          </span>
          <div className="candlestick-pattern-pivots">
            {selectedPattern.pivots.map((pivot, index) => (
              <span key={index}>
                {'XABCD'[index] ?? `P${index + 1}`}:{' '}
                {formatForSymbol(pivot.price, state.instrument, 'price')} ·{' '}
                {new Date(pivot.timeMs).toISOString()}
              </span>
            ))}
          </div>
          {selectedPattern.pivots.length >= 4 && (
            <span>
              Measured legs: AB{' '}
              {Math.abs(
                selectedPattern.pivots[1].price -
                  selectedPattern.pivots[0].price,
              ).toPrecision(4)}{' '}
              · BC{' '}
              {Math.abs(
                selectedPattern.pivots[2].price -
                  selectedPattern.pivots[1].price,
              ).toPrecision(4)}{' '}
              · CD{' '}
              {Math.abs(
                selectedPattern.pivots.at(-1)!.price -
                  selectedPattern.pivots.at(-2)!.price,
              ).toPrecision(4)}
            </span>
          )}
          <span>
            Status: visual pattern match; no strategy decision or trade
            inferred.
          </span>
        </aside>
      )}
      {selectedSourcePattern && (
        <aside
          className="candlestick-pattern-inspector"
          aria-label="Source-backed harmonic detector evidence"
          data-evidence-source="autotrader-decision-provenance"
        >
          <button
            type="button"
            aria-label="Close pattern inspector"
            onClick={() => setSelectedSourcePattern(undefined)}
          >
            ×
          </button>
          <strong>
            HARM-ABCD:v1 ·{' '}
            {selectedSourcePattern.projection.direction ??
              'direction unavailable'}
          </strong>
          <span>
            Source-backed detector geometry · decision-time provenance · read
            only
          </span>
          <span>
            Detector version:{' '}
            {selectedSourcePattern.projection.attribution?.detectorVersion ??
              selectedSourcePattern.geometry.detector_id}
            {' · '}Catalogue:{' '}
            {selectedSourcePattern.projection.attribution?.catalogueId ??
              'not supplied'}
            {' · '}Timeframe:{' '}
            {selectedSourcePattern.projection.timeframe ?? 'not supplied'}
          </span>
          {!selectedSourcePattern.chartTimeframeMatches && (
            <span>
              This evidence is not overlaid because its source timeframe does
              not match the chart interval.
            </span>
          )}
          <div className="candlestick-pattern-pivots">
            <span>X: not supplied by the four-pivot HARM-ABCD source</span>
            {selectedSourcePattern.pivots.map((pivot, index) => (
              <span key={index}>
                {'ABCD'[index]}:{' '}
                {formatForSymbol(pivot.price, state.instrument, 'price')} ·{' '}
                {new Date(pivot.timeMs).toISOString()}
                {selectedSourcePattern.geometry.pivot_detection_at_ms?.[
                  index
                ] !== undefined &&
                  ` · detected ${new Date(selectedSourcePattern.geometry.pivot_detection_at_ms[index]).toISOString()}`}
                {selectedSourcePattern.geometry.pivot_confirmation_at_ms?.[
                  index
                ] !== undefined &&
                  ` · confirmed ${new Date(selectedSourcePattern.geometry.pivot_confirmation_at_ms[index]).toISOString()}`}
              </span>
            ))}
          </div>
          <strong>Measured Fibonacci ratios</strong>
          {selectedSourcePattern.projection.harmonicEvidence?.measuredRatios.map(
            (ratio) => (
              <span key={ratio.name}>
                {ratio.name}: {ratio.value.toFixed(4)}
              </span>
            ),
          )}
          {selectedSourcePattern.projection.harmonicEvidence?.ratioResiduals.map(
            (ratio) => (
              <span key={ratio.name}>
                {ratio.name} residual: {ratio.value.toFixed(4)}
              </span>
            ),
          )}
          <span>
            Expected-ratio tolerance bands: not present in persisted evidence.
          </span>
          {selectedSourcePattern.projection.harmonicEvidence
            ?.completionZone && (
            <span>
              Completion zone:{' '}
              {formatForSymbol(
                selectedSourcePattern.projection.harmonicEvidence.completionZone
                  .lower,
                state.instrument,
                'price',
              )}{' '}
              –{' '}
              {formatForSymbol(
                selectedSourcePattern.projection.harmonicEvidence.completionZone
                  .upper,
                state.instrument,
                'price',
              )}
              {selectedSourcePattern.projection.harmonicEvidence.completionZone
                .atr !== undefined &&
                ` · ${selectedSourcePattern.projection.harmonicEvidence.completionZone.atr} ATR`}
            </span>
          )}
          <span>
            Validation: {selectedSourcePattern.projection.geometryStatus} ·{' '}
            {selectedSourcePattern.projection.status} · lifecycle at decision:{' '}
            {selectedSourcePattern.projection.lifecycle}
            {selectedSourcePattern.projection.subsequentLifecycle &&
              ` · later ${selectedSourcePattern.projection.subsequentLifecycle.state} at ${new Date(selectedSourcePattern.projection.subsequentLifecycle.atMs).toISOString()}`}
          </span>
          {selectedSourcePattern.geometry.invalidation_level != null && (
            <span>
              Invalidation:{' '}
              {formatForSymbol(
                selectedSourcePattern.geometry.invalidation_level,
                state.instrument,
                'price',
              )}
              {selectedSourcePattern.geometry.invalidated_at_ms != null &&
                ` · ${new Date(selectedSourcePattern.geometry.invalidated_at_ms).toISOString()}`}
            </span>
          )}
          {selectedSourcePattern.geometry.target_level != null && (
            <span>
              Detector target:{' '}
              {formatForSymbol(
                selectedSourcePattern.geometry.target_level,
                state.instrument,
                'price',
              )}
            </span>
          )}
          <span>
            Associated decision {selectedSourcePattern.outcome.decisionId} ·
            outcome {selectedSourcePattern.outcome.rowId} ·{' '}
            {selectedSourcePattern.outcome.status} ·{' '}
            {selectedSourcePattern.outcome.side}
          </span>
        </aside>
      )}
      {state.depthVisible && (
        <section
          className="candlestick-market-depth"
          aria-label="Live market depth"
        >
          <header>
            <strong>Market depth · OKX feed</strong>
            <span role="status">
              {marketDepthError ??
                (!connection || !state.liveConnected
                  ? 'Feed disconnected'
                  : !marketDepth
                    ? 'Waiting for order-book data…'
                    : Date.now() - marketDepth.timestamp > 5_000
                      ? 'Stale order-book data'
                      : `Live · ${new Date(marketDepth.timestamp).toISOString()}`)}
            </span>
          </header>
          {marketDepth && (
            <div className="candlestick-depth-sides">
              {(['bids', 'asks'] as const).map((side) => {
                const levels = marketDepth[side].slice(0, 5);
                const maxDepth = Math.max(
                  1,
                  ...levels.map((level) => level.cumulativeSize),
                );
                return (
                  <div
                    className={`candlestick-depth-side is-${side}`}
                    key={side}
                  >
                    <strong>{side === 'bids' ? 'Bids' : 'Asks'}</strong>
                    {levels.map((level) => (
                      <div
                        className="candlestick-depth-level"
                        key={`${level.price}:${level.size}`}
                      >
                        <span
                          className="candlestick-depth-fill"
                          style={{
                            width: `${(level.cumulativeSize / maxDepth) * 100}%`,
                          }}
                          aria-hidden="true"
                        />
                        <span className="candlestick-depth-price">
                          {formatForSymbol(
                            level.price,
                            state.instrument,
                            'price',
                          )}
                        </span>
                        <span className="candlestick-depth-size">
                          {formatForSymbol(
                            level.size,
                            state.instrument,
                            'quantity',
                          )}
                        </span>
                      </div>
                    ))}
                  </div>
                );
              })}
            </div>
          )}
          <small>
            Depth is from the existing OKX live order-book feed; candle history
            is {state.exchange}. The exchange sources are shown separately.
          </small>
        </section>
      )}
      <p className="candlestick-source-note">
        Historical candles: FeedHandlers shared cache · Live bars use shared
        quote updates; live volume is unavailable.
      </p>
    </section>
  );
}
