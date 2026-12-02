import { BehaviorSubject } from 'rxjs';
import {
  connectPositionRSocket,
  resetPositionRSocket,
  type PositionSocket,
} from './position_rsocket';
import type { Position, PositionTrade } from './models/PositionTypes';
import type { OrdersResponse } from './models/OrderManagerTypes';

export type PositionUiSnapshot = {
  positions: { positions: Position[]; trade_count: number };
  auto_positions: { positions: Position[]; trade_count: number };
  orders: OrdersResponse;
  trades: { trades: PositionTrade[] };
  auto_trades: { trades: PositionTrade[] };
  usd_rates?: { rates?: Record<string, number> } | null;
  account?: Record<string, unknown> | null;
  fee_rates?: { maker: number; taker: number };
  vwap_runs?: { runs: Array<Record<string, unknown>> };
  operational_positions?: {
    schema_version?: number;
    captured_at_ms?: number;
    positions?: Array<Record<string, unknown>>;
    trade_positions?: Array<Record<string, unknown>>;
    gross_exposure_usd?: number | null;
    net_unrealized_usd?: number | null;
    protection_exception_count?: number | null;
    aggregate_valuation_status?: string;
    aggregate_valuation_reasons?: string[];
  } | null;
};

export type PositionStreamPayload = { data?: unknown };
export type PositionStreamObserver = (payload: PositionStreamPayload) => void;

/**
 * Keep one request outstanding for each payload, including malformed payloads,
 * and prevent a stale stream callback from replenishing a replacement stream.
 */
export function createDemandManagedPositionStreamObserver(
  isCurrent: () => boolean,
  requestNext: () => void,
  consume: (payload: PositionStreamPayload) => void,
  cancelStale?: () => void,
): PositionStreamObserver {
  return (payload) => {
    if (!isCurrent()) {
      cancelStale?.();
      return;
    }
    try {
      consume(payload);
    } catch {
      /* Ignore malformed snapshots and keep the last good state. */
    } finally {
      if (isCurrent()) requestNext();
    }
  };
}

const snapshot$ = new BehaviorSubject<PositionUiSnapshot | undefined>(
  undefined,
);
let socket: PositionSocket | undefined;
let streamSubscription:
  | { cancel: () => void; request: (n: number) => void }
  | undefined;
let retryTimer: ReturnType<typeof setTimeout> | undefined;
let idleTimer: ReturnType<typeof setTimeout> | undefined;
let retryDelay = 1000;
let subscribers = 0;
let firstSnapshot: Promise<PositionUiSnapshot> | undefined;
let resolveFirstSnapshot: ((snapshot: PositionUiSnapshot) => void) | undefined;

function connect() {
  if (socket || subscribers === 0 || typeof window === 'undefined') return;
  void connectPositionRSocket()
    .then((next) => {
      if (!subscribers) {
        resetPositionRSocket(next);
        return;
      }
      socket = next;
      retryDelay = 1000;
      let connectionSubscription:
        | { cancel: () => void; request: (n: number) => void }
        | undefined;
      const isCurrentStream = () =>
        socket === next &&
        subscribers > 0 &&
        connectionSubscription !== undefined &&
        streamSubscription === connectionSubscription;
      const requestNext = () => {
        if (isCurrentStream()) connectionSubscription?.request(1);
      };
      const armIdleWatchdog = () => {
        if (idleTimer) clearTimeout(idleTimer);
        idleTimer = setTimeout(() => {
          idleTimer = undefined;
          if (!isCurrentStream()) return;
          connectionSubscription?.cancel();
          streamSubscription = undefined;
          resetPositionRSocket(next);
          socket = undefined;
          scheduleReconnect();
        }, 45_000);
      };
      next.requestStream({ data: Buffer.from('position-ui:*') }).subscribe({
        onSubscribe: (subscription) => {
          if (!subscribers) {
            subscription.cancel();
            next.close();
            return;
          }
          connectionSubscription = subscription;
          streamSubscription = subscription;
          subscription.request(32);
          armIdleWatchdog();
        },
        onNext: createDemandManagedPositionStreamObserver(
          isCurrentStream,
          requestNext,
          (payload) => {
            const data = payload.data;
            if (!(data instanceof Uint8Array)) return;
            const message = JSON.parse(Buffer.from(data).toString()) as
              | { type: 'snapshot'; state: PositionUiSnapshot }
              | {
                  type: 'delta';
                  changes: Partial<PositionUiSnapshot>;
                  auto_trade_appends?: PositionTrade[];
                };
            let value: PositionUiSnapshot | undefined;
            if (message.type === 'snapshot') {
              value = message.state;
            } else if (message.type === 'delta' && snapshot$.value) {
              value = { ...snapshot$.value, ...message.changes };
              if (message.auto_trade_appends?.length) {
                value.auto_trades = {
                  ...value.auto_trades,
                  trades: [
                    ...value.auto_trades.trades,
                    ...message.auto_trade_appends,
                  ].slice(-256),
                };
              }
            }
            if (!value) return;
            if (
              Array.isArray(value.positions?.positions) &&
              Array.isArray(value.auto_positions?.positions) &&
              Array.isArray(value.orders?.orders) &&
              Array.isArray(value.trades?.trades) &&
              Array.isArray(value.auto_trades?.trades)
            ) {
              snapshot$.next(value);
              armIdleWatchdog();
              resolveFirstSnapshot?.(value);
              resolveFirstSnapshot = undefined;
            }
          },
          () => connectionSubscription?.cancel(),
        ),
        onError: () => {
          if (!isCurrentStream()) {
            connectionSubscription?.cancel();
            if (socket !== next) resetPositionRSocket(next);
            return;
          }
          if (idleTimer) clearTimeout(idleTimer);
          idleTimer = undefined;
          socket = undefined;
          streamSubscription = undefined;
          resetPositionRSocket(next);
          scheduleReconnect();
        },
        onComplete: () => {
          if (!isCurrentStream()) {
            connectionSubscription?.cancel();
            if (socket !== next) resetPositionRSocket(next);
            return;
          }
          if (idleTimer) clearTimeout(idleTimer);
          idleTimer = undefined;
          socket = undefined;
          streamSubscription = undefined;
          resetPositionRSocket(next);
          scheduleReconnect();
        },
      });
    })
    .catch(() => scheduleReconnect());
}

function scheduleReconnect() {
  if (subscribers === 0 || retryTimer) return;
  retryTimer = setTimeout(() => {
    retryTimer = undefined;
    connect();
  }, retryDelay);
  retryDelay = Math.min(retryDelay * 2, 30_000);
}

export function subscribePositionStream(
  observer: (snapshot: PositionUiSnapshot) => void,
): () => void {
  subscribers += 1;
  const subscription = snapshot$.subscribe((snapshot) => {
    if (snapshot) observer(snapshot);
  });
  connect();
  return () => {
    subscription.unsubscribe();
    subscribers = Math.max(0, subscribers - 1);
    if (subscribers === 0) {
      if (retryTimer) clearTimeout(retryTimer);
      retryTimer = undefined;
      if (idleTimer) clearTimeout(idleTimer);
      idleTimer = undefined;
      streamSubscription?.cancel();
      streamSubscription = undefined;
      if (socket) resetPositionRSocket(socket);
      socket = undefined;
    }
  };
}

export function currentPositionSnapshot(): PositionUiSnapshot | undefined {
  return snapshot$.value;
}

export function waitForPositionSnapshot(
  timeoutMs = 5000,
): Promise<PositionUiSnapshot> {
  if (snapshot$.value) return Promise.resolve(snapshot$.value);
  if (!firstSnapshot) {
    firstSnapshot = new Promise<PositionUiSnapshot>((resolve) => {
      resolveFirstSnapshot = resolve;
    });
  }
  return Promise.race([
    firstSnapshot,
    new Promise<PositionUiSnapshot>((_, reject) =>
      setTimeout(
        () => reject(new Error('Position stream unavailable')),
        timeoutMs,
      ),
    ),
  ]);
}
