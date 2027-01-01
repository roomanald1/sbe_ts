import { useEffect, useMemo, useRef, useState } from 'react';
import {
  CompactTable,
  ExpandableDetails,
  OperatorMetricStrip,
  OperatorPanel,
  OperatorTabBar,
  SortableHeader,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import {
  barriersForPosition,
  buildActivityOnlyActiveOrders,
  buildActivityOnlyTerminalOrders,
  exactActivityStrategyForOrderId,
  linkActivityOrder,
  projectOpenPositionBreakevenMove,
  projectOpenPositionCurrentMove,
  projectOpenPositionPnlMarkers,
  projectPositionStructureOverlay,
  terminalPathForOrder,
  OrdersPositionsWidgetModel,
  sortClosedPositions,
  sortOpenPositions,
  type ActivityOrderIdentity,
  type ClosedSort,
  type LifecycleBarrier,
  type LifecycleOrder,
  type OrdersPositionsState,
  type PositionSort,
  type OpenPositionPnlMarker,
  type PositionStructureOverlay,
} from '../models/OrdersPositionsWidgetModel';
import type { AutoTraderOutcome } from '../models/AutoTraderOutcomesModel';
import type { AutoTraderScoutPosition } from '../models/AutoTraderScoutModel';
import { TradeCandleInspector } from './TradeCandleInspector';

type Tab =
  | 'positions'
  | 'active'
  | 'protection'
  | 'history'
  | 'closed'
  | 'fills';
const viewTabs: Array<{ id: Tab; label: string }> = [
  { id: 'positions', label: 'Open' },
  { id: 'active', label: 'Orders' },
  { id: 'fills', label: 'Fills' },
  { id: 'closed', label: 'Closed' },
  { id: 'protection', label: 'Protection' },
];

const unavailable = '—';

function provenanceTimestamp(timestamp?: number): string {
  if (typeof timestamp !== 'number' || !Number.isFinite(timestamp))
    return 'unavailable';
  const date = new Date(timestamp);
  return Number.isNaN(date.valueOf()) ? 'unavailable' : date.toISOString();
}

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}
function value(value: unknown): string {
  return typeof value === 'string' && value.trim() ? value : unavailable;
}
function finite(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}
function signedTone(value: unknown): string {
  if (!finite(value) || value === 0) return 'operator-muted';
  return value > 0 ? 'operator-positive' : 'operator-negative';
}
function tradeDirectionOf(
  position: Pick<AutoTraderOutcome, 'direction' | 'side'>,
): 'Long' | 'Short' | null {
  const direction = position.direction.toLowerCase();
  if (['bullish', 'long', 'buy'].includes(direction)) return 'Long';
  if (['bearish', 'short', 'sell'].includes(direction)) return 'Short';
  const positionSide = position.side.toLowerCase();
  if (['buy', 'long', 'bullish'].includes(positionSide)) return 'Long';
  if (['sell', 'short', 'bearish'].includes(positionSide)) return 'Short';
  return null;
}
function number(value: unknown, digits = 3): string {
  return finite(value)
    ? new Intl.NumberFormat(undefined, {
        maximumFractionDigits: digits,
      }).format(value)
    : unavailable;
}
function money(value: unknown, currency = 'USD'): string {
  if (!finite(value)) return unavailable;
  if (currency !== 'USD') return `${number(value, 4)} ${currency}`;
  return new Intl.NumberFormat(undefined, {
    style: 'currency',
    currency,
    notation: Math.abs(value) >= 10_000 ? 'compact' : 'standard',
    minimumFractionDigits: 3,
    maximumFractionDigits: 3,
  }).format(value);
}
function signedMoney(value: unknown): string {
  return finite(value) ? `${value > 0 ? '+' : ''}${money(value)}` : unavailable;
}
function duration(from: unknown, to: number): string {
  if (!finite(from) || from <= 0 || from > to) return unavailable;
  const seconds = Math.floor((to - from) / 1_000);
  return seconds >= 3_600
    ? `${Math.floor(seconds / 3_600)}h ${Math.floor((seconds % 3_600) / 60)}m`
    : seconds >= 60
      ? `${Math.floor(seconds / 60)}m`
      : `${seconds}s`;
}
function elapsedDuration(milliseconds: unknown): string {
  return finite(milliseconds) && milliseconds >= 0
    ? duration(1, milliseconds + 1)
    : unavailable;
}
function underlyingQuantity(position: AutoTraderOutcome): string {
  const quantity =
    position.operationalPosition?.quantity ??
    position.remainingQuantity ??
    position.quantity;
  return finite(quantity) ? number(Math.abs(quantity), 6) : unavailable;
}
function stamp(value: unknown): string {
  return finite(value) && value > 0
    ? new Date(value).toLocaleString()
    : unavailable;
}
function operationalFooter(state: OrdersPositionsState): string {
  const summary = state.operationalSummary;
  const valuationState =
    summary === null
      ? 'unavailable'
      : summary.stale
        ? 'stale'
        : (summary.valuationStatus ?? 'status unavailable');
  const valuationReasons =
    valuationState === 'incomplete' && summary?.valuationReasons?.length
      ? `: ${summary.valuationReasons.join(', ')}`
      : '';
  const signalManagedCount = state.positions.filter(
    (position) => position.exitControlMode === 'signal_managed',
  ).length;
  const protectionNote = signalManagedCount
    ? `No hard barrier for ${signalManagedCount} signal-managed position${signalManagedCount === 1 ? '' : 's'}; other protection status is shown per position.`
    : 'Protection status is shown per position.';
  const historyNote = state.pmError ? ' PM history is incomplete.' : '';
  return `Paper execution · PM operational valuation ${valuationState}${valuationReasons}. ${protectionNote}${historyNote}`;
}
function identity(value: unknown): Record<string, unknown> | null {
  return record(value);
}
function profileId(position: AutoTraderOutcome): unknown {
  const lifecycle = identity(position.ledgerTrade?.lifecycle);
  return (
    position.entryProfileId ?? position.exitProfileId ?? lifecycle?.profile_id
  );
}

function entryMode(position: AutoTraderOutcome): string {
  const mode = position.entryPolicy ?? position.source;
  if (mode === 'strict') return 'Strict';
  if (mode === 'exploratory') return 'Explore';
  if (mode === 'scout') return 'Scout';
  return unavailable;
}

function directionSign(position: AutoTraderOutcome): number {
  const direction = `${position.direction} ${position.side}`.toLowerCase();
  return direction.includes('short') ||
    direction.includes('bear') ||
    direction.includes('sell')
    ? -1
    : 1;
}

function usesSignalManagedExits(position: AutoTraderOutcome): boolean {
  return (
    position.exitControlMode === 'signal_managed' ||
    (position.stopLossActive === false && position.takeProfitActive === false)
  );
}

function PositionNetPnlBar({
  markers,
  currentValue,
  currentToneValue,
  min,
  max,
  currentLabel,
  breakevenAt,
  breakevenLabel,
}: {
  markers: readonly OpenPositionPnlMarker[];
  currentValue?: number;
  currentToneValue?: number;
  min: number;
  max: number;
  currentLabel: string;
  breakevenAt?: number;
  breakevenLabel: string;
}) {
  const position = (value: number) =>
    `${Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100))}%`;
  const toneValue = currentToneValue ?? currentValue;
  const markerColor = (kind: OpenPositionPnlMarker['kind']) =>
    kind === 'stop'
      ? 'var(--coral)'
      : kind === 'target'
        ? 'var(--green)'
        : kind === 'dynamic'
          ? 'var(--amber)'
          : kind === 'entry'
            ? 'var(--ink)'
            : kind === 'current'
              ? 'var(--ink)'
              : 'var(--ink)';
  return (
    <div className="operator-net-pnl" aria-label={currentLabel}>
      <div className="operator-net-pnl__labels">
        <span
          style={{
            color:
              currentValue === undefined
                ? 'var(--amber)'
                : toneValue !== undefined && toneValue >= 0
                  ? 'var(--green)'
                  : 'var(--coral)',
          }}
        >
          {currentLabel}
        </span>
        <span className="operator-net-pnl__breakeven-label">
          {finite(breakevenAt) && (
            <i
              className="operator-net-pnl__breakeven-dot"
              aria-hidden="true"
              style={{
                display: 'inline-block',
                width: 6,
                height: 6,
                marginRight: 4,
                backgroundColor: 'var(--ink)',
                borderRadius: '50%',
              }}
            />
          )}
          {breakevenLabel}
        </span>
      </div>
      <div
        className="operator-net-pnl__track"
        role="img"
        aria-label={
          markers
            .map(
              (marker) =>
                `${marker.label} ${marker.value.toFixed(2)}%${marker.detail ? ` (${marker.detail})` : ''}`,
            )
            .join(', ') || 'No sourced protection markers'
        }
        style={{
          position: 'relative',
          height: 8,
          margin: '4px 3px',
          background: 'var(--surface)',
          borderRadius: 8,
        }}
      >
        {finite(currentValue) && (
          <i
            className={`operator-net-pnl__fill ${(toneValue ?? 0) >= 0 ? 'is-positive' : 'is-negative'}`}
            style={{
              left: position(Math.min(0, currentValue)),
              width: `${Math.abs(currentValue / (max - min)) * 100}%`,
              position: 'absolute',
              top: 0,
              height: '100%',
              borderRadius: 8,
              backgroundColor:
                (toneValue ?? 0) >= 0 ? 'var(--green)' : 'var(--coral)',
              opacity: 0.9,
              zIndex: 0,
            }}
            aria-hidden="true"
          />
        )}
        {finite(breakevenAt) && (
          <i
            className="operator-net-pnl__breakeven"
            style={{
              left: position(breakevenAt),
              position: 'absolute',
              top: -3,
              width: 2,
              height: 14,
              backgroundColor: 'var(--ink)',
              zIndex: 2,
            }}
            title="Net breakeven"
          />
        )}
        {markers.map((marker) => (
          <i
            key={`${marker.kind}:${marker.label}`}
            className={`operator-net-pnl__marker is-${marker.kind}`}
            style={{
              left: position(marker.value),
              position: 'absolute',
              top: -3,
              width:
                marker.kind === 'entry' ? 3 : marker.kind === 'current' ? 1 : 2,
              height: 14,
              backgroundColor: markerColor(marker.kind),
              zIndex: marker.kind === 'current' ? 3 : 2,
            }}
            title={
              marker.kind === 'entry'
                ? 'Entry price (0.00%)'
                : (marker.tooltip ??
                  `${marker.label} entry-price move ${marker.value >= 0 ? '+' : ''}${marker.value.toFixed(2)}%${marker.detail ? ` · ${marker.detail}` : ''}`)
            }
          />
        ))}
      </div>
      <div className="operator-net-pnl__legend">
        {markers.map((marker) => (
          <span
            key={`${marker.kind}:${marker.label}`}
            className={`is-${marker.kind}`}
            style={
              marker.kind === 'entry'
                ? { color: 'var(--ink)', fontWeight: 700 }
                : marker.kind === 'current'
                  ? { color: 'var(--ink)' }
                  : undefined
            }
          >
            <i style={{ backgroundColor: markerColor(marker.kind) }} />
            {marker.kind === 'entry'
              ? marker.label
              : `${marker.label} ${marker.value >= 0 ? '+' : ''}${marker.value.toFixed(2)}%${marker.detail ? ` · ${marker.detail}` : ''}`}
          </span>
        ))}
      </div>
    </div>
  );
}

function netBar(position: AutoTraderOutcome, stale = false) {
  const operational = position.operationalPosition;
  const returnPercent = operational?.net_edge_vs_breakeven_percent;
  const currentMove = projectOpenPositionCurrentMove(position);
  const breakevenMove = projectOpenPositionBreakevenMove(position);
  const markers = [
    { label: 'Entry', value: 0, kind: 'entry' as const },
    ...(finite(currentMove)
      ? [{ label: 'Current', value: currentMove, kind: 'current' as const }]
      : []),
    ...projectOpenPositionPnlMarkers(position),
  ];
  const maxAbs =
    Math.max(1, ...markers.map((marker) => Math.abs(marker.value))) * 1.15;
  const stop = markers.find((marker) => marker.kind === 'stop');
  const target = markers.find((marker) => marker.kind === 'target');
  const riskReward =
    stop && target && stop.value < 0 && target.value > 0
      ? `1:${number(target.value / Math.abs(stop.value), 2)}`
      : unavailable;
  const mark = operational?.executable_mark;
  const markLabel = finite(mark)
    ? `Executable ${operational?.executable_close_side ?? 'close'} ${number(mark, 6)} ${operational?.quote_currency ?? position.pnlQuoteCurrency}`
    : finite(operational?.observed_mark_price)
      ? `Observed mark ${number(operational.observed_mark_price, 6)} ${operational?.quote_currency ?? position.pnlQuoteCurrency} · not verified executable`
      : operational
        ? 'Executable mark unavailable'
        : 'No exact PM identity linked';
  const currentLabel = finite(returnPercent)
    ? `Close now ${returnPercent >= 0 ? '+' : ''}${number(returnPercent, 3)}% · ${signedMoney(operational?.net_unrealized_usd)}`
    : `${markLabel} · net return unavailable`;
  return (
    <div className="orders-position-net-bar">
      <div
        className="orders-position-risk-reward"
        aria-label={`Risk reward ${riskReward}`}
      >
        <span>Risk:Reward</span>
        <strong>{riskReward}</strong>
      </div>
      <PositionNetPnlBar
        min={-maxAbs}
        max={maxAbs}
        currentValue={finite(currentMove) ? currentMove : undefined}
        currentToneValue={finite(returnPercent) ? returnPercent : undefined}
        currentLabel={stale ? `${currentLabel} · stale snapshot` : currentLabel}
        breakevenAt={projectOpenPositionBreakevenMove(position)}
        breakevenLabel={
          finite(operational?.breakeven_price)
            ? `Break-even ${number(operational.breakeven_price, 6)} ${operational?.quote_currency ?? position.pnlQuoteCurrency}${finite(breakevenMove) ? ` · ${breakevenMove >= 0 ? '+' : ''}${breakevenMove.toFixed(2)}% from entry` : ''}`
            : 'Break-even price unavailable'
        }
        markers={[...markers]}
      />
    </div>
  );
}

function OpenRowDetails({
  position,
  state,
  nowMs,
}: {
  position: AutoTraderOutcome;
  state: OrdersPositionsState;
  nowMs: number;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const barriers = barriersForPosition(
    position,
    state.history.activeBarrierOrders,
    state.activityOrders,
  );
  const lifecycle = identity(position.ledgerTrade?.lifecycle);
  const provenance = position.exitParameterProvenance;
  const protection = position.currentPmBarrier;
  const operational = position.operationalPosition;
  const signalManagedExits = usesSignalManagedExits(position);
  const tradeDirection = tradeDirectionOf(position) ?? 'Direction unavailable';
  return (
    <div className="position-details-control">
      <button
        type="button"
        className="position-details-trigger"
        aria-haspopup="dialog"
        onClick={() => {
          setDialogOpen(true);
          dialogRef.current?.showModal();
        }}
      >
        View details
      </button>
      <dialog
        ref={dialogRef}
        className="position-details-dialog"
        aria-labelledby={`open-position-title-${position.rowId}`}
        onClose={() => setDialogOpen(false)}
      >
        <header className="position-details-header">
          <div>
            <h2 id={`open-position-title-${position.rowId}`}>
              {position.symbol} open position
              <span
                className="position-direction"
                aria-label={`Trade direction: ${tradeDirection}`}
              >
                {tradeDirection === 'Long'
                  ? '↑ LONG'
                  : tradeDirection === 'Short'
                    ? '↓ SHORT'
                    : tradeDirection}
              </span>
            </h2>
            <p>
              {position.strategy} · opened {stamp(position.openedAt)} · held{' '}
              {duration(position.openedAt, nowMs)}
            </p>
          </div>
          <form method="dialog">
            <button type="submit" aria-label="Close position details">
              ×
            </button>
          </form>
        </header>
        <dl className="operator-details-grid position-details-grid position-details-summary">
          <div>
            <dt>Symbol / strategy</dt>
            <dd>
              {position.symbol} / {position.strategy}
            </dd>
          </div>
          <div>
            <dt>Entry / quantity</dt>
            <dd>
              {number(position.entryPrice, 6)} /{' '}
              {number(position.remainingQuantity ?? position.quantity, 6)}{' '}
              {value(position.pnlQuoteCurrency)}
            </dd>
          </div>
          <div>
            <dt>
              {signalManagedExits
                ? 'Active stop / target'
                : 'Effective stop / target'}
            </dt>
            <dd>
              {signalManagedExits
                ? 'Signal-managed exits'
                : `${finite(position.currentEffectiveStopLossPercent) ? `${number(position.currentEffectiveStopLossPercent, 3)}%` : unavailable} / ${finite(position.currentEffectiveTakeProfitPercent) ? `${number(position.currentEffectiveTakeProfitPercent, 3)}%` : unavailable}`}
            </dd>
          </div>
          <div>
            <dt>Unrealised net</dt>
            <dd>
              {finite(operational?.net_unrealized_quote)
                ? money(
                    operational.net_unrealized_quote,
                    operational.quote_currency ?? position.pnlQuoteCurrency,
                  )
                : unavailable}{' '}
              ({money(operational?.net_unrealized_usd)})
            </dd>
          </div>
          <div>
            <dt>Holding duration</dt>
            <dd>{duration(position.openedAt, nowMs)}</dd>
          </div>
        </dl>
        {dialogOpen && (
          <>
            <div className="position-excursion-path-cell position-details-path">
              <dt>
                Entry through current · exchange candles and excursion markers
              </dt>
              <dd>
                <TradeCandleInspector
                  initialView="combined"
                  outcome={{
                    rowId: position.rowId,
                    tradeId: position.tradeId,
                    symbol: position.symbol,
                    openedAt: position.openedAt,
                    entryPrice: position.entryPrice,
                    originalMfeAtMs:
                      position.lifetimeExcursionEvidence?.grossMfeAtMs,
                    originalMaeAtMs:
                      position.lifetimeExcursionEvidence?.grossMaeAtMs,
                    originalMfePercent: position.grossMfePercent,
                    originalMaePercent: position.grossMaePercent,
                    originalMfePrice:
                      position.grossMfePercent == null
                        ? undefined
                        : position.entryPrice *
                          (1 +
                            (position.grossMfePercent / 100) *
                              (tradeDirectionOf(position) === 'Long' ? 1 : -1)),
                    originalMaePrice:
                      position.grossMaePercent == null
                        ? undefined
                        : position.entryPrice *
                          (1 +
                            (position.grossMaePercent / 100) *
                              (tradeDirectionOf(position) === 'Long' ? 1 : -1)),
                  }}
                />
              </dd>
            </div>
          </>
        )}
        <details className="position-more-details">
          <summary>More position details</summary>
          <dl className="operator-details-grid position-details-grid">
            <div>
              <dt>Symbol / strategy</dt>
              <dd>
                {position.symbol} / {position.strategy}
              </dd>
            </div>
            <div>
              <dt>Profile / version / selection</dt>
              <dd>
                {value(profileId(position))} /{' '}
                {value(
                  position.entryProfileVersion ?? position.exitProfileVersion,
                )}{' '}
                / {position.entryPolicy ?? value(position.source)}
              </dd>
            </div>
            <div>
              <dt>Selected stop / target</dt>
              <dd>
                {signalManagedExits
                  ? 'Inactive · signal-managed exit contract'
                  : finite(position.selectedStopLossPercent)
                    ? `${number(position.selectedStopLossPercent, 3)}% · ${value(position.selectedStopLossSource)}`
                    : unavailable}{' '}
                /{' '}
                {signalManagedExits
                  ? 'Inactive · signal-managed exit contract'
                  : finite(position.selectedTakeProfitPercent)
                    ? `${number(position.selectedTakeProfitPercent, 3)}% · ${value(position.selectedTakeProfitSource)}`
                    : unavailable}
              </dd>
            </div>
            <div>
              <dt>
                {signalManagedExits
                  ? 'Active stop / target'
                  : 'Effective stop / target'}
              </dt>
              <dd>
                {signalManagedExits
                  ? 'None · signal-managed exit contract'
                  : `${
                      finite(position.currentEffectiveStopLossPercent)
                        ? `${number(position.currentEffectiveStopLossPercent, 3)}%`
                        : unavailable
                    } / ${
                      finite(position.currentEffectiveTakeProfitPercent)
                        ? `${number(position.currentEffectiveTakeProfitPercent, 3)}%`
                        : unavailable
                    }`}
              </dd>
            </div>
            {signalManagedExits && (
              <div>
                <dt>Configured fallback stop / target · inactive</dt>
                <dd>
                  {finite(position.fallbackStopLossPercent)
                    ? `${number(position.fallbackStopLossPercent, 3)}% · inactive fallback`
                    : 'Unavailable'}{' '}
                  /{' '}
                  {finite(position.fallbackTakeProfitPercent)
                    ? `${number(position.fallbackTakeProfitPercent, 3)}% · inactive fallback`
                    : 'Unavailable'}
                </dd>
              </div>
            )}
            <div>
              <dt>Profit protection net activation</dt>
              <dd>
                {provenance?.profit_protection
                  ? `${number(provenance.profit_protection.activation_percent, 3)}% net activation · ${number(provenance.profit_protection.giveback_percent, 3)}% giveback · ${number(provenance.profit_protection.minimum_lock_percent, 3)}% minimum net lock · ${value(provenance.profit_protection.source)}`
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Durable barrier</dt>
              <dd>
                {protection?.id
                  ? `${value(protection.id)} · ${value(protection.status)} · trigger ${number(protection.trigger_price, 6)}`
                  : barriers.length
                    ? barriers
                        .map(
                          (barrier) =>
                            `${value(barrier.id)} · ${value(barrier.status)}`,
                        )
                        .join(', ')
                    : signalManagedExits
                      ? 'Not applicable · signal-managed exit contract'
                      : 'No stable-linked barrier record'}
              </dd>
            </div>
            <div>
              <dt>Protection adjustments</dt>
              <dd>
                {protection?.trigger_adjustments?.length
                  ? protection.trigger_adjustments
                      .map(
                        (row) =>
                          `${value(row.reason)} ${number(row.expected_trigger_price, 6)} → ${number(row.new_trigger_price, 6)} · ${stamp(row.adjusted_at_ms)}`,
                      )
                      .join('; ')
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Decision / opportunity / episode / trade</dt>
              <dd>
                <details className="orders-position-id-details">
                  <summary>IDs…</summary>
                  <span
                    title={[
                      position.decisionId,
                      position.opportunityId ?? lifecycle?.opportunity_id,
                      position.episodeId ?? lifecycle?.episode_id,
                      position.tradeId ?? lifecycle?.trade_id,
                      operational?.position_identity,
                    ]
                      .filter(Boolean)
                      .join('\n')}
                  >
                    {[
                      position.decisionId,
                      position.opportunityId ?? lifecycle?.opportunity_id,
                      position.episodeId ?? lifecycle?.episode_id,
                      position.tradeId ?? lifecycle?.trade_id,
                      operational?.position_identity,
                    ]
                      .filter(
                        (id): id is string =>
                          typeof id === 'string' && id.length > 0,
                      )
                      .map((id) => id.slice(0, 10) + '…')
                      .join(' · ') || unavailable}
                  </span>
                  <button
                    type="button"
                    aria-label="Copy full position IDs"
                    title="Copy full IDs"
                    onClick={() => {
                      const ids = [
                        position.decisionId,
                        position.opportunityId ?? lifecycle?.opportunity_id,
                        position.episodeId ?? lifecycle?.episode_id,
                        position.tradeId ?? lifecycle?.trade_id,
                        operational?.position_identity,
                      ].filter(
                        (id): id is string =>
                          typeof id === 'string' && id.length > 0,
                      );
                      void navigator.clipboard?.writeText(ids.join('\n'));
                    }}
                  >
                    Copy
                  </button>
                </details>
              </dd>
            </div>
            <div>
              <dt>Operational position identity</dt>
              <dd>
                {typeof operational?.position_identity === 'string'
                  ? `${operational.position_identity.slice(0, 12)}…`
                  : unavailable}{' '}
                {operational
                  ? `${state.operationalSummary?.stale ? 'Stale · ' : ''}Captured ${stamp(state.operationalSummary?.capturedAtMs)}`
                  : 'No exact Position Management trade identity linked; symbol-only match withheld'}
              </dd>
            </div>
            <div>
              <dt>Entry notional</dt>
              <dd>
                {finite(operational?.entry_value_usd)
                  ? money(operational.entry_value_usd)
                  : finite(operational?.entry_value_quote)
                    ? money(
                        operational.entry_value_quote,
                        operational.quote_currency ?? position.pnlQuoteCurrency,
                      )
                    : money(position.entryNotionalUsd)}
              </dd>
            </div>
            <div>
              <dt>Mark price</dt>
              <dd>
                {finite(operational?.executable_mark)
                  ? `${value(operational.executable_close_side)} ${number(operational.executable_mark, 6)} ${value(operational.quote_currency)} · ${number(operational.mark_age_ms, 0)} ms old · ${value(operational.mark_source_record_id)}`
                  : finite(operational?.observed_mark_price)
                    ? `${number(operational.observed_mark_price, 6)} ${value(operational.quote_currency)} · observed, not verified executable · ${number(operational.mark_age_ms, 0)} ms old`
                    : unavailable}
              </dd>
            </div>
            <div>
              <dt>Gross / net unrealised</dt>
              <dd>
                {finite(operational?.gross_unrealized_quote)
                  ? money(
                      operational.gross_unrealized_quote,
                      operational.quote_currency ?? position.pnlQuoteCurrency,
                    )
                  : unavailable}{' '}
                /{' '}
                {finite(operational?.net_unrealized_quote)
                  ? money(
                      operational.net_unrealized_quote,
                      operational.quote_currency ?? position.pnlQuoteCurrency,
                    )
                  : unavailable}{' '}
                ({money(operational?.net_unrealized_usd)})
              </dd>
            </div>
            <div>
              <dt>Signed / gross exposure</dt>
              <dd>
                {finite(operational?.signed_exposure_usd)
                  ? money(operational.signed_exposure_usd)
                  : unavailable}{' '}
                /{' '}
                {finite(operational?.gross_exposure_usd)
                  ? money(operational.gross_exposure_usd)
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Valuation evidence</dt>
              <dd>
                {value(operational?.valuation_status)} ·{' '}
                {operational?.valuation_reasons?.join(', ') ||
                  value(operational?.net_pnl_cost_scope)}
              </dd>
            </div>
            <div>
              <dt>Executable source</dt>
              <dd>
                {value(operational?.mark_source_system)} /{' '}
                {value(operational?.mark_source_epoch)} /{' '}
                {number(operational?.mark_source_cursor, 0)} /{' '}
                {value(operational?.mark_source_record_id)} ·{' '}
                {stamp(operational?.mark_updated_at_ms)}
              </dd>
            </div>
            <div>
              <dt>Quote FX evidence</dt>
              <dd>
                {number(operational?.quote_fx_rate, 8)} ·{' '}
                {stamp(operational?.quote_fx_updated_at_ms)} ·{' '}
                {value(operational?.quote_fx_source_record_id)}
              </dd>
            </div>
            <div>
              <dt>Net P&amp;L cost scope</dt>
              <dd>{value(operational?.net_pnl_cost_scope)}</dd>
            </div>
            <div>
              <dt>Fee evidence</dt>
              <dd>
                {number(operational?.entry_fees_quote, 6)}{' '}
                {value(operational?.quote_currency)} entry fees · close rate{' '}
                {number(operational?.projected_exit_fee_rate, 6)} ·{' '}
                {value(operational?.fee_schedule_status)} ·{' '}
                {number(operational?.known_fee_fills, 0)} known /{' '}
                {number(operational?.unknown_fee_fills, 0)} unknown fills
              </dd>
            </div>
            <div>
              <dt>Exit fee schedule evidence</dt>
              <dd>
                {value(operational?.exit_fee_schedule_id)} v
                {value(operational?.exit_fee_schedule_version)} · ledger{' '}
                {value(operational?.exit_fee_schedule_ledger_epoch)} through{' '}
                {number(
                  operational?.exit_fee_schedule_ledger_high_water_cursor,
                  0,
                )}{' '}
                · {value(operational?.exit_fee_schedule_source_epoch)} /{' '}
                {number(operational?.exit_fee_schedule_source_cursor, 0)} /{' '}
                {value(operational?.exit_fee_schedule_source_record_id)} ·{' '}
                {stamp(operational?.exit_fee_schedule_source_timestamp_ms)}
              </dd>
            </div>
            <div>
              <dt>Protection exception</dt>
              <dd>
                {operational?.protection_exception === true
                  ? `Exception · ${
                      operational.protection_status
                        ? value(operational.protection_status)
                        : 'Status unavailable'
                    }`
                  : signalManagedExits
                    ? 'Signal managed · no hard barrier'
                    : operational?.protection_exception === false
                      ? operational.protection_status
                        ? `No exception · ${value(operational.protection_status)}`
                        : 'No exception · protection status unavailable'
                      : operational === undefined
                        ? unavailable
                        : `Unknown · ${
                            operational.protection_status
                              ? value(operational.protection_status)
                              : 'protection status unavailable'
                          }`}
              </dd>
            </div>
            <div>
              <dt>Protection orders</dt>
              <dd>
                {operational?.protection_orders?.length
                  ? operational.protection_orders
                      .map(
                        (order) =>
                          `${value(order.id)} · ${value(order.order_kind)} · ${value(order.status)}${order.error ? ` · ${order.error}` : ''}`,
                      )
                      .join('; ')
                  : signalManagedExits
                    ? 'No hard barrier configured · signal-managed exits'
                    : value(operational?.protection_status)}
              </dd>
            </div>
            <div>
              <dt>Entry fees / initial risk</dt>
              <dd>
                {finite(position.entryFees)
                  ? money(position.entryFees, position.pnlQuoteCurrency)
                  : unavailable}{' '}
                /{' '}
                {position.initialRiskEvidence?.eligibleForRMultiple &&
                finite(position.initialRiskEvidence.quoteAmount)
                  ? `${money(position.initialRiskEvidence.quoteAmount, position.initialRiskEvidence.quoteCurrency ?? position.pnlQuoteCurrency)} · eligible`
                  : value(position.initialRiskEvidence?.eligibilityStatus)}
              </dd>
            </div>
            <div>
              <dt>Holding duration</dt>
              <dd>{duration(position.openedAt, nowMs)}</dd>
            </div>
            <div>
              <dt>Entry / quantity / quote</dt>
              <dd>
                {number(position.entryPrice, 6)} /{' '}
                {number(position.remainingQuantity ?? position.quantity, 6)} /{' '}
                {value(position.pnlQuoteCurrency)}
              </dd>
            </div>
            <div>
              <dt>Entry timestamp / execution mode</dt>
              <dd>
                {stamp(position.openedAt)} / {value(position.executionMode)}
              </dd>
            </div>
            <div>
              <dt>Technical IDs</dt>
              <dd>
                <details className="operator-row-details">
                  <summary>Expand / copy</summary>
                  <div className="orders-positions-ids">
                    <code>Position {position.rowId}</code>
                    <code>Decision {position.decisionId}</code>
                    {position.tradeId && <code>Trade {position.tradeId}</code>}
                    {position.opportunityId && (
                      <code>Opportunity {position.opportunityId}</code>
                    )}
                    {position.episodeId && (
                      <code>Episode {position.episodeId}</code>
                    )}
                  </div>
                </details>
              </dd>
            </div>
          </dl>
        </details>
        {position.exitControlMode === 'signal_managed' && (
          <p className="position-details-note">
            Signal-managed exits · no hard downside stop is active. Downside
            mitigation depends on AutoTrader availability during outages, and
            displayed fallback percentages are not active barriers.
          </p>
        )}
      </dialog>
    </div>
  );
}

function OpenPositionsTable({
  rows,
  state,
  nowMs,
  onSort,
}: {
  rows: AutoTraderOutcome[];
  state: OrdersPositionsState;
  nowMs: number;
  onSort?: (key: PositionSort['key']) => void;
}) {
  const sort = state.openSort ?? {
    key: 'symbol' as const,
    direction: 'asc' as const,
  };
  return (
    <CompactTable label="Open positions">
      <thead>
        <tr>
          <th
            scope="col"
            aria-sort={
              sort.key === 'symbol' || sort.key === 'strategy'
                ? sort.direction === 'asc'
                  ? 'ascending'
                  : 'descending'
                : 'none'
            }
          >
            <button
              type="button"
              className="operator-sort-button"
              onClick={() => onSort?.('symbol')}
            >
              Symbol
            </button>
            <span className="operator-muted"> / </span>
            <button
              type="button"
              className="operator-sort-button"
              onClick={() => onSort?.('strategy')}
            >
              Strategy
            </button>
            {sort.key === 'symbol' || sort.key === 'strategy' ? (
              <span aria-hidden="true">
                {sort.direction === 'asc' ? ' ↑' : ' ↓'}
              </span>
            ) : null}
          </th>
          <SortableHeader
            label="Side"
            active={sort.key === 'side'}
            direction={sort.direction}
            onSort={() => onSort?.('side')}
          />
          <SortableHeader
            label="Entry value"
            active={sort.key === 'notional'}
            direction={sort.direction}
            onSort={() => onSort?.('notional')}
          />
          <SortableHeader
            label="Held"
            active={sort.key === 'holding'}
            direction={sort.direction}
            onSort={() => onSort?.('holding')}
          />
          <th scope="col">Close now / protection</th>
          <th scope="col">Mode</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((position) => (
          <tr key={position.rowId}>
            <td>
              <strong title={position.symbol}>{position.symbol}</strong>
              <br />
              <span
                className="operator-muted open-position-strategy"
                title={position.strategy}
              >
                {position.strategy}
              </span>
              <OpenRowDetails position={position} state={state} nowMs={nowMs} />
            </td>
            <td
              className={
                directionSign(position) > 0
                  ? 'operator-positive'
                  : 'operator-negative'
              }
            >
              {position.direction === 'bullish'
                ? 'Long'
                : position.direction === 'bearish'
                  ? 'Short'
                  : value(position.direction)}
            </td>
            <td>
              {finite(position.operationalPosition?.entry_value_usd) ? (
                <>
                  {money(position.operationalPosition.entry_value_usd)}
                  <small> entry notional</small>
                  <br />
                  <small>
                    {underlyingQuantity(position)}{' '}
                    {position.symbol.split(/[-/]/)[0]}
                  </small>
                </>
              ) : finite(position.operationalPosition?.entry_value_quote) ? (
                <>
                  {money(
                    position.operationalPosition.entry_value_quote,
                    position.operationalPosition.quote_currency ??
                      position.pnlQuoteCurrency,
                  )}
                  <small> entry notional</small>
                  <br />
                  <small>
                    {underlyingQuantity(position)}{' '}
                    {position.symbol.split(/[-/]/)[0]}
                  </small>
                </>
              ) : finite(position.entryNotionalUsd) ? (
                <>
                  {money(position.entryNotionalUsd)}
                  <small> entry notional</small>
                  <br />
                  <small>
                    {underlyingQuantity(position)}{' '}
                    {position.symbol.split(/[-/]/)[0]}
                  </small>
                </>
              ) : (
                unavailable
              )}
            </td>
            <td>{duration(position.openedAt, nowMs)}</td>
            <td>{netBar(position, state.operationalSummary?.stale)}</td>
            <td>{entryMode(position)}</td>
          </tr>
        ))}
      </tbody>
    </CompactTable>
  );
}

function ClosedRowDetails({
  position,
}: {
  position: OrdersPositionsState['closedPositions'][number];
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const lifecycle = identity(position.ledgerTrade?.lifecycle);
  const risk = position.initialRiskEvidence;
  const extended = position.extendedObservation;
  const tradeDirection = tradeDirectionOf(position) ?? 'Direction unavailable';
  const direction = tradeDirection === 'Long' ? 1 : -1;
  const excursionPrice = (percent: number | null | undefined) =>
    finite(percent) && finite(position.entryPrice)
      ? position.entryPrice * (1 + (percent / 100) * direction)
      : undefined;
  const identifiers = [
    { label: 'Trade ID', value: position.tradeId ?? lifecycle?.trade_id },
    { label: 'Decision ID', value: position.decisionId },
    {
      label: 'Opportunity ID',
      value: position.opportunityId ?? lifecycle?.opportunity_id,
    },
    { label: 'Episode ID', value: position.episodeId ?? lifecycle?.episode_id },
  ].filter(
    (entry): entry is { label: string; value: string } =>
      typeof entry.value === 'string' && entry.value.length > 0,
  );
  return (
    <div className="position-details-control">
      <button
        type="button"
        className="position-details-trigger"
        aria-haspopup="dialog"
        onClick={() => {
          setDialogOpen(true);
          dialogRef.current?.showModal();
        }}
      >
        View details
      </button>
      <dialog
        ref={dialogRef}
        className="position-details-dialog"
        aria-labelledby={`closed-position-title-${position.rowId}`}
        onClose={() => setDialogOpen(false)}
      >
        <header className="position-details-header">
          <div>
            <h2 id={`closed-position-title-${position.rowId}`}>
              {position.symbol} closed position
              <span
                className="position-direction"
                aria-label={`Trade direction: ${tradeDirection}`}
              >
                {tradeDirection === 'Long'
                  ? '↑ LONG'
                  : tradeDirection === 'Short'
                    ? '↓ SHORT'
                    : tradeDirection}
              </span>
            </h2>
            <p>
              {position.strategy} · closed {stamp(position.closedAt)}
            </p>
          </div>
          <form method="dialog">
            <button type="submit" aria-label="Close position details">
              ×
            </button>
          </form>
        </header>
        <dl className="operator-details-grid position-details-grid position-details-summary">
          <div>
            <dt>Symbol / strategy</dt>
            <dd>
              {position.symbol} / {position.strategy}
            </dd>
          </div>
          <div>
            <dt>Side</dt>
            <dd>{tradeDirection}</dd>
          </div>
          <div>
            <dt>Entry / exit</dt>
            <dd>
              {number(position.entryPrice, 6)} /{' '}
              {number(position.exitExecutionPrice, 6)}
            </dd>
          </div>
          <div>
            <dt>Net P&amp;L</dt>
            <dd>{money(position.pnl, position.pnlQuoteCurrency)}</dd>
          </div>
          <div>
            <dt>Closed</dt>
            <dd>{stamp(position.closedAt)}</dd>
          </div>
        </dl>
        {position.closedAt && (
          <div className="position-excursion-path-cell position-details-path">
            <dt>Entry through exit and extended path</dt>
            <dd>
              <TradeCandleInspector
                initialView="combined"
                sourceLabel="Trade excursion"
                outcome={{
                  rowId: position.rowId,
                  tradeId: position.tradeId,
                  symbol: position.symbol,
                  openedAt: position.openedAt,
                  closedAt: position.closedAt,
                  observationEndAt: position.extendedObservedAtMs,
                  entryPrice: position.entryPrice,
                  exitPrice: position.exitExecutionPrice,
                  originalMfeAtMs:
                    position.lifetimeExcursionEvidence?.grossMfeAtMs,
                  originalMaeAtMs:
                    position.lifetimeExcursionEvidence?.grossMaeAtMs,
                  extendedMfeAtMs: position.extendedMfeAtMs,
                  extendedMaeAtMs: position.extendedMaeAtMs,
                  originalMfePercent: position.grossMfePercent,
                  originalMaePercent: position.grossMaePercent,
                  extendedMfePercent: position.extendedGrossMfePercent,
                  extendedMaePercent: position.extendedGrossMaePercent,
                  originalMfePrice: excursionPrice(position.grossMfePercent),
                  originalMaePrice: excursionPrice(position.grossMaePercent),
                  extendedMfePrice: excursionPrice(
                    position.extendedGrossMfePercent,
                  ),
                  extendedMaePrice: excursionPrice(
                    position.extendedGrossMaePercent,
                  ),
                  evidenceStatusLabel: position.extendedObservation
                    ? `${position.extendedObservation.status}${position.extendedObservation.missingReasons.length ? ` · ${position.extendedObservation.missingReasons.join(', ')}` : ''}`
                    : 'unavailable',
                }}
              />
            </dd>
          </div>
        )}
        <ClosedTradeStructureEvidence
          overlay={projectPositionStructureOverlay(position)}
        />
        {dialogOpen && <TradeCandleInspector outcome={position} />}
        <details className="position-more-details">
          <summary>More closed trade details</summary>
          <dl className="operator-details-grid position-details-grid">
            <div className="closed-position-identifiers-card">
              <dt>Trade identifiers</dt>
              <dd>
                {identifiers.length ? (
                  <details className="closed-position-identifiers">
                    <summary>Show {identifiers.length} full IDs</summary>
                    <dl>
                      {identifiers.map(({ label, value: id }) => (
                        <div key={label}>
                          <dt>{label}</dt>
                          <dd>
                            <code>{id}</code>
                          </dd>
                        </div>
                      ))}
                    </dl>
                  </details>
                ) : (
                  unavailable
                )}
              </dd>
            </div>
            <div>
              <dt>Profile / version / mode</dt>
              <dd>
                {value(lifecycle?.profile_id ?? position.entryProfileId)} /{' '}
                {finite(
                  lifecycle?.profile_version ?? position.entryProfileVersion,
                )
                  ? number(
                      lifecycle?.profile_version ??
                        position.entryProfileVersion,
                      0,
                    )
                  : unavailable}{' '}
                /{' '}
                {value(
                  lifecycle?.execution_mode ??
                    position.executionMode ??
                    lifecycle?.entry_policy ??
                    position.entryPolicy ??
                    position.source,
                )}
              </dd>
            </div>
            <div>
              <dt>Entry / exit</dt>
              <dd>
                {number(position.entryPrice, 6)} /{' '}
                {number(position.exitExecutionPrice, 6)}
              </dd>
            </div>
            <div>
              <dt>Opened / closed</dt>
              <dd>
                {stamp(position.openedAt)} / {stamp(position.closedAt)}
              </dd>
            </div>
            <div>
              <dt>Entry notional / quote USD rate</dt>
              <dd>
                {finite(position.entryNotionalUsd)
                  ? money(position.entryNotionalUsd, 'USD')
                  : unavailable}{' '}
                /{' '}
                {finite(position.quoteUsdRate)
                  ? number(position.quoteUsdRate, 6)
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Reported P&amp;L / fees</dt>
              <dd>
                {money(position.pnl, position.pnlQuoteCurrency)} /{' '}
                {finite(position.totalFees)
                  ? `${number(position.totalFees, 6)} ${position.pnlQuoteCurrency}`
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>USD P&amp;L / fees</dt>
              <dd>
                {finite(position.netPnlUsd)
                  ? money(position.netPnlUsd, 'USD')
                  : unavailable}{' '}
                /{' '}
                {finite(position.feesUsd)
                  ? money(position.feesUsd, 'USD')
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Entry order / exit reason</dt>
              <dd>
                {value(
                  position.entryOrderTypes?.join(', ') ??
                    position.entryOrderType,
                )}
                {' / '}
                {value(position.exitReason)}
              </dd>
            </div>
            <div>
              <dt>Independent reconciliation</dt>
              <dd>
                {position.independentReconciliation
                  ? `${value(position.independentReconciliation.status)}${position.independentReconciliation.source ? ` · ${position.independentReconciliation.source}` : ''}`
                  : 'Not included in the exit audit'}
              </dd>
            </div>
            <div>
              <dt>Net return</dt>
              <dd>
                {finite(position.realizedNetReturnPercent)
                  ? `${number(position.realizedNetReturnPercent, 4)}% · exit audit`
                  : 'Not reported by the exit audit'}
              </dd>
            </div>
            <div>
              <dt>Realised R multiple</dt>
              <dd>
                {finite(position.realizedRMultiple)
                  ? `${number(position.realizedRMultiple, 4)}R`
                  : value(risk?.eligibilityStatus)}
              </dd>
            </div>
            <div>
              <dt>Initial risk</dt>
              <dd>
                {finite(risk?.quoteAmount)
                  ? `${money(risk.quoteAmount, risk.quoteCurrency ?? position.pnlQuoteCurrency)} · ${value(risk.eligibilityStatus)}`
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Learning eligibility</dt>
              <dd>Eligibility is not exposed by the activity response</dd>
            </div>
            <div>
              <dt>Executable path evidence / fills</dt>
              <dd>
                {position.executablePricePathEvidence?.complete
                  ? `${position.executablePricePathEvidence.retainedSampleCount} / ${position.executablePricePathEvidence.totalSampleCount} complete samples`
                  : position.executablePricePathEvidence
                    ? `${position.executablePricePathEvidence.retainedSampleCount} / ${position.executablePricePathEvidence.totalSampleCount} samples · incomplete`
                    : 'Unavailable'}{' '}
                · {position.fillDetails.length} fills
                {position.fillDetails.length > 0 && (
                  <details className="closed-position-identifiers">
                    <summary>Show fill prices and fees</summary>
                    <div className="closed-position-fill-list">
                      {position.fillDetails.map((fill) => {
                        const trade = fill.ledgerTrade;
                        if (!trade) return null;
                        return (
                          <div key={trade.id}>
                            <span>
                              {trade.side.toUpperCase()}{' '}
                              {number(trade.quantity, 6)} @{' '}
                              {number(trade.execution_price, 8)}
                            </span>
                            <span>{stamp(trade.timestamp)}</span>
                            <span>
                              {finite(trade.fee)
                                ? `${number(trade.fee, 8)} ${trade.fee_currency ?? position.pnlQuoteCurrency}`
                                : 'Fee unavailable'}
                              {trade.fee_liquidity
                                ? ` · ${trade.fee_liquidity}`
                                : ''}
                            </span>
                            <code>{trade.id}</code>
                          </div>
                        );
                      })}
                    </div>
                  </details>
                )}
              </dd>
            </div>
            <div>
              <dt>MFE / MAE</dt>
              <dd>
                {position.lifetimeExcursionEvidence?.source ===
                'okx_historical_candles'
                  ? `${number(position.grossMfePercent, 3)}% / ${number(position.grossMaePercent, 3)}% gross OHLC market estimate · ${position.lifetimeExcursionEvidence.complete ? 'complete candle coverage' : 'partial candle coverage'}`
                  : position.executablePricePathEvidence?.complete
                    ? `${number(position.executablePricePathEvidence.grossExecutableMfePercent, 3)}% / ${number(position.executablePricePathEvidence.grossExecutableMaePercent, 3)}% gross executable`
                    : 'Incomplete executable path · not eligible as complete MFE/MAE evidence'}
              </dd>
            </div>
            <div>
              <dt>Extended MFE / MAE</dt>
              <dd>
                {finite(position.extendedMfePercent) &&
                finite(position.extendedMaePercent)
                  ? `${number(position.extendedMfePercent, 3)}% / ${number(position.extendedMaePercent, 3)}% net · potential missed profit ${number(position.extendedExcursionEvidence?.potential_missed_profit_percent, 3)}% · avoided loss ${number(position.extendedExcursionEvidence?.avoided_loss_percent, 3)}%`
                  : (extended?.netMissingReason ?? unavailable)}
              </dd>
            </div>
            <div>
              <dt>Extended observation</dt>
              <dd>
                {extended
                  ? `${elapsedDuration(extended.elapsedMs)} elapsed / ${elapsedDuration(extended.targetHorizonMs)} target · ${number(extended.progressPercent, 1)}% · ${extended.status}${extended.missingReasons.length ? ` · ${extended.missingReasons.join(', ')}` : ''}`
                  : unavailable}
              </dd>
            </div>
            <div>
              <dt>Learning ingestion</dt>
              <dd>
                {position.learningIngestion?.status ?? unavailable}
                {position.learningIngestion?.missingReason
                  ? ` · ${position.learningIngestion.missingReason}`
                  : ''}
              </dd>
            </div>
          </dl>
        </details>
      </dialog>
    </div>
  );
}

export function ClosedTradeStructureEvidence({
  overlay,
}: {
  overlay?: PositionStructureOverlay;
}) {
  if (!overlay) return null;
  const pivotCount = overlay.points.filter((point) =>
    /^pivot \d+$/.test(point.role),
  ).length;
  return (
    <p className="closed-trade-structure-evidence">
      Structure evidence {overlay.status};{' '}
      {overlay.direction ?? 'direction unavailable'} /{' '}
      {overlay.timeframe ?? 'timeframe unavailable'}; geometry{' '}
      {overlay.geometryStatus} at decision time. This is setup provenance, not a
      fill. Lifecycle {overlay.lifecycle}, hindsight {overlay.hindsight}.
      {overlay.subsequentLifecycle &&
        ` Later source lifecycle ${overlay.subsequentLifecycle.state} at ${provenanceTimestamp(overlay.subsequentLifecycle.atMs)}.`}{' '}
      Policy {overlay.policyReference?.policyId ?? 'unknown'} v
      {overlay.policyReference?.policyVersion ?? 'unknown'} (
      {overlay.policyReferenceStatus}). Catalogue{' '}
      {overlay.attribution?.catalogueId ?? 'unavailable'}; detector version{' '}
      {overlay.attribution?.detectorVersion ?? 'unavailable'}; variant{' '}
      {overlay.attribution?.variantId ?? 'unavailable'}; opportunity{' '}
      {overlay.attribution?.opportunityClusterId ?? 'unavailable'}; identity
      schema {overlay.attribution?.schemaVersion ?? 'unavailable'}; parameters
      SHA-256 {overlay.attribution?.parametersSha256 ?? 'unavailable'}. Occurred{' '}
      {provenanceTimestamp(overlay.occurrenceTimeMs)}; detected{' '}
      {provenanceTimestamp(overlay.detectedAtMs)}; confirmed{' '}
      {provenanceTimestamp(overlay.confirmedAtMs)}; expiry{' '}
      {provenanceTimestamp(overlay.expiryAtMs)}; decision{' '}
      {provenanceTimestamp(overlay.decisionAtMs)}; invalidated{' '}
      {provenanceTimestamp(overlay.invalidatedAtMs)}; expired{' '}
      {provenanceTimestamp(overlay.expiredAtMs)}.
      {overlay.status === 'stale' &&
        ' Evidence was stale at entry; geometry is omitted.'}
      {overlay.status === 'known' &&
        ` ${pivotCount} causal pivot points shown.`}
      {overlay.harmonicEvidence && (
        <>
          {' '}
          Harmonic measurements (source-confirmed by decision): ratios{' '}
          {overlay.harmonicEvidence.measuredRatios.length
            ? overlay.harmonicEvidence.measuredRatios
                .map(({ name, value }) => `${name} ${value.toFixed(3)}`)
                .join(', ')
            : 'unavailable'}
          ; residuals{' '}
          {overlay.harmonicEvidence.ratioResiduals.length
            ? overlay.harmonicEvidence.ratioResiduals
                .map(({ name, value }) => `${name} ${value.toFixed(3)}`)
                .join(', ')
            : 'unavailable'}
          ; candidate completion zone{' '}
          {overlay.harmonicEvidence.completionZone
            ? `${overlay.harmonicEvidence.completionZone.lower}–${overlay.harmonicEvidence.completionZone.upper}${overlay.harmonicEvidence.completionZone.atr ? ` (${overlay.harmonicEvidence.completionZone.atr} ATR)` : ''}`
            : 'unavailable'}
          .
        </>
      )}
      {overlay.status === 'unknown' &&
        ' Structure attribution is partial or unavailable.'}
    </p>
  );
}

function ClosedPositionsTable({
  rows,
  state,
  onSort,
}: {
  rows: OrdersPositionsState['closedPositions'];
  state: OrdersPositionsState;
  onSort?: (key: ClosedSort['key']) => void;
}) {
  const sort = state.closedSort ?? {
    key: 'closedAt' as const,
    direction: 'desc' as const,
  };
  return (
    <CompactTable label="Closed positions">
      <thead>
        <tr>
          <SortableHeader
            label="Symbol"
            active={sort.key === 'symbol'}
            direction={sort.direction}
            onSort={() => onSort?.('symbol')}
          />
          <SortableHeader
            label="Strategy"
            active={sort.key === 'strategy'}
            direction={sort.direction}
            onSort={() => onSort?.('strategy')}
          />
          <SortableHeader
            label="Side"
            active={sort.key === 'side'}
            direction={sort.direction}
            onSort={() => onSort?.('side')}
          />
          <SortableHeader
            label="Net P&L"
            active={sort.key === 'net'}
            direction={sort.direction}
            onSort={() => onSort?.('net')}
          />
          <th scope="col">Net %</th>
          <th scope="col">R</th>
          <th scope="col">MFE</th>
          <th scope="col">MAE</th>
          <th
            scope="col"
            title="Post-exit gross OHLC excursion from OKX candles; not fee-adjusted or executable"
          >
            Ext. MFE
          </th>
          <th
            scope="col"
            title="Post-exit gross OHLC excursion from OKX candles; not fee-adjusted or executable"
          >
            Ext. MAE
          </th>
          <th scope="col">Exit</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((position) => {
          const net = position.netPnlUsd;
          const path = position.executablePricePathEvidence;
          const excursionIsComplete = path?.complete === true;
          const excursionTooltip = excursionIsComplete
            ? 'Complete executable price-path evidence'
            : 'Partial executable price-path evidence; observed extrema may understate the full-trade MFE/MAE';
          const metricTooltip =
            position.lifetimeExcursionEvidence?.source ===
            'okx_historical_candles'
              ? 'Gross pre-exit MFE/MAE estimated from OKX OHLC candles; not executable quote evidence'
              : excursionTooltip;
          const grossMfe =
            position.grossMfePercent ?? path?.grossExecutableMfePercent;
          const grossMae =
            position.grossMaePercent ?? path?.grossExecutableMaePercent;
          const extendedMfe = position.extendedMfePercent;
          const extendedMae = position.extendedMaePercent;
          const extendedReference =
            position.extendedObservation?.referenceBasis === 'exit_fill_price'
              ? 'closing fill'
              : 'entry price';
          const extendedTooltip =
            `Post-exit gross OHLC excursion relative to ${extendedReference}; ` +
            'estimated from OKX candles, not fee-adjusted or executable';
          return (
            <tr key={position.rowId}>
              <td>
                <strong title={position.symbol}>{position.symbol}</strong>
                <time className="closed-at" aria-label="Closed at">
                  {stamp(position.closedAt)}
                </time>
                <ClosedRowDetails position={position} />
              </td>
              <td>
                <span
                  className="closed-strategy-text"
                  title={position.strategy}
                >
                  {position.strategy}
                </span>
              </td>
              <td>{tradeDirectionOf(position) ?? unavailable}</td>
              <td className={signedTone(net)}>
                {finite(net) ? money(net) : unavailable}
              </td>
              <td className={signedTone(position.realizedNetReturnPercent)}>
                {finite(position.realizedNetReturnPercent)
                  ? `${number(position.realizedNetReturnPercent, 4)}%`
                  : unavailable}
              </td>
              <td className={signedTone(position.realizedRMultiple)}>
                {finite(position.realizedRMultiple) ? (
                  `${number(position.realizedRMultiple, 4)}R`
                ) : (
                  <span
                    title={
                      position.initialRiskEvidence?.eligibilityStatus ??
                      'Authoritative realized R evidence unavailable'
                    }
                  >
                    {unavailable}
                  </span>
                )}
              </td>
              <td>
                <span className={signedTone(grossMfe)} title={metricTooltip}>
                  {finite(grossMfe)
                    ? `${number(grossMfe, 2)}%${excursionIsComplete ? '' : '†'}`
                    : unavailable}
                </span>
              </td>
              <td>
                <span className={signedTone(grossMae)} title={metricTooltip}>
                  {finite(grossMae)
                    ? `${number(grossMae, 2)}%${excursionIsComplete ? '' : '†'}`
                    : unavailable}
                </span>
              </td>
              <td>
                <span
                  className={signedTone(extendedMfe)}
                  title={extendedTooltip}
                >
                  {finite(extendedMfe)
                    ? `${number(extendedMfe, 2)}%`
                    : unavailable}
                </span>
              </td>
              <td>
                <span
                  className={signedTone(extendedMae)}
                  title={extendedTooltip}
                >
                  {finite(extendedMae)
                    ? `${number(extendedMae, 2)}%`
                    : unavailable}
                </span>
              </td>
              <td>
                <span
                  className="closed-exit-text"
                  title={value(position.exitReason)}
                >
                  {value(position.exitReason)}
                </span>
              </td>
            </tr>
          );
        })}
      </tbody>
    </CompactTable>
  );
}

function statusTone(status: unknown) {
  const normalized = typeof status === 'string' ? status.toLowerCase() : '';
  return /armed|active|filled|complete/.test(normalized)
    ? 'operator-positive'
    : /interrupt|fail|reject|cancel|expir/.test(normalized)
      ? 'operator-negative'
      : 'operator-muted';
}

function OrderTable({
  rows,
  state,
  nowMs,
  active,
}: {
  rows: LifecycleOrder[];
  state: OrdersPositionsState;
  nowMs: number;
  active: boolean;
}) {
  const records = [
    ...new Map(
      rows.map((row, index) => [row.id ?? `missing-${index}`, row]),
    ).values(),
  ];
  return (
    <CompactTable label={active ? 'Active orders' : 'Order history'}>
      <thead>
        <tr>
          <th scope="col">Symbol / side</th>
          <th scope="col">Type</th>
          <th scope="col">Price</th>
          <th scope="col">Filled / requested</th>
          <th scope="col">Status</th>
          <th scope="col">Age</th>
          <th scope="col">Details</th>
        </tr>
      </thead>
      <tbody>
        {records.map((order) => {
          const linked = linkActivityOrder(order, state.activityOrders);
          const terminal = active
            ? null
            : terminalPathForOrder(order, state.history.terminalPaths);
          const orderLifecycle = identity(order.lifecycle);
          return (
            <tr key={value(order.id)}>
              <td>
                <strong>{value(order.symbol)}</strong>
                <br />
                {value(order.side ?? linked?.side).toUpperCase()}
              </td>
              <td>{value(linked?.order_type ?? order.order_type)}</td>
              <td>
                {number(
                  order.limit_price ??
                    linked?.limit_price ??
                    linked?.submitted_limit_price,
                  6,
                )}
              </td>
              <td>
                {number(linked?.filled_quantity ?? order.filled_quantity, 6)} /{' '}
                {number(order.quantity ?? linked?.quantity, 6)}
              </td>
              <td
                className={statusTone(
                  active
                    ? typeof order.status === 'string'
                      ? order.status
                      : 'active'
                    : terminal?.terminal_reason,
                )}
              >
                {active
                  ? typeof order.status === 'string'
                    ? order.status
                    : 'Active'
                  : value(terminal?.terminal_reason)}
              </td>
              <td>{duration(order.timestamp, nowMs)}</td>
              <td>
                <ExpandableDetails label="Order details">
                  <dl className="operator-details-grid">
                    <div>
                      <dt>Order / client / parent</dt>
                      <dd>
                        {value(order.id)} / {value(order.client_order_id)} /{' '}
                        {value(order.parent_order_id)}
                      </dd>
                    </div>
                    <div>
                      <dt>Decision / strategy</dt>
                      <dd>
                        {value(linked?.decision_id)} / {value(linked?.strategy)}
                      </dd>
                    </div>
                    <div>
                      <dt>Execution mode / profile</dt>
                      <dd>
                        {value(orderLifecycle?.execution_mode)} /{' '}
                        {value(orderLifecycle?.profile_id)}
                      </dd>
                    </div>
                    <div>
                      <dt>Created / updated / terminal</dt>
                      <dd>
                        {stamp(order.timestamp)} / {stamp(order.updated_at)} /{' '}
                        {stamp(terminal?.terminal_at_ms)}
                      </dd>
                    </div>
                    <div>
                      <dt>Recovery / acknowledgement</dt>
                      <dd>
                        {value(order.recovery_state)} /{' '}
                        {value(order.acknowledgement_state)}
                      </dd>
                    </div>
                  </dl>
                </ExpandableDetails>
              </td>
            </tr>
          );
        })}
      </tbody>
    </CompactTable>
  );
}

function BarrierTable({ rows }: { rows: LifecycleBarrier[] }) {
  return (
    <CompactTable label="Protective barriers">
      <thead>
        <tr>
          <th scope="col">Symbol</th>
          <th scope="col">Type / status</th>
          <th scope="col">Trigger</th>
          <th scope="col">Quantity</th>
          <th scope="col">Details</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((barrier) => (
          <tr key={value(barrier.id)}>
            <td>
              <strong>{value(barrier.symbol)}</strong>
              <br />
              {value(barrier.side).toUpperCase()}
            </td>
            <td>
              {value(barrier.order_kind)}
              <br />
              <span className={statusTone(barrier.status)}>
                {value(barrier.status)}
              </span>
            </td>
            <td>{number(barrier.trigger_price, 6)}</td>
            <td>{number(barrier.remaining_quantity ?? barrier.quantity, 6)}</td>
            <td>
              <ExpandableDetails label="Barrier details">
                <dl className="operator-details-grid">
                  <div>
                    <dt>Barrier / client / parent</dt>
                    <dd>
                      {value(barrier.id)} / {value(barrier.client_order_id)} /{' '}
                      {value(barrier.parent_order_id)}
                    </dd>
                  </div>
                  <div>
                    <dt>Created / triggered</dt>
                    <dd>
                      {stamp(barrier.created_at)} /{' '}
                      {stamp(barrier.triggered_at)}
                    </dd>
                  </div>
                  <div>
                    <dt>Recovery status</dt>
                    <dd>{value(barrier.error)}</dd>
                  </div>
                </dl>
              </ExpandableDetails>
            </td>
          </tr>
        ))}
      </tbody>
    </CompactTable>
  );
}

function ScoutOutcomeTable({ rows }: { rows: AutoTraderScoutPosition[] }) {
  return (
    <CompactTable label="Scout outcomes">
      <thead>
        <tr>
          <th>Symbol / strategy</th>
          <th>Status</th>
          <th>Opened / evaluated</th>
          <th>Net return</th>
          <th>Exit scenario</th>
          <th>Markout horizons</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((row, index) => {
          const horizons = Object.entries(row.horizonMarkouts ?? {});
          return (
            <tr
              key={`${row.decisionId}:${row.exitScenario}:${row.openedAt}:${index}`}
            >
              <td>
                {row.symbol}
                <small>{row.strategy}</small>
              </td>
              <td>{row.status}</td>
              <td>
                <time>{stamp(row.openedAt)}</time>
                <small>Opened</small>
                {finite(row.closedAt) ? (
                  <>
                    <time>{stamp(row.closedAt)}</time>
                    <small>Evaluated / closed</small>
                  </>
                ) : row.status === 'Open' ? (
                  <small>
                    Open duration {row.durationLabel ?? unavailable}
                    {finite(row.durationMs) &&
                      ` · ${number(row.durationMs)} ms`}
                  </small>
                ) : null}
                {row.status === 'Outcome unavailable' && (
                  <small>
                    No return was supplied; a separate expiry timestamp is not
                    included in the Scout row.
                  </small>
                )}
              </td>
              <td>
                {finite(
                  row.displayNetReturnPercent ??
                    row.netReturnPercent ??
                    row.openNetReturnPercent,
                ) ? (
                  <>
                    {number(
                      row.displayNetReturnPercent ??
                        row.netReturnPercent ??
                        row.openNetReturnPercent,
                      3,
                    )}
                    %{row.simulated === true && <small>simulated</small>}
                  </>
                ) : (
                  unavailable
                )}
                {row.status === 'Open' &&
                  !finite(row.openNetReturnPercent) &&
                  !finite(row.markPrice) && (
                    <small>
                      Current mark and open return were not provided by the
                      Scout outcome producer.
                    </small>
                  )}
              </td>
              <td>
                {row.exitScenario}
                {row.status !== 'Open' && (
                  <small>
                    Exit price is not included in the Scout outcome row.
                  </small>
                )}
              </td>
              <td>
                {horizons.length ? (
                  <details>
                    <summary>
                      {horizons
                        .map(([horizon, markout]) =>
                          finite(markout.horizonSeconds)
                            ? `${horizon} (${markout.horizonSeconds}s)`
                            : horizon,
                        )
                        .join(', ')}
                    </summary>
                    {horizons.map(([horizon, markout]) => {
                      const evidence = markout.scoutPathEvidence;
                      const evidenceReason =
                        evidence?.completeness_reason ?? evidence?.reason;
                      const favorable =
                        markout.executableMaximumFavorableExcursionPercent ??
                        evidence?.maximum_favorable_excursion_percent;
                      const adverse =
                        markout.executableMaximumAdverseExcursionPercent ??
                        evidence?.maximum_adverse_excursion_percent;
                      return (
                        <section
                          key={`${row.decisionId}:${horizon}`}
                          aria-label={`${horizon} Scout markout`}
                        >
                          <strong>{horizon} markout</strong>
                          {finite(markout.horizonSeconds) && (
                            <small>
                              {markout.horizonSeconds} second horizon
                            </small>
                          )}
                          <dl>
                            <dt>Net / gross return</dt>
                            <dd>
                              {number(markout.netReturnPercent)}% /{' '}
                              {number(markout.grossReturnPercent)}%
                            </dd>
                            <dt>Execution cost</dt>
                            <dd>{number(markout.executionCostPercent)}%</dd>
                            <dt>Best / worst markout</dt>
                            <dd>
                              {number(markout.bestFavorablePercent)}% /{' '}
                              {number(markout.worstAdversePercent)}%
                            </dd>
                            <dt>Time to positive net / post-exit</dt>
                            <dd>
                              {number(markout.timeToPositiveNetSeconds)} s /{' '}
                              {number(markout.postExitNetReturnPercent)}%
                            </dd>
                            <dt>Observed / taker fee</dt>
                            <dd>
                              {stamp(markout.observedAt)} /{' '}
                              {number(
                                finite(markout.takerFeeRate)
                                  ? markout.takerFeeRate * 100
                                  : undefined,
                                4,
                              )}
                              %
                            </dd>
                          </dl>
                          {evidence ? (
                            <small>
                              Executable path {evidence.status ?? unavailable}
                              {markout.executablePathComparisonEligible ===
                                true && ' · eligible for executable comparison'}
                              {finite(evidence.sample_count) &&
                                ` · ${evidence.sample_count} samples`}
                              {finite(evidence.maximum_gap_ms) &&
                                ` · maximum gap ${evidence.maximum_gap_ms} ms`}
                              {finite(favorable) &&
                                ` · executable MFE ${number(favorable)}%`}
                              {finite(adverse) &&
                                ` · executable MAE ${number(adverse)}%`}
                              {evidenceReason && ` · ${evidenceReason}`}
                            </small>
                          ) : (
                            <small>
                              Executable path evidence was not included by the
                              Scout outcome producer.
                            </small>
                          )}
                        </section>
                      );
                    })}
                  </details>
                ) : (
                  <small>
                    No markout horizons were returned by the Scout producer.
                  </small>
                )}
              </td>
            </tr>
          );
        })}
      </tbody>
    </CompactTable>
  );
}

function ScoutOutcomePagination({
  state,
  onPageChange,
}: {
  state: OrdersPositionsState;
  onPageChange?: (page: number) => void;
}) {
  if (state.scoutPageCount <= 1) return null;
  const firstRow = state.scoutTotalRows
    ? state.scoutPage * state.scoutPageSize + 1
    : 0;
  const lastRow = Math.min(
    state.scoutPage * state.scoutPageSize + state.scoutRows.length,
    state.scoutTotalRows,
  );
  return (
    <nav
      className="orders-positions-pagination"
      aria-label="Scout outcome pages"
    >
      <button
        type="button"
        disabled={state.scoutLoading || !state.scoutHasPrevious}
        onClick={() => onPageChange?.(state.scoutPage - 1)}
      >
        Previous outcomes page
      </button>
      <span aria-live="polite">
        {state.scoutRows.length
          ? `${firstRow}–${lastRow} of ${state.scoutTotalRows} ${state.scoutStatus} outcomes`
          : `No rows on this page · ${state.scoutTotalRows} ${state.scoutStatus} outcomes`}{' '}
        · page {state.scoutPage + 1} of {state.scoutPageCount}
      </span>
      <button
        type="button"
        disabled={state.scoutLoading || !state.scoutHasNext}
        onClick={() => onPageChange?.(state.scoutPage + 1)}
      >
        Next outcomes page
      </button>
    </nav>
  );
}

export function OrdersPositionsPanel({
  state,
  nowMs = Date.now(),
  initialTab = 'positions',
  onOpenSort,
  onClosedSort,
  onPopulationChange,
  onScoutStatusChange,
  onScoutPageChange,
  onLoadMorePaperFills,
}: {
  state: OrdersPositionsState;
  nowMs?: number;
  initialTab?: Tab;
  onOpenSort?: (key: PositionSort['key']) => void;
  onClosedSort?: (key: ClosedSort['key']) => void;
  onPopulationChange?: (population: 'autotrader' | 'scouts') => void;
  onScoutStatusChange?: (status: 'open' | 'closed') => void;
  onScoutPageChange?: (page: number) => void;
  onLoadMorePaperFills?: () => void;
}) {
  const [tab, setTab] = useState<Tab>(initialTab);
  const population = state.population;
  const scoutProjection = state.scoutProjection;
  const shownScoutRows =
    tab === 'closed' ? scoutProjection.resolvedRows : scoutProjection.openRows;
  const openRows = sortOpenPositions(
    state.positions.filter((row) =>
      population === 'scouts' ? row.scout : !row.scout,
    ),
    state.openSort ?? { key: 'symbol', direction: 'asc' },
  );
  const closedRows = sortClosedPositions(
    state.closedPositions.filter((row) =>
      population === 'scouts' ? row.scout : !row.scout,
    ),
    state.closedSort ?? { key: 'closedAt', direction: 'desc' },
  );
  const closedNetValues = closedRows.map((row) => row.netPnlUsd);
  const closedFeeValues = closedRows.map((row) => row.feesUsd);
  const closedNetComplete =
    closedNetValues.length > 0 && closedNetValues.every(finite);
  const closedFeesComplete =
    closedFeeValues.length > 0 && closedFeeValues.every(finite);
  const closedNetUsd = closedNetComplete
    ? closedNetValues.reduce((sum, row) => sum + row, 0)
    : undefined;
  const closedFeesUsd = closedFeesComplete
    ? closedFeeValues.reduce((sum, row) => sum + row, 0)
    : undefined;
  const closedNetCoverage = `${closedNetValues.filter(finite).length}/${closedRows.length} rows`;
  const closedFeesCoverage = `${closedFeeValues.filter(finite).length}/${closedRows.length} rows`;
  const activityOnly = buildActivityOnlyTerminalOrders(state.activityOrders, [
    ...state.history.orders,
    ...state.history.activeOrders,
  ]);
  const activeOrders = [
    ...state.history.activeOrders,
    ...buildActivityOnlyActiveOrders(
      state.activityOrders,
      state.history.activeOrders,
    ),
  ];
  const metrics =
    population === 'scouts'
      ? [
          { label: 'Open Scout outcomes', value: state.scoutCounts.open },
          {
            label: 'Resolved Scout outcomes',
            value: state.scoutCounts.completed,
          },
          {
            label: 'Mean visible reported net return',
            value:
              scoutProjection.resolvedMeanNetReturnPercent === null
                ? unavailable
                : `${number(scoutProjection.resolvedMeanNetReturnPercent, 3)}%`,
          },
          {
            label: 'Rows with markouts',
            value: `${tab === 'closed' ? scoutProjection.resolvedRowsWithMarkouts : scoutProjection.openRowsWithMarkouts}/${shownScoutRows.length}`,
          },
        ]
      : tab === 'closed'
        ? [
            {
              label: 'Closed',
              value: closedRows.length,
              tone:
                closedRows.length > 0
                  ? ('positive' as const)
                  : ('neutral' as const),
            },
            {
              label: 'Net realised',
              value: closedNetComplete ? money(closedNetUsd) : unavailable,
              detail: closedNetCoverage,
              tone:
                finite(closedNetUsd) && closedNetUsd > 0
                  ? ('positive' as const)
                  : finite(closedNetUsd) && closedNetUsd < 0
                    ? ('negative' as const)
                    : ('neutral' as const),
            },
            {
              label: 'Fees',
              value: closedFeesComplete ? money(closedFeesUsd) : unavailable,
              detail: closedFeesCoverage,
              tone:
                finite(closedFeesUsd) && closedFeesUsd > 0
                  ? ('positive' as const)
                  : finite(closedFeesUsd) && closedFeesUsd < 0
                    ? ('negative' as const)
                    : ('neutral' as const),
            },
            { label: 'Reconciled', value: unavailable },
          ]
        : [
            {
              label: 'Open',
              value: state.outcomesError
                ? openRows.length
                  ? `${openRows.length} · stale`
                  : 'Unavailable'
                : openRows.length,
            },
            {
              label: 'Pending',
              value: state.outcomesError
                ? activeOrders.length
                  ? `${activeOrders.length} · partial`
                  : 'Unavailable'
                : activeOrders.length,
              detail:
                'Position Management active orders plus exact-ID AutoTrader resting submissions',
            },
            {
              label: 'Exposure',
              value: finite(state.operationalSummary?.grossExposureUsd)
                ? money(state.operationalSummary.grossExposureUsd)
                : unavailable,
              detail:
                state.operationalSummary?.error ??
                state.operationalSummary?.valuationStatus ??
                'Operational valuation unavailable',
            },
            {
              label: 'Net unrealised',
              value: finite(state.operationalSummary?.netUnrealizedUsd)
                ? money(state.operationalSummary.netUnrealizedUsd)
                : unavailable,
              detail:
                state.operationalSummary?.error ??
                state.operationalSummary?.valuationReasons?.join(', ') ??
                'Operational valuation unavailable',
              tone:
                finite(state.operationalSummary?.netUnrealizedUsd) &&
                state.operationalSummary.netUnrealizedUsd > 0
                  ? ('positive' as const)
                  : finite(state.operationalSummary?.netUnrealizedUsd) &&
                      state.operationalSummary.netUnrealizedUsd < 0
                    ? ('negative' as const)
                    : ('neutral' as const),
            },
            {
              label: 'Protection exceptions',
              value: finite(state.operationalSummary?.protectionExceptionCount)
                ? state.operationalSummary.protectionExceptionCount
                : state.operationalSummary === null
                  ? 'Unavailable'
                  : 'Unknown',
              detail:
                state.operationalSummary === null
                  ? 'Operational protection unavailable'
                  : finite(state.operationalSummary.protectionExceptionCount)
                    ? 'Current PM protection exception count'
                    : state.positions.some(
                          (position) =>
                            position.exitControlMode === 'signal_managed',
                        )
                      ? 'PM count unavailable; signal-managed positions have no hard barrier, and fallback percentages are not active stops.'
                      : 'PM did not provide a protection exception count; position-level count is unknown.',
            },
          ];
  return (
    <div className="orders-positions-redesign" data-view={tab}>
      <header className="orders-positions-heading">
        <h1>Orders &amp; Positions</h1>
        <p>Live order activity, open positions and protection status</p>
      </header>
      <OperatorPanel
        status={
          population === 'autotrader' && state.pmError ? (
            <span className="operator-status" data-tone="warning">
              History incomplete
            </span>
          ) : undefined
        }
        footer={
          <span>
            {population === 'scouts'
              ? `Scout outcome events · ${state.scoutError ? 'outcomes unavailable' : state.scoutLoading ? 'loading' : 'Learning source'}`
              : operationalFooter(state)}
          </span>
        }
      >
        {population === 'autotrader' && state.outcomesError && (
          <p role="status" className="operator-muted">
            AutoTrader activity unavailable or stale; displayed rows and counts
            are not current. {state.outcomesError}
          </p>
        )}
        {population === 'scouts' &&
          (tab === 'positions' || tab === 'closed') &&
          state.scoutWorkerTimings.some(
            (timing) =>
              Number.isFinite(timing.elapsedMs) && timing.elapsedMs >= 0,
          ) && (
            <p role="status" className="operator-muted">
              Worker request durations ·{' '}
              {state.scoutWorkerTimings
                .filter(
                  (timing) =>
                    Number.isFinite(timing.elapsedMs) && timing.elapsedMs >= 0,
                )
                .sort((left, right) => right.elapsedMs - left.elapsedMs)
                .map(
                  (timing) =>
                    `${timing.strategy} ${Math.round(timing.elapsedMs)} ms`,
                )
                .join('; ')}
            </p>
          )}
        <OperatorMetricStrip
          metrics={metrics}
          label="Orders and positions summary"
        />
        {population === 'scouts' && state.scoutStatus === 'open' && (
          <section
            className="scout-open-strategy-summary"
            aria-label="Open Scout strategies"
          >
            <h2>Open Scout strategies</h2>
            {state.scoutOpenByStrategy.length > 0 ? (
              <ul>
                {state.scoutOpenByStrategy.map(({ strategy, count }) => (
                  <li key={strategy}>
                    <span>{strategy}</span>
                    <strong>{count}</strong>
                  </li>
                ))}
              </ul>
            ) : (
              <p>No open Scout strategies</p>
            )}
          </section>
        )}
        <div
          className="orders-positions-population"
          role="group"
          aria-label="Execution population"
        >
          <button
            type="button"
            aria-pressed={population === 'autotrader'}
            onClick={() => {
              onPopulationChange?.('autotrader');
              if (tab === 'positions' || tab === 'closed') setTab('positions');
            }}
          >
            AutoTrader
          </button>
          <button
            type="button"
            aria-pressed={population === 'scouts'}
            onClick={() => {
              onPopulationChange?.('scouts');
              onScoutStatusChange?.(tab === 'closed' ? 'closed' : 'open');
              if (
                tab === 'active' ||
                tab === 'history' ||
                tab === 'protection' ||
                tab === 'fills'
              )
                setTab('positions');
            }}
          >
            Scouts
          </button>
        </div>
        <OperatorTabBar
          tabs={
            population === 'scouts'
              ? [
                  { id: 'positions', label: 'Open outcomes' },
                  { id: 'closed', label: 'Resolved outcomes' },
                ]
              : viewTabs
          }
          selectedId={
            population === 'scouts'
              ? tab === 'closed'
                ? 'closed'
                : 'positions'
              : tab === 'history'
                ? 'active'
                : tab
          }
          label="Orders and positions views"
          onSelect={(id) => {
            const nextTab = id as Tab;
            setTab(nextTab);
            if (
              population === 'scouts' &&
              (nextTab === 'positions' || nextTab === 'closed')
            )
              onScoutStatusChange?.(nextTab === 'closed' ? 'closed' : 'open');
          }}
        />
        {population === 'autotrader' &&
          (tab === 'active' || tab === 'history') && (
            <OperatorTabBar
              tabs={[
                { id: 'active', label: 'Active' },
                { id: 'history', label: 'History' },
              ]}
              selectedId={tab}
              label="Order views"
              onSelect={(id) => setTab(id as Tab)}
            />
          )}
        {population === 'scouts' &&
          (tab === 'positions' || tab === 'closed') &&
          (state.scoutWorkerErrors.length > 0 ||
            state.scoutCoverage?.complete === false) && (
            <p role="status" className="operator-muted">
              {state.scoutError
                ? 'Scout worker failures'
                : state.scoutCoverage?.complete === false &&
                    state.scoutWorkerErrors.length === 0
                  ? 'Incomplete Scout outcome coverage'
                  : 'Partial Scout outcomes'}{' '}
              · {state.scoutCoverage?.respondedWorkers ?? '?'} of{' '}
              {state.scoutCoverage?.targetWorkers ?? '?'} workers responded;{' '}
              {state.scoutWorkerErrors.length > 0
                ? state.scoutWorkerErrors
                    .map(
                      (worker) =>
                        `${worker.strategy} (${worker.status}): ${worker.error}`,
                    )
                    .join('; ')
                : 'The response marks coverage incomplete without per-worker error details.'}
            </p>
          )}
        {population === 'scouts' &&
          (tab === 'positions' || tab === 'closed') &&
          (state.scoutError ? (
            <p role="status" className="operator-muted">
              Scout outcomes unavailable · {state.scoutError}
            </p>
          ) : state.scoutLoading && state.scoutRows.length === 0 ? (
            <p role="status" className="operator-muted">
              Loading Scout outcome records…
            </p>
          ) : shownScoutRows.length ? (
            <ScoutOutcomeTable rows={shownScoutRows} />
          ) : (
            <p role="status" className="operator-muted">
              {state.scoutTotalRows > 0
                ? `No ${tab === 'closed' ? 'resolved' : 'open'} Scout outcome rows returned on page ${state.scoutPage + 1} of ${state.scoutPageCount}.`
                : tab === 'closed' &&
                    state.scoutStatus === 'closed' &&
                    state.scoutCounts.completed > 0
                  ? `No resolved rows returned for this filter; the Scout summary still reports ${state.scoutCounts.completed} completed or unavailable outcomes. The empty result does not confirm zero resolved records.`
                  : tab === 'closed'
                    ? 'No resolved Scout outcomes for this source and date range.'
                    : 'No open Scout outcomes for this source and date range.'}
            </p>
          ))}
        {population === 'scouts' &&
          (tab === 'positions' || tab === 'closed') &&
          !state.scoutError && (
            <ScoutOutcomePagination
              state={state}
              onPageChange={onScoutPageChange}
            />
          )}
        {population === 'autotrader' &&
          tab === 'positions' &&
          (openRows.length ? (
            <>
              <OpenPositionsTable
                rows={openRows}
                state={state}
                nowMs={nowMs}
                onSort={onOpenSort}
              />
            </>
          ) : (
            <p role="status" className="operator-muted">
              {state.outcomesLoading
                ? 'Loading positions…'
                : state.outcomesError
                  ? 'Position data unavailable; an empty result is not confirmed.'
                  : 'No open positions reported.'}
            </p>
          ))}
        {population === 'autotrader' &&
          tab === 'closed' &&
          (closedRows.length ? (
            <ClosedPositionsTable
              rows={closedRows}
              state={state}
              onSort={onClosedSort}
            />
          ) : (
            <p role="status" className="operator-muted">
              {state.outcomesLoading
                ? 'Loading closed positions…'
                : 'No closed positions reported.'}
            </p>
          ))}
        {population === 'autotrader' &&
          tab === 'active' &&
          (activeOrders.length ? (
            <OrderTable
              rows={activeOrders}
              state={state}
              nowMs={nowMs}
              active
            />
          ) : (
            <p role="status" className="operator-muted">
              {state.pmAvailable
                ? 'No active or resting orders reported by Position Management or AutoTrader.'
                : 'Active-order state unavailable from Position Management and AutoTrader.'}
            </p>
          ))}
        {population === 'autotrader' && tab === 'fills' && (
          <>
            <p role="status" className="operator-muted">
              {state.paperFillError
                ? `Paper Exchange fill ledger unavailable: ${state.paperFillError}`
                : state.paperFillEvidence
                  ? `Paper Exchange ledger · ${state.paperFillEvidence.totalStatus === 'complete' && state.paperFillEvidence.totalMatching !== null ? `${state.paperFillEvidence.totalMatching} fills in the 24-hour window` : `at least ${state.paperFillEvidence.items.length} fills; evidence is partial`} · retrieved ${stamp(state.paperFillEvidence.retrievedAtMs)} · epoch ${state.paperFillEvidence.sourceEpoch}`
                  : 'Loading Paper Exchange fill evidence…'}
            </p>
            {state.paperFillEvidence?.items.length ? (
              <CompactTable label="Paper Exchange fills">
                <thead>
                  <tr>
                    <th>Time</th>
                    <th>Symbol / side</th>
                    <th>Strategy</th>
                    <th>Quantity</th>
                    <th>Price</th>
                    <th>Fee</th>
                    <th>Execution / order identity</th>
                  </tr>
                </thead>
                <tbody>
                  {state.paperFillEvidence.items.map((fill) => {
                    const strategy = exactActivityStrategyForOrderId(
                      state.activityOrders,
                      fill.orderId,
                    );
                    const fee = fill.quoteEvidence?.fee;
                    return (
                      <tr key={fill.executionId}>
                        <td>
                          <time>{stamp(fill.timestampMs)}</time>
                        </td>
                        <td>
                          <strong>{fill.symbol}</strong>
                          <br />
                          {fill.side.toUpperCase()}
                        </td>
                        <td>
                          {strategy ??
                            'Unknown · no exact AutoTrader order mapping'}
                        </td>
                        <td>{number(fill.quantity, 8)}</td>
                        <td>{number(fill.price, 8)}</td>
                        <td>
                          {finite(fee)
                            ? number(fee, 8)
                            : 'Not recorded in Paper Exchange quote evidence'}
                        </td>
                        <td>
                          {fill.executionId}
                          <br />
                          {fill.orderId}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </CompactTable>
            ) : (
              <p role="status" className="operator-muted">
                {state.paperFillError
                  ? 'No fill count is available because the source could not be read.'
                  : state.paperFillEvidence?.totalStatus === 'complete'
                    ? 'No Paper Exchange fills were recorded in this 24-hour window.'
                    : 'Paper Exchange fill count is unknown because the evidence scan is partial.'}
              </p>
            )}
            {state.paperFillEvidence?.hasMore && (
              <button type="button" onClick={onLoadMorePaperFills}>
                Load older Paper Exchange fills
              </button>
            )}
          </>
        )}
        {population === 'autotrader' &&
          tab === 'protection' &&
          (state.history.activeBarrierOrders.length ||
          state.history.barrierOrders.length ? (
            <BarrierTable
              rows={[
                ...new Map(
                  [
                    ...state.history.activeBarrierOrders,
                    ...state.history.barrierOrders,
                  ].map((barrier, index) => [
                    barrier.id ?? `missing-${index}`,
                    barrier,
                  ]),
                ).values(),
              ]}
            />
          ) : (
            <p role="status" className="operator-muted">
              No active protective barriers are reported in this snapshot.
            </p>
          ))}
        {population === 'autotrader' && tab === 'history' && (
          <>
            {state.history.orders.length ? (
              <OrderTable
                rows={state.history.orders}
                state={state}
                nowMs={nowMs}
                active={false}
              />
            ) : (
              <p role="status" className="operator-muted">
                {state.pmAvailable
                  ? 'No order-history rows in this page.'
                  : 'Order history unavailable.'}
              </p>
            )}
            {state.history.executionPathsTruncated && (
              <p className="operator-warning">
                Terminal execution-path retention is truncated.
              </p>
            )}
            {activityOnly.rows.length > 0 && (
              <ExpandableDetails
                label={`AutoTrader-only terminal submissions · ${activityOnly.sourceCount}`}
              >
                <CompactTable label="AutoTrader-only terminal submissions">
                  <thead>
                    <tr>
                      <th>Symbol / side</th>
                      <th>Status</th>
                      <th>Strategy</th>
                      <th>Reason / details</th>
                    </tr>
                  </thead>
                  <tbody>
                    {activityOnly.rows.map(
                      ({
                        key,
                        activity,
                      }: {
                        key: string;
                        activity: ActivityOrderIdentity;
                      }) => (
                        <tr key={key}>
                          <td>
                            {value(activity.symbol)} / {value(activity.side)}
                          </td>
                          <td>{value(activity.status)}</td>
                          <td>{value(activity.strategy)}</td>
                          <td>
                            {value(activity.failure_reason)}
                            <details className="operator-row-details">
                              <summary>Lineage</summary>
                              <p>
                                Decision {value(activity.decision_id)} ·
                                execution {value(activity.execution_order_id)} ·
                                client {value(activity.client_order_id)} ·
                                parent {value(activity.parent_order_id)}
                              </p>
                            </details>
                          </td>
                        </tr>
                      ),
                    )}
                  </tbody>
                </CompactTable>
              </ExpandableDetails>
            )}
          </>
        )}
      </OperatorPanel>
    </div>
  );
}

export function OrdersPositionsWidget() {
  const model = useMemo(() => new OrdersPositionsWidgetModel(), []);
  const state = useBehaviorSnapshot(model.state$);
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 5_000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <OrdersPositionsPanel
      state={state}
      nowMs={nowMs}
      onOpenSort={(key) => model.sortOpenBy(key)}
      onClosedSort={(key) => model.sortClosedBy(key)}
      onPopulationChange={(population) => model.setPopulation(population)}
      onScoutStatusChange={(status) => model.setScoutStatus(status)}
      onScoutPageChange={(page) => model.setScoutPage(page)}
      onLoadMorePaperFills={() => void model.loadMorePaperFills()}
    />
  );
}
