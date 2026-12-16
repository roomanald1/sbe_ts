import { useMemo, useState } from 'react';
import type { DashboardWidget } from '@workspace/ui-platform';
import {
  CANDLE_INTERVAL_MILLISECONDS,
  CANDLE_SUPPORTED_INSTRUMENTS,
  type CandleInterval,
  type CandlestickWidgetConfig,
} from '../models/CandlestickChartModel';
import { CandlestickChartWidget as Chart } from './CandlestickChartWidget';

type CandleView = 'decision' | 'outcome';
export type CandleInspectionSource = {
  rowId: string;
  decisionId?: string | null;
  tradeId?: string | null;
  symbol: string;
  decisionAt?: number | null;
  openedAt?: number | null;
  closedAt?: number | null;
};

const HISTORY_LIMIT_MS = 366 * 86_400_000;

function instrumentFor(symbol: string): string | undefined {
  const compact = symbol.replace(/[^a-z0-9]/gi, '').toUpperCase();
  return CANDLE_SUPPORTED_INSTRUMENTS.find(
    (candidate) =>
      candidate.replace(/[^a-z0-9]/gi, '').toUpperCase() === compact,
  );
}

function outcomeInterval(durationMs: number): CandleInterval {
  const options: CandleInterval[] = ['1m', '5m', '15m', '1h', '4h', '1d'];
  return (
    options.find(
      (interval) => CANDLE_INTERVAL_MILLISECONDS[interval] * 500 >= durationMs,
    ) ?? '1d'
  );
}

function validTime(value: number | null | undefined): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

export function TradeCandleInspector({
  outcome,
  sourceLabel = 'Trade',
  timestampLabel = 'Decision timestamp',
  timeViewLabel = 'Decision-time',
}: {
  outcome: CandleInspectionSource;
  sourceLabel?: string;
  timestampLabel?: string;
  timeViewLabel?: string;
}) {
  const decisionAvailable = validTime(outcome.decisionAt);
  const openedAvailable = validTime(outcome.openedAt);
  const [view, setView] = useState<CandleView>('decision');
  const nowMs = useMemo(() => Date.now(), []);
  const instrument = instrumentFor(outcome.symbol);
  const endMs =
    view === 'decision'
      ? (outcome.decisionAt ?? nowMs)
      : validTime(outcome.closedAt)
        ? outcome.closedAt
        : nowMs;
  const requestedStartMs =
    view === 'decision' ? endMs - 6 * 60 * 60_000 : (outcome.openedAt ?? endMs);
  const rangeStartMs = Math.max(requestedStartMs, endMs - HISTORY_LIMIT_MS);
  const rangeWasClamped = rangeStartMs > requestedStartMs;
  const interval =
    view === 'decision'
      ? '5m'
      : outcomeInterval(Math.max(0, endMs - rangeStartMs));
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
            aria-pressed={view === 'outcome'}
            disabled={!openedAvailable}
            onClick={() => setView('outcome')}
          >
            Outcome
          </button>
        </div>
      </header>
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
              : 'Outcome view spans the recorded trade lifecycle. Candles are market context only, not fills or executable price evidence.'}{' '}
            History coverage is partial because the API does not attest
            completeness.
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
