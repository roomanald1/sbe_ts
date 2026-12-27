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

function chartScales(width: number, height: number, viewport: CandleViewport) {
  const plot = plotDimensions(width, height);
  return {
    x: (timeMs: number) =>
      PLOT.left +
      ((timeMs - viewport.startTimeMs) /
        (viewport.endTimeMs - viewport.startTimeMs)) *
        plot.width,
    y: (price: number) =>
      PLOT.top +
      ((viewport.maxPrice - price) / (viewport.maxPrice - viewport.minPrice)) *
        plot.height,
    priceAt: (y: number) =>
      viewport.maxPrice -
      ((y - PLOT.top) / plot.height) * (viewport.maxPrice - viewport.minPrice),
    timeAt: (x: number) =>
      viewport.startTimeMs +
      ((x - PLOT.left) / plot.width) *
        (viewport.endTimeMs - viewport.startTimeMs),
    plot,
  };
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
  const candles = state.candles;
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
    ? {
        ...state.viewport,
        minPrice: inspectionPrices.length
          ? Math.min(
              state.viewport.minPrice,
              Math.min(...inspectionPrices) - inspectionPricePadding,
            )
          : state.viewport.minPrice,
        maxPrice: inspectionPrices.length
          ? Math.max(
              state.viewport.maxPrice,
              Math.max(...inspectionPrices) + inspectionPricePadding,
            )
          : state.viewport.maxPrice,
      }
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
  const [marketDepth, setMarketDepth] = useState<BookDepth>();
  const [marketDepthError, setMarketDepthError] = useState<string>();
  const sizeRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (widget.collapsed) return;
    model.start();
    return () => model.stop();
  }, [model, widget.collapsed]);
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
      const priceSpan = viewport.maxPrice - viewport.minPrice;
      const nextPriceSpan = priceSpan * factor;
      const priceAtPointer =
        viewport.maxPrice -
        ((((event.clientY - rect.top) / rect.height) * height - PLOT.top) /
          plotDimensions(width, height).height) *
          priceSpan;
      const priceRatio = (priceAtPointer - viewport.minPrice) / priceSpan;
      const minPrice = priceAtPointer - nextPriceSpan * priceRatio;
      model.setViewport({
        startTimeMs,
        endTimeMs,
        minPrice,
        maxPrice: minPrice + nextPriceSpan,
      });
    };
    element.addEventListener('wheel', handleWheel, { passive: false });
    return () => element.removeEventListener('wheel', handleWheel);
  }, [model, viewport, state.interval, width, height]);

  const scales = viewport ? chartScales(width, height, viewport) : undefined;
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
  const maxVolume = Math.max(
    1,
    ...candles.map((item) => item.base_volume ?? 0),
  );
  const atrValues = atrSeries(candles);
  const volatilityValues = realizedVolatilitySeries(candles);
  const harmonicPatterns = state.patternsVisible
    ? detectHarmonicPatterns(candles)
    : [];
  const xStep =
    scales && candles.length > 1
      ? scales.x(candles[1].open_time_ms) - scales.x(candles[0].open_time_ms)
      : 8;
  const candleWidth = Math.max(1, Math.min(14, xStep * 0.68));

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
        model.setActiveTool(undefined);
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
          aria-label="Toggle drawings"
          aria-pressed={state.drawingsVisible}
          onClick={() => model.setDrawingsVisible(!state.drawingsVisible)}
        >
          Drawings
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
          role="img"
          aria-label={`${state.instrument} ${state.interval} candlestick chart`}
          viewBox={`0 0 ${width} ${height}`}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={() => {
            model.cancelPreview();
            setDrag(undefined);
          }}
          onPointerLeave={() => setHoveredPoint(undefined)}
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
                const price =
                  viewport.maxPrice -
                  ((viewport.maxPrice - viewport.minPrice) * i) / 4;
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
                      {price.toPrecision(6)}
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
                      pointerEvents="none"
                      data-pattern={pattern.id.toLowerCase()}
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
              {state.structureOccurrences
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
                      <g key={drawing.id} data-drawing-id={drawing.id}>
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
                  const y = PLOT.top + 14;
                  return (
                    <text
                      x={width - PLOT.right - 4}
                      y={y}
                      textAnchor="end"
                      fill="var(--ink)"
                      stroke="var(--paper)"
                      strokeWidth="4"
                      paintOrder="stroke"
                      fontSize="10"
                    >
                      {new Date(candle.open_time_ms).toISOString().slice(0, 16)}
                      Z · O {candle.open} H {candle.high} L {candle.low} C{' '}
                      {candle.close} · V {candle.base_volume ?? '—'}
                    </text>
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
