import { useMemo, useState } from 'react';
import type { DashboardWidget } from '@workspace/ui-platform';
import {
  CANDLE_INTERVAL_MILLISECONDS,
  CANDLE_INTERVALS,
  CANDLE_HISTORY_PAGE_LIMIT,
  CANDLE_SUPPORTED_INSTRUMENTS,
  type CandleInterval,
  type CandlestickWidgetConfig,
} from '../models/CandlestickChartModel';
import { CandlestickChartWidget as Chart } from './CandlestickChartWidget';

type CandleView = 'decision' | 'outcome' | 'combined';
export type CandleInspectionSource = {
  rowId: string;
  decisionId?: string | null;
  tradeId?: string | null;
  symbol: string;
  timeframe?: string | null;
  decisionAt?: number | null;
  openedAt?: number | null;
  closedAt?: number | null;
  observationEndAt?: number | null;
  entryPrice?: number | null;
  exitPrice?: number | null;
  originalMfeAtMs?: number | null;
  originalMaeAtMs?: number | null;
  extendedMfeAtMs?: number | null;
  extendedMaeAtMs?: number | null;
  originalMfePrice?: number | null;
  originalMaePrice?: number | null;
  originalMfePercent?: number | null;
  originalMaePercent?: number | null;
  extendedMfePrice?: number | null;
  extendedMaePrice?: number | null;
  extendedMfePercent?: number | null;
  extendedMaePercent?: number | null;
  evidenceStatusLabel?: string | null;
};

const HISTORY_LIMIT_MS = 366 * 86_400_000;

function instrumentFor(symbol: string): string | undefined {
  const compact = symbol.replace(/[^a-z0-9]/gi, '').toUpperCase();
  return CANDLE_SUPPORTED_INSTRUMENTS.find(
    (candidate) =>
      candidate.replace(/[^a-z0-9]/gi, '').toUpperCase() === compact,
  );
}

export function tradeOutcomeCandleInterval(durationMs: number): CandleInterval {
  const options: CandleInterval[] = ['1m', '5m', '15m', '1h', '4h', '1d'];
  return (
    options.find(
      // FeedHandlers accepts up to 1,000 exchange candles per page. Keep the default
      // resolution within one page where possible; longer ranges use the
      // candlestick model's existing older-candle pagination.
      (interval) =>
        CANDLE_INTERVAL_MILLISECONDS[interval] * CANDLE_HISTORY_PAGE_LIMIT >=
        durationMs,
    ) ?? '1d'
  );
}

function validTime(value: number | null | undefined): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

type QeprCandleInspectionSource = {
  rowId: string;
  symbol: string;
  timeframe?: string | null;
  decisionAt?: number | null;
  gateEvidence?: unknown[];
};

function configuredNumber(value: unknown): number | undefined {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    return undefined;
  const record = value as Record<string, unknown>;
  const candidate = record.value ?? record.number ?? record.threshold;
  return typeof candidate === 'number' && Number.isFinite(candidate)
    ? candidate
    : undefined;
}

function qeprPriceThresholds(gates: unknown[]): Array<{
  id: string;
  label: string;
  price: number;
  color: string;
}> {
  return gates.flatMap((rawGate, gateIndex) => {
    if (
      typeof rawGate !== 'object' ||
      rawGate === null ||
      Array.isArray(rawGate)
    )
      return [];
    const results = (rawGate as Record<string, unknown>).predicateResults;
    if (!Array.isArray(results)) return [];
    return results.flatMap((rawResult, resultIndex) => {
      if (
        typeof rawResult !== 'object' ||
        rawResult === null ||
        Array.isArray(rawResult)
      )
        return [];
      const result = rawResult as Record<string, unknown>;
      const predicate = result.predicate;
      if (predicate !== 'price_above' && predicate !== 'price_below') return [];
      const parameters = result.configuredParameters;
      if (typeof parameters !== 'object' || parameters === null) return [];
      const price = configuredNumber(
        (parameters as Record<string, unknown>).value,
      );
      if (price === undefined || price <= 0) return [];
      return [
        {
          id: `strategy-threshold-${gateIndex}-${resultIndex}`,
          label: `${predicate === 'price_above' ? 'Above' : 'Below'} ${price}`,
          price,
          color: predicate === 'price_above' ? 'var(--green)' : 'var(--coral)',
        },
      ];
    });
  });
}

/** QEPR chart with candles on both sides of the persisted evaluation candle. */
export function QeprCandleInspector({
  observation,
}: {
  observation: QeprCandleInspectionSource;
}) {
  const instrument = instrumentFor(observation.symbol);
  const decisionAvailable = validTime(observation.decisionAt);
  const recordedInterval = CANDLE_INTERVALS.find(
    (candidate) => candidate === observation.timeframe,
  );
  const contextIntervalBySource: Partial<
    Record<CandleInterval, CandleInterval>
  > = {
    '1M': '1w',
    '1w': '1d',
    '3d': '1d',
    '1d': '4h',
    '12h': '1h',
    '8h': '1h',
    '6h': '1h',
    '4h': '15m',
    '2h': '15m',
    '1h': '5m',
    '30m': '5m',
    '15m': '1m',
    '5m': '1m',
  };
  const interval = recordedInterval
    ? (contextIntervalBySource[recordedInterval] ?? recordedInterval)
    : '5m';
  const intervalMs = CANDLE_INTERVAL_MILLISECONDS[interval];
  const decisionAt = observation.decisionAt ?? Date.now();
  const rangeStartMs = decisionAt - intervalMs * 12;
  const rangeEndMs = decisionAt + intervalMs * 12;
  const thresholds = qeprPriceThresholds(observation.gateEvidence ?? []);
  const widgetId = `qepr-candles-${observation.rowId}`;
  const config: CandlestickWidgetConfig = {
    exchange: 'binance',
    instrument,
    interval,
    rangePreset: 'custom',
    rangeStartMs,
    rangeEndMs,
  };
  const widget = {
    id: widgetId,
    type: 'candlestick',
    symbol: observation.symbol,
    x: 0,
    y: 0,
    w: 24,
    h: 10,
    collapsed: false,
    candlestickConfig: config,
  } as DashboardWidget;
  const markers = [
    ...(decisionAvailable
      ? [
          {
            id: 'qepr-decision',
            label: 'QEPR decision candle close',
            timestampMs: decisionAt,
            sourceId: observation.rowId,
            color: 'var(--blue-bright)',
          },
        ]
      : []),
    ...thresholds.map((threshold) => ({
      ...threshold,
      timestampMs: decisionAt,
      sourceId: observation.rowId,
    })),
  ];

  return (
    <section
      className="trade-candle-inspector qepr-candle-inspector"
      aria-label="QEPR decision candle chart"
    >
      <header>
        <h3>
          Decision context · {interval}
          {observation.timeframe && observation.timeframe !== interval
            ? ` · strategy ${observation.timeframe}`
            : ''}
        </h3>
      </header>
      {!decisionAvailable ? (
        <p role="status">
          Candles unavailable: no authoritative completed-candle timestamp was
          recorded.
        </p>
      ) : !instrument ? (
        <p role="status">
          Candles unavailable: {observation.symbol} is not supported by the
          existing history API.
        </p>
      ) : (
        <>
          <p role="note">
            Twelve context candles before and after the recorded decision time.
            The vertical line marks the completed strategy candle close;
            horizontal lines are explicit configured price thresholds from the
            recorded strategy predicates. Market candles are context, not
            execution evidence.
          </p>
          <Chart
            key={widgetId}
            widget={widget}
            inspection
            maxCandleCloseTimeMs={rangeEndMs}
            inspectionMarkers={markers}
            analyses={[]}
            onWidgetConfigChange={() => {}}
            onAnalysesChange={() => {}}
          />
        </>
      )}
      {decisionAvailable && thresholds.length === 0 && (
        <p className="qepr-candle-no-thresholds">
          No explicit price threshold was retained in predicate evidence.
        </p>
      )}
    </section>
  );
}

export function TradeCandleInspector({
  outcome,
  sourceLabel = 'Trade',
  timestampLabel = 'Decision timestamp',
  timeViewLabel = 'Decision-time',
  initialView = 'decision',
  compact = false,
}: {
  outcome: CandleInspectionSource;
  sourceLabel?: string;
  timestampLabel?: string;
  timeViewLabel?: string;
  initialView?: CandleView;
  compact?: boolean;
}) {
  const decisionAvailable = validTime(outcome.decisionAt);
  const openedAvailable = validTime(outcome.openedAt);
  const [view, setView] = useState<CandleView>(initialView);
  const nowMs = useMemo(() => Date.now(), []);
  const instrument = instrumentFor(outcome.symbol);
  const endMs =
    view === 'decision'
      ? (outcome.decisionAt ?? nowMs)
      : view === 'combined'
        ? validTime(outcome.observationEndAt)
          ? outcome.observationEndAt
          : validTime(outcome.closedAt)
            ? outcome.closedAt
            : nowMs
        : validTime(outcome.closedAt)
          ? outcome.closedAt
          : nowMs;
  const requestedStartMs =
    view === 'decision'
      ? endMs - 6 * 60 * 60_000
      : view === 'combined'
        ? (outcome.openedAt ?? endMs)
        : (outcome.openedAt ?? endMs);
  const rangeStartMs = Math.max(requestedStartMs, endMs - HISTORY_LIMIT_MS);
  const rangeWasClamped = rangeStartMs > requestedStartMs;
  const recordedInterval = ['1m', '5m', '15m', '1h', '4h', '1d'].find(
    (candidate) => candidate === outcome.timeframe,
  ) as CandleInterval | undefined;
  const interval =
    view === 'decision'
      ? (recordedInterval ?? '5m')
      : tradeOutcomeCandleInterval(Math.max(0, endMs - rangeStartMs));
  const config: CandlestickWidgetConfig = {
    exchange: 'binance',
    instrument,
    interval,
    rangePreset: 'custom',
    rangeStartMs,
    rangeEndMs: endMs,
  };
  const widgetId = `trade-candles-${outcome.rowId}-${view}`;
  const markers = [
    ...(decisionAvailable
      ? [
          {
            id: 'decision',
            label: timeViewLabel,
            timestampMs: outcome.decisionAt!,
            sourceId: outcome.decisionId ?? outcome.rowId,
          },
        ]
      : []),
    ...(openedAvailable
      ? [
          {
            id: 'opened',
            label: 'Opened',
            timestampMs: outcome.openedAt!,
            sourceId: outcome.tradeId ?? outcome.rowId,
          },
        ]
      : []),
    ...(validTime(outcome.closedAt)
      ? [
          {
            id: 'closed',
            label: 'Closed',
            timestampMs: outcome.closedAt,
            sourceId: outcome.tradeId ?? outcome.rowId,
          },
        ]
      : []),
    ...(view === 'combined' &&
    validTime(outcome.openedAt) &&
    typeof outcome.entryPrice === 'number'
      ? [
          {
            id: 'entry-price',
            label: 'Entry price',
            timestampMs: outcome.openedAt,
            sourceId: outcome.tradeId ?? outcome.rowId,
            price: outcome.entryPrice,
            color: 'var(--ink)',
          },
        ]
      : []),
    ...(view === 'combined' &&
    validTime(outcome.closedAt) &&
    typeof outcome.exitPrice === 'number'
      ? [
          {
            id: 'exit-price',
            label: 'Exit price',
            timestampMs: outcome.closedAt,
            sourceId: outcome.tradeId ?? outcome.rowId,
            price: outcome.exitPrice,
            color: 'var(--amber)',
          },
        ]
      : []),
    ...(
      ['originalMfe', 'originalMae', 'extendedMfe', 'extendedMae'] as const
    ).flatMap((kind) => {
      const timestampMs = outcome[`${kind}AtMs`];
      const price = outcome[`${kind}Price`];
      if (view !== 'combined' || !validTime(timestampMs)) return [];
      return [
        {
          id: kind,
          label: (
            {
              originalMfe: 'MFE',
              originalMae: 'MAE',
              extendedMfe: 'Extended MFE',
              extendedMae: 'Extended MAE',
            } as const
          )[kind],
          timestampMs,
          sourceId: outcome.tradeId ?? outcome.rowId,
          ...(typeof price === 'number' && Number.isFinite(price)
            ? { price }
            : {}),
          color: kind.toLowerCase().includes('mfe')
            ? 'var(--green)'
            : 'var(--coral)',
        },
      ];
    }),
  ];
  const widget = {
    id: widgetId,
    type: 'candlestick',
    symbol: outcome.symbol,
    x: 0,
    y: 0,
    w: 24,
    h: 12,
    collapsed: false,
    candlestickConfig: config,
  } as DashboardWidget;

  return (
    <section
      className="trade-candle-inspector"
      aria-label="Trade candlestick inspection"
    >
      <header>
        <h3>{sourceLabel} · market candles</h3>
        <div role="group" aria-label="Candlestick inspection view">
          <button
            type="button"
            aria-pressed={view === 'decision'}
            disabled={!decisionAvailable}
            onClick={() => setView('decision')}
          >
            {timeViewLabel}
          </button>
          <button
            type="button"
            aria-pressed={view === 'combined'}
            disabled={!openedAvailable}
            onClick={() => setView('combined')}
          >
            Trade + observation
          </button>
          <button
            type="button"
            aria-pressed={view === 'outcome'}
            disabled={!openedAvailable}
            onClick={() => setView('outcome')}
          >
            Outcome
          </button>
        </div>
      </header>
      {!compact && (
        <dl className="trade-candle-inspector-identity">
          <div>
            <dt>Record ID</dt>
            <dd>{outcome.rowId || 'Unavailable'}</dd>
          </div>
          <div>
            <dt>Decision ID</dt>
            <dd>{outcome.decisionId || 'Unavailable'}</dd>
          </div>
          <div>
            <dt>Trade ID</dt>
            <dd>{outcome.tradeId || 'Unavailable'}</dd>
          </div>
          <div>
            <dt>{timestampLabel}</dt>
            <dd>
              {decisionAvailable
                ? new Date(outcome.decisionAt!).toISOString()
                : 'Unavailable'}
            </dd>
          </div>
          <div>
            <dt>Opened</dt>
            <dd>
              {openedAvailable
                ? new Date(outcome.openedAt!).toISOString()
                : 'Unavailable'}
            </dd>
          </div>
          <div>
            <dt>Closed</dt>
            <dd>
              {validTime(outcome.closedAt)
                ? new Date(outcome.closedAt).toISOString()
                : 'Open or unavailable'}
            </dd>
          </div>
        </dl>
      )}
      {view === 'combined' && (
        <dl
          className="trade-candle-inspector-excursions"
          aria-label="Authoritative excursion evidence"
        >
          {(
            [
              [
                'Original MFE',
                outcome.originalMfePercent,
                outcome.originalMfeAtMs,
              ],
              [
                'Original MAE',
                outcome.originalMaePercent,
                outcome.originalMaeAtMs,
              ],
              [
                'Extended MFE',
                outcome.extendedMfePercent,
                outcome.extendedMfeAtMs,
              ],
              [
                'Extended MAE',
                outcome.extendedMaePercent,
                outcome.extendedMaeAtMs,
              ],
            ] as const
          )
            .filter(
              ([, percent]) =>
                !compact ||
                (typeof percent === 'number' && Number.isFinite(percent)),
            )
            .map(([label, percent, atMs]) => (
              <div key={label}>
                <dt>{label}</dt>
                <dd>
                  {typeof percent === 'number' && Number.isFinite(percent)
                    ? `${percent.toFixed(3)}%`
                    : 'Unavailable'}
                  {validTime(atMs)
                    ? ` · ${new Date(atMs).toISOString()}`
                    : ' · exact timestamp unavailable'}
                </dd>
              </div>
            ))}
        </dl>
      )}
      {!openedAvailable && (
        <p role="status">
          Outcome view unavailable: this source record has no authoritative
          opened timestamp.
        </p>
      )}
      {view === 'decision' && !decisionAvailable ? (
        <p role="status">
          Decision-time candles unavailable: no authoritative decision
          timestamp.
        </p>
      ) : view === 'outcome' && !openedAvailable ? (
        <p role="status">
          Outcome candles unavailable: no authoritative opened timestamp.
        </p>
      ) : !instrument ? (
        <p role="status">
          Candles unavailable: {outcome.symbol} is not supported by the existing
          history API.
        </p>
      ) : (
        <>
          <p role="note">
            {view === 'decision'
              ? `${timeViewLabel} view excludes every candle whose close is after the recorded ${timestampLabel.toLowerCase()}; no later market data is shown.`
              : view === 'combined'
                ? compact
                  ? 'Entry, exit and recorded MFE/MAE are marked on the trade timeline; candles are market context.'
                  : `Combined entry-to-exit and extended-observation timeline. Exchange OHLCV is market context only; entry, exit and excursion markers are authoritative executable evidence.${outcome.evidenceStatusLabel ? ` Observation evidence: ${outcome.evidenceStatusLabel}.` : ''}`
                : 'Outcome view spans the recorded trade lifecycle. Candles are market context only, not fills or executable price evidence.'}{' '}
            {!compact &&
              'History coverage is partial because the API does not attest completeness.'}
            {rangeWasClamped
              ? ' Earlier candles are outside the supported 366-day history window.'
              : ''}
          </p>
          <Chart
            key={widgetId}
            widget={widget}
            inspection
            maxCandleCloseTimeMs={endMs}
            inspectionMarkers={markers}
            analyses={[]}
            onWidgetConfigChange={() => {}}
            onAnalysesChange={() => {}}
          />
        </>
      )}
    </section>
  );
}
