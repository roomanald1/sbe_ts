import { BehaviorSubject, type Subscription } from 'rxjs';
import {
  AutoTraderOutcomesModel,
  type AutoTraderOutcome,
  type OperationalPositionsSummary,
  type StructureAttribution,
  type StructurePolicyReference,
} from './AutoTraderOutcomesModel';
import { positionFetch } from '../position_api';
import { uiReadRpc } from '../ui_read_api';
import {
  AutoTraderScoutModel,
  type AutoTraderScoutPosition,
  type ScoutSourceFilter,
  type ScoutStatusFilter,
  type ScoutWorkerCoverage,
  type ScoutWorkerError,
  type ScoutWorkerTiming,
} from './AutoTraderScoutModel';

export const ORDERS_POSITIONS_HISTORY_LIMIT = 200;
export const MAX_ACTIVITY_ONLY_TERMINAL_ORDERS = 100;
const REFRESH_MS = 15_000;

export type LifecycleIdentity = {
  opportunity_id?: string | null;
  episode_id?: string | null;
  trade_id?: string | null;
  profile_id?: string | null;
  profile_version?: number | null;
  execution_mode?: string | null;
  entry_policy?: string | null;
  source?: string | null;
};

export type LifecycleOrder = {
  id?: string | null;
  client_order_id?: string | null;
  parent_order_id?: string | null;
  symbol?: string | null;
  side?: string | null;
  quantity?: number | null;
  remaining_quantity?: number | null;
  limit_price?: number | null;
  timestamp?: number | null;
  expires_at?: number | null;
  time_in_force?: string | null;
  post_only?: boolean | null;
  lifecycle?: LifecycleIdentity | null;
  market_path_completeness?: string | null;
  market_path_dropped_samples?: number | null;
  [field: string]: unknown;
};

export type LifecycleBarrier = {
  id?: string | null;
  client_order_id?: string | null;
  parent_order_id?: string | null;
  symbol?: string | null;
  side?: string | null;
  quantity?: number | null;
  remaining_quantity?: number | null;
  filled_quantity?: number | null;
  trigger_price?: number | null;
  trigger_direction?: string | null;
  order_kind?: string | null;
  execution_type?: string | null;
  created_at?: number | null;
  triggered_at?: number | null;
  retry_after?: number | null;
  status?: string | null;
  average_execution_price?: number | null;
  fee_paid?: number | null;
  error?: string | null;
  source?: string | null;
  lifecycle?: LifecycleIdentity | null;
};

export type TerminalOrderPath = {
  order?: LifecycleOrder | null;
  terminal_reason?: string | null;
  terminal_at_ms?: number | null;
};

export type PaperExchangeFill = {
  sourceCursor: number;
  executionId: string;
  orderId: string;
  symbol: string;
  side: string;
  quantity: number;
  price: number;
  timestampMs: number;
  quoteEvidence: Record<string, unknown> | null;
  executionOrigin: string;
};

export type PaperExchangeFillEvidence = {
  sourceStatus: 'available' | 'partial';
  sourceEpoch: string;
  retrievedAtMs: number;
  windowStartMs: number | null;
  items: PaperExchangeFill[];
  totalMatching: number | null;
  totalStatus: 'complete' | 'partial';
  hasMore: boolean;
  nextCursor: number | null;
  scanTruncated: boolean;
  scannedRows: number;
  scanLimit: number;
  pageLimit: number;
};

export type ActivityOrderIdentity = {
  timestamp?: number | null;
  symbol?: string | null;
  side?: string | null;
  execution_order_id?: string | null;
  exchange_order_id?: string | null;
  client_order_id?: string | null;
  parent_order_id?: string | null;
  decision_id?: string | null;
  strategy?: string | null;
  order_type?: string | null;
  limit_price?: number | null;
  submitted_limit_price?: number | null;
  purpose?: string | null;
  quantity?: number | null;
  filled_quantity?: number | null;
  average_price?: number | null;
  status?: string | null;
  failure_reason?: string | null;
  fee_liquidity?: string | null;
};

/** Return a strategy only when one exact AutoTrader order identity matches. */
export function exactActivityStrategyForOrderId(
  activityOrders: readonly ActivityOrderIdentity[],
  orderId: string,
): string | null {
  const matches = activityOrders.filter(
    (order) =>
      order.execution_order_id === orderId ||
      order.exchange_order_id === orderId ||
      order.client_order_id === orderId,
  );
  const strategies = new Set(
    matches
      .map((order) => order.strategy?.trim())
      .filter((strategy): strategy is string => Boolean(strategy)),
  );
  return strategies.size === 1 &&
    matches.every((order) => order.strategy?.trim())
    ? [...strategies][0]
    : null;
}

function mergeActivityOrderIdentities(
  orders: readonly ActivityOrderIdentity[],
): ActivityOrderIdentity[] {
  const parents = orders.map((_, index) => index);
  const root = (index: number): number => {
    let current = index;
    while (parents[current] !== current) {
      parents[current] = parents[parents[current]];
      current = parents[current];
    }
    return current;
  };
  const union = (left: number, right: number) => {
    const leftRoot = root(left);
    const rightRoot = root(right);
    if (leftRoot !== rightRoot) parents[rightRoot] = leftRoot;
  };
  const identityOwners = new Map<string, number>();
  orders.forEach((order, index) => {
    const identities = [
      order.execution_order_id && `order:${order.execution_order_id}`,
      order.exchange_order_id && `order:${order.exchange_order_id}`,
      order.client_order_id && `client:${order.client_order_id}`,
      // Parent IDs identify a lineage, not necessarily one child order. Use
      // them only when no child/submission identity is available.
      !order.execution_order_id &&
        !order.exchange_order_id &&
        !order.client_order_id &&
        order.parent_order_id &&
        `parent:${order.parent_order_id}`,
    ].filter((identity): identity is string => Boolean(identity));
    for (const identity of identities) {
      const owner = identityOwners.get(identity);
      if (owner === undefined) identityOwners.set(identity, index);
      else union(owner, index);
    }
  });

  const groups = new Map<number, ActivityOrderIdentity[]>();
  orders.forEach((order, index) => {
    const key = root(index);
    const group = groups.get(key) ?? [];
    group.push(order);
    groups.set(key, group);
  });
  return [...groups.values()].map((group) => {
    const chronological = [...group].sort(
      (left, right) => (left.timestamp ?? 0) - (right.timestamp ?? 0),
    );
    const merged: ActivityOrderIdentity = {};
    for (const order of chronological) {
      for (const [key, value] of Object.entries(order)) {
        if (value !== undefined && value !== null && value !== '')
          (merged as Record<string, unknown>)[key] = value;
      }
    }
    const terminal = chronological.filter(hasTerminalActivityStatus).at(-1);
    if (terminal?.status) merged.status = terminal.status;
    merged.timestamp = Math.max(...group.map((order) => order.timestamp ?? 0));
    return merged;
  });
}

export function parseAutoTraderAuditOrderIdentities(
  payload: unknown,
): ActivityOrderIdentity[] | null {
  if (!payload || typeof payload !== 'object' || !('items' in payload))
    return null;
  const items = (payload as { items?: unknown }).items;
  if (!Array.isArray(items)) return null;
  return items.flatMap((item): ActivityOrderIdentity[] => {
    if (!item || typeof item !== 'object') return [];
    const row = item as Record<string, unknown>;
    const hasIdentity =
      typeof row.client_order_id === 'string' ||
      typeof row.exchange_order_id === 'string' ||
      typeof row.execution_order_id === 'string';
    if (!hasIdentity) return [];
    return [
      {
        timestamp: finiteNumber(row.timestamp) ? row.timestamp : null,
        symbol: typeof row.symbol === 'string' ? row.symbol : null,
        side: typeof row.side === 'string' ? row.side : null,
        execution_order_id:
          typeof row.execution_order_id === 'string'
            ? row.execution_order_id
            : null,
        exchange_order_id:
          typeof row.exchange_order_id === 'string'
            ? row.exchange_order_id
            : null,
        client_order_id:
          typeof row.client_order_id === 'string' ? row.client_order_id : null,
        parent_order_id:
          typeof row.parent_order_id === 'string' ? row.parent_order_id : null,
        decision_id:
          typeof row.decision_id === 'string' ? row.decision_id : null,
        strategy: typeof row.strategy === 'string' ? row.strategy : null,
        order_type: typeof row.order_type === 'string' ? row.order_type : null,
        limit_price: finiteNumber(row.limit_price) ? row.limit_price : null,
        submitted_limit_price: finiteNumber(row.submitted_limit_price)
          ? row.submitted_limit_price
          : null,
        quantity: finiteNumber(row.quantity) ? row.quantity : null,
        filled_quantity: finiteNumber(row.filled_quantity)
          ? row.filled_quantity
          : null,
        average_price: finiteNumber(row.average_price)
          ? row.average_price
          : null,
        status: typeof row.status === 'string' ? row.status : null,
      },
    ];
  });
}

export type ActivityOnlyTerminalOrder = {
  key: string;
  activity: ActivityOrderIdentity;
};

export type LifecycleHistory = {
  orders: LifecycleOrder[];
  barrierOrders: LifecycleBarrier[];
  activeOrders: LifecycleOrder[];
  activeBarrierOrders: LifecycleBarrier[];
  terminalPaths: TerminalOrderPath[];
  hasMoreOrders: boolean | null;
  hasMoreBarrierOrders: boolean | null;
  nextOrdersCursor: string | null;
  nextBarrierOrdersCursor: string | null;
  executionPathsTruncated: boolean | null;
};

export type OrdersPositionsPopulation = 'autotrader' | 'scouts';
export type ScoutOutcomeProjection = {
  openRows: AutoTraderScoutPosition[];
  resolvedRows: AutoTraderScoutPosition[];
  resolvedMeanNetReturnPercent: number | null;
  openRowsWithMarkouts: number;
  resolvedRowsWithMarkouts: number;
};

export function projectScoutOutcomes(
  rows: readonly AutoTraderScoutPosition[],
): ScoutOutcomeProjection {
  const openRows = rows.filter((row) => row.status === 'Open');
  const resolvedRows = rows.filter((row) => row.status !== 'Open');
  const returns = resolvedRows.flatMap((row) =>
    typeof row.netReturnPercent === 'number' &&
    Number.isFinite(row.netReturnPercent)
      ? [row.netReturnPercent]
      : [],
  );
  return {
    openRows,
    resolvedRows,
    resolvedMeanNetReturnPercent: returns.length
      ? returns.reduce((sum, value) => sum + value, 0) / returns.length
      : null,
    openRowsWithMarkouts: openRows.filter(
      (row) => Object.keys(row.horizonMarkouts ?? {}).length > 0,
    ).length,
    resolvedRowsWithMarkouts: resolvedRows.filter(
      (row) => Object.keys(row.horizonMarkouts ?? {}).length > 0,
    ).length,
  };
}

export type OrdersPositionsState = {
  population: OrdersPositionsPopulation;
  loading: boolean;
  pmAvailable: boolean;
  pmError?: string;
  outcomesLoading: boolean;
  outcomesError?: string;
  operationalSummary: OperationalPositionsSummary | null;
  positions: AutoTraderOutcome[];
  closedPositions: ClosedPositionRecord[];
  scoutRows: AutoTraderScoutPosition[];
  scoutProjection: ScoutOutcomeProjection;
  scoutSource: ScoutSourceFilter;
  scoutStatus: ScoutStatusFilter;
  scoutPage: number;
  scoutPageSize: number;
  scoutPageCount: number;
  scoutTotalRows: number;
  scoutHasPrevious: boolean;
  scoutHasNext: boolean;
  scoutCoverage?: ScoutWorkerCoverage;
  scoutWorkerErrors: ScoutWorkerError[];
  scoutWorkerTimings: ScoutWorkerTiming[];
  scoutLoading: boolean;
  scoutError?: string;
  scoutUpdatedAtMs: number | null;
  scoutCounts: { open: number; completed: number };
  scoutOpenByStrategy: Array<{ strategy: string; count: number }>;
  activityOrders: ActivityOrderIdentity[];
  paperFillEvidence?: PaperExchangeFillEvidence | null;
  paperFillError?: string;
  history: LifecycleHistory;
  fetchedAtMs: number | null;
  openSort?: PositionSort;
  closedSort?: ClosedSort;
};

export type PositionSort = {
  key:
    | 'symbol'
    | 'strategy'
    | 'side'
    | 'quantity'
    | 'holding'
    | 'notional'
    | 'net';
  direction: 'asc' | 'desc';
};

export type ClosedSort = {
  key:
    | 'symbol'
    | 'strategy'
    | 'side'
    | 'closedAt'
    | 'duration'
    | 'net'
    | 'fees';
  direction: 'asc' | 'desc';
};

export type ClosedPositionRecord = AutoTraderOutcome & {
  fillDetails: AutoTraderOutcome[];
  exitExecutionPrice?: number;
};

export type PositionStructureOverlay = {
  status: 'known' | 'unknown' | 'stale';
  lifecycle: 'confirmed' | 'invalidated' | 'expired' | 'unknown';
  subsequentLifecycle?: {
    state: 'invalidated' | 'expired';
    atMs: number;
  };
  hindsight: 'not_provided';
  basis: 'decision_time';
  policyReferenceStatus: 'known' | 'unknown';
  geometryStatus: 'complete' | 'partial' | 'unavailable';
  direction?: string;
  timeframe?: string;
  attribution?: StructureAttribution;
  policyReference?: StructurePolicyReference;
  harmonicEvidence?: {
    measuredRatios: Array<{ name: string; value: number }>;
    ratioResiduals: Array<{ name: string; value: number }>;
    completionZone?: { lower: number; upper: number; atr?: number };
  };
  points: Array<{ timestamp: number; price: number; role: string }>;
  decisionAtMs?: number;
  occurrenceTimeMs?: number;
  detectedAtMs?: number;
  confirmedAtMs?: number;
  invalidatedAtMs?: number;
  expiredAtMs?: number;
  expiryAtMs?: number;
};

/** Projects persisted trade lineage onto the trade's existing path chart. */
export function projectPositionStructureOverlay(
  position: AutoTraderOutcome,
  chartSymbol = position.symbol,
): PositionStructureOverlay | undefined {
  const normalize = (symbol: string) =>
    symbol.replace(/[^a-z0-9]/gi, '').toUpperCase();
  if (!chartSymbol || normalize(chartSymbol) !== normalize(position.symbol))
    return undefined;
  const attribution = position.structureAttribution;
  const context = attribution?.context;
  const completeIdentity = Boolean(
    attribution?.schemaVersion &&
      attribution.catalogueId &&
      attribution.detectorId &&
      attribution.detectorVersion &&
      attribution.variantId &&
      attribution.parametersSha256 &&
      attribution.opportunityClusterId &&
      attribution.armRole,
  );
  const time = context?.occurred_at_ms;
  const decisionAtMs = position.decisionAt;
  if (!Number.isFinite(decisionAtMs) || decisionAtMs! <= 0) {
    return {
      status: 'unknown',
      lifecycle: 'unknown',
      hindsight: 'not_provided',
      basis: 'decision_time',
      geometryStatus: 'unavailable',
      ...(context?.direction ? { direction: context.direction } : {}),
      ...(context?.timeframe ? { timeframe: context.timeframe } : {}),
      policyReferenceStatus: position.structurePolicyReference
        ? 'known'
        : 'unknown',
      ...(attribution ? { attribution } : {}),
      ...(position.structurePolicyReference
        ? { policyReference: position.structurePolicyReference }
        : {}),
      points: [],
      ...(typeof time === 'number' && Number.isFinite(time)
        ? { occurrenceTimeMs: time }
        : {}),
      ...(typeof context?.detected_at_ms === 'number'
        ? { detectedAtMs: context.detected_at_ms }
        : {}),
      ...(typeof context?.confirmed_at_ms === 'number'
        ? { confirmedAtMs: context.confirmed_at_ms }
        : {}),
    };
  }
  const decisionTimeMs = decisionAtMs!;
  const patternGeometry = context?.structure_pattern_geometry;
  const reversalGeometry = context?.structure_geometry;
  const rawPivots = patternGeometry?.pivots ?? reversalGeometry?.pivots;
  const formationConfirmedAt =
    patternGeometry?.confirmed_at_ms ?? context?.confirmed_at_ms;
  const formationConfirmedByDecision =
    Number.isFinite(formationConfirmedAt) &&
    formationConfirmedAt! <= decisionTimeMs;
  const confirmations = patternGeometry?.pivot_confirmation_at_ms;
  const detections = patternGeometry?.pivot_detection_at_ms;
  const points: PositionStructureOverlay['points'] = [];
  let geometryStatus: PositionStructureOverlay['geometryStatus'] =
    'unavailable';
  if (
    Array.isArray(rawPivots) &&
    rawPivots.length > 0 &&
    formationConfirmedByDecision
  ) {
    const validPatternTimes =
      !patternGeometry ||
      (Array.isArray(confirmations) &&
        Array.isArray(detections) &&
        confirmations.length === rawPivots.length &&
        detections.length === rawPivots.length);
    const sourceConfirmedAt = context?.confirmed_at_ms;
    const allowed = rawPivots.flatMap((pivot, index) => {
      if (
        !Array.isArray(pivot) ||
        pivot.length !== 2 ||
        !Number.isFinite(pivot[0]) ||
        !Number.isFinite(pivot[1]) ||
        pivot[0] <= 0 ||
        pivot[1] <= 0
      ) {
        return [];
      }
      const detectedAt = detections?.[index] ?? sourceConfirmedAt;
      const confirmedAt = confirmations?.[index] ?? sourceConfirmedAt;
      // A pivot whose detection/confirmation was not observable by entry is
      // never drawn on the decision-time chart.
      if (
        !Number.isFinite(detectedAt) ||
        !Number.isFinite(confirmedAt) ||
        detectedAt! > decisionTimeMs ||
        confirmedAt! > decisionTimeMs ||
        detectedAt! < pivot[0] ||
        confirmedAt! < detectedAt!
      ) {
        return [];
      }
      const isInvalidationAnchor =
        patternGeometry?.invalidation_anchor_index === index;
      points.push({
        timestamp: pivot[0],
        price: pivot[1],
        role: isInvalidationAnchor
          ? 'invalidation anchor'
          : `pivot ${index + 1}`,
      });
      return [index];
    });
    geometryStatus =
      allowed.length === rawPivots.length && validPatternTimes
        ? 'complete'
        : allowed.length > 0
          ? 'partial'
          : 'unavailable';
    const confirmationTime =
      patternGeometry?.confirmed_at_ms ?? context?.confirmed_at_ms;
    if (
      Number.isFinite(confirmationTime) &&
      confirmationTime! <= decisionTimeMs
    ) {
      const invalidation =
        patternGeometry?.invalidation_level ??
        reversalGeometry?.invalidation_level;
      const invalidationAnchor = patternGeometry?.invalidation_anchor_index;
      const invalidationTimestamp =
        Number.isInteger(invalidationAnchor) &&
        invalidationAnchor! >= 0 &&
        invalidationAnchor! < rawPivots.length
          ? rawPivots[invalidationAnchor!]?.[0]
          : confirmationTime;
      if (
        typeof invalidation === 'number' &&
        Number.isFinite(invalidation) &&
        invalidation > 0 &&
        Number.isFinite(invalidationTimestamp) &&
        invalidationTimestamp! <= decisionTimeMs
      ) {
        points.push({
          timestamp: invalidationTimestamp!,
          price: invalidation,
          role: 'invalidation level',
        });
      }
      const target = patternGeometry?.target_level ?? context?.target_level;
      if (typeof target === 'number' && Number.isFinite(target) && target > 0) {
        points.push({
          timestamp: confirmationTime!,
          price: target,
          role: 'target',
        });
      }
    }
  }
  const scalarConfirmationIsDecisionTime = formationConfirmedByDecision;
  if (
    !points.length &&
    context &&
    typeof time === 'number' &&
    Number.isFinite(time) &&
    scalarConfirmationIsDecisionTime
  ) {
    for (const [price, role] of [
      [context.level, 'level'],
      [context.sweep_extreme, 'sweep extreme'],
      [context.target_level, 'target'],
    ] as const) {
      if (typeof price === 'number' && Number.isFinite(price) && price > 0) {
        points.push({ timestamp: time, price, role });
      }
    }
    if (points.length) geometryStatus = 'complete';
  }
  const expiryAtMs =
    patternGeometry?.expiry_at_ms ?? context?.expiry_at_ms ?? undefined;
  const invalidatedAtMs =
    patternGeometry?.invalidated_at_ms ??
    context?.invalidated_at_ms ??
    undefined;
  const expiredAtMs =
    patternGeometry?.expired_at_ms ?? context?.expired_at_ms ?? undefined;
  const decisionTerminalEvents = [
    ...(Number.isFinite(invalidatedAtMs) && invalidatedAtMs! <= decisionTimeMs
      ? [{ state: 'invalidated' as const, atMs: invalidatedAtMs! }]
      : []),
    ...(Number.isFinite(expiredAtMs) && expiredAtMs! <= decisionTimeMs
      ? [{ state: 'expired' as const, atMs: expiredAtMs! }]
      : []),
    ...(Number.isFinite(expiryAtMs) && expiryAtMs! <= decisionTimeMs
      ? [{ state: 'expired' as const, atMs: expiryAtMs! }]
      : []),
  ].sort((left, right) => left.atMs - right.atMs);
  const decisionTerminalLifecycle = decisionTerminalEvents[0]?.state;
  const laterTerminalEvents = [
    ...(Number.isFinite(invalidatedAtMs) && invalidatedAtMs! > decisionTimeMs
      ? [{ state: 'invalidated' as const, atMs: invalidatedAtMs! }]
      : []),
    ...(Number.isFinite(expiredAtMs) && expiredAtMs! > decisionTimeMs
      ? [{ state: 'expired' as const, atMs: expiredAtMs! }]
      : []),
  ].sort((left, right) => left.atMs - right.atMs);
  const subsequentLifecycle = laterTerminalEvents[0];
  const staleAtDecision =
    (Number.isFinite(expiryAtMs) && expiryAtMs! <= decisionTimeMs) ||
    (Number.isFinite(invalidatedAtMs) && invalidatedAtMs! <= decisionTimeMs) ||
    (Number.isFinite(expiredAtMs) && expiredAtMs! <= decisionTimeMs);
  if (staleAtDecision) points.length = 0;
  const harmonicGeometry = patternGeometry?.harmonic_geometry;
  const harmonicSourceConfirmedByDecision =
    completeIdentity &&
    attribution?.detectorId === 'HARM-ABCD:v1' &&
    patternGeometry?.detector_id === 'HARM-ABCD:v1' &&
    Number.isFinite(patternGeometry.confirmed_at_ms) &&
    patternGeometry.confirmed_at_ms! <= decisionTimeMs &&
    formationConfirmedByDecision &&
    !staleAtDecision;
  const harmonicEvidence = harmonicSourceConfirmedByDecision
    ? (() => {
        const entries = (values: Record<string, number> | undefined) =>
          Object.entries(values ?? {})
            .filter(
              ([name, value]) =>
                name.length > 0 && finiteNumber(value) && value >= 0,
            )
            .sort(([left], [right]) => left.localeCompare(right))
            .map(([name, value]) => ({ name, value }));
        const lower = harmonicGeometry?.completion_zone_lower;
        const upper = harmonicGeometry?.completion_zone_upper;
        const atr = harmonicGeometry?.completion_zone_atr;
        const completionZone =
          finiteNumber(lower) &&
          lower > 0 &&
          finiteNumber(upper) &&
          upper > lower
            ? {
                lower,
                upper,
                ...(finiteNumber(atr) && atr > 0 ? { atr } : {}),
              }
            : undefined;
        const measuredRatios = entries(harmonicGeometry?.measured_ratios);
        const ratioResiduals = entries(harmonicGeometry?.ratio_residuals);
        return measuredRatios.length || ratioResiduals.length || completionZone
          ? {
              measuredRatios,
              ratioResiduals,
              ...(completionZone ? { completionZone } : {}),
            }
          : undefined;
      })()
    : undefined;
  return {
    status: staleAtDecision
      ? 'stale'
      : completeIdentity && !Number.isFinite(formationConfirmedAt)
        ? 'unknown'
        : completeIdentity && formationConfirmedByDecision
          ? 'known'
          : 'unknown',
    lifecycle:
      decisionTerminalLifecycle ??
      (typeof context?.confirmed_at_ms === 'number' &&
      Number.isFinite(context.confirmed_at_ms) &&
      context.confirmed_at_ms <= decisionTimeMs
        ? 'confirmed'
        : 'unknown'),
    ...(subsequentLifecycle ? { subsequentLifecycle } : {}),
    hindsight: 'not_provided',
    basis: 'decision_time',
    geometryStatus: staleAtDecision ? 'unavailable' : geometryStatus,
    ...(context?.direction ? { direction: context.direction } : {}),
    ...(context?.timeframe ? { timeframe: context.timeframe } : {}),
    policyReferenceStatus: position.structurePolicyReference
      ? 'known'
      : 'unknown',
    ...(attribution ? { attribution } : {}),
    ...(position.structurePolicyReference
      ? { policyReference: position.structurePolicyReference }
      : {}),
    ...(harmonicEvidence ? { harmonicEvidence } : {}),
    points,
    decisionAtMs,
    ...(typeof time === 'number' && Number.isFinite(time)
      ? { occurrenceTimeMs: time }
      : {}),
    ...(typeof context?.detected_at_ms === 'number'
      ? { detectedAtMs: context.detected_at_ms }
      : {}),
    ...(typeof context?.confirmed_at_ms === 'number'
      ? { confirmedAtMs: context.confirmed_at_ms }
      : {}),
    ...(typeof expiryAtMs === 'number' ? { expiryAtMs } : {}),
    ...(typeof invalidatedAtMs === 'number' ? { invalidatedAtMs } : {}),
    ...(typeof expiredAtMs === 'number' ? { expiredAtMs } : {}),
  };
}

export type OpenPositionPnlMarker = {
  label: string;
  value: number;
  kind: 'stop' | 'target' | 'dynamic' | 'current' | 'entry';
  detail?: string;
  tooltip?: string;
};

function finiteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

function entryRelativePriceMove(
  position: AutoTraderOutcome,
  price: number | null | undefined,
): number | undefined {
  const operational = position.operationalPosition;
  const entry = operational?.average_entry_price;
  const quantity = operational?.quantity;
  if (
    !finiteNumber(price) ||
    price <= 0 ||
    !finiteNumber(entry) ||
    entry <= 0 ||
    !finiteNumber(quantity) ||
    Math.abs(quantity) <= 1e-12
  )
    return undefined;
  return (price / entry - 1) * Math.sign(quantity) * 100;
}

/** Converts an AutoTrader net-return threshold into its executable price move. */
function netReturnThresholdMove(
  position: AutoTraderOutcome,
  netReturnPercent: number,
  exitFeeRate: number | null | undefined,
): number | undefined {
  const operational = position.operationalPosition;
  const quantity = operational?.quantity;
  const entry = operational?.average_entry_price;
  const entryFeeCashflow = operational?.entry_fees_quote;
  if (
    !finiteNumber(quantity) ||
    Math.abs(quantity) <= 1e-12 ||
    !finiteNumber(entry) ||
    entry <= 0 ||
    !finiteNumber(entryFeeCashflow) ||
    entryFeeCashflow > 0 ||
    !finiteNumber(netReturnPercent) ||
    !finiteNumber(exitFeeRate) ||
    exitFeeRate < 0 ||
    exitFeeRate >= 1
  ) {
    return undefined;
  }

  const absoluteQuantity = Math.abs(quantity);
  const denominator = quantity - absoluteQuantity * exitFeeRate;
  if (!Number.isFinite(denominator) || Math.abs(denominator) <= 1e-12)
    return undefined;
  const targetNetQuote = absoluteQuantity * entry * (netReturnPercent / 100);
  const targetPrice =
    (targetNetQuote + quantity * entry - entryFeeCashflow) / denominator;
  return entryRelativePriceMove(position, targetPrice);
}

/** Positions the current mark, break-even and protection against entry price. */
export function projectOpenPositionCurrentMove(
  position: AutoTraderOutcome,
): number | undefined {
  return entryRelativePriceMove(
    position,
    position.operationalPosition?.executable_mark,
  );
}

export function projectOpenPositionBreakevenMove(
  position: AutoTraderOutcome,
): number | undefined {
  return entryRelativePriceMove(
    position,
    position.operationalPosition?.breakeven_price,
  );
}

/** Projects entry-relative policy thresholds onto the open-position bar axis. */
export function projectOpenPositionPnlMarkers(
  position: AutoTraderOutcome,
): OpenPositionPnlMarker[] {
  const operational = position.operationalPosition;
  const markers: OpenPositionPnlMarker[] = [];
  for (const [index, marker] of (
    operational?.protection_markers ?? []
  ).entries()) {
    const value = entryRelativePriceMove(position, marker.trigger_price);
    if (value === undefined) continue;
    const orderKind = (marker.order_kind ?? '').toLowerCase();
    const kind = /stop|loss/.test(orderKind)
      ? 'stop'
      : /take|profit/.test(orderKind)
        ? 'target'
        : 'dynamic';
    markers.push({
      label: `PM ${marker.order_kind ?? `trigger ${index + 1}`}`,
      value,
      kind,
      detail: finiteNumber(marker.projected_net_return_percent)
        ? `net ${marker.projected_net_return_percent >= 0 ? '+' : ''}${marker.projected_net_return_percent.toFixed(2)}%`
        : undefined,
    });
  }

  const hasExactEffectiveThresholds =
    position.currentThresholdCompatibility === false &&
    position.exitControlMode !== 'signal_managed' &&
    !(position.stopLossActive === false && position.takeProfitActive === false);
  if (
    hasExactEffectiveThresholds &&
    position.stopLossActive !== false &&
    !markers.some((marker) => marker.kind === 'stop') &&
    finiteNumber(position.currentEffectiveStopLossPercent) &&
    position.currentEffectiveStopLossPercent > 0
  ) {
    const value = netReturnThresholdMove(
      position,
      -Math.abs(position.currentEffectiveStopLossPercent),
      operational?.projected_exit_fee_rate,
    );
    if (value !== undefined) {
      markers.push({
        label: 'SL',
        value,
        kind: 'stop',
        detail: `net stop -${Math.abs(position.currentEffectiveStopLossPercent).toFixed(2)}%`,
      });
    }
  }
  if (
    hasExactEffectiveThresholds &&
    position.takeProfitActive !== false &&
    !markers.some((marker) => marker.kind === 'target') &&
    finiteNumber(position.currentEffectiveTakeProfitPercent) &&
    position.currentEffectiveTakeProfitPercent > 0
  ) {
    const profitExitFeeRate =
      position.entryPolicy === 'exploratory'
        ? operational?.estimated_exit_fee_rate
        : operational?.projected_exit_fee_rate;
    const value = netReturnThresholdMove(
      position,
      Math.abs(position.currentEffectiveTakeProfitPercent),
      profitExitFeeRate,
    );
    if (value !== undefined) {
      markers.push({
        label: 'TP',
        value,
        kind: 'target',
        detail: `net target +${Math.abs(position.currentEffectiveTakeProfitPercent).toFixed(2)}%`,
      });
    }
  }

  const profitProtection = position.exitParameterProvenance?.profit_protection;
  const activationPrice = profitProtection?.activation_price;
  if (
    typeof profitProtection?.source === 'string' &&
    profitProtection.source.trim() &&
    profitProtection.activation_price_basis ===
      'net_return_after_entry_and_profit_exit_fees' &&
    finiteNumber(activationPrice) &&
    activationPrice > 0 &&
    finiteNumber(profitProtection.activation_percent) &&
    profitProtection.activation_percent > 0
  ) {
    const activationMove = entryRelativePriceMove(position, activationPrice);
    if (activationMove === undefined) return markers;
    markers.push({
      label: 'PP activation level',
      value: activationMove,
      kind: 'dynamic',
      detail: `net activation +${profitProtection.activation_percent.toFixed(2)}%`,
      tooltip:
        'Modeled PP peak activation level. PP exits only after a giveback reaches its minimum net lock; this is not an armed Position Management stop.',
    });
  }
  return markers;
}

function stableOutcomeTradeId(outcome: AutoTraderOutcome): string | null {
  const value =
    outcome.tradeId ?? outcome.ledgerTrade?.lifecycle?.trade_id ?? null;
  return typeof value === 'string' && value.trim() ? value.trim() : null;
}

/**
 * A closed ledger summary and its fill rows are one position only when the
 * canonical trade ID matches exactly. Rows without that identity stay separate.
 */
export function groupClosedPositionRows(
  rows: readonly AutoTraderOutcome[],
): ClosedPositionRecord[] {
  const summariesByTradeId = new Map<string, AutoTraderOutcome[]>();
  for (const row of rows) {
    if (!row.rowId.startsWith('ledger-summary:')) continue;
    const tradeId = stableOutcomeTradeId(row);
    if (!tradeId) continue;
    const summaries = summariesByTradeId.get(tradeId) ?? [];
    summaries.push(row);
    summariesByTradeId.set(tradeId, summaries);
  }
  const fillsByTradeId = new Map<string, AutoTraderOutcome[]>();
  const groupedFillIds = new Set<string>();
  for (const row of rows) {
    if (!row.rowId.startsWith('ledger-trade:')) continue;
    const tradeId = stableOutcomeTradeId(row);
    if (!tradeId || summariesByTradeId.get(tradeId)?.length !== 1) continue;
    const fills = fillsByTradeId.get(tradeId) ?? [];
    fills.push(row);
    fillsByTradeId.set(tradeId, fills);
    groupedFillIds.add(row.rowId);
  }
  return rows
    .filter((row) => !groupedFillIds.has(row.rowId))
    .map((row) => {
      const fillDetails = row.rowId.startsWith('ledger-summary:')
        ? (fillsByTradeId.get(stableOutcomeTradeId(row) ?? '') ?? [])
        : [];
      const entrySide = row.side.toLowerCase();
      const closeSide =
        entrySide === 'buy' ? 'sell' : entrySide === 'sell' ? 'buy' : null;
      const closingFills = closeSide
        ? fillDetails
            .map((fill) => fill.ledgerTrade)
            .filter((trade): trade is NonNullable<typeof trade> => {
              if (!trade || trade.side !== closeSide) return false;
              return (
                finiteNumber(trade.quantity) &&
                trade.quantity > 0 &&
                finiteNumber(trade.execution_price) &&
                trade.execution_price > 0
              );
            })
        : [];
      const closingQuantity = closingFills.reduce(
        (total, trade) => total + trade.quantity,
        0,
      );
      const exitExecutionPrice =
        closingQuantity > 0
          ? closingFills.reduce(
              (notional, trade) =>
                notional + trade.quantity * trade.execution_price,
              0,
            ) / closingQuantity
          : undefined;
      return {
        ...row,
        fillDetails,
        exitExecutionPrice,
      };
    });
}

function compareNullable(left: unknown, right: unknown): number {
  if (left === right) return 0;
  if (left === undefined || left === null || left === '') return 1;
  if (right === undefined || right === null || right === '') return -1;
  if (typeof left === 'number' && typeof right === 'number')
    return left - right;
  return String(left).localeCompare(String(right), undefined, {
    numeric: true,
    sensitivity: 'base',
  });
}

function compareWithMissingLast(
  left: unknown,
  right: unknown,
  sign: number,
): number {
  const leftMissing = left === undefined || left === null || left === '';
  const rightMissing = right === undefined || right === null || right === '';
  if (leftMissing || rightMissing)
    return leftMissing === rightMissing ? 0 : leftMissing ? 1 : -1;
  return sign * compareNullable(left, right);
}

export function sortOpenPositions(
  rows: readonly AutoTraderOutcome[],
  sort: PositionSort,
): AutoTraderOutcome[] {
  const value = (row: AutoTraderOutcome): unknown => {
    switch (sort.key) {
      case 'symbol':
        return row.symbol;
      case 'strategy':
        return row.strategy;
      case 'side':
        return row.direction || row.side;
      case 'quantity':
        return Math.abs(row.remainingQuantity ?? row.quantity);
      case 'holding':
        return row.openedAt;
      case 'notional':
        return row.entryNotionalUsd;
      case 'net':
        return row.netPnlUsd;
    }
  };
  const sign = sort.direction === 'asc' ? 1 : -1;
  return [...rows].sort((left, right) =>
    compareWithMissingLast(value(left), value(right), sign),
  );
}

export function sortClosedPositions(
  rows: readonly ClosedPositionRecord[],
  sort: ClosedSort,
): ClosedPositionRecord[] {
  const value = (row: ClosedPositionRecord): unknown => {
    switch (sort.key) {
      case 'symbol':
        return row.symbol;
      case 'strategy':
        return row.strategy;
      case 'side':
        return row.direction || row.side;
      case 'closedAt':
        return row.closedAt;
      case 'duration':
        return row.closedAt === undefined
          ? undefined
          : row.closedAt - row.openedAt;
      case 'net':
        return row.netPnlUsd;
      case 'fees':
        return row.totalFees;
    }
  };
  const sign = sort.direction === 'asc' ? 1 : -1;
  return [...rows].sort((left, right) =>
    compareWithMissingLast(value(left), value(right), sign),
  );
}

function nextSort<K extends string>(
  current: { key: K; direction: 'asc' | 'desc' },
  key: K,
) {
  return {
    key,
    direction:
      current.key === key && current.direction === 'asc'
        ? ('desc' as const)
        : ('asc' as const),
  };
}

const emptyHistory: LifecycleHistory = {
  orders: [],
  barrierOrders: [],
  activeOrders: [],
  activeBarrierOrders: [],
  terminalPaths: [],
  hasMoreOrders: null,
  hasMoreBarrierOrders: null,
  nextOrdersCursor: null,
  nextBarrierOrdersCursor: null,
  executionPathsTruncated: null,
};

const emptyState: OrdersPositionsState = {
  population: 'autotrader',
  loading: true,
  pmAvailable: false,
  outcomesLoading: true,
  operationalSummary: null,
  positions: [],
  closedPositions: [],
  scoutRows: [],
  scoutProjection: projectScoutOutcomes([]),
  scoutSource: 'all',
  scoutStatus: 'open',
  scoutPage: 0,
  scoutPageSize: 50,
  scoutPageCount: 0,
  scoutTotalRows: 0,
  scoutHasPrevious: false,
  scoutHasNext: false,
  scoutWorkerErrors: [],
  scoutWorkerTimings: [],
  scoutLoading: true,
  scoutUpdatedAtMs: null,
  scoutCounts: { open: 0, completed: 0 },
  scoutOpenByStrategy: [],
  activityOrders: [],
  paperFillEvidence: null,
  history: emptyHistory,
  fetchedAtMs: null,
  openSort: { key: 'symbol', direction: 'asc' },
  closedSort: { key: 'closedAt', direction: 'desc' },
};

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function stringOrNull(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value.trim() : null;
}

function arrayOrEmpty<T>(value: unknown): T[] {
  return Array.isArray(value) ? (value as T[]) : [];
}

export function parseLifecycleHistory(
  payload: unknown,
): LifecycleHistory | null {
  const root = record(payload);
  if (
    !root ||
    !Array.isArray(root.orders) ||
    !Array.isArray(root.barrier_orders) ||
    !Array.isArray(root.active_orders) ||
    !Array.isArray(root.active_barrier_orders)
  )
    return null;
  return {
    orders: root.orders as LifecycleOrder[],
    barrierOrders: root.barrier_orders as LifecycleBarrier[],
    activeOrders: root.active_orders as LifecycleOrder[],
    activeBarrierOrders: root.active_barrier_orders as LifecycleBarrier[],
    terminalPaths: arrayOrEmpty<TerminalOrderPath>(root.execution_paths),
    hasMoreOrders:
      typeof root.has_more_orders === 'boolean' ? root.has_more_orders : null,
    hasMoreBarrierOrders:
      typeof root.has_more_barrier_orders === 'boolean'
        ? root.has_more_barrier_orders
        : null,
    nextOrdersCursor: stringOrNull(root.next_orders_cursor),
    nextBarrierOrdersCursor: stringOrNull(root.next_barrier_orders_cursor),
    executionPathsTruncated:
      typeof root.execution_paths_truncated === 'boolean'
        ? root.execution_paths_truncated
        : null,
  };
}

function idSet(
  values: Array<{ execution?: unknown; client?: unknown; parent?: unknown }>,
): Set<string> {
  const result = new Set<string>();
  for (const value of values) {
    if (typeof value.execution === 'string' && value.execution.trim())
      result.add(`execution:${value.execution.trim()}`);
    if (typeof value.client === 'string' && value.client.trim())
      result.add(`client:${value.client.trim()}`);
    if (typeof value.parent === 'string' && value.parent.trim())
      result.add(`parent:${value.parent.trim()}`);
  }
  return result;
}

function pmOrderIds(order: LifecycleOrder): Set<string> {
  return idSet([
    {
      execution: order.id,
      client: order.client_order_id,
      parent: order.parent_order_id,
    },
  ]);
}

function activityOrderIds(order: ActivityOrderIdentity): Set<string> {
  return idSet([
    {
      execution: order.execution_order_id,
      client: order.client_order_id,
      parent: order.parent_order_id,
    },
    {
      execution: order.exchange_order_id,
    },
  ]);
}

function activityHasUniquePmRecord(
  activity: ActivityOrderIdentity,
  pmOrders: readonly LifecycleOrder[],
): boolean {
  const activityIds = activityOrderIds(activity);
  return (
    pmOrders.filter((order) =>
      [...activityIds].some((id) => pmOrderIds(order).has(id)),
    ).length === 1
  );
}

export function linkActivityOrder(
  order: LifecycleOrder,
  activityOrders: readonly ActivityOrderIdentity[],
): ActivityOrderIdentity | null {
  const pmIds = pmOrderIds(order);
  if (pmIds.size === 0) return null;
  const matches = activityOrders.filter((activity) =>
    [...pmIds].some((id) => activityOrderIds(activity).has(id)),
  );
  return matches.length === 1 ? matches[0] : null;
}

function hasTerminalActivityStatus(order: ActivityOrderIdentity): boolean {
  const status =
    typeof order.status === 'string' ? order.status.trim().toLowerCase() : '';
  return /^(filled|complete|completed|closed|expired|expired_without_full_fill|expired_or_cancelled|partially_filled_closed|cancelled|canceled|rejected|failed|terminated)$/.test(
    status,
  );
}

export function buildActivityOnlyTerminalOrders(
  activityOrders: readonly ActivityOrderIdentity[],
  pmOrders: readonly LifecycleOrder[],
  limit = MAX_ACTIVITY_ONLY_TERMINAL_ORDERS,
): {
  rows: ActivityOnlyTerminalOrder[];
  sourceCount: number;
  truncated: boolean;
} {
  const sourceRows = activityOrders.filter((activity) => {
    if (!hasTerminalActivityStatus(activity)) return false;
    return !activityHasUniquePmRecord(activity, pmOrders);
  });
  const sorted = sourceRows
    .slice()
    .sort((left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0));
  const rows = sorted.slice(0, Math.max(0, limit)).map((activity, index) => ({
    key:
      activity.execution_order_id ??
      activity.client_order_id ??
      activity.parent_order_id ??
      activity.decision_id ??
      `activity-record-${index}`,
    activity,
  }));
  return {
    rows,
    sourceCount: sorted.length,
    truncated: sorted.length > rows.length,
  };
}

const ACTIVE_ORDER_STATUSES = new Set([
  'active',
  'open',
  'pending',
  'partially_filled',
  'resting',
]);

function hasConcreteExchangeOrderIdentity(
  activity: ActivityOrderIdentity,
): boolean {
  const identity =
    activity.execution_order_id ?? activity.exchange_order_id ?? '';
  return (
    identity.length > 0 && !identity.startsWith('autotrader:v1:opportunity:')
  );
}

/** Preserve exact AutoTrader order identities when PM has not reconciled them yet. */
export function buildActivityOnlyActiveOrders(
  activityOrders: readonly ActivityOrderIdentity[],
  pmOrders: readonly LifecycleOrder[],
): LifecycleOrder[] {
  const latestByIdentity = new Map<string, ActivityOrderIdentity>();
  for (const activity of mergeActivityOrderIdentities(activityOrders)) {
    const identity =
      activity.execution_order_id ??
      activity.exchange_order_id ??
      activity.client_order_id ??
      activity.parent_order_id;
    if (!identity) continue;
    const previous = latestByIdentity.get(identity);
    if ((previous?.timestamp ?? 0) <= (activity.timestamp ?? 0))
      latestByIdentity.set(identity, activity);
  }
  return [...latestByIdentity.values()]
    .filter((activity) => {
      const status = activity.status?.trim().toLowerCase();
      return (
        !!status &&
        (ACTIVE_ORDER_STATUSES.has(status) ||
          (status === 'accepted' &&
            hasConcreteExchangeOrderIdentity(activity))) &&
        !activityHasUniquePmRecord(activity, pmOrders)
      );
    })
    .sort((left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0))
    .map((activity) => ({
      id:
        activity.execution_order_id ??
        activity.exchange_order_id ??
        activity.client_order_id ??
        activity.parent_order_id,
      execution_order_id:
        activity.execution_order_id ?? activity.exchange_order_id,
      exchange_order_id:
        activity.exchange_order_id ?? activity.execution_order_id,
      client_order_id: activity.client_order_id,
      parent_order_id: activity.parent_order_id,
      symbol: activity.symbol,
      side: activity.side,
      order_type: activity.order_type,
      limit_price:
        activity.limit_price ?? activity.submitted_limit_price ?? null,
      quantity: activity.quantity,
      filled_quantity: activity.filled_quantity,
      timestamp: activity.timestamp,
      status: activity.status,
      lifecycle: { source: 'auto_trader_activity', execution_mode: 'paper' },
    }));
}

export function parsePaperExchangeFillEvidence(
  payload: unknown,
): PaperExchangeFillEvidence | null {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload))
    return null;
  const value = payload as Record<string, unknown>;
  if (
    !['available', 'partial'].includes(String(value.sourceStatus)) ||
    typeof value.sourceEpoch !== 'string' ||
    typeof value.retrievedAtMs !== 'number' ||
    !Array.isArray(value.items) ||
    !['complete', 'partial'].includes(String(value.totalStatus))
  )
    return null;
  const items = value.items.flatMap((raw): PaperExchangeFill[] => {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return [];
    const item = raw as Record<string, unknown>;
    if (
      typeof item.sourceCursor !== 'number' ||
      typeof item.executionId !== 'string' ||
      typeof item.orderId !== 'string' ||
      typeof item.symbol !== 'string' ||
      typeof item.side !== 'string' ||
      typeof item.quantity !== 'number' ||
      typeof item.price !== 'number' ||
      typeof item.timestampMs !== 'number' ||
      typeof item.executionOrigin !== 'string'
    )
      return [];
    return [
      {
        sourceCursor: item.sourceCursor,
        executionId: item.executionId,
        orderId: item.orderId,
        symbol: item.symbol,
        side: item.side,
        quantity: item.quantity,
        price: item.price,
        timestampMs: item.timestampMs,
        quoteEvidence:
          item.quoteEvidence && typeof item.quoteEvidence === 'object'
            ? (item.quoteEvidence as Record<string, unknown>)
            : null,
        executionOrigin: item.executionOrigin,
      },
    ];
  });
  const numeric = (field: string): number | null =>
    typeof value[field] === 'number' && Number.isFinite(value[field])
      ? (value[field] as number)
      : null;
  return {
    sourceStatus: value.sourceStatus as 'available' | 'partial',
    sourceEpoch: value.sourceEpoch,
    retrievedAtMs: value.retrievedAtMs,
    windowStartMs: numeric('windowStartMs'),
    items,
    totalMatching: numeric('totalMatching'),
    totalStatus: value.totalStatus as 'complete' | 'partial',
    hasMore: value.hasMore === true,
    nextCursor: numeric('nextCursor'),
    scanTruncated: value.scanTruncated === true,
    scannedRows: numeric('scannedRows') ?? items.length,
    scanLimit: numeric('scanLimit') ?? items.length,
    pageLimit: numeric('pageLimit') ?? items.length,
  };
}

export function terminalPathForOrder(
  order: LifecycleOrder,
  paths: readonly TerminalOrderPath[],
): TerminalOrderPath | null {
  const ids = pmOrderIds(order);
  if (ids.size === 0) return null;
  const matches = paths.filter((path) => {
    const pathOrder = path.order;
    return !!pathOrder && [...ids].some((id) => pmOrderIds(pathOrder).has(id));
  });
  return matches.length === 1 ? matches[0] : null;
}

function outcomeIdentifiers(outcome: AutoTraderOutcome): Set<string> {
  const lifecycle = outcome.ledgerTrade?.lifecycle;
  const result = new Set<string>();
  if (outcome.decisionId && !outcome.decisionId.startsWith('ledger:'))
    result.add(`decision:${outcome.decisionId}`);
  if (outcome.tradeId || lifecycle?.trade_id)
    result.add(`trade:${outcome.tradeId ?? lifecycle?.trade_id}`);
  if (outcome.episodeId || lifecycle?.episode_id)
    result.add(`episode:${outcome.episodeId ?? lifecycle?.episode_id}`);
  if (outcome.opportunityId || lifecycle?.opportunity_id)
    result.add(
      `opportunity:${outcome.opportunityId ?? lifecycle?.opportunity_id}`,
    );
  return result;
}

function barrierIdentifiers(barrier: LifecycleBarrier): Set<string> {
  const result = new Set<string>();
  if (barrier.lifecycle?.trade_id)
    result.add(`trade:${barrier.lifecycle.trade_id}`);
  if (barrier.lifecycle?.episode_id)
    result.add(`episode:${barrier.lifecycle.episode_id}`);
  if (barrier.lifecycle?.opportunity_id)
    result.add(`opportunity:${barrier.lifecycle.opportunity_id}`);
  if (barrier.parent_order_id)
    result.add(`execution:${barrier.parent_order_id}`);
  return result;
}

export function barriersForPosition(
  outcome: AutoTraderOutcome,
  barriers: readonly LifecycleBarrier[],
  activityOrders: readonly ActivityOrderIdentity[],
): LifecycleBarrier[] {
  const positionIds = outcomeIdentifiers(outcome);
  if (positionIds.size === 0) return [];
  const orderDecisionIds = new Map<string, string[]>();
  for (const order of activityOrders) {
    if (
      !order.execution_order_id ||
      !order.decision_id ||
      order.decision_id.startsWith('ledger:')
    )
      continue;
    const decisions = orderDecisionIds.get(order.execution_order_id) ?? [];
    decisions.push(order.decision_id);
    orderDecisionIds.set(order.execution_order_id, decisions);
  }
  return barriers.filter((barrier) => {
    const ids = barrierIdentifiers(barrier);
    const direct = [...ids].some((id) => positionIds.has(id));
    const linkedDecisionIds = barrier.parent_order_id
      ? (orderDecisionIds.get(barrier.parent_order_id) ?? [])
      : [];
    const decisionMatch =
      linkedDecisionIds.length === 1 &&
      positionIds.has(`decision:${linkedDecisionIds[0]}`);
    return direct || decisionMatch;
  });
}

type OutcomeModelState = {
  rows: AutoTraderOutcome[];
  closedLedgerRows: AutoTraderOutcome[];
  strategyOrders: ActivityOrderIdentity[];
  operationalSummary?: OperationalPositionsSummary | null;
  loading: boolean;
  error?: string;
};

export class OrdersPositionsWidgetModel {
  readonly state$ = new BehaviorSubject<OrdersPositionsState>(emptyState);
  private readonly outcomes: AutoTraderOutcomesModel;
  private readonly scouts: AutoTraderScoutModel;
  private readonly fetcher: (path: string) => Promise<Response>;
  private readonly now: () => number;
  private outcomesSubscription?: Subscription;
  private scoutsSubscription?: Subscription;
  private refreshTimer?: ReturnType<typeof setInterval>;
  private requestInFlight = false;
  private paperAuditOrders: ActivityOrderIdentity[] = [];
  private paperAuditLastAttemptAt = 0;

  constructor(
    outcomes = new AutoTraderOutcomesModel(),
    fetcher: (path: string) => Promise<Response> = (path) =>
      positionFetch(path),
    now: () => number = Date.now,
    scouts = new AutoTraderScoutModel(),
  ) {
    this.outcomes = outcomes;
    this.fetcher = fetcher;
    this.now = now;
    this.scouts = scouts;
  }

  start() {
    if (this.outcomesSubscription) return;
    this.outcomes.start();
    this.scouts.setFilters({ source: 'all', status: 'open', page: 0 });
    this.scouts.start();
    this.scoutsSubscription = this.scouts.state$.subscribe((state) => {
      this.state$.next({
        ...this.state$.value,
        scoutRows: state.rows,
        scoutProjection: projectScoutOutcomes(state.rows),
        scoutSource: state.source,
        scoutStatus: state.status,
        scoutPage: state.page,
        scoutPageSize: state.pageSize,
        scoutPageCount: state.pageCount,
        scoutTotalRows: state.totalRows,
        scoutHasPrevious: state.hasPrevious,
        scoutHasNext: state.hasNext,
        scoutCoverage: state.coverage,
        scoutWorkerErrors: state.workerErrors ?? [],
        scoutWorkerTimings: state.workerTimings ?? [],
        scoutLoading: state.loading,
        scoutError: state.error,
        scoutUpdatedAtMs: state.updatedAt || null,
        scoutCounts: {
          open: state.summary.all.open,
          completed: state.summary.all.resolved + state.summary.all.unavailable,
        },
        scoutOpenByStrategy: state.openByStrategy ?? [],
      });
    });
    this.outcomesSubscription = this.outcomes.state$.subscribe((raw) => {
      const state = raw as OutcomeModelState;
      this.state$.next({
        ...this.state$.value,
        positions: state.rows.filter((row) => row.status === 'Open'),
        closedPositions: groupClosedPositionRows(
          state.closedLedgerRows.filter((row) => row.status === 'Closed'),
        ),
        activityOrders: mergeActivityOrderIdentities([
          ...(state.strategyOrders ?? []),
          ...this.paperAuditOrders,
        ]),
        outcomesLoading: state.loading,
        outcomesError: state.error,
        operationalSummary: state.operationalSummary ?? null,
      });
    });
    void this.refreshHistory();
    this.refreshTimer = setInterval(
      () => void this.refreshHistory(),
      REFRESH_MS,
    );
  }

  stop() {
    if (this.refreshTimer) clearInterval(this.refreshTimer);
    this.refreshTimer = undefined;
    this.outcomesSubscription?.unsubscribe();
    this.outcomesSubscription = undefined;
    this.scoutsSubscription?.unsubscribe();
    this.scoutsSubscription = undefined;
    this.outcomes.stop();
    this.scouts.stop();
  }

  sortOpenBy(key: PositionSort['key']) {
    const current = this.state$.value.openSort ?? {
      key: 'symbol' as const,
      direction: 'asc' as const,
    };
    this.state$.next({
      ...this.state$.value,
      openSort: nextSort(current, key),
    });
  }

  setPopulation(population: OrdersPositionsPopulation) {
    if (population === this.state$.value.population) return;
    this.state$.next({ ...this.state$.value, population });
  }

  setScoutStatus(status: 'open' | 'closed') {
    this.scouts.setFilters({ status, page: 0 });
  }

  setScoutPage(page: number) {
    this.scouts.setFilters({ page: Math.max(0, page) });
  }

  sortClosedBy(key: ClosedSort['key']) {
    const current = this.state$.value.closedSort ?? {
      key: 'closedAt' as const,
      direction: 'desc' as const,
    };
    this.state$.next({
      ...this.state$.value,
      closedSort: nextSort(current, key),
    });
  }

  async refreshHistory() {
    if (this.requestInFlight) return;
    this.requestInFlight = true;
    this.state$.next({
      ...this.state$.value,
      loading: this.state$.value.fetchedAtMs === null,
      pmError: undefined,
    });
    const windowStartMs = this.now() - 24 * 60 * 60 * 1000;
    const shouldReadAudit = this.now() - this.paperAuditLastAttemptAt >= 30_000;
    if (shouldReadAudit) this.paperAuditLastAttemptAt = this.now();
    const [pmResult, fillResult, auditResult] = await Promise.allSettled([
      this.fetcher(
        `/positions/orders/history?limit=${ORDERS_POSITIONS_HISTORY_LIMIT}`,
      ),
      uiReadRpc(`/paper-exchange/fills?since_ms=${windowStartMs}&limit=100`),
      shouldReadAudit
        ? uiReadRpc(
            `/autotrader/audit?execution=true&since=${windowStartMs}&limit=500`,
          )
        : Promise.resolve(undefined),
    ]);
    const current = this.state$.value;
    let next = { ...current, loading: false };
    if (pmResult.status === 'fulfilled' && pmResult.value.ok) {
      try {
        const history = parseLifecycleHistory(await pmResult.value.json());
        if (!history) throw new Error('PM order history contract unavailable');
        next = {
          ...next,
          pmAvailable: true,
          pmError: undefined,
          history,
          fetchedAtMs: this.now(),
        };
      } catch (error) {
        next.pmAvailable = false;
        next.pmError =
          error instanceof Error
            ? error.message
            : 'PM order history unavailable';
      }
    } else {
      const status =
        pmResult.status === 'fulfilled' ? pmResult.value.status : undefined;
      next.pmAvailable = false;
      next.pmError =
        status === undefined
          ? 'PM order history unavailable'
          : `PM order history unavailable (${status})`;
    }
    if (fillResult.status === 'fulfilled' && fillResult.value.ok) {
      try {
        const evidence = parsePaperExchangeFillEvidence(
          await fillResult.value.json(),
        );
        if (!evidence)
          throw new Error('Paper Exchange fill contract unavailable');
        next.paperFillEvidence = evidence;
        next.paperFillError = undefined;
      } catch (error) {
        next.paperFillError =
          error instanceof Error
            ? error.message
            : 'Paper Exchange fill history unavailable';
      }
    } else {
      const status =
        fillResult.status === 'fulfilled' ? fillResult.value.status : undefined;
      next.paperFillError =
        status === undefined
          ? 'Paper Exchange fill history unavailable'
          : `Paper Exchange fill history unavailable (${status})`;
    }
    if (auditResult.status === 'fulfilled' && auditResult.value?.ok) {
      try {
        const auditOrders = parseAutoTraderAuditOrderIdentities(
          await auditResult.value.json(),
        );
        if (auditOrders) {
          this.paperAuditOrders = auditOrders;
          next.activityOrders = mergeActivityOrderIdentities([
            ...current.activityOrders,
            ...this.paperAuditOrders,
          ]);
        }
      } catch {
        // Keep the exact identities already supplied by the outcomes model.
      }
    }
    this.state$.next(next);
    this.requestInFlight = false;
  }

  async loadMorePaperFills() {
    const previous = this.state$.value.paperFillEvidence;
    if (!previous?.hasMore || previous.nextCursor === null) return;
    const since = previous.windowStartMs;
    const query = new URLSearchParams({
      before_cursor: String(previous.nextCursor),
      limit: String(previous.pageLimit),
    });
    if (since !== null) query.set('since_ms', String(since));
    try {
      const response = await uiReadRpc(`/paper-exchange/fills?${query}`);
      if (!response.ok)
        throw new Error(
          `Paper Exchange fill history unavailable (${response.status})`,
        );
      const nextPage = parsePaperExchangeFillEvidence(await response.json());
      if (!nextPage)
        throw new Error('Paper Exchange fill contract unavailable');
      const identities = new Set(
        previous.items.map((fill) => fill.executionId),
      );
      this.state$.next({
        ...this.state$.value,
        paperFillEvidence: {
          ...nextPage,
          sourceStatus:
            previous.sourceStatus === 'partial' ||
            nextPage.sourceStatus === 'partial'
              ? 'partial'
              : 'available',
          totalMatching:
            previous.totalMatching === null || nextPage.totalMatching === null
              ? null
              : previous.totalMatching,
          totalStatus:
            previous.totalStatus === 'partial' ||
            nextPage.totalStatus === 'partial'
              ? 'partial'
              : 'complete',
          scanTruncated: previous.scanTruncated || nextPage.scanTruncated,
          scannedRows: previous.scannedRows + nextPage.scannedRows,
          items: [
            ...previous.items,
            ...nextPage.items.filter(
              (fill) => !identities.has(fill.executionId),
            ),
          ],
        },
        paperFillError: undefined,
      });
    } catch (error) {
      this.state$.next({
        ...this.state$.value,
        paperFillError:
          error instanceof Error
            ? error.message
            : 'Paper Exchange fill history unavailable',
      });
    }
  }
}
