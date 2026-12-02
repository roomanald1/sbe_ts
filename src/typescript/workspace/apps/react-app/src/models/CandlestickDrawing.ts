export type ChartPoint = { timeMs: number; price: number };
export type DrawingType =
  | 'trend-line'
  | 'horizontal-line'
  | 'vertical-line'
  | 'ray'
  | 'fibonacci-retracement'
  | 'fibonacci-extension'
  | 'rectangle'
  | 'parallel-channel'
  | 'long-risk-reward'
  | 'short-risk-reward'
  | 'text';

export type DrawingStyle = {
  color: string;
  width: number;
  dash?: 'solid' | 'dashed' | 'dotted';
  fillOpacity?: number;
  fontSize?: number;
};

/** Shared overlay contract for manual, future pattern, and future trade annotations. */
export type CandlestickOverlay = {
  id: string;
  source: 'manual' | 'pattern' | 'trade';
  exchange: string;
  instrument: string;
  geometryVersion: number;
  anchors: ChartPoint[];
};

/** Manual geometry stores market coordinates only; SVG coordinates are derived. */
export type CandlestickDrawing = CandlestickOverlay & {
  source: 'manual';
  type: DrawingType;
  style: DrawingStyle;
  locked: boolean;
  visible: boolean;
  text?: string;
};

export type PriceAlertCondition =
  | 'touch'
  | 'crossing'
  | 'breakout'
  | 'candle-close';

export const ALERTABLE_DRAWING_TYPES = [
  'horizontal-line',
  'trend-line',
  'fibonacci-retracement',
  'fibonacci-extension',
  'rectangle',
  'parallel-channel',
] as const;
export type AlertableDrawingType = (typeof ALERTABLE_DRAWING_TYPES)[number];

/** Deferred contract only. Server evaluation and delivery are not implemented. */
export type DeferredPriceAlertAttachment = {
  drawingId: string;
  drawingType: AlertableDrawingType;
  geometryVersion: 1;
  conditions: PriceAlertCondition[];
  interval?: string;
  levelRatio?: number;
  anchorIndex?: number;
  enabled: boolean;
};

export type CandlestickAnalysis = {
  id: string;
  name: string;
  exchange: string;
  instrument: string;
  schemaVersion: 1;
  drawings: CandlestickDrawing[];
  /** Reserved for future offline server-side alert attachments. */
  alertAttachments?: DeferredPriceAlertAttachment[];
};

export const DEFAULT_DRAWING_STYLE: DrawingStyle = {
  color: '#62d5ac',
  width: 2,
  dash: 'solid',
  fillOpacity: 0.12,
  fontSize: 13,
};

export const TWO_POINT_DRAWINGS: ReadonlySet<DrawingType> = new Set([
  'trend-line',
  'ray',
  'fibonacci-retracement',
  'fibonacci-extension',
  'rectangle',
]);

export const THREE_POINT_DRAWINGS: ReadonlySet<DrawingType> = new Set([
  'parallel-channel',
  'long-risk-reward',
  'short-risk-reward',
]);

export function createDrawing(
  type: DrawingType,
  exchange: string,
  instrument: string,
  anchors: ChartPoint[],
  id: string = globalThis.crypto?.randomUUID?.() ??
    `${Date.now()}-${Math.random()}`,
): CandlestickDrawing {
  return {
    id,
    source: 'manual',
    exchange,
    instrument,
    type,
    geometryVersion: 1,
    anchors: anchors.map((anchor) => ({ ...anchor })),
    style: { ...DEFAULT_DRAWING_STYLE },
    locked: false,
    visible: true,
    ...(type === 'text' ? { text: 'Annotation' } : {}),
  };
}

export function analysisScope(exchange: string, instrument: string): string {
  return `${exchange.toLowerCase()}:${instrument.replace(/[^a-z0-9]/gi, '').toUpperCase()}`;
}

export function createAnalysis(
  exchange: string,
  instrument: string,
  name = 'Analysis 1',
  id: string = globalThis.crypto?.randomUUID?.() ??
    `${Date.now()}-${Math.random()}`,
): CandlestickAnalysis {
  return {
    id,
    name,
    exchange: exchange.toLowerCase(),
    instrument: instrument.trim().toUpperCase(),
    schemaVersion: 1,
    drawings: [],
  };
}

export function nearestOhlcAnchor(
  point: ChartPoint,
  candles: readonly {
    open_time_ms: number;
    open: number;
    high: number;
    low: number;
    close: number;
  }[],
): ChartPoint {
  let nearestCandle: (typeof candles)[number] | undefined;
  let timeDistance = Number.POSITIVE_INFINITY;
  for (const candle of candles) {
    const candidateDistance = Math.abs(point.timeMs - candle.open_time_ms);
    if (candidateDistance < timeDistance) {
      timeDistance = candidateDistance;
      nearestCandle = candle;
    }
  }
  if (!nearestCandle) return point;
  const price = [
    nearestCandle.open,
    nearestCandle.high,
    nearestCandle.low,
    nearestCandle.close,
  ].reduce((nearest, candidate) =>
    Math.abs(candidate - point.price) < Math.abs(nearest - point.price)
      ? candidate
      : nearest,
  );
  return { timeMs: nearestCandle.open_time_ms, price };
}

export function translateDrawing(
  drawing: CandlestickDrawing,
  delta: ChartPoint,
): CandlestickDrawing {
  return {
    ...drawing,
    anchors: drawing.anchors.map((anchor) => ({
      timeMs: anchor.timeMs + delta.timeMs,
      price: anchor.price + delta.price,
    })),
  };
}
