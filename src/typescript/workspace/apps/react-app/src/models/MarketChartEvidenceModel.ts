import type {
  DecisionExplorerRow,
  DecisionExplorerState,
  PersistedQeprCompletedCandleActivity,
} from './AutoTraderDiagnosticsModel';
import type {
  PaperExchangeFill,
  PaperExchangeFillEvidence,
} from './OrdersPositionsWidgetModel';

export type EvidenceIdentity<T> =
  | { status: 'known'; value: T }
  | { status: 'unknown' };

export type MarketChartEvidenceKind =
  | 'decision-event'
  | 'observation-only-evaluation'
  | 'eligible-candidate'
  | 'admission-rejection'
  | 'actual-fill';

export type MarketChartEvidenceMarker = {
  id: string;
  kind: MarketChartEvidenceKind;
  source:
    | 'autotrader.decisions'
    | 'autotrader.qepr_observation_records'
    | 'paper-exchange.fills';
  timestampMs: number;
  /** Only populated when the upstream record supplies a finite exact price. */
  price?: number;
  symbol: EvidenceIdentity<string>;
  decisionId: EvidenceIdentity<string>;
  opportunityId: EvidenceIdentity<string>;
  orderId: EvidenceIdentity<string>;
  executionId: EvidenceIdentity<string>;
  strategyId: EvidenceIdentity<string>;
  strategyName: EvidenceIdentity<string>;
  configurationHash: EvidenceIdentity<string>;
  portfolioRevisionId: EvidenceIdentity<string>;
  sourceCandleIdentity: EvidenceIdentity<string>;
  provenance: {
    recordId: string;
    sourceEpoch: EvidenceIdentity<string>;
    sourceCursor: EvidenceIdentity<number>;
  };
  /** Original source payload retained for inspection; never reconstructed. */
  sourceRecord: Readonly<Record<string, unknown>>;
};

export type MarketChartEvidenceCoverage = {
  status:
    | 'loading'
    | 'unavailable'
    | 'partial'
    | 'available-empty'
    | 'available-with-events';
  completeness: 'complete' | 'partial' | 'unknown';
  eventCount: number;
  detail?: string;
};

export type MarketChartEvidenceQuery<T> =
  | { status: 'loading' }
  | { status: 'unavailable'; detail?: string }
  | { status: 'available'; data: T };

export type MarketChartEvidenceProjection = {
  markers: MarketChartEvidenceMarker[];
  coverage: {
    decisions: MarketChartEvidenceCoverage;
    observations: MarketChartEvidenceCoverage;
    fills: MarketChartEvidenceCoverage;
  };
};

const unknown = <T>(): EvidenceIdentity<T> => ({ status: 'unknown' });
const known = <T>(value: T): EvidenceIdentity<T> => ({
  status: 'known',
  value,
});

function stringIdentity(value: unknown): EvidenceIdentity<string> {
  return typeof value === 'string' && value.length > 0
    ? known(value)
    : unknown();
}

function numberValue(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value)
    ? value
    : undefined;
}

function firstString(
  record: Record<string, unknown>,
  ...keys: string[]
): EvidenceIdentity<string> {
  for (const key of keys) {
    const value = stringIdentity(record[key]);
    if (value.status === 'known') return value;
  }
  return unknown();
}

function decisionKind(event: Record<string, unknown>): MarketChartEvidenceKind {
  const stage = typeof event.stage === 'string' ? event.stage : '';
  const kind =
    typeof event.event_kind === 'string'
      ? event.event_kind
      : typeof event.event_type === 'string'
        ? event.event_type
        : typeof event.kind === 'string'
          ? event.kind
          : '';
  if (
    stage === 'strategy_rejection' ||
    stage === 'admission_rejection' ||
    stage === 'admission_rejected' ||
    kind === 'admission_rejection' ||
    kind === 'admission_rejected'
  )
    return 'admission-rejection';
  if (
    kind === 'observation_only_evaluation' ||
    kind === 'observation-only-evaluation'
  )
    return 'observation-only-evaluation';
  if (
    kind === 'eligible_executable_signal' ||
    kind === 'eligible-executable-signal'
  )
    return 'eligible-candidate';
  return 'decision-event';
}

function decisionMarker(
  row: DecisionExplorerRow,
): MarketChartEvidenceMarker | undefined {
  const event = row.event;
  if (!Number.isFinite(row.timestampMs)) return undefined;
  return {
    id: `decision:${row.rowId}`,
    kind: decisionKind(event),
    source: 'autotrader.decisions',
    timestampMs: row.timestampMs,
    price: numberValue(event.price),
    symbol: firstString(event, 'symbol'),
    decisionId: firstString(event, 'decision_id', 'decisionId'),
    opportunityId: firstString(event, 'opportunity_id', 'opportunityId'),
    orderId: firstString(event, 'order_id', 'orderId'),
    executionId: firstString(event, 'execution_id', 'executionId'),
    strategyId: firstString(event, 'strategy_id', 'strategyId'),
    strategyName: firstString(event, 'strategy_name', 'strategyName'),
    configurationHash: firstString(
      event,
      'configuration_hash',
      'configurationHash',
      'config_hash',
      'configHash',
    ),
    portfolioRevisionId: firstString(
      event,
      'portfolio_revision_id',
      'portfolioRevisionId',
    ),
    sourceCandleIdentity: firstString(
      event,
      'source_candle_identity',
      'sourceCandleIdentity',
    ),
    provenance: {
      recordId: row.rowId,
      sourceEpoch: unknown(),
      sourceCursor: unknown(),
    },
    sourceRecord: event,
  };
}

function observationMarker(
  item: PersistedQeprCompletedCandleActivity['items'][number],
): MarketChartEvidenceMarker | undefined {
  if (
    item.state !== 'persisted_completed_candle_evaluation' ||
    item.evaluatedAtMs === null ||
    !Number.isFinite(item.evaluatedAtMs)
  )
    return undefined;
  const eligible = item.eligible === true;
  const sourceRecord = item as unknown as Record<string, unknown>;
  return {
    id: `qepr-observation:${item.observationId ?? item.candidateId}:${item.sourceCandleIdentity ?? item.signalCloseTimeMs}`,
    kind: eligible ? 'eligible-candidate' : 'observation-only-evaluation',
    source: 'autotrader.qepr_observation_records',
    timestampMs: item.signalCloseTimeMs ?? item.evaluatedAtMs,
    symbol: stringIdentity(item.symbol),
    decisionId: unknown(),
    opportunityId: known(item.candidateId),
    orderId: unknown(),
    executionId: unknown(),
    strategyId: unknown(),
    strategyName: unknown(),
    configurationHash: stringIdentity(item.configurationHash),
    portfolioRevisionId: stringIdentity(item.portfolioRevisionId),
    sourceCandleIdentity: stringIdentity(item.sourceCandleIdentity),
    provenance: {
      recordId: item.observationId ?? item.candidateId,
      sourceEpoch: unknown(),
      sourceCursor: unknown(),
    },
    sourceRecord,
  };
}

function fillMarker(
  fill: PaperExchangeFill,
  epoch: string,
): MarketChartEvidenceMarker {
  return {
    id: `paper-fill:${epoch}:${fill.executionId}`,
    kind: 'actual-fill',
    source: 'paper-exchange.fills',
    timestampMs: fill.timestampMs,
    price: fill.price,
    symbol: known(fill.symbol),
    decisionId: unknown(),
    opportunityId: unknown(),
    orderId: known(fill.orderId),
    executionId: known(fill.executionId),
    strategyId: unknown(),
    strategyName: unknown(),
    configurationHash: unknown(),
    portfolioRevisionId: unknown(),
    sourceCandleIdentity: unknown(),
    provenance: {
      recordId: fill.executionId,
      sourceEpoch: known(epoch),
      sourceCursor: known(fill.sourceCursor),
    },
    sourceRecord: fill as unknown as Record<string, unknown>,
  };
}

function decisionCoverage(
  state: DecisionExplorerState,
): MarketChartEvidenceCoverage {
  if (state.status === 'loading')
    return { status: 'loading', completeness: 'unknown', eventCount: 0 };
  if (state.status === 'unavailable')
    return {
      status: 'unavailable',
      completeness: 'unknown',
      eventCount: 0,
      detail: state.error,
    };
  const complete = Boolean(
    state.completeness &&
      !state.completeness.partial &&
      !state.completeness.queryTruncated &&
      !state.completeness.missingSourceEvidence &&
      !state.completeness.scanCap &&
      state.page &&
      !state.page.hasMore &&
      state.page.totalStatus === 'known',
  );
  const status = complete
    ? state.items.length
      ? 'available-with-events'
      : 'available-empty'
    : 'partial';
  return {
    status,
    completeness: complete ? 'complete' : 'partial',
    eventCount: state.items.length,
    ...(!complete
      ? {
          detail:
            'Decision evidence is paged or its source completeness is not attested.',
        }
      : {}),
  };
}

function observationCoverage(
  query: MarketChartEvidenceQuery<PersistedQeprCompletedCandleActivity>,
): MarketChartEvidenceCoverage {
  if (query.status === 'loading')
    return { status: 'loading', completeness: 'unknown', eventCount: 0 };
  if (query.status === 'unavailable' || query.data.status === 'unavailable')
    return {
      status: 'unavailable',
      completeness: 'unknown',
      eventCount: 0,
      detail: query.status === 'unavailable' ? query.detail : query.data.reason,
    };
  const items = query.data.items;
  const markers = items.filter(
    (item) => item.state === 'persisted_completed_candle_evaluation',
  );
  const complete = query.data.timeWindowCountsStatus === 'complete';
  if (query.data.status === 'incomplete')
    return {
      status: 'partial',
      completeness: 'partial',
      eventCount: markers.length,
      detail:
        query.data.reason ?? 'Observation evidence is explicitly incomplete.',
    };
  return {
    status: markers.length ? 'available-with-events' : 'available-empty',
    completeness: complete ? 'complete' : 'unknown',
    eventCount: markers.length,
    ...(!complete
      ? {
          detail:
            'Available for the returned observation scope; full history is not attested.',
        }
      : {}),
  };
}

function fillCoverage(
  query: MarketChartEvidenceQuery<PaperExchangeFillEvidence>,
): MarketChartEvidenceCoverage {
  if (query.status === 'loading')
    return { status: 'loading', completeness: 'unknown', eventCount: 0 };
  if (query.status === 'unavailable')
    return {
      status: 'unavailable',
      completeness: 'unknown',
      eventCount: 0,
      detail: query.detail,
    };
  const evidence = query.data;
  const complete =
    evidence.sourceStatus === 'available' &&
    evidence.totalStatus === 'complete' &&
    !evidence.hasMore &&
    !evidence.scanTruncated;
  return {
    status: complete
      ? evidence.items.length
        ? 'available-with-events'
        : 'available-empty'
      : 'partial',
    completeness: complete ? 'complete' : 'partial',
    eventCount: evidence.items.length,
    ...(!complete
      ? {
          detail:
            'Fill history is partial or truncated for the requested window.',
        }
      : {}),
  };
}

export function projectMarketChartEvidence(input: {
  decisions: DecisionExplorerState;
  observations: MarketChartEvidenceQuery<PersistedQeprCompletedCandleActivity>;
  fills: MarketChartEvidenceQuery<PaperExchangeFillEvidence>;
}): MarketChartEvidenceProjection {
  const decisionMarkers =
    input.decisions.status === 'available'
      ? input.decisions.items
          .map(decisionMarker)
          .filter(
            (item): item is MarketChartEvidenceMarker => item !== undefined,
          )
      : [];
  const observations =
    input.observations.status === 'available' &&
    input.observations.data.status === 'available'
      ? input.observations.data.items
          .map(observationMarker)
          .filter(
            (item): item is MarketChartEvidenceMarker => item !== undefined,
          )
      : [];
  const fills =
    input.fills.status === 'available'
      ? (() => {
          const evidence = input.fills.data;
          return evidence.items.map((item) =>
            fillMarker(item, evidence.sourceEpoch),
          );
        })()
      : [];
  return {
    markers: [...decisionMarkers, ...observations, ...fills].sort(
      (left, right) => left.timestampMs - right.timestampMs,
    ),
    coverage: {
      decisions: decisionCoverage(input.decisions),
      observations: observationCoverage(input.observations),
      fills: fillCoverage(input.fills),
    },
  };
}

/**
 * Keep the chart responsive without letting a high-volume evidence class hide
 * other source types (for example, rejected decisions must not push fills
 * completely out of the visible marker window).
 */
export const MARKET_CHART_DISPLAY_LIMIT_PER_KIND = 120;

export function limitMarketChartMarkersForDisplay(
  markers: readonly MarketChartEvidenceMarker[],
  maxPerKind = MARKET_CHART_DISPLAY_LIMIT_PER_KIND,
): { markers: MarketChartEvidenceMarker[]; omittedCount: number } {
  const boundedMax = Math.max(0, Math.floor(maxPerKind));
  const groups = new Map<string, MarketChartEvidenceMarker[]>();
  for (const marker of markers) {
    const group = groups.get(marker.kind) ?? [];
    group.push(marker);
    groups.set(marker.kind, group);
  }
  const visible: MarketChartEvidenceMarker[] = [];
  for (const group of groups.values()) {
    group.sort(
      (left, right) =>
        right.timestampMs - left.timestampMs || left.id.localeCompare(right.id),
    );
    visible.push(...group.slice(0, boundedMax));
  }
  visible.sort(
    (left, right) =>
      left.timestampMs - right.timestampMs || left.id.localeCompare(right.id),
  );
  return { markers: visible, omittedCount: markers.length - visible.length };
}
