import { BehaviorSubject, type Subscription } from 'rxjs';
import {
  AutoTraderModel,
  type ActivitySnapshotState,
  parseAuditQueueLossWatermark,
  type AuditQueueLossWatermark,
  type AutoTraderOrder,
  type AutoTraderState,
} from './AutoTraderModel';
import { classifyExecutionOutcome } from './AutoTraderExecutionQualityModel';
import type { ExecutionOutcome } from './AutoTraderExecutionQualityModel';
import type { LatestEntryDiagnostic } from './AutoTraderModel';
import { uiReadRpc } from '../ui_read_api';
import {
  autoTraderScoutModel,
  type AutoTraderScoutModel,
} from './AutoTraderScoutModel';

export type CandidateCoverage = {
  state: string;
  retained: number;
  observed?: number | null;
  truncated: boolean;
};

export type FunnelCandidate = NonNullable<
  LatestEntryDiagnostic['candidateDetails']
>[number] & {
  selectionMode?: string | null;
  strictEligibility?: boolean | null;
  exploratoryEligibility?: boolean | null;
};

export type FunnelCycle = LatestEntryDiagnostic & {
  candidateCoverage?: CandidateCoverage | null;
  candidateDetails?: FunnelCandidate[];
};

export type CandidateFunnelRecord = {
  cycleId: string;
  cycleTimestampMs: number;
  candidate: FunnelCandidate;
};

export type CandidateFunnelDisposition = 'blocked' | 'not_blocked' | 'unknown';

const BLOCKED_CANDIDATE_STAGES = new Set([
  'strategy_rejected',
  'selection_rejected',
  'execution_blocked',
  'execution_failed',
  'not_selected',
  'rejected',
]);
const PROGRESSED_CANDIDATE_STAGES = new Set([
  'selected',
  'selected_for_rebalance',
  'order_queued',
]);

export function candidateFunnelDisposition(
  candidate: FunnelCandidate,
  eligibilityField: 'strictEligibility' | 'exploratoryEligibility',
): CandidateFunnelDisposition {
  const stage = candidate.stage.trim().toLowerCase();
  if (BLOCKED_CANDIDATE_STAGES.has(stage)) return 'blocked';
  const eligible = candidate[eligibilityField];
  if (typeof eligible === 'boolean')
    return eligible ? 'not_blocked' : 'blocked';
  if (PROGRESSED_CANDIDATE_STAGES.has(stage)) return 'not_blocked';
  return 'unknown';
}

export function candidateBlockerLabel(
  candidate: FunnelCandidate,
): string | null {
  const reason = candidate.reasons.find((value) => value.trim().length > 0);
  if (reason) return reason.trim();
  const failedMeasurement = candidate.measurements?.find(
    (measurement) => measurement.passed === false,
  );
  if (failedMeasurement) return failedMeasurement.gateId;
  const failedCheck = Object.entries(candidate.checks).find(
    ([, passed]) => passed === false,
  );
  if (failedCheck) return failedCheck[0];
  switch (candidate.stage.trim().toLowerCase()) {
    case 'strategy_rejected':
      return 'Strategy rejection';
    case 'selection_rejected':
      return 'Selection gate';
    case 'execution_blocked':
      return 'Execution or risk gate';
    case 'execution_failed':
      return 'Order submission failed';
    case 'not_selected':
      return 'Not selected';
    case 'rejected':
      return 'Rejected';
    default:
      return null;
  }
}

export type CandidateFunnelGroup = {
  key: string;
  symbol: string | null;
  strategy: string | null;
  records: CandidateFunnelRecord[];
};

export type DecisionFunnelViewState = {
  tab: 'funnel' | 'heatmap';
  dimension: 'strategy' | 'symbol' | 'pair';
  eligibilityMode: 'strictEligibility' | 'exploratoryEligibility';
  sourceMode: 'auto_trader' | 'scout';
  timeRange:
    | 'today'
    | 'latest'
    | 'last_cycle'
    | '5m'
    | '15m'
    | '30m'
    | '1h'
    | '3h'
    | '6h'
    | '12h'
    | '24h'
    | '7d'
    | 'custom';
  customFromMs?: number;
  customToMs?: number;
  symbolFilter: string;
  strategyFilter: string;
  profileIdFilter: string;
  policyFilter: FunnelPolicyFilter;
  cycleFilter: string;
  selectedStage: string | null;
  scoutDetailSource?: 'planner_candidates' | 'instances' | 'outcomes';
  scoutPage?: number;
  scoutSelectedStrategy?: string;
};

export type DecisionExplorerRow = {
  rowId: string;
  timestampMs: number;
  event: Record<string, unknown>;
};
export type DecisionExplorerFilters = {
  strategy: string;
  symbol: string;
  gate: string;
  outcome: string;
  reason: string;
};

export function recordedGateMatches(
  items: readonly DecisionExplorerRow[],
  gateId: string | null,
  strategyId?: string | null,
): { row: DecisionExplorerRow; evaluation: Record<string, unknown> }[] {
  if (!gateId) return [];
  return items.flatMap((row) => {
    const raw = row.event.canonical_gate_evaluations;
    const canonical = Array.isArray(raw)
      ? raw
          .filter(
            (record): record is Record<string, unknown> =>
              record !== null &&
              typeof record === 'object' &&
              !Array.isArray(record) &&
              record.schemaVersion === 1 &&
              record.gateId === gateId &&
              (!strategyId || record.strategyId === strategyId),
          )
          .map((evaluation) => ({ row, evaluation }))
      : [];
    if (row.event.sourcePopulation !== 'qepr_observation') return canonical;
    const candidateId = row.event.candidateId;
    if (strategyId && candidateId !== strategyId) return canonical;
    const qeprGateEvidence = row.event.gateEvidence;
    if (!Array.isArray(qeprGateEvidence)) return canonical;
    const qepr = qeprGateEvidence
      .filter(
        (record): record is Record<string, unknown> =>
          record !== null &&
          typeof record === 'object' &&
          !Array.isArray(record) &&
          record.gateId === gateId &&
          ['pass', 'fail', 'deferred', 'skipped'].includes(
            String(record.outcome),
          ),
      )
      .map((record) => ({
        row,
        evaluation: { ...record, strategyId: candidateId },
      }));
    return [...canonical, ...qepr];
  });
}

export function decisionGateReasonFilter(
  filters: DecisionExplorerFilters,
  gateId: string | null,
  reason: string,
): DecisionExplorerFilters {
  return { ...filters, gate: gateId ?? filters.gate, reason };
}

export function decisionGateFilter(
  filters: DecisionExplorerFilters,
  gateId: string,
  strategyId?: string,
): DecisionExplorerFilters {
  return {
    ...filters,
    gate: gateId,
    ...(strategyId ? { strategy: strategyId } : {}),
    reason: '',
  };
}
export type DecisionExplorerPage = {
  pageSize: number;
  hasMore: boolean;
  nextCursor: string | null;
  totalMatching: number | null;
  totalStatus: 'unknown' | 'known';
};
export type DecisionGateEvidenceRecord = {
  parentStage: string;
  strategyId: string;
  gateId: string;
  label: string;
  evaluated: number;
  passed: number;
  failed: number;
  deferred: number;
  skipped: number;
  notApplicable: number;
  firstTerminalRejections: number;
  reasonCounts?: { reasonCode: string; reason: string | null; count: number }[];
};
export type DecisionExplorerState = {
  status: 'loading' | 'available' | 'unavailable';
  items: DecisionExplorerRow[];
  page: DecisionExplorerPage | null;
  completeness: {
    partial: boolean;
    queryTruncated: boolean;
    missingSourceEvidence: boolean;
    scanCap?: boolean;
  } | null;
  gateEvidence: {
    records: DecisionGateEvidenceRecord[];
    missingEvidenceEventCount: number;
    coverage: 'complete' | 'partial' | 'unknown';
    queryTruncated: boolean;
    reasonCountsTruncated?: boolean;
  } | null;
  selectedRowId: string | null;
  strategyIdentities?: string[];
  error?: string;
};

export type FunnelPolicyFilter = 'all' | 'strict' | 'exploratory' | 'unknown';

type ScoutPlannerPopulation = {
  requests: number;
  candidateRecords: number;
  inputCandidateRecords: number;
  expandedCandidateRecords: number;
  callerMarkedEligibleExpandedCandidateRecords: number;
  selectedExpandedCandidateRecords: number;
  notSelectedExpandedCandidateRecords: number;
  selectedAuditDecisionIds: number;
  complete: boolean;
  truncated: boolean;
  malformedRecords: number;
  scannedRequests: number;
  scannedRows: number;
  payloadBytes: number;
  oversizedRows: number;
  byteBudgetExhausted: boolean;
};
type ScoutInstancePopulation = {
  records: number;
  distinctDecisionIds: number;
  evaluatedInstanceRecords: number;
  stillOpenInstanceRecords: number;
  complete: boolean;
  truncated: boolean;
  malformedRecords: number;
  scannedRows: number;
  payloadBytes: number;
  oversizedRows: number;
  byteBudgetExhausted: boolean;
};
type ScoutOutcomePopulation = {
  records: number;
  distinctDecisionIds: number;
  distinctSampleGroupIds: number;
  complete: boolean;
  truncated: boolean;
  malformedRecords: number;
  scannedRows: number;
  payloadBytes: number;
  oversizedRows: number;
  byteBudgetExhausted: boolean;
};
export type ScoutDecisionFunnelGroup = {
  key: string;
  symbol: string | null;
  strategy: string | null;
  planner: {
    submittedPlanRequests: number;
    submittedInputCandidateRecords: number;
    expandedCandidateRecords: number;
    callerMarkedEligibleExpandedCandidates: number;
    selectedExpandedCandidates: number;
    notSelectedExpandedCandidates: number;
    selectedAuditDecisionIds: number;
  };
  instances: {
    aggregateComplete?: boolean;
    simulatedInstanceRecords: number;
    distinctDecisionIds: number;
    evaluatedInstanceRecords: number;
    stillOpenInstanceRecords: number;
  };
  outcomes: {
    aggregateComplete?: boolean;
    evaluatedOutcomeRecords: number;
    distinctDecisionIds: number;
    distinctSampleGroupIds: number;
  };
};
export type ScoutDecisionFunnelData = {
  datasetVersion: 1;
  source: 'scout_records';
  window: DecisionFunnelViewState['timeRange'];
  requestedSinceMs: number | null;
  generatedAtMs: number;
  groupBy: 'symbol' | 'strategy' | 'pair';
  populations: {
    planner: ScoutPlannerPopulation;
    simulatedInstances: ScoutInstancePopulation;
    evaluatedOutcomes: ScoutOutcomePopulation;
    marketGeneratedSignals: { available: false; reason: string };
    physicalPositionsAndFills: { available: false; reason: string };
    learningAcceptedExcludedAndEffectiveGain: {
      available: false;
      reason: string;
    };
  };
  groups: ScoutDecisionFunnelGroup[];
  detailSource: 'planner_candidates' | 'instances' | 'outcomes';
  page: number;
  pageSize: number;
  totalDetailRecords: number;
  hasMore: boolean;
  items: Array<Record<string, unknown>>;
};
export type ScoutDecisionFunnelPartition = {
  status: number;
  data: ScoutDecisionFunnelData | null;
  error?: string;
};
export type ScoutDecisionFunnelFanout = {
  datasetVersion: 1;
  source: 'learning.scout_decision_funnel_fanout';
  requested: {
    window: DecisionFunnelViewState['timeRange'];
    groupBy: 'symbol' | 'strategy' | 'pair';
    detailSource: NonNullable<DecisionFunnelViewState['scoutDetailSource']>;
    page: number;
    pageSize: number;
  };
  coverage: {
    complete: boolean;
    targetWorkers: number;
    respondedWorkers: number;
    failedWorkers: number;
    incompleteWorkers: number;
    incompleteStrategies: Array<{ strategy: string; populations: string[] }>;
    reason?: string | null;
  };
  byStrategy: Record<string, ScoutDecisionFunnelPartition>;
  workerErrors: Array<{ strategy: string; status: number; error: string }>;
};
export type ScoutDecisionFunnelState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  data: ScoutDecisionFunnelFanout | null;
  fetchedAtMs: number | null;
  error?: string;
};

export type PersistedFunnelWindowName = 'today' | '1h' | '24h' | '7d';
export type FunnelCompleteness = 'complete' | 'partial' | 'unknown';
export type CanonicalFunnelMetric = number | null;
export type RoutineDiagnosticGroup = {
  bucketStartMs: number;
  symbol: string;
  strategy: string;
  phase: string;
  evaluationCount: number;
  uniqueOpportunities: number;
  repeatedEvaluations: number | null;
  missingOpportunityIdentityCount: number;
  identityOverflowCount: number;
};
export type RoutineDiagnosticWindow = {
  window: PersistedFunnelWindowName;
  windowStartMs: number;
  windowEndMs: number;
  coverageStartMs: number;
  source: 'auto_trader.audit.memory';
  durability: 'transient';
  completeness: {
    status: 'complete' | 'partial';
    missingOpportunityIdentityCount: number;
    identityOverflowCount: number;
    droppedAggregateCount: number;
    historyDurable: false;
  };
  metrics: {
    routineEvaluations: number;
    durableRowsSuppressed: number;
    uniqueOpportunities: number | null;
    repeatedEvaluations: number | null;
  };
  groups: RoutineDiagnosticGroup[];
};
export type PersistedAutoTraderFunnelWindow = {
  window: PersistedFunnelWindowName;
  windowStartMs: number;
  windowEndMs: number;
  completeness: {
    status: FunnelCompleteness;
    missingOpportunityIdentityCount: number | null;
    missingDecisionIdentityCount?: number | null;
    missingOrderIdentityCount?: number | null;
    missingFillIdentityCount?: number | null;
    missingRejectionIdentityCount?: number | null;
    queueLossCount: number | null;
    sourceRecordLimitReached?: boolean;
  };
  metrics: {
    uniqueOpportunities: CanonicalFunnelMetric;
    evaluatedDecisions: CanonicalFunnelMetric;
    orderAttempts: CanonicalFunnelMetric;
    acceptedOrders: CanonicalFunnelMetric;
    actualFills: CanonicalFunnelMetric;
    partiallyFilledOrders: CanonicalFunnelMetric;
    strategyRejections: CanonicalFunnelMetric;
    orderRejections: CanonicalFunnelMetric;
  };
  linkedLifecycle?: {
    identity: string;
    sourceSignalEvents: number;
    strategyEvaluations: number;
    strategyGateBlockedEvaluations: number;
    executionPreflightBlockedEvaluations: number;
    positionsOpened: number;
    positionsClosed: number;
    blockerCountsMayOverlap: true;
  };
};
export type PersistedAutoTraderFunnelSnapshot = {
  schemaVersion: 2;
  source: 'auto_trader.audit';
  asOfMs: number;
  windows: PersistedAutoTraderFunnelWindow[];
  qeprCompletedCandleActivity?: PersistedQeprCompletedCandleActivity | null;
  routineDiagnostics?: RoutineDiagnosticWindow[] | null;
};
export type PersistedQeprCompletedCandleActivity = {
  status: 'available' | 'incomplete' | 'unavailable';
  source: 'auto_trader.qepr_observation_records';
  asOfMs: number;
  activePortfolioRevisionId: string | null;
  workerPollIntervalMs: number | null;
  timeWindowCountsStatus: string;
  retention?: string;
  retentionLimit?: number;
  retentionLimitReached?: boolean;
  sourceFetchTimestampRetained?: boolean;
  freshnessValidation?: string;
  reason?: string;
  items: PersistedQeprCompletedCandleEvidence[];
};
export type PersistedQeprCompletedCandleEvidence = {
  candidateId: string;
  configurationHash: string;
  portfolioRevisionId: string | null;
  state: 'persisted_completed_candle_evaluation' | 'no_completed_candle_record';
  observationId?: string;
  symbol?: string;
  timeframe?: string;
  evaluatedAtMs: number | null;
  signalCloseTimeMs?: number;
  sourceCandleIdentity?: string;
  entryConditionsMet?: boolean;
  regimeConditionsMet?: boolean;
  eligible?: boolean;
  gateEvidence?: unknown[];
};
export type PersistedDecisionAuditLossWatermarkSnapshot = {
  status: 'available' | 'stale';
  sourceTimestampMs: number;
  sampleAgeMs: number;
  staleAfterMs: number;
  watermark: AuditQueueLossWatermark;
};
export type PersistedDecisionAuditLossWatermarkState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  data: PersistedDecisionAuditLossWatermarkSnapshot | null;
  fetchedAtMs: number | null;
  error?: string;
};
export type PersistedAutoTraderFunnelState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  data: PersistedAutoTraderFunnelSnapshot | null;
  fetchedAtMs: number | null;
  error?: string;
};

export type LearningEvidenceGainSummary = {
  observedFreshCoverageTransitions: number;
  effectiveSampleDeltaKnownRecords: number;
  observedPositiveEffectiveSampleGainRecords: number;
  observedPositiveEffectiveSampleDelta: number | null;
  independentlyAcceptedGainRecords: number;
  independentlyAcceptedEffectiveSampleDelta: number | null;
  blockedOrUnreconciledRecords: number;
};

export type LearningEvidenceGainRecord = {
  recordId: string;
  outcomeEventId: string;
  evidenceRequestId: string | null;
  evidenceRequestAttempt: number | null;
  evidenceCohortId: string | null;
  requestProfileId: string | null;
  coverageProfileId: string | null;
  sourceProfileId: string | null;
  sourceProfileVersion: number | null;
  requestProfileVersion: number | null;
  observedAtMs: number;
  coverageBeforeStatus: string;
  coverageAfterStatus: string;
  sampleCountBefore: number | null;
  sampleCountAfter: number | null;
  effectiveSampleSizeBefore: number | null;
  effectiveSampleSizeAfter: number | null;
  effectiveSampleDelta: number | null;
  newCoverageObserved: boolean;
  costStatus: string;
  reconciliationStatus: string;
  eligibilityStatus: string;
  blockedReasons: string[];
};

export type LearningEvidenceGainWindow = {
  asOfMs: number;
  latestPersistedEventAtMs: number | null;
  recordCount: number;
  complete: boolean;
  coverageStatus: 'complete' | 'retention_overflowed';
  scope: string;
  retentionLimit: number;
  retentionOverflowed: boolean;
  summary: LearningEvidenceGainSummary;
  recentRecords: LearningEvidenceGainRecord[];
  omittedRecentRecords: number;
};

export type LearningEvidenceGainState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  data: LearningEvidenceGainWindow | null;
  fetchedAtMs: number | null;
  error?: string;
};

function funnelFiniteNumberOrNull(value: unknown): value is number | null {
  return (
    value === null || (typeof value === 'number' && Number.isFinite(value))
  );
}

function parseLearningEvidenceGainSummary(
  value: unknown,
): LearningEvidenceGainSummary | null {
  const row = funnelRecord(value);
  if (
    !row ||
    !funnelSafeNumber(row.observed_fresh_coverage_transitions) ||
    !funnelSafeNumber(row.effective_sample_delta_known_records) ||
    !funnelSafeNumber(row.observed_positive_effective_sample_gain_records) ||
    !funnelFiniteNumberOrNull(row.observed_positive_effective_sample_delta) ||
    !funnelSafeNumber(row.independently_accepted_gain_records) ||
    !funnelFiniteNumberOrNull(
      row.independently_accepted_effective_sample_delta,
    ) ||
    !funnelSafeNumber(row.blocked_or_unreconciled_records)
  )
    return null;
  return {
    observedFreshCoverageTransitions: row.observed_fresh_coverage_transitions,
    effectiveSampleDeltaKnownRecords: row.effective_sample_delta_known_records,
    observedPositiveEffectiveSampleGainRecords:
      row.observed_positive_effective_sample_gain_records,
    observedPositiveEffectiveSampleDelta:
      row.observed_positive_effective_sample_delta,
    independentlyAcceptedGainRecords: row.independently_accepted_gain_records,
    independentlyAcceptedEffectiveSampleDelta:
      row.independently_accepted_effective_sample_delta,
    blockedOrUnreconciledRecords: row.blocked_or_unreconciled_records,
  };
}

export function parseLearningEvidenceGainWindow(
  value: unknown,
): LearningEvidenceGainWindow | null {
  const row = funnelRecord(value);
  const complete = row?.retained_window_summary_complete;
  const overflowed = row?.retention_overflowed;
  const status = row?.retained_window_summary_status;
  const scope = row?.retained_window_summary_scope;
  const provenance = funnelRecord(row?.provenance);
  const latestPersistedEventAtMs = provenance?.latestPersistedWindowEventAtMs;
  const summary = parseLearningEvidenceGainSummary(
    row?.retained_window_summary,
  );
  if (
    !row ||
    row.schema_version !== 1 ||
    !funnelSafeNumber(row.as_of_ms) ||
    !funnelFiniteNumberOrNull(latestPersistedEventAtMs) ||
    (typeof latestPersistedEventAtMs === 'number' &&
      !funnelSafeNumber(latestPersistedEventAtMs)) ||
    !funnelSafeNumber(row.summary_record_count) ||
    !funnelSafeNumber(row.total_count) ||
    !funnelSafeNumber(row.returned_count) ||
    !funnelSafeNumber(row.omitted_count) ||
    !funnelSafeNumber(row.retention_limit) ||
    !Array.isArray(row.records) ||
    row.returned_count !== row.records.length ||
    row.total_count !== row.returned_count + row.omitted_count ||
    row.summary_record_count !== row.total_count ||
    typeof complete !== 'boolean' ||
    typeof overflowed !== 'boolean' ||
    complete === overflowed ||
    (status !== 'complete' && status !== 'retention_overflowed') ||
    status !== (complete ? 'complete' : 'retention_overflowed') ||
    typeof scope !== 'string' ||
    !scope.trim() ||
    !summary
  )
    return null;
  const recentRecords = row.records.flatMap(
    (raw): LearningEvidenceGainRecord[] => {
      const record = funnelRecord(raw);
      const requiredText = (value: unknown): value is string =>
        typeof value === 'string' && value.trim().length > 0;
      const nullableSafeNumber = (value: unknown): value is number | null =>
        value === null || funnelSafeNumber(value);
      const nullableEffectiveSample = (
        value: unknown,
      ): value is number | null =>
        value === null ||
        (typeof value === 'number' && Number.isFinite(value) && value >= 0);
      const reasons = (value: unknown): value is string[] =>
        Array.isArray(value) && value.every(requiredText);
      if (
        !record ||
        !funnelSafeNumber(record.schema_version) ||
        !requiredText(record.record_id) ||
        !requiredText(record.outcome_event_id) ||
        !funnelNullableText(record.evidence_request_id) ||
        !nullableSafeNumber(record.evidence_request_attempt) ||
        !funnelNullableText(record.evidence_cohort_id) ||
        !funnelNullableText(record.profile_id) ||
        !funnelNullableText(record.coverage_profile_id) ||
        !funnelNullableText(record.coverage_source_profile_id) ||
        !nullableSafeNumber(record.coverage_source_profile_version) ||
        !nullableSafeNumber(record.profile_version) ||
        !funnelSafeNumber(record.observed_at_ms) ||
        !requiredText(record.coverage_before_status) ||
        !requiredText(record.coverage_after_status) ||
        !nullableSafeNumber(record.sample_count_before) ||
        !nullableSafeNumber(record.sample_count_after) ||
        !nullableEffectiveSample(record.effective_sample_size_before) ||
        !nullableEffectiveSample(record.effective_sample_size_after) ||
        typeof record.new_coverage_observed !== 'boolean' ||
        !requiredText(record.cost_status) ||
        !requiredText(record.reconciliation_status) ||
        !requiredText(record.eligibility_status) ||
        !reasons(record.blocked_reasons) ||
        !reasons(record.coverage_blocked_reasons) ||
        !reasons(record.reconciliation_blocked_reasons)
      )
        return [];
      const before = record.effective_sample_size_before;
      const after = record.effective_sample_size_after;
      return [
        {
          recordId: record.record_id,
          outcomeEventId: record.outcome_event_id,
          evidenceRequestId: record.evidence_request_id,
          evidenceRequestAttempt: record.evidence_request_attempt,
          evidenceCohortId: record.evidence_cohort_id,
          requestProfileId: record.profile_id,
          coverageProfileId: record.coverage_profile_id,
          sourceProfileId: record.coverage_source_profile_id,
          sourceProfileVersion: record.coverage_source_profile_version,
          requestProfileVersion: record.profile_version,
          observedAtMs: record.observed_at_ms,
          coverageBeforeStatus: record.coverage_before_status,
          coverageAfterStatus: record.coverage_after_status,
          sampleCountBefore: record.sample_count_before,
          sampleCountAfter: record.sample_count_after,
          effectiveSampleSizeBefore: before,
          effectiveSampleSizeAfter: after,
          effectiveSampleDelta:
            before !== null && after !== null ? after - before : null,
          newCoverageObserved: record.new_coverage_observed,
          costStatus: record.cost_status,
          reconciliationStatus: record.reconciliation_status,
          eligibilityStatus: record.eligibility_status,
          blockedReasons: [
            ...record.blocked_reasons,
            ...record.coverage_blocked_reasons,
            ...record.reconciliation_blocked_reasons,
          ],
        },
      ];
    },
  );
  if (recentRecords.length !== row.records.length) return null;
  return {
    asOfMs: row.as_of_ms,
    latestPersistedEventAtMs,
    recordCount: row.summary_record_count,
    complete,
    coverageStatus: status,
    scope,
    retentionLimit: row.retention_limit,
    retentionOverflowed: overflowed,
    summary,
    recentRecords,
    omittedRecentRecords: row.omitted_count,
  };
}

function funnelRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function funnelSafeNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function funnelNullableText(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

export function parsePersistedDecisionAuditLossWatermarkPage(
  value: unknown,
  nowMs: number,
): PersistedDecisionAuditLossWatermarkSnapshot | null {
  const page = funnelRecord(value);
  if (page?.sourceStatus !== undefined && page.sourceStatus !== 'available')
    return null;
  const items = page?.items;
  if (!Array.isArray(items)) return null;
  const row = funnelRecord(items[0]);
  if (
    !row ||
    row.stage !== 'decision_queue_loss_watermark' ||
    !funnelSafeNumber(row.timestamp)
  )
    return null;
  const watermark = parseAuditQueueLossWatermark(
    row.decision_audit_loss_watermark,
  );
  if (!watermark || watermark.observedAtMs !== row.timestamp) return null;
  const sampleAgeMs = nowMs - row.timestamp;
  if (sampleAgeMs < 0) return null;
  const staleAfterMs = 15 * 60 * 1_000;
  return {
    status: sampleAgeMs > staleAfterMs ? 'stale' : 'available',
    sourceTimestampMs: row.timestamp,
    sampleAgeMs,
    staleAfterMs,
    watermark,
  };
}

export function parsePersistedAutoTraderFunnelSnapshot(
  value: unknown,
): PersistedAutoTraderFunnelSnapshot | null {
  const row = funnelRecord(value);
  if (
    !row ||
    (row.sourceStatus !== undefined && row.sourceStatus !== 'available') ||
    row.schemaVersion !== 2 ||
    row.source !== 'auto_trader.audit' ||
    !funnelSafeNumber(row.asOfMs) ||
    !Array.isArray(row.windows)
  )
    return null;
  const parseQeprActivity = (
    raw: unknown,
  ): PersistedQeprCompletedCandleActivity | null => {
    const activity = funnelRecord(raw);
    if (
      !activity ||
      !['available', 'incomplete', 'unavailable'].includes(
        String(activity.status),
      ) ||
      activity.source !== 'auto_trader.qepr_observation_records' ||
      !funnelSafeNumber(activity.asOfMs) ||
      !Array.isArray(activity.items) ||
      typeof activity.timeWindowCountsStatus !== 'string'
    )
      return null;
    const items: PersistedQeprCompletedCandleEvidence[] = [];
    for (const rawItem of activity.items) {
      const item = funnelRecord(rawItem);
      if (
        !item ||
        typeof item.candidateId !== 'string' ||
        item.candidateId.length === 0 ||
        typeof item.configurationHash !== 'string' ||
        ![
          'persisted_completed_candle_evaluation',
          'no_completed_candle_record',
        ].includes(String(item.state)) ||
        !(
          item.evaluatedAtMs === null || funnelSafeNumber(item.evaluatedAtMs)
        ) ||
        (item.state === 'persisted_completed_candle_evaluation' &&
          (!funnelSafeNumber(item.signalCloseTimeMs) ||
            typeof item.sourceCandleIdentity !== 'string' ||
            typeof item.symbol !== 'string' ||
            typeof item.timeframe !== 'string' ||
            typeof item.entryConditionsMet !== 'boolean' ||
            typeof item.regimeConditionsMet !== 'boolean' ||
            typeof item.eligible !== 'boolean' ||
            !Array.isArray(item.gateEvidence)))
      )
        return null;
      items.push({
        candidateId: item.candidateId,
        configurationHash: item.configurationHash,
        portfolioRevisionId:
          typeof item.portfolioRevisionId === 'string'
            ? item.portfolioRevisionId
            : null,
        state: item.state as PersistedQeprCompletedCandleEvidence['state'],
        observationId:
          typeof item.observationId === 'string'
            ? item.observationId
            : undefined,
        symbol: typeof item.symbol === 'string' ? item.symbol : undefined,
        timeframe:
          typeof item.timeframe === 'string' ? item.timeframe : undefined,
        evaluatedAtMs: item.evaluatedAtMs as number | null,
        signalCloseTimeMs: funnelSafeNumber(item.signalCloseTimeMs)
          ? item.signalCloseTimeMs
          : undefined,
        sourceCandleIdentity:
          typeof item.sourceCandleIdentity === 'string'
            ? item.sourceCandleIdentity
            : undefined,
        entryConditionsMet:
          typeof item.entryConditionsMet === 'boolean'
            ? item.entryConditionsMet
            : undefined,
        regimeConditionsMet:
          typeof item.regimeConditionsMet === 'boolean'
            ? item.regimeConditionsMet
            : undefined,
        eligible:
          typeof item.eligible === 'boolean' ? item.eligible : undefined,
        gateEvidence: Array.isArray(item.gateEvidence)
          ? item.gateEvidence
          : undefined,
      });
    }
    return {
      status: activity.status as PersistedQeprCompletedCandleActivity['status'],
      source: 'auto_trader.qepr_observation_records',
      asOfMs: activity.asOfMs,
      activePortfolioRevisionId:
        typeof activity.activePortfolioRevisionId === 'string'
          ? activity.activePortfolioRevisionId
          : null,
      workerPollIntervalMs: funnelSafeNumber(activity.workerPollIntervalMs)
        ? activity.workerPollIntervalMs
        : null,
      timeWindowCountsStatus: activity.timeWindowCountsStatus,
      retention:
        typeof activity.retention === 'string' ? activity.retention : undefined,
      retentionLimit: funnelSafeNumber(activity.retentionLimit)
        ? activity.retentionLimit
        : undefined,
      retentionLimitReached:
        typeof activity.retentionLimitReached === 'boolean'
          ? activity.retentionLimitReached
          : undefined,
      sourceFetchTimestampRetained:
        typeof activity.sourceFetchTimestampRetained === 'boolean'
          ? activity.sourceFetchTimestampRetained
          : undefined,
      freshnessValidation:
        typeof activity.freshnessValidation === 'string'
          ? activity.freshnessValidation
          : undefined,
      reason: typeof activity.reason === 'string' ? activity.reason : undefined,
      items,
    };
  };
  const metricNames = [
    'uniqueOpportunities',
    'evaluatedDecisions',
    'orderAttempts',
    'acceptedOrders',
    'actualFills',
    'partiallyFilledOrders',
    'strategyRejections',
    'orderRejections',
  ] as const;
  const windows: PersistedAutoTraderFunnelWindow[] = [];
  for (const raw of row.windows) {
    const window = funnelRecord(raw);
    const completeness = funnelRecord(window?.completeness);
    const metrics = funnelRecord(window?.metrics);
    const linkedLifecycle = funnelRecord(window?.linkedLifecycle);
    if (
      !window ||
      (window.window !== 'today' &&
        window.window !== '1h' &&
        window.window !== '24h' &&
        window.window !== '7d') ||
      !funnelSafeNumber(window.windowStartMs) ||
      !funnelSafeNumber(window.windowEndMs) ||
      !completeness ||
      !['complete', 'partial', 'unknown'].includes(
        String(completeness.status),
      ) ||
      !(
        completeness.missingOpportunityIdentityCount === null ||
        funnelSafeNumber(completeness.missingOpportunityIdentityCount)
      ) ||
      !(
        completeness.queueLossCount === null ||
        funnelSafeNumber(completeness.queueLossCount)
      ) ||
      (
        [
          'missingDecisionIdentityCount',
          'missingOrderIdentityCount',
          'missingFillIdentityCount',
          'missingRejectionIdentityCount',
        ] as const
      ).some((key) =>
        completeness[key] === undefined
          ? false
          : !(
              completeness[key] === null || funnelSafeNumber(completeness[key])
            ),
      ) ||
      (completeness.sourceRecordLimitReached !== undefined &&
        typeof completeness.sourceRecordLimitReached !== 'boolean') ||
      !metrics ||
      metricNames.some(
        (name) => !(metrics[name] === null || funnelSafeNumber(metrics[name])),
      ) ||
      (linkedLifecycle !== null &&
        (typeof linkedLifecycle.identity !== 'string' ||
          linkedLifecycle.blockerCountsMayOverlap !== true ||
          [
            'sourceSignalEvents',
            'strategyEvaluations',
            'strategyGateBlockedEvaluations',
            'executionPreflightBlockedEvaluations',
            'positionsOpened',
            'positionsClosed',
          ].some((name) => !funnelSafeNumber(linkedLifecycle[name]))))
    )
      return null;
    windows.push({
      window: window.window,
      windowStartMs: window.windowStartMs,
      windowEndMs: window.windowEndMs,
      completeness: {
        status: completeness.status as FunnelCompleteness,
        missingOpportunityIdentityCount:
          completeness.missingOpportunityIdentityCount as number | null,
        missingDecisionIdentityCount:
          completeness.missingDecisionIdentityCount === undefined
            ? null
            : (completeness.missingDecisionIdentityCount as number | null),
        missingOrderIdentityCount:
          completeness.missingOrderIdentityCount === undefined
            ? null
            : (completeness.missingOrderIdentityCount as number | null),
        missingFillIdentityCount:
          completeness.missingFillIdentityCount === undefined
            ? null
            : (completeness.missingFillIdentityCount as number | null),
        missingRejectionIdentityCount:
          completeness.missingRejectionIdentityCount === undefined
            ? null
            : (completeness.missingRejectionIdentityCount as number | null),
        queueLossCount: completeness.queueLossCount as number | null,
        sourceRecordLimitReached:
          completeness.sourceRecordLimitReached === undefined
            ? undefined
            : (completeness.sourceRecordLimitReached as boolean),
      },
      metrics: Object.fromEntries(
        metricNames.map((name) => [name, metrics[name]]),
      ) as PersistedAutoTraderFunnelWindow['metrics'],
      linkedLifecycle: linkedLifecycle
        ? {
            identity: linkedLifecycle.identity as string,
            sourceSignalEvents: linkedLifecycle.sourceSignalEvents as number,
            strategyEvaluations: linkedLifecycle.strategyEvaluations as number,
            strategyGateBlockedEvaluations:
              linkedLifecycle.strategyGateBlockedEvaluations as number,
            executionPreflightBlockedEvaluations:
              linkedLifecycle.executionPreflightBlockedEvaluations as number,
            positionsOpened: linkedLifecycle.positionsOpened as number,
            positionsClosed: linkedLifecycle.positionsClosed as number,
            blockerCountsMayOverlap: true,
          }
        : undefined,
    });
  }
  if (
    windows.length === 0 ||
    new Set(windows.map(({ window }) => window)).size !== windows.length
  )
    return null;
  let routineDiagnostics: RoutineDiagnosticWindow[] | null = null;
  if (Array.isArray(row.routineDiagnostics)) {
    const parsed: RoutineDiagnosticWindow[] = [];
    for (const raw of row.routineDiagnostics) {
      const diagnostic = funnelRecord(raw);
      const completeness = funnelRecord(diagnostic?.completeness);
      const metrics = funnelRecord(diagnostic?.metrics);
      if (
        !diagnostic ||
        (diagnostic.window !== '1h' &&
          diagnostic.window !== '24h' &&
          diagnostic.window !== '7d') ||
        !funnelSafeNumber(diagnostic.windowStartMs) ||
        !funnelSafeNumber(diagnostic.windowEndMs) ||
        !funnelSafeNumber(diagnostic.coverageStartMs) ||
        diagnostic.source !== 'auto_trader.audit.memory' ||
        diagnostic.durability !== 'transient' ||
        !completeness ||
        (completeness.status !== 'complete' &&
          completeness.status !== 'partial') ||
        !funnelSafeNumber(completeness.missingOpportunityIdentityCount) ||
        !funnelSafeNumber(completeness.identityOverflowCount) ||
        !funnelSafeNumber(completeness.droppedAggregateCount) ||
        completeness.historyDurable !== false ||
        !metrics ||
        !funnelSafeNumber(metrics.routineEvaluations) ||
        !funnelSafeNumber(metrics.durableRowsSuppressed) ||
        !(
          metrics.uniqueOpportunities === null ||
          funnelSafeNumber(metrics.uniqueOpportunities)
        ) ||
        !(
          metrics.repeatedEvaluations === null ||
          funnelSafeNumber(metrics.repeatedEvaluations)
        ) ||
        !Array.isArray(diagnostic.groups)
      )
        return null;
      const groups: RoutineDiagnosticGroup[] = [];
      for (const rawGroup of diagnostic.groups) {
        const group = funnelRecord(rawGroup);
        if (
          !group ||
          !funnelSafeNumber(group.bucketStartMs) ||
          typeof group.symbol !== 'string' ||
          typeof group.strategy !== 'string' ||
          typeof group.phase !== 'string' ||
          !funnelSafeNumber(group.evaluationCount) ||
          !funnelSafeNumber(group.uniqueOpportunities) ||
          !(
            group.repeatedEvaluations === null ||
            funnelSafeNumber(group.repeatedEvaluations)
          ) ||
          !funnelSafeNumber(group.missingOpportunityIdentityCount) ||
          !funnelSafeNumber(group.identityOverflowCount)
        )
          return null;
        groups.push({
          bucketStartMs: group.bucketStartMs,
          symbol: group.symbol,
          strategy: group.strategy,
          phase: group.phase,
          evaluationCount: group.evaluationCount,
          uniqueOpportunities: group.uniqueOpportunities,
          repeatedEvaluations: group.repeatedEvaluations as number | null,
          missingOpportunityIdentityCount:
            group.missingOpportunityIdentityCount,
          identityOverflowCount: group.identityOverflowCount,
        });
      }
      parsed.push({
        window: diagnostic.window,
        windowStartMs: diagnostic.windowStartMs,
        windowEndMs: diagnostic.windowEndMs,
        coverageStartMs: diagnostic.coverageStartMs,
        source: 'auto_trader.audit.memory',
        durability: 'transient',
        completeness: {
          status: completeness.status,
          missingOpportunityIdentityCount:
            completeness.missingOpportunityIdentityCount,
          identityOverflowCount: completeness.identityOverflowCount,
          droppedAggregateCount: completeness.droppedAggregateCount,
          historyDurable: false,
        },
        metrics: {
          routineEvaluations: metrics.routineEvaluations,
          durableRowsSuppressed: metrics.durableRowsSuppressed,
          uniqueOpportunities: metrics.uniqueOpportunities as number | null,
          repeatedEvaluations: metrics.repeatedEvaluations as number | null,
        },
        groups,
      });
    }
    if (
      parsed.length !== 3 ||
      new Set(parsed.map(({ window }) => window)).size !== 3
    )
      return null;
    routineDiagnostics = parsed;
  }
  return {
    schemaVersion: 2,
    source: 'auto_trader.audit',
    asOfMs: row.asOfMs,
    windows,
    qeprCompletedCandleActivity:
      row.qeprCompletedCandleActivity === undefined
        ? undefined
        : parseQeprActivity(row.qeprCompletedCandleActivity),
    routineDiagnostics,
  };
}

function parseScoutDecisionFunnelData(
  value: unknown,
): ScoutDecisionFunnelData | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    return null;
  const row = value as Record<string, unknown>;
  const asRecord = (item: unknown): Record<string, unknown> | null =>
    typeof item === 'object' && item !== null && !Array.isArray(item)
      ? (item as Record<string, unknown>)
      : null;
  const planner = asRecord(asRecord(row.populations)?.planner);
  const instances = asRecord(asRecord(row.populations)?.simulatedInstances);
  const outcomes = asRecord(asRecord(row.populations)?.evaluatedOutcomes);
  const isPopulation = (
    population: Record<string, unknown> | null,
    numericFields: readonly string[],
  ) =>
    population !== null &&
    typeof population.complete === 'boolean' &&
    typeof population.truncated === 'boolean' &&
    numericFields.every(
      (field) =>
        typeof population[field] === 'number' &&
        Number.isFinite(population[field]),
    );
  const populations = asRecord(row.populations);
  const unavailableStage = (field: string) => {
    const stage = asRecord(populations?.[field]);
    return (
      stage !== null &&
      stage.available === false &&
      typeof stage.reason === 'string'
    );
  };
  const validGroups =
    Array.isArray(row.groups) &&
    row.groups.every((raw) => {
      const group = asRecord(raw);
      const groupPlanner = asRecord(group?.planner);
      const groupInstances = asRecord(group?.instances);
      const groupOutcomes = asRecord(group?.outcomes);
      return (
        group !== null &&
        typeof group.key === 'string' &&
        (group.symbol === null || typeof group.symbol === 'string') &&
        (group.strategy === null || typeof group.strategy === 'string') &&
        [groupPlanner, groupInstances, groupOutcomes].every(
          (part) =>
            part !== null &&
            Object.entries(part).every(([field, value]) =>
              field === 'aggregateComplete'
                ? typeof value === 'boolean'
                : typeof value === 'number' && Number.isFinite(value),
            ),
        )
      );
    });
  if (
    row.datasetVersion !== 1 ||
    row.source !== 'scout_records' ||
    typeof row.window !== 'string' ||
    !['latest', '1h', '24h', '7d'].includes(row.window) ||
    typeof row.groupBy !== 'string' ||
    !['symbol', 'strategy', 'pair'].includes(row.groupBy) ||
    !planner ||
    !instances ||
    !outcomes ||
    !validGroups ||
    !Array.isArray(row.items) ||
    !row.items.every((item) => asRecord(item) !== null) ||
    typeof row.detailSource !== 'string' ||
    !['planner_candidates', 'instances', 'outcomes'].includes(
      row.detailSource,
    ) ||
    !Number.isFinite(row.generatedAtMs) ||
    !Number.isFinite(row.page) ||
    !Number.isFinite(row.pageSize) ||
    !Number.isFinite(row.totalDetailRecords) ||
    typeof row.hasMore !== 'boolean' ||
    (row.requestedSinceMs !== null &&
      !(
        typeof row.requestedSinceMs === 'number' &&
        Number.isFinite(row.requestedSinceMs)
      )) ||
    !isPopulation(planner, [
      'requests',
      'candidateRecords',
      'inputCandidateRecords',
      'expandedCandidateRecords',
      'callerMarkedEligibleExpandedCandidateRecords',
      'selectedExpandedCandidateRecords',
      'notSelectedExpandedCandidateRecords',
      'selectedAuditDecisionIds',
      'malformedRecords',
      'scannedRequests',
      'scannedRows',
      'payloadBytes',
      'oversizedRows',
    ]) ||
    !isPopulation(instances, [
      'records',
      'distinctDecisionIds',
      'malformedRecords',
      'scannedRows',
      'payloadBytes',
      'oversizedRows',
    ]) ||
    !isPopulation(outcomes, [
      'records',
      'distinctDecisionIds',
      'distinctSampleGroupIds',
      'malformedRecords',
      'scannedRows',
      'payloadBytes',
      'oversizedRows',
    ]) ||
    !unavailableStage('marketGeneratedSignals') ||
    !unavailableStage('physicalPositionsAndFills') ||
    !unavailableStage('learningAcceptedExcludedAndEffectiveGain')
  )
    return null;
  if (
    typeof planner.byteBudgetExhausted !== 'boolean' ||
    typeof instances.byteBudgetExhausted !== 'boolean' ||
    typeof outcomes.byteBudgetExhausted !== 'boolean'
  )
    return null;
  const groupRows = row.groups as ScoutDecisionFunnelGroup[];
  const normalizedInstances = {
    ...instances,
    evaluatedInstanceRecords:
      typeof instances.evaluatedInstanceRecords === 'number'
        ? instances.evaluatedInstanceRecords
        : groupRows.reduce(
            (total, group) => total + group.instances.evaluatedInstanceRecords,
            0,
          ),
    stillOpenInstanceRecords:
      typeof instances.stillOpenInstanceRecords === 'number'
        ? instances.stillOpenInstanceRecords
        : groupRows.reduce(
            (total, group) => total + group.instances.stillOpenInstanceRecords,
            0,
          ),
  };
  return {
    ...row,
    populations: {
      ...populations,
      simulatedInstances: normalizedInstances,
    },
  } as ScoutDecisionFunnelData;
}

export function parseScoutDecisionFunnel(
  value: unknown,
): ScoutDecisionFunnelFanout | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    return null;
  const row = value as Record<string, unknown>;
  const requested = row.requested as Record<string, unknown> | null;
  const coverage = row.coverage as Record<string, unknown> | null;
  const rawPartitions = row.byStrategy;
  if (
    row.datasetVersion !== 1 ||
    row.source !== 'learning.scout_decision_funnel_fanout' ||
    requested === null ||
    typeof requested !== 'object' ||
    coverage === null ||
    typeof coverage !== 'object' ||
    !['latest', '1h', '24h', '7d'].includes(String(requested.window)) ||
    !['symbol', 'strategy', 'pair'].includes(String(requested.groupBy)) ||
    !['planner_candidates', 'instances', 'outcomes'].includes(
      String(requested.detailSource),
    ) ||
    !Number.isFinite(requested.page) ||
    !Number.isFinite(requested.pageSize) ||
    typeof coverage.complete !== 'boolean' ||
    ![
      'targetWorkers',
      'respondedWorkers',
      'failedWorkers',
      'incompleteWorkers',
    ].every(
      (key) =>
        typeof coverage[key] === 'number' && Number.isFinite(coverage[key]),
    ) ||
    !Array.isArray(coverage.incompleteStrategies) ||
    !coverage.incompleteStrategies.every((item) => {
      if (typeof item !== 'object' || item === null || Array.isArray(item))
        return false;
      const incomplete = item as Record<string, unknown>;
      return (
        typeof incomplete.strategy === 'string' &&
        Array.isArray(incomplete.populations) &&
        incomplete.populations.every(
          (population) => typeof population === 'string',
        )
      );
    }) ||
    (coverage.reason !== undefined &&
      coverage.reason !== null &&
      typeof coverage.reason !== 'string') ||
    typeof rawPartitions !== 'object' ||
    rawPartitions === null ||
    Array.isArray(rawPartitions) ||
    !Array.isArray(row.workerErrors)
  )
    return null;
  const byStrategy: Record<string, ScoutDecisionFunnelPartition> = {};
  for (const [strategy, raw] of Object.entries(rawPartitions)) {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw))
      return null;
    const partition = raw as Record<string, unknown>;
    if (
      typeof partition.status !== 'number' ||
      !Number.isFinite(partition.status) ||
      (partition.error !== undefined && typeof partition.error !== 'string')
    )
      return null;
    const data =
      partition.data === null
        ? null
        : parseScoutDecisionFunnelData(partition.data);
    if (partition.data !== null && data === null) return null;
    byStrategy[strategy] = {
      status: partition.status,
      data,
      ...(typeof partition.error === 'string'
        ? { error: partition.error }
        : {}),
    };
  }
  const workerErrors = row.workerErrors.flatMap((raw) => {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw))
      return [];
    const error = raw as Record<string, unknown>;
    return typeof error.strategy === 'string' &&
      typeof error.status === 'number' &&
      Number.isFinite(error.status) &&
      typeof error.error === 'string'
      ? [{ strategy: error.strategy, status: error.status, error: error.error }]
      : [];
  });
  if (workerErrors.length !== row.workerErrors.length) return null;
  return {
    datasetVersion: 1,
    source: 'learning.scout_decision_funnel_fanout',
    requested: requested as ScoutDecisionFunnelFanout['requested'],
    coverage: coverage as ScoutDecisionFunnelFanout['coverage'],
    byStrategy,
    workerErrors,
  };
}
export type ActivityOrderFilter =
  | 'signal'
  | 'filled'
  | 'partial'
  | 'terminal_unfilled';

export type ActivityOrderDrilldownRow = {
  symbol: string;
  strategy: string | null;
  timestamp: number;
  status: string;
  orderType: string;
  purpose: string;
  quantity: number;
  filledQuantity: number;
  executionPrice: number | null;
  decisionId: string | null;
  outcome: ExecutionOutcome;
  outcomeLabel: string;
};

export type StrategyRejectionAuditRecord = {
  recordKey: string;
  decisionId: string | null;
  timestampMs: number | null;
  symbol: string | null;
  strategy: string | null;
  reason: string | null;
  entryGate: Record<string, unknown> | null;
};

export type StrategyRejectionAuditTab =
  | 'checks'
  | 'timeline'
  | 'market'
  | 'evidence';

export type StrategyRejectionAuditState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  records: StrategyRejectionAuditRecord[];
  fetchedAtMs: number | null;
  error?: string;
  capped: boolean;
};

export const STRATEGY_REJECTION_AUDIT_LIMIT = 1_000;
export const STRATEGY_REJECTION_AUDIT_PAGE_SIZE = 50;
export const STRATEGY_REJECTION_AUDIT_RETENTION_MS = 60 * 60 * 1_000;

export function parseStrategyRejectionAuditRecords(
  value: unknown,
): { records: StrategyRejectionAuditRecord[]; capped: boolean } | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    return null;
  if (
    (value as { sourceStatus?: unknown }).sourceStatus !== undefined &&
    (value as { sourceStatus?: unknown }).sourceStatus !== 'available'
  )
    return null;
  const items = (value as { items?: unknown }).items;
  if (!Array.isArray(items)) return null;
  const records = items.flatMap(
    (item, index): StrategyRejectionAuditRecord[] => {
      if (typeof item !== 'object' || item === null || Array.isArray(item))
        return [];
      const row = item as Record<string, unknown>;
      if (row.stage !== 'strategy_rejection') return [];
      const decisionId =
        typeof row.decision_id === 'string' ? row.decision_id : null;
      const timestampMs =
        typeof row.timestamp === 'number' && Number.isFinite(row.timestamp)
          ? row.timestamp
          : null;
      const symbol = typeof row.symbol === 'string' ? row.symbol : null;
      const strategy = typeof row.strategy === 'string' ? row.strategy : null;
      const reason = typeof row.reason === 'string' ? row.reason : null;
      const entryGate =
        typeof row.entry_gate === 'object' &&
        row.entry_gate !== null &&
        !Array.isArray(row.entry_gate)
          ? (row.entry_gate as Record<string, unknown>)
          : null;
      return [
        {
          recordKey:
            decisionId ??
            `${index}:${timestampMs ?? ''}:${symbol ?? ''}:${strategy ?? ''}:${reason ?? ''}`,
          decisionId,
          timestampMs,
          symbol,
          strategy,
          reason,
          entryGate,
        },
      ];
    },
  );
  return { records, capped: items.length >= STRATEGY_REJECTION_AUDIT_LIMIT };
}

const initialDecisionFunnelViewState: DecisionFunnelViewState = {
  tab: 'funnel',
  dimension: 'strategy',
  eligibilityMode: 'strictEligibility',
  sourceMode: 'auto_trader',
  timeRange: 'today',
  symbolFilter: '',
  strategyFilter: '',
  profileIdFilter: '',
  policyFilter: 'all',
  cycleFilter: 'all',
  selectedStage: null,
  scoutDetailSource: 'planner_candidates',
  scoutPage: 0,
};

export const MAX_FUNNEL_CYCLES = 35;
const LEARNING_EVIDENCE_GAINS_REFRESH_MS = 60_000;

export function boundedFunnelHistory(
  history: readonly LatestEntryDiagnostic[],
  latest: LatestEntryDiagnostic | null,
): FunnelCycle[] {
  const byCycle = new Map<string, FunnelCycle>();
  for (const raw of history) byCycle.set(raw.cycleId, raw as FunnelCycle);
  if (latest) byCycle.set(latest.cycleId, latest as FunnelCycle);
  return Array.from(byCycle.values())
    .sort((left, right) => left.timestampMs - right.timestampMs)
    .slice(-MAX_FUNNEL_CYCLES);
}

export function candidateFunnelRecords(
  cycles: readonly FunnelCycle[],
): CandidateFunnelRecord[] {
  return cycles.flatMap((cycle) =>
    (cycle.candidateDetails ?? []).map((candidate) => ({
      cycleId: cycle.cycleId,
      cycleTimestampMs: cycle.timestampMs,
      candidate,
    })),
  );
}

export function filterCandidateFunnelRecords(
  records: readonly CandidateFunnelRecord[],
  filters: Pick<
    DecisionFunnelViewState,
    'symbolFilter' | 'strategyFilter' | 'profileIdFilter' | 'policyFilter'
  >,
): CandidateFunnelRecord[] {
  return records.filter(({ candidate }) => {
    if (filters.symbolFilter && candidate.symbol !== filters.symbolFilter)
      return false;
    if (filters.strategyFilter && candidate.strategy !== filters.strategyFilter)
      return false;
    if (
      filters.profileIdFilter &&
      candidate.profileId !== filters.profileIdFilter
    )
      return false;
    if (filters.policyFilter === 'all') return true;
    const mode = candidate.selectionMode;
    if (filters.policyFilter === 'unknown')
      return mode !== 'strict' && mode !== 'exploratory';
    return mode === filters.policyFilter;
  });
}

function candidateSourceMode(
  candidate: FunnelCandidate,
): 'auto_trader' | 'scout' {
  const mode = candidate.selectionMode?.trim().toLowerCase();
  if (mode === 'scout') return 'scout';
  // These rows are sourced from AutoTrader entry-cycle reports. An unknown
  // selection mode stays in that source population but remains unclassified.
  return 'auto_trader';
}

export function filterFunnelCycles(
  cycles: readonly FunnelCycle[],
  sourceMode: DecisionFunnelViewState['sourceMode'],
  timeRange: DecisionFunnelViewState['timeRange'],
  nowMs: number,
): FunnelCycle[] {
  const latest = cycles.at(-1);
  const durationMs: Record<string, number> = {
    '5m': 300_000,
    '15m': 900_000,
    '30m': 1_800_000,
    '1h': 3_600_000,
    '3h': 10_800_000,
    '6h': 21_600_000,
    '12h': 43_200_000,
    '24h': 86_400_000,
    '7d': 604_800_000,
  };
  const cutoff = durationMs[timeRange]
    ? nowMs - durationMs[timeRange]
    : undefined;
  const selected =
    timeRange === 'latest'
      ? latest
        ? [latest]
        : []
      : timeRange === 'last_cycle'
        ? latest
          ? [latest]
          : []
        : timeRange === 'custom'
          ? cycles.filter(
              (cycle) => cycle.timestampMs >= 0 && cycle.timestampMs <= nowMs,
            )
          : cycles.filter(
              (cycle) =>
                cutoff !== undefined &&
                cycle.timestampMs >= cutoff &&
                cycle.timestampMs <= nowMs,
            );
  return selected.map((cycle) => ({
    ...cycle,
    candidateDetails: (cycle.candidateDetails ?? []).filter(
      (candidate) => candidateSourceMode(candidate) === sourceMode,
    ),
  }));
}

export function groupCandidateFunnelRecords(
  records: readonly CandidateFunnelRecord[],
  dimension: 'symbol' | 'strategy' | 'symbol_strategy',
): CandidateFunnelGroup[] {
  const groups = new Map<string, CandidateFunnelGroup>();
  for (const record of records) {
    const symbol = record.candidate.symbol || null;
    const strategy = record.candidate.strategy ?? null;
    const key =
      dimension === 'symbol'
        ? (symbol ?? 'Unknown symbol')
        : dimension === 'strategy'
          ? (strategy ?? 'Unknown strategy')
          : `${symbol ?? 'Unknown symbol'} / ${strategy ?? 'Unknown strategy'}`;
    const group = groups.get(key) ?? {
      key,
      symbol,
      strategy,
      records: [],
    };
    group.records.push(record);
    groups.set(key, group);
  }
  return Array.from(groups.values()).sort((left, right) =>
    left.key.localeCompare(right.key),
  );
}

export function candidateDetailsForReportedStage(
  records: readonly CandidateFunnelRecord[],
  stage: string,
): { records: CandidateFunnelRecord[]; matchRule: string } {
  if (stage === 'Strategy candidates') {
    return {
      records: [...records],
      matchRule:
        'All retained candidate details from the selected cycle. Detail rows may show a later terminal stage; the API does not label each row with the aggregate strategy-candidate stage.',
    };
  }
  if (stage === 'Eligible candidates') {
    return {
      records: records.filter(
        ({ candidate }) =>
          candidate.strictEligibility === true ||
          candidate.exploratoryEligibility === true,
      ),
      matchRule:
        'Candidate details with an explicit strict or exploratory eligibility value of true. Unknown values remain excluded and are not counted as blocked.',
    };
  }
  const stageValues: Record<string, string[]> = {
    'Raw signals': ['raw_signal', 'raw_signals'],
    'Allowed signals': ['allowed_signal', 'allowed_signals'],
    'Fresh directional': ['fresh_directional', 'fresh_directional_candidate'],
    Selected: ['selected'],
    'Order attempts': ['order_attempt', 'order_attempted'],
    Submitted: ['submitted', 'order_submitted'],
  };
  const accepted = new Set(stageValues[stage] ?? []);
  return {
    records: records.filter(({ candidate }) =>
      accepted.has(
        candidate.stage
          .trim()
          .toLowerCase()
          .replace(/[\s-]+/g, '_'),
      ),
    ),
    matchRule: accepted.size
      ? `Candidate details whose source stage exactly matches one of: ${Array.from(accepted).join(', ')}.`
      : 'No candidate-detail mapping is defined for this producer stage.',
  };
}

type SymbolGateHit = AutoTraderState['symbolGateHits'][number];
export type GateHit = {
  gate: string;
  count: number;
  detail: string;
  distance: number | null;
};
export type SymbolDiagnosticRow = {
  kind: 'symbol';
  symbol: string;
  direction: string;
  gates: GateHit[];
  distance: number | null;
  readinessScore: number;
  expanded: boolean;
};
export type GateDetailRow = {
  kind: 'gate';
  symbol: string;
  direction: string;
  distance: number | null;
  gate: string;
  count: number;
  detail: string;
};
export type DiagnosticsRow = SymbolDiagnosticRow | GateDetailRow;
export type DownstreamRuntimeSummary = {
  decisionAuditLossWatermark: AuditQueueLossWatermark | null;
  autoTraderReturnedOrders: {
    status: 'available' | 'stale' | 'unknown' | 'unavailable';
    selectedRange: DecisionFunnelViewState['timeRange'];
    returnedRowCount: number;
    selectedRangeRowCount: number;
    signalOrderRowCount: number;
    signalFilledOrderCount: number;
    signalPartialFillOrderCount: number;
    signalTerminalUnfilledOrderCount: number;
    signalPendingOrderCount: number;
    signalUnknownOutcomeCount: number;
    rolling24h: {
      signalOrderRowCount: number;
      signalFilledOrderCount: number;
      signalPartialFillOrderCount: number;
      signalTerminalUnfilledOrderCount: number;
      signalPendingOrderCount: number;
      signalUnknownOutcomeCount: number;
    };
    otherPurposeRowCount: number;
    unknownPurposeRowCount: number;
    otherPurposeCounts: Array<{ purpose: string; count: number }>;
    missingTimestampRowCount: number;
    oldestReturnedTimestampMs: number | null;
    oldestSelectedTimestampMs: number | null;
    rowCap: null;
    coverage: 'unknown';
    freshness: string;
    selectedDetailFilter: ActivityOrderFilter | null;
    matchingRows: ActivityOrderDrilldownRow[];
    latestSuccessfulSignalOrder: ActivityOrderDrilldownRow | null;
  };
  scoutWorkerOutcomes: {
    available: boolean;
    stale: boolean;
    updatedAt: number | null;
    all: {
      total: number;
      open: number;
      resolved: number;
      wins: number;
      losses: number;
      flats: number;
      unavailable: number;
    } | null;
    live: {
      total: number;
      open: number;
      resolved: number;
      wins: number;
      losses: number;
      flats: number;
      unavailable: number;
    } | null;
    coverage: { complete: boolean; status: string } | null;
    workerErrors: Array<{ strategy: string; status: number; error: string }>;
    freshness: string;
    unavailableReason?: string;
  };
  learningScoutStatus: {
    available: boolean;
    stale: boolean;
    activeSamples: number | null;
    learningSamples: number | null;
    winRate: number | null;
    realizedPnlUsd: number | null;
    freshness: string;
    unavailableReason?: string;
  };
  autoTraderActivity: {
    openSymbolCount: number | null;
    closedOutcomeCounts: {
      wins: number | null;
      losses: number | null;
      flat: number | null;
    } | null;
    status: 'available' | 'stale' | 'unknown' | 'unavailable';
    freshness: string;
    truncation: string;
    openSymbolUnavailableReason?: string;
    closedOutcomeUnavailableReason?: string;
  };
  positionManagement: {
    openSymbolCount: number | null;
    status: 'available' | 'stale' | 'unavailable';
    freshness: string;
    truncation: string;
    unavailableReason?: string;
  };
};
export type AutoTraderDiagnosticsState = AutoTraderState & {
  diagnosticRows: DiagnosticsRow[];
  symbolGroupCount: number;
  funnelHistory: FunnelCycle[];
  availableFromApiCount: number;
  displayedCycleCount: number;
  funnelView: DecisionFunnelViewState;
  decisionExplorer: DecisionExplorerState;
  downstreamRuntime: DownstreamRuntimeSummary;
  selectedActivityOrderFilter: ActivityOrderFilter | null;
  strategyRejectionAudit: StrategyRejectionAuditState;
  strategyRejectionAuditExpanded: boolean;
  strategyRejectionAuditVisibleLimit: number;
  selectedStrategyRejectionAuditRecord: StrategyRejectionAuditRecord | null;
  strategyRejectionAuditTab: StrategyRejectionAuditTab;
  scoutDecisionFunnel: ScoutDecisionFunnelState;
  persistedAutoTraderFunnel: PersistedAutoTraderFunnelState;
  learningEvidenceGains: LearningEvidenceGainState;
  persistedDecisionAuditLossWatermark: PersistedDecisionAuditLossWatermarkState;
  nowMs: number;
};

function sourceAge(timestampMs: number | undefined, nowMs: number): string {
  if (typeof timestampMs !== 'number' || !Number.isFinite(timestampMs))
    return 'As-of timestamp unavailable';
  const ageMs = nowMs - timestampMs;
  if (ageMs < 0) return 'Source timestamp is in the future';
  if (ageMs < 60_000) return `As of ${Math.floor(ageMs / 1_000)}s ago`;
  if (ageMs < 3_600_000) return `As of ${Math.floor(ageMs / 60_000)}m ago`;
  return `As of ${Math.floor(ageMs / 3_600_000)}h ago`;
}

// Keep aligned with AutoTrader's activity snapshot worker freshness limit.
const AUTO_TRADER_ACTIVITY_SNAPSHOT_MAX_AGE_MS = 15_000;

function getActivitySnapshotStatus(
  loading: boolean,
  error: string | undefined,
  snapshotState: ActivitySnapshotState,
  ageMs: number | null,
  returnedRows: number,
): 'available' | 'stale' | 'unknown' | 'unavailable' {
  if (loading) return returnedRows > 0 ? 'stale' : 'unavailable';
  if (error) return 'stale';
  if (
    snapshotState === 'stale' ||
    (ageMs !== null && ageMs > AUTO_TRADER_ACTIVITY_SNAPSHOT_MAX_AGE_MS)
  )
    return 'stale';
  if (snapshotState === 'warming') return 'unavailable';
  if (
    snapshotState === 'fresh' &&
    ageMs !== null &&
    ageMs >= 0 &&
    ageMs <= AUTO_TRADER_ACTIVITY_SNAPSHOT_MAX_AGE_MS
  )
    return 'available';
  return 'unknown';
}

function getActivitySnapshotFreshness(
  state: AutoTraderState,
  nowMs: number,
  ageMs: number | null,
  status: 'available' | 'stale' | 'unknown' | 'unavailable',
): string {
  if (status === 'unavailable')
    return state.activitySnapshotState === 'warming'
      ? 'AutoTrader activity snapshot is warming; rows are unavailable'
      : 'AutoTrader activity has not loaded; rows are unavailable';
  if (status === 'unknown')
    return 'AutoTrader activity snapshot freshness metadata is missing or invalid';
  const generatedAt = state.activitySnapshotGeneratedAtMs;
  const age = ageMs ?? state.activitySnapshotAgeMs;
  const asOf =
    generatedAt !== null && Number.isFinite(generatedAt) && generatedAt <= nowMs
      ? sourceAge(generatedAt, nowMs)
      : typeof age === 'number' && Number.isFinite(age) && age >= 0
        ? `Snapshot age reported as ${Math.floor(age / 1_000)}s`
        : 'Snapshot timestamp unavailable';
  return status === 'stale'
    ? `Stale AutoTrader activity snapshot · ${asOf}${state.error ? ` · Last refresh failed: ${state.error}` : state.activitySnapshotLastError ? ` · ${state.activitySnapshotLastError}` : ''}`
    : `Fresh AutoTrader activity snapshot · ${asOf}`;
}

export function projectDownstreamRuntime(
  state: AutoTraderState,
  nowMs: number,
  scoutState?: typeof autoTraderScoutModel.state$.value,
  selectedRange: DecisionFunnelViewState['timeRange'] = 'latest',
  selectedActivityOrderFilter: ActivityOrderFilter | null = null,
): DownstreamRuntimeSummary {
  const sourceStatus = state.loading
    ? 'unavailable'
    : state.error
      ? 'stale'
      : 'available';
  const sourceFreshness = state.loading
    ? 'Source snapshot has not loaded'
    : state.error
      ? 'Last refresh failed; retained snapshot may be stale'
      : 'As-of timestamp not exposed; freshness unknown';
  const activityClosedOutcomesAvailable =
    state.closedTradeOutcomeCountsAvailable;
  const scoutOutcomesLoaded =
    scoutState !== undefined &&
    Number.isFinite(scoutState.updatedAt) &&
    scoutState.updatedAt > 0;
  const scoutOutcomeStale = Boolean(scoutOutcomesLoaded && scoutState?.error);
  const scoutOutcomesAvailable = Boolean(scoutOutcomesLoaded && scoutState);
  const learningScoutValuesAvailable =
    state.scoutOpenPositions > 0 ||
    state.scoutLearningSamples > 0 ||
    state.scoutLearningRealizedPnl !== 0 ||
    typeof state.scoutLearningWinRate === 'number';
  const returnedOrders = state.orders;
  const activitySnapshotAgeMs =
    state.activitySnapshotGeneratedAtMs === null
      ? null
      : nowMs - state.activitySnapshotGeneratedAtMs;
  const activityStatus = getActivitySnapshotStatus(
    state.loading,
    state.error,
    state.activitySnapshotState,
    activitySnapshotAgeMs,
    returnedOrders.length,
  );
  const activityFreshness = getActivitySnapshotFreshness(
    state,
    nowMs,
    activitySnapshotAgeMs,
    activityStatus,
  );
  const timestampedOrders = returnedOrders.filter(
    (order) => Number.isFinite(order.timestamp) && order.timestamp > 0,
  );
  const cutoff =
    selectedRange === '1h'
      ? nowMs - 60 * 60 * 1000
      : selectedRange === '24h'
        ? nowMs - 24 * 60 * 60 * 1000
        : selectedRange === '7d'
          ? nowMs - 7 * 24 * 60 * 60 * 1000
          : null;
  const selectedOrders =
    cutoff === null
      ? returnedOrders
      : timestampedOrders.filter(
          (order) => order.timestamp >= cutoff && order.timestamp <= nowMs,
        );
  const signalOrders = selectedOrders.filter(
    (order) => order.purpose?.trim().toLowerCase() === 'signal',
  );
  const rolling24hOrders = timestampedOrders.filter(
    (order) =>
      order.timestamp >= nowMs - 24 * 60 * 60 * 1000 &&
      order.timestamp <= nowMs,
  );
  const rolling24hSignalOrders = rolling24hOrders.filter(
    (order) => order.purpose?.trim().toLowerCase() === 'signal',
  );
  const otherPurposeCounts = new Map<string, number>();
  let unknownPurposeRowCount = 0;
  const countSignalOutcomes = (orders: readonly AutoTraderOrder[]) => {
    const counts = {
      filled: 0,
      partial: 0,
      terminalUnfilled: 0,
      pending: 0,
      unknown: 0,
    };
    for (const order of orders) {
      const outcome = classifyExecutionOutcome(order).outcome;
      if (outcome === 'filled') counts.filled += 1;
      else if (outcome === 'partially_filled') counts.partial += 1;
      else if (outcome === 'pending') counts.pending += 1;
      else if (
        outcome === 'passive_expiry' ||
        outcome === 'cancelled' ||
        outcome === 'rejected' ||
        outcome === 'terminal_no_fill' ||
        outcome === 'post_only_cross_rejection'
      )
        counts.terminalUnfilled += 1;
      else counts.unknown += 1;
    }
    return counts;
  };
  const selectedSignalOutcomes = countSignalOutcomes(signalOrders);
  const rolling24hSignalOutcomes = countSignalOutcomes(rolling24hSignalOrders);
  const toOrderDetail = (order: AutoTraderOrder): ActivityOrderDrilldownRow => {
    const classification = classifyExecutionOutcome(order);
    return {
      symbol: order.symbol,
      strategy: order.strategy ?? null,
      timestamp: order.timestamp,
      status: order.status,
      orderType: order.order_type,
      purpose: order.purpose ?? '',
      quantity: order.quantity,
      filledQuantity: order.filled_quantity,
      executionPrice:
        typeof order.average_price === 'number' &&
        Number.isFinite(order.average_price)
          ? order.average_price
          : null,
      decisionId: order.decision_id ?? null,
      outcome: classification.outcome,
      outcomeLabel: classification.label,
    };
  };
  const selectedSignalOrderDetails = signalOrders
    .map((order) => ({
      order,
      outcome: classifyExecutionOutcome(order).outcome,
    }))
    .filter(({ outcome }) => {
      switch (selectedActivityOrderFilter) {
        case 'filled':
          return outcome === 'filled';
        case 'partial':
          return outcome === 'partially_filled';
        case 'terminal_unfilled':
          return (
            outcome === 'passive_expiry' ||
            outcome === 'cancelled' ||
            outcome === 'rejected' ||
            outcome === 'terminal_no_fill' ||
            outcome === 'post_only_cross_rejection'
          );
        case 'signal':
          return true;
        case null:
          return false;
      }
    })
    .map(({ order }) => toOrderDetail(order))
    .sort((left, right) => right.timestamp - left.timestamp);
  const latestSuccessfulSignalOrder =
    returnedOrders
      .filter((order) => order.purpose?.trim().toLowerCase() === 'signal')
      .map((order) => ({
        order,
        outcome: classifyExecutionOutcome(order).outcome,
      }))
      .filter(
        ({ order, outcome }) =>
          Number.isFinite(order.timestamp) &&
          (outcome === 'filled' || outcome === 'partially_filled'),
      )
      .sort((left, right) => right.order.timestamp - left.order.timestamp)
      .map(({ order }) => toOrderDetail(order))[0] ?? null;
  for (const order of selectedOrders) {
    const purpose = order.purpose?.trim();
    if (!purpose) unknownPurposeRowCount += 1;
    else if (purpose.toLowerCase() !== 'signal')
      otherPurposeCounts.set(
        purpose,
        (otherPurposeCounts.get(purpose) ?? 0) + 1,
      );
  }
  const oldest = (orders: readonly AutoTraderOrder[]) =>
    orders.reduce<number | null>(
      (oldestTimestamp, order) =>
        Number.isFinite(order.timestamp) && order.timestamp > 0
          ? oldestTimestamp === null
            ? order.timestamp
            : Math.min(oldestTimestamp, order.timestamp)
          : oldestTimestamp,
      null,
    );
  const autoTraderOrderStatus = activityStatus;

  return {
    decisionAuditLossWatermark: state.decisionAuditLossWatermark,
    autoTraderReturnedOrders: {
      status: autoTraderOrderStatus,
      selectedRange,
      returnedRowCount: returnedOrders.length,
      selectedRangeRowCount: selectedOrders.length,
      signalOrderRowCount: signalOrders.length,
      signalFilledOrderCount: selectedSignalOutcomes.filled,
      signalPartialFillOrderCount: selectedSignalOutcomes.partial,
      signalTerminalUnfilledOrderCount: selectedSignalOutcomes.terminalUnfilled,
      signalPendingOrderCount: selectedSignalOutcomes.pending,
      signalUnknownOutcomeCount: selectedSignalOutcomes.unknown,
      rolling24h: {
        signalOrderRowCount: rolling24hSignalOrders.length,
        signalFilledOrderCount: rolling24hSignalOutcomes.filled,
        signalPartialFillOrderCount: rolling24hSignalOutcomes.partial,
        signalTerminalUnfilledOrderCount:
          rolling24hSignalOutcomes.terminalUnfilled,
        signalPendingOrderCount: rolling24hSignalOutcomes.pending,
        signalUnknownOutcomeCount: rolling24hSignalOutcomes.unknown,
      },
      otherPurposeRowCount: Array.from(otherPurposeCounts.values()).reduce(
        (sum, count) => sum + count,
        0,
      ),
      unknownPurposeRowCount,
      otherPurposeCounts: Array.from(
        otherPurposeCounts,
        ([purpose, count]) => ({ purpose, count }),
      ).sort((left, right) => left.purpose.localeCompare(right.purpose)),
      missingTimestampRowCount:
        returnedOrders.length - timestampedOrders.length,
      oldestReturnedTimestampMs: oldest(returnedOrders),
      oldestSelectedTimestampMs: oldest(selectedOrders),
      rowCap: null,
      coverage: 'unknown',
      freshness: state.error
        ? `${activityFreshness}; last AutoTrader refresh failed`
        : activityFreshness,
      selectedDetailFilter: selectedActivityOrderFilter,
      matchingRows: selectedSignalOrderDetails,
      latestSuccessfulSignalOrder,
    },
    scoutWorkerOutcomes: {
      available: scoutOutcomesAvailable,
      stale: scoutOutcomeStale,
      updatedAt: scoutOutcomesLoaded ? (scoutState?.updatedAt ?? null) : null,
      all: scoutOutcomesAvailable ? scoutState!.summary.all : null,
      live: scoutOutcomesAvailable ? scoutState!.summary.live : null,
      coverage: scoutOutcomesAvailable ? (scoutState!.coverage ?? null) : null,
      workerErrors: scoutOutcomesAvailable
        ? (scoutState!.workerErrors ?? [])
        : [],
      freshness: !scoutOutcomesLoaded
        ? scoutState?.loading
          ? 'Initial Strategy Scout outcomes request has not completed'
          : 'Strategy Scout outcomes response timestamp unavailable'
        : scoutOutcomeStale
          ? 'Refresh failed; showing the last successful Strategy Scout outcomes response'
          : `Response timestamp ${sourceAge(scoutState?.updatedAt, nowMs)}`,
      unavailableReason: scoutOutcomesAvailable
        ? undefined
        : 'The Strategy Scout /outcomes route has not supplied a successful typed response.',
    },
    learningScoutStatus: {
      available: learningScoutValuesAvailable,
      stale: learningScoutValuesAvailable && Boolean(state.error),
      activeSamples: learningScoutValuesAvailable
        ? state.scoutOpenPositions
        : null,
      learningSamples: learningScoutValuesAvailable
        ? state.scoutLearningSamples
        : null,
      winRate: learningScoutValuesAvailable
        ? (state.scoutLearningWinRate ?? null)
        : null,
      realizedPnlUsd: learningScoutValuesAvailable
        ? state.scoutLearningRealizedPnl
        : null,
      freshness: state.loading
        ? 'AutoTrader model is loading; retained Learning /status values may be stale'
        : state.error
          ? 'AutoTrader refresh failed; showing potentially stale Learning /status values'
          : 'Learning /status provides no as-of timestamp in the existing typed mapping',
      unavailableReason: learningScoutValuesAvailable
        ? undefined
        : 'The existing Learning /status mapping exposes zero defaults without a per-route loaded flag; zero and missing response cannot be distinguished.',
    },
    autoTraderActivity: {
      openSymbolCount:
        activityStatus === 'available' && state.openPositionSymbols.length > 0
          ? new Set(state.openPositionSymbols).size
          : null,
      closedOutcomeCounts:
        activityStatus === 'available' && activityClosedOutcomesAvailable
          ? {
              wins: state.closedTradeWins,
              losses: state.closedTradeLosses,
              flat: state.closedTradeFlat,
            }
          : null,
      status: activityStatus,
      freshness: activityFreshness,
      truncation: 'Not reported by the AutoTrader activity fields in state',
      openSymbolUnavailableReason:
        activityStatus !== 'available'
          ? activityFreshness
          : state.openPositionSymbols.length === 0
            ? 'The activity open-symbol field is optional and its presence is not preserved; zero cannot be distinguished from omitted data.'
            : undefined,
      closedOutcomeUnavailableReason:
        activityStatus !== 'available'
          ? activityFreshness
          : activityClosedOutcomesAvailable
            ? undefined
            : 'No closed outcome counters are available; omitted fields cannot be distinguished from zero.',
    },
    positionManagement: {
      openSymbolCount:
        sourceStatus === 'available'
          ? new Set(state.ledgerOpenPositionSymbols).size
          : null,
      status: sourceStatus,
      freshness:
        sourceStatus === 'available'
          ? 'Active positions came from the separate Position Management route; its as-of timestamp is not exposed.'
          : sourceFreshness,
      truncation: 'Not applicable to the active-position snapshot',
      unavailableReason:
        sourceStatus === 'available'
          ? undefined
          : (state.error ?? 'Position Management snapshot has not loaded.'),
    },
  };
}

type IntervalScheduler = (
  callback: () => void,
  intervalMs: number,
) => ReturnType<typeof setInterval>;
type IntervalCanceller = (timer: ReturnType<typeof setInterval>) => void;
type ScoutSource = Pick<AutoTraderScoutModel, 'state$' | 'start' | 'stop'>;

export function buildAutoTraderDiagnosticRows(
  hits: SymbolGateHit[],
  expandedGroups: ReadonlySet<string>,
): DiagnosticsRow[] {
  const grouped = new Map<
    string,
    Omit<
      SymbolDiagnosticRow,
      'kind' | 'distance' | 'readinessScore' | 'expanded'
    >
  >();
  for (const item of hits) {
    const key = item.symbol + ':' + item.direction;
    const group = grouped.get(key) ?? {
      symbol: item.symbol,
      direction: item.direction,
      gates: [],
    };
    group.gates.push({
      gate: item.gate,
      count: item.count,
      detail: item.last_detail,
      distance: item.distance_to_pass,
    });
    grouped.set(key, group);
  }

  const symbols: SymbolDiagnosticRow[] = Array.from(grouped.values())
    .map((group) => ({
      ...group,
      kind: 'symbol' as const,
      expanded: expandedGroups.has(group.symbol + ':' + group.direction),
      distance: group.gates.reduce<number | null>(
        (max, item) =>
          item.distance == null ? max : Math.max(max ?? 0, item.distance),
        null,
      ),
      readinessScore: group.gates.some((item) => item.gate === 'Readiness')
        ? 100
        : Math.round(
            100 /
              (1 +
                group.gates.reduce(
                  (penalty, item) =>
                    penalty +
                    (item.distance == null ? 1 : Math.max(item.distance, 0.05)),
                  0,
                )),
          ),
    }))
    .sort(
      (a, b) =>
        a.symbol.localeCompare(b.symbol) ||
        a.direction.localeCompare(b.direction),
    );

  return symbols.flatMap((group) => [
    group,
    ...(group.expanded
      ? group.gates.map(
          (gate): GateDetailRow => ({
            kind: 'gate',
            symbol: group.symbol,
            direction: group.direction,
            distance: group.distance,
            gate: gate.gate,
            count: gate.count,
            detail: gate.detail,
          }),
        )
      : []),
  ]);
}

export class AutoTraderDiagnosticsModel {
  readonly state$: BehaviorSubject<AutoTraderDiagnosticsState>;
  private readonly expandedGroups = new Set<string>();
  private sourceSubscription?: Subscription;
  private scoutSubscription?: Subscription;
  private readonly source: AutoTraderModel;
  private readonly scoutSource: ScoutSource;
  private readonly now: () => number;
  private lastFunnelHistorySource?: readonly LatestEntryDiagnostic[];
  private lastFunnelLatestSource?: LatestEntryDiagnostic | null;
  private cachedFunnelHistory: FunnelCycle[] = [];
  private readonly fetchStrategyRejectionAudit: (
    path: string,
  ) => Promise<Response>;
  private readonly scheduleInterval: IntervalScheduler;
  private readonly cancelInterval: IntervalCanceller;
  private clockTimer?: ReturnType<typeof setInterval>;
  private rejectionAuditTimer?: ReturnType<typeof setInterval>;
  private rejectionAuditInFlight = false;
  private rejectionAuditInFlightRange: string | null = null;
  private rejectionAuditRefreshPending = false;
  private rejectionAuditRunning = false;
  private strategyRejectionAudit: StrategyRejectionAuditState = {
    status: 'unavailable',
    records: [],
    fetchedAtMs: null,
    capped: false,
  };
  private strategyRejectionAuditExpanded = false;
  private strategyRejectionAuditVisibleLimit =
    STRATEGY_REJECTION_AUDIT_PAGE_SIZE;
  private selectedStrategyRejectionAuditRecordKey: string | null = null;
  private strategyRejectionAuditTab: StrategyRejectionAuditTab = 'checks';
  private funnelView = { ...initialDecisionFunnelViewState };
  private scoutDecisionFunnel: ScoutDecisionFunnelState = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  };
  private scoutFunnelRequestId = 0;
  private scoutFunnelInFlight = false;
  private scoutFunnelRefreshPending = false;
  private scoutFunnelRunning = false;
  private scoutFunnelTimer?: ReturnType<typeof setInterval>;
  private readonly fetchScoutDecisionFunnel: (
    path: string,
  ) => Promise<Response>;
  private persistedAutoTraderFunnel: PersistedAutoTraderFunnelState = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  };
  private persistedFunnelRequestId = 0;
  private persistedFunnelInFlight = false;
  private persistedFunnelRefreshPending = false;
  private persistedFunnelRunning = false;
  private persistedFunnelTimer?: ReturnType<typeof setInterval>;
  private persistedDecisionAuditLossWatermark: PersistedDecisionAuditLossWatermarkState =
    {
      status: 'loading',
      data: null,
      fetchedAtMs: null,
    };
  private persistedDecisionAuditLossWatermarkTimer?: ReturnType<
    typeof setInterval
  >;
  private persistedDecisionAuditLossWatermarkRequestId = 0;
  private persistedDecisionAuditLossWatermarkInFlight = false;
  private persistedDecisionAuditLossWatermarkRunning = false;
  private learningEvidenceGains: LearningEvidenceGainState = {
    status: 'unavailable',
    data: null,
    fetchedAtMs: null,
  };
  private learningEvidenceGainsTimer?: ReturnType<typeof setInterval>;
  private learningEvidenceGainsRequestId = 0;
  private learningEvidenceGainsInFlight = false;
  private learningEvidenceGainsRunning = false;
  private readonly fetchPersistedFunnelSummary: () => Promise<Response>;
  private readonly fetchLearningEvidenceGains: (
    path: string,
  ) => Promise<Response>;
  private readonly fetchPersistedDecisionAuditLossWatermark: () => Promise<Response>;
  private selectedActivityOrderFilter: ActivityOrderFilter | null = null;
  private decisionExplorer: DecisionExplorerState = {
    status: 'unavailable',
    items: [],
    page: null,
    completeness: null,
    gateEvidence: null,
    selectedRowId: null,
  };
  private decisionExplorerRequest = 0;
  private decisionExplorerFilters: Record<string, string> = {};
  private readonly decisionExplorerStrategyIdentities = new Set<string>();
  private readonly fetchDecisionExplorer: (path: string) => Promise<Response>;

  constructor(
    source: AutoTraderModel = new AutoTraderModel(),
    now: () => number = Date.now,
    scheduleInterval: IntervalScheduler = (callback, intervalMs) =>
      setInterval(callback, intervalMs),
    cancelInterval: IntervalCanceller = (timer) => clearInterval(timer),
    scoutSource: ScoutSource = autoTraderScoutModel,
    fetchStrategyRejectionAudit: (path: string) => Promise<Response> = (path) =>
      uiReadRpc(path),
    fetchScoutDecisionFunnel: (path: string) => Promise<Response> = (path) =>
      uiReadRpc(`/scout${path}`, 20_000),
    fetchPersistedFunnelSummary?: () => Promise<Response>,
    fetchLearningEvidenceGains: (path: string) => Promise<Response> = (path) =>
      uiReadRpc(path),
    fetchPersistedDecisionAuditLossWatermark: () => Promise<Response> = () =>
      uiReadRpc(
        '/autotrader/audit?stage=decision_queue_loss_watermark&limit=1',
      ),
    fetchDecisionExplorer: (path: string) => Promise<Response> = (path) =>
      uiReadRpc(path),
  ) {
    this.source = source;
    this.now = now;
    this.scheduleInterval = scheduleInterval;
    this.cancelInterval = cancelInterval;
    this.scoutSource = scoutSource;
    this.fetchStrategyRejectionAudit = fetchStrategyRejectionAudit;
    this.fetchScoutDecisionFunnel = fetchScoutDecisionFunnel;
    this.fetchDecisionExplorer = fetchDecisionExplorer;
    this.fetchPersistedFunnelSummary =
      fetchPersistedFunnelSummary ??
      (() =>
        uiReadRpc(
          `/autotrader/funnel?window=${encodeURIComponent(this.funnelView.timeRange)}`,
        ));
    this.fetchLearningEvidenceGains = fetchLearningEvidenceGains;
    this.fetchPersistedDecisionAuditLossWatermark =
      fetchPersistedDecisionAuditLossWatermark;
    this.state$ = new BehaviorSubject(
      this.project(source.state$.value, scoutSource.state$.value),
    );
  }

  start() {
    if (this.sourceSubscription) return;
    this.source.start();
    this.scoutSource.start();
    this.rejectionAuditRunning = true;
    this.scoutFunnelRunning = true;
    this.persistedFunnelRunning = true;
    this.persistedDecisionAuditLossWatermarkRunning = true;
    this.learningEvidenceGainsRunning = true;
    void this.refreshStrategyRejectionAudit();
    void this.refreshLearningEvidenceGains();
    void this.refreshPersistedDecisionAuditLossWatermark();
    if (this.funnelView.sourceMode === 'auto_trader')
      void this.refreshDecisionExplorer(this.decisionExplorerFilters);
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
    if (
      this.funnelView.sourceMode === 'auto_trader' &&
      (this.funnelView.timeRange === 'today' ||
        this.funnelView.timeRange === '1h' ||
        this.funnelView.timeRange === '24h' ||
        this.funnelView.timeRange === '7d')
    )
      void this.refreshPersistedAutoTraderFunnel();
    this.sourceSubscription = this.source.state$.subscribe((state) =>
      this.state$.next(this.project(state, this.scoutSource.state$.value)),
    );
    this.scoutSubscription = this.scoutSource.state$.subscribe((scoutState) =>
      this.state$.next(this.project(this.source.state$.value, scoutState)),
    );
    this.clockTimer = this.scheduleInterval(() => {
      this.state$.next(
        this.project(this.source.state$.value, this.scoutSource.state$.value),
      );
    }, 5_000);
    this.rejectionAuditTimer = this.scheduleInterval(
      () => void this.refreshStrategyRejectionAudit(),
      30_000,
    );
    this.scoutFunnelTimer = this.scheduleInterval(() => {
      if (this.funnelView.sourceMode === 'scout')
        void this.refreshScoutDecisionFunnel(true);
    }, 60_000);
    this.persistedFunnelTimer = this.scheduleInterval(() => {
      if (
        this.funnelView.sourceMode === 'auto_trader' &&
        (this.funnelView.timeRange === 'today' ||
          this.funnelView.timeRange === '1h' ||
          this.funnelView.timeRange === '24h' ||
          this.funnelView.timeRange === '7d')
      )
        void this.refreshPersistedFunnelSummary(true);
    }, 30_000);
    this.persistedDecisionAuditLossWatermarkTimer = this.scheduleInterval(
      () => void this.refreshPersistedDecisionAuditLossWatermark(),
      60_000,
    );
    this.learningEvidenceGainsTimer = this.scheduleInterval(
      () => void this.refreshLearningEvidenceGains(),
      LEARNING_EVIDENCE_GAINS_REFRESH_MS,
    );
  }

  stop() {
    if (!this.sourceSubscription) return;
    this.sourceSubscription?.unsubscribe();
    this.sourceSubscription = undefined;
    this.scoutSubscription?.unsubscribe();
    this.scoutSubscription = undefined;
    if (this.clockTimer !== undefined) this.cancelInterval(this.clockTimer);
    this.clockTimer = undefined;
    if (this.rejectionAuditTimer !== undefined)
      this.cancelInterval(this.rejectionAuditTimer);
    this.rejectionAuditTimer = undefined;
    this.rejectionAuditRunning = false;
    this.scoutFunnelRunning = false;
    this.scoutFunnelRefreshPending = false;
    this.scoutFunnelRequestId++;
    this.persistedFunnelRunning = false;
    this.persistedFunnelInFlight = false;
    this.persistedFunnelRefreshPending = false;
    this.persistedFunnelRequestId++;
    this.persistedDecisionAuditLossWatermarkRunning = false;
    this.persistedDecisionAuditLossWatermarkInFlight = false;
    this.persistedDecisionAuditLossWatermarkRequestId++;
    this.learningEvidenceGainsRunning = false;
    this.learningEvidenceGainsInFlight = false;
    this.learningEvidenceGainsRequestId++;
    if (this.scoutFunnelTimer !== undefined)
      this.cancelInterval(this.scoutFunnelTimer);
    this.scoutFunnelTimer = undefined;
    if (this.persistedFunnelTimer !== undefined)
      this.cancelInterval(this.persistedFunnelTimer);
    this.persistedFunnelTimer = undefined;
    if (this.persistedDecisionAuditLossWatermarkTimer !== undefined)
      this.cancelInterval(this.persistedDecisionAuditLossWatermarkTimer);
    this.persistedDecisionAuditLossWatermarkTimer = undefined;
    if (this.learningEvidenceGainsTimer !== undefined)
      this.cancelInterval(this.learningEvidenceGainsTimer);
    this.learningEvidenceGainsTimer = undefined;
    this.source.stop();
    this.scoutSource.stop();
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  setFunnelTab(tab: DecisionFunnelViewState['tab']) {
    this.updateFunnelView({ tab });
  }

  setFunnelDimension(dimension: DecisionFunnelViewState['dimension']) {
    this.updateFunnelView({ dimension, scoutPage: 0 });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
  }

  setEligibilityMode(
    eligibilityMode: DecisionFunnelViewState['eligibilityMode'],
  ) {
    this.updateFunnelView({ eligibilityMode });
  }

  setFunnelSourceMode(sourceMode: DecisionFunnelViewState['sourceMode']) {
    this.selectedActivityOrderFilter = null;
    const currentRange = this.funnelView.timeRange;
    const timeRange =
      sourceMode === 'scout' && currentRange === 'last_cycle'
        ? 'latest'
        : sourceMode === 'auto_trader' && currentRange === 'latest'
          ? 'last_cycle'
          : currentRange;
    this.updateFunnelView({
      sourceMode,
      timeRange,
      selectedStage: null,
      ...(sourceMode === 'scout' ? { tab: 'funnel' as const } : {}),
    });
    if (sourceMode === 'scout') void this.refreshScoutDecisionFunnel();
    else {
      this.scoutFunnelRequestId++;
      this.scoutFunnelRefreshPending = false;
      if (
        this.funnelView.timeRange === 'today' ||
        this.funnelView.timeRange === '1h' ||
        this.funnelView.timeRange === '24h' ||
        this.funnelView.timeRange === '7d'
      )
        void this.refreshPersistedAutoTraderFunnel();
    }
  }

  setFunnelTimeRange(timeRange: DecisionFunnelViewState['timeRange']) {
    this.updateFunnelView({
      timeRange,
    });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
    else if (
      timeRange === 'today' ||
      timeRange === '1h' ||
      timeRange === '24h' ||
      timeRange === '7d'
    ) {
      void this.refreshPersistedAutoTraderFunnel();
      void this.refreshStrategyRejectionAudit();
    }
    if (this.funnelView.sourceMode === 'auto_trader')
      this.refreshExplorerForCurrentRange();
  }

  setFunnelCustomRange(fromMs: number, toMs: number) {
    if (!Number.isFinite(fromMs) || !Number.isFinite(toMs) || fromMs >= toMs)
      return;
    this.updateFunnelView({
      timeRange: 'custom',
      customFromMs: Math.floor(fromMs),
      customToMs: Math.floor(toMs),
    });
    this.refreshExplorerForCurrentRange();
  }

  async refreshDecisionExplorer(filters: Record<string, string> = {}) {
    if (this.funnelView.timeRange === 'last_cycle') {
      this.decisionExplorer = {
        status: 'unavailable',
        items: [],
        page: null,
        completeness: null,
        gateEvidence: null,
        selectedRowId: null,
        error:
          'Last Cycle decision boundary is not available from the recorded Read Service source.',
      };
      this.state$.next(
        this.project(this.source.state$.value, this.scoutSource.state$.value),
      );
      return;
    }
    const request = ++this.decisionExplorerRequest;
    this.decisionExplorerFilters = { ...filters };
    this.decisionExplorer = {
      status: 'loading',
      items: [],
      page: null,
      completeness: null,
      gateEvidence: null,
      selectedRowId: this.decisionExplorer.selectedRowId,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    const { fromMs, toMs } = this.decisionRange();
    const qeprCandidateId =
      filters.source === 'qepr_observation' ? filters.candidate_id : undefined;
    const query = new URLSearchParams(
      qeprCandidateId
        ? { candidate_id: qeprCandidateId, limit: filters.limit ?? '30' }
        : { from_ms: String(fromMs), to_ms: String(toMs), limit: '100' },
    );
    if (qeprCandidateId && filters.cursor) query.set('cursor', filters.cursor);
    for (const [key, value] of Object.entries(filters))
      if (value && !['source', 'candidate_id', 'limit', 'cursor'].includes(key))
        query.set(key, value);
    try {
      const response = await this.fetchDecisionExplorer(
        `${qeprCandidateId ? '/autotrader/qepr-observations' : '/autotrader/decisions'}?${query.toString()}`,
      );
      if (!response.ok)
        throw new Error(
          `Decision explorer request failed (${response.status})`,
        );
      const data = (await response.json()) as {
        items?: DecisionExplorerRow[];
        page?: DecisionExplorerPage;
        completeness?: DecisionExplorerState['completeness'];
        gateEvidence?: DecisionExplorerState['gateEvidence'];
      };
      if (request !== this.decisionExplorerRequest) return;
      const items = Array.isArray(data.items) ? data.items : [];
      for (const item of items) {
        const identity = item.event.strategy_id ?? item.event.strategy;
        if (typeof identity === 'string' && identity.length)
          this.decisionExplorerStrategyIdentities.add(identity);
      }
      let selectedRowId = this.decisionExplorer.selectedRowId;
      if (
        selectedRowId &&
        !items.some((item) => item.rowId === selectedRowId) &&
        (filters.decision_id || filters.opportunity_id)
      )
        selectedRowId = items[0]?.rowId ?? null;
      this.decisionExplorer = {
        status: 'available',
        items,
        page: data.page ?? null,
        completeness: data.completeness ?? null,
        gateEvidence: data.gateEvidence ?? null,
        selectedRowId,
        strategyIdentities: [...this.decisionExplorerStrategyIdentities].sort(),
      };
    } catch (error) {
      if (request !== this.decisionExplorerRequest) return;
      this.decisionExplorer = {
        status: 'unavailable',
        items: [],
        page: null,
        completeness: null,
        gateEvidence: null,
        selectedRowId: this.decisionExplorer.selectedRowId,
        error: error instanceof Error ? error.message : String(error),
      };
    }
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  async refreshDecisionExplorerStrategyIdentities() {
    if (this.funnelView.timeRange === 'last_cycle') return;
    const { fromMs, toMs } = this.decisionRange();
    const query = new URLSearchParams({
      from_ms: String(fromMs),
      to_ms: String(toMs),
      limit: '100',
    });
    try {
      const response = await this.fetchDecisionExplorer(
        `/autotrader/decisions?${query.toString()}`,
      );
      if (!response.ok) return;
      const data = (await response.json()) as {
        items?: DecisionExplorerRow[];
      };
      for (const item of data.items ?? []) {
        const identity = item.event.strategy_id ?? item.event.strategy;
        if (typeof identity === 'string' && identity.length)
          this.decisionExplorerStrategyIdentities.add(identity);
      }
      this.decisionExplorer = {
        ...this.decisionExplorer,
        strategyIdentities: [...this.decisionExplorerStrategyIdentities].sort(),
      };
      this.state$.next(
        this.project(this.source.state$.value, this.scoutSource.state$.value),
      );
    } catch {
      // The selected decision source remains independent; keep identities already observed.
    }
  }

  async loadMoreDecisionExplorer() {
    const cursor = this.decisionExplorer.page?.nextCursor;
    if (!cursor || this.decisionExplorer.status !== 'available') return;
    const request = ++this.decisionExplorerRequest;
    const { fromMs, toMs } = this.decisionRange();
    const qeprCandidateId =
      this.decisionExplorerFilters.source === 'qepr_observation'
        ? this.decisionExplorerFilters.candidate_id
        : undefined;
    const query = new URLSearchParams(
      qeprCandidateId
        ? {
            candidate_id: qeprCandidateId,
            limit: this.decisionExplorerFilters.limit ?? '30',
            cursor,
          }
        : {
            from_ms: String(fromMs),
            to_ms: String(toMs),
            limit: '100',
            cursor,
          },
    );
    for (const [key, value] of Object.entries(this.decisionExplorerFilters))
      if (value && !['source', 'candidate_id', 'limit', 'cursor'].includes(key))
        query.set(key, value);
    try {
      const response = await this.fetchDecisionExplorer(
        `${qeprCandidateId ? '/autotrader/qepr-observations' : '/autotrader/decisions'}?${query.toString()}`,
      );
      if (!response.ok)
        throw new Error(
          `Decision explorer request failed (${response.status})`,
        );
      const data = (await response.json()) as {
        items?: DecisionExplorerRow[];
        page?: DecisionExplorerPage;
        completeness?: DecisionExplorerState['completeness'];
        gateEvidence?: DecisionExplorerState['gateEvidence'];
      };
      if (request !== this.decisionExplorerRequest) return;
      for (const item of data.items ?? []) {
        const identity = item.event.strategy_id ?? item.event.strategy;
        if (typeof identity === 'string' && identity.length)
          this.decisionExplorerStrategyIdentities.add(identity);
      }
      this.decisionExplorer = {
        ...this.decisionExplorer,
        items: [...this.decisionExplorer.items, ...(data.items ?? [])],
        strategyIdentities: [...this.decisionExplorerStrategyIdentities].sort(),
        page: data.page ?? null,
        completeness: data.completeness ?? this.decisionExplorer.completeness,
        gateEvidence: this.decisionExplorer.gateEvidence,
      };
    } catch (error) {
      if (request !== this.decisionExplorerRequest) return;
      this.decisionExplorer = {
        ...this.decisionExplorer,
        error: error instanceof Error ? error.message : String(error),
      };
    }
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  selectDecisionExplorerRow(rowId: string | null) {
    this.decisionExplorer = { ...this.decisionExplorer, selectedRowId: rowId };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  private decisionRange() {
    const now = this.now();
    const utcTodayStart = Math.floor(now / 86_400_000) * 86_400_000;
    const durations: Record<string, number> = {
      '5m': 300_000,
      '15m': 900_000,
      '30m': 1_800_000,
      '1h': 3_600_000,
      '3h': 10_800_000,
      '6h': 21_600_000,
      '12h': 43_200_000,
      '24h': 86_400_000,
      '7d': 604_800_000,
    };
    if (
      this.funnelView.timeRange === 'custom' &&
      this.funnelView.customFromMs !== undefined &&
      this.funnelView.customToMs !== undefined
    )
      return {
        fromMs: this.funnelView.customFromMs,
        toMs: this.funnelView.customToMs,
      };
    if (this.funnelView.timeRange === 'today')
      return { fromMs: utcTodayStart, toMs: now };
    const duration = durations[this.funnelView.timeRange] ?? 86_400_000;
    return { fromMs: now - duration, toMs: now };
  }

  private refreshExplorerForCurrentRange() {
    const { fromMs, toMs } = this.decisionRange();
    const selected = this.decisionExplorer.items.find(
      (row) => row.rowId === this.decisionExplorer.selectedRowId,
    );
    if (
      selected &&
      (selected.timestampMs < fromMs || selected.timestampMs > toMs)
    ) {
      this.decisionExplorer = { ...this.decisionExplorer, selectedRowId: null };
      const filters = { ...this.decisionExplorerFilters };
      delete filters.decision_id;
      delete filters.opportunity_id;
      this.decisionExplorerFilters = filters;
    }
    void this.refreshDecisionExplorer(this.decisionExplorerFilters);
  }

  setScoutFunnelDetailSource(
    detailSource: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) {
    this.updateFunnelView({ scoutDetailSource: detailSource, scoutPage: 0 });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
  }

  setScoutFunnelPage(page: number) {
    this.updateFunnelView({ scoutPage: Math.max(0, Math.floor(page)) });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
  }

  selectScoutFunnelPopulation(
    strategy: string,
    detailSource: NonNullable<DecisionFunnelViewState['scoutDetailSource']>,
  ) {
    this.updateFunnelView({
      scoutDetailSource: detailSource,
      scoutPage: 0,
      scoutSelectedStrategy: strategy,
    });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
  }

  refreshScoutFunnel() {
    void this.refreshScoutDecisionFunnel();
  }

  selectFunnelStageForCycle(cycleId: string, stage: string) {
    const isCurrentSelection =
      this.funnelView.cycleFilter === cycleId &&
      this.funnelView.selectedStage === stage;
    this.updateFunnelView({
      cycleFilter: cycleId,
      selectedStage: isCurrentSelection ? null : stage,
    });
  }

  setSymbolFilter(symbolFilter: string) {
    this.updateFunnelView({ symbolFilter });
  }

  setStrategyFilter(strategyFilter: string) {
    this.updateFunnelView({ strategyFilter });
  }

  setProfileIdFilter(profileIdFilter: string) {
    this.updateFunnelView({ profileIdFilter });
  }

  setPolicyFilter(policyFilter: DecisionFunnelViewState['policyFilter']) {
    this.updateFunnelView({ policyFilter });
  }

  setCycleFilter(cycleFilter: string) {
    this.updateFunnelView({ cycleFilter });
  }

  selectActivityOrderFilter(filter: ActivityOrderFilter) {
    this.selectedActivityOrderFilter =
      this.selectedActivityOrderFilter === filter ? null : filter;
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  toggleStrategyRejectionAudit() {
    this.strategyRejectionAuditExpanded = !this.strategyRejectionAuditExpanded;
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  closeStrategyRejectionAudit() {
    this.strategyRejectionAuditExpanded = false;
    this.selectedStrategyRejectionAuditRecordKey = null;
    this.strategyRejectionAuditTab = 'checks';
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  loadMoreStrategyRejectionAudit() {
    this.strategyRejectionAuditVisibleLimit = Math.min(
      this.strategyRejectionAuditVisibleLimit +
        STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
      this.strategyRejectionAudit.records.length,
    );
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  selectStrategyRejectionAuditRecord(recordKey: string) {
    if (this.selectedStrategyRejectionAuditRecordKey !== recordKey)
      this.strategyRejectionAuditTab = 'checks';
    // Selecting a rejection from the overview is an explicit drill-down action.
    // Keep the inspector visible even when the full audit list was collapsed.
    this.strategyRejectionAuditExpanded = true;
    this.selectedStrategyRejectionAuditRecordKey =
      this.selectedStrategyRejectionAuditRecordKey === recordKey
        ? null
        : recordKey;
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  setStrategyRejectionAuditTab(tab: StrategyRejectionAuditTab) {
    if (tab === this.strategyRejectionAuditTab) return;
    this.strategyRejectionAuditTab = tab;
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  private async refreshStrategyRejectionAudit() {
    if (!this.rejectionAuditRunning) return;
    const requestedRange = this.funnelView.timeRange;
    if (requestedRange === 'latest' || requestedRange === 'last_cycle') return;
    if (this.rejectionAuditInFlight) {
      if (this.rejectionAuditInFlightRange !== requestedRange) {
        this.rejectionAuditRefreshPending = true;
        this.strategyRejectionAudit = {
          ...this.strategyRejectionAudit,
          status: 'loading',
          error: undefined,
        };
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
      }
      return;
    }
    this.rejectionAuditInFlight = true;
    this.rejectionAuditInFlightRange = requestedRange;
    this.rejectionAuditRefreshPending = false;
    const previous = this.strategyRejectionAudit;
    this.strategyRejectionAudit = {
      ...previous,
      status: 'loading',
      error: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    try {
      const timeRange = requestedRange;
      const utcTodayStart = Math.floor(this.now() / 86_400_000) * 86_400_000;
      const durationMs =
        timeRange === '1h'
          ? 60 * 60 * 1_000
          : timeRange === '24h'
            ? 24 * 60 * 60 * 1_000
            : timeRange === '7d'
              ? 7 * 24 * 60 * 60 * 1_000
              : null;
      const since =
        timeRange === 'today'
          ? `&since=${utcTodayStart}`
          : durationMs === null
            ? ''
            : `&since=${this.now() - durationMs}`;
      const response = await this.fetchStrategyRejectionAudit(
        `/autotrader/audit?stage=strategy_rejection&limit=${STRATEGY_REJECTION_AUDIT_LIMIT}${since}`,
      );
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const parsed = parseStrategyRejectionAuditRecords(await response.json());
      if (!parsed)
        throw new Error('Audit response did not contain an items list');
      if (!this.rejectionAuditRunning) return;
      if (this.funnelView.timeRange !== timeRange) {
        this.rejectionAuditRefreshPending = true;
        return;
      }
      if (
        this.selectedStrategyRejectionAuditRecordKey !== null &&
        !parsed.records.some(
          (record) =>
            record.recordKey === this.selectedStrategyRejectionAuditRecordKey,
        )
      )
        this.selectedStrategyRejectionAuditRecordKey = null;
      this.strategyRejectionAudit = {
        status: 'available',
        records: parsed.records.sort(
          (left, right) => (right.timestampMs ?? 0) - (left.timestampMs ?? 0),
        ),
        fetchedAtMs: this.now(),
        capped: parsed.capped,
      };
    } catch (error) {
      if (!this.rejectionAuditRunning) return;
      if (this.funnelView.timeRange !== requestedRange) {
        this.rejectionAuditRefreshPending = true;
        return;
      }
      this.strategyRejectionAudit = {
        ...previous,
        status: previous.fetchedAtMs === null ? 'unavailable' : 'stale',
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      this.rejectionAuditInFlight = false;
      this.rejectionAuditInFlightRange = null;
      const refreshPending =
        this.rejectionAuditRefreshPending ||
        this.funnelView.timeRange !== requestedRange;
      const selectedRangeSupportsAudit =
        this.funnelView.timeRange === 'today' ||
        this.funnelView.timeRange === '1h' ||
        this.funnelView.timeRange === '24h' ||
        this.funnelView.timeRange === '7d';
      this.rejectionAuditRefreshPending = false;
      if (
        this.rejectionAuditRunning &&
        refreshPending &&
        selectedRangeSupportsAudit
      ) {
        void this.refreshStrategyRejectionAudit();
      } else if (this.rejectionAuditRunning) {
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
      }
    }
  }

  private updateFunnelView(update: Partial<DecisionFunnelViewState>) {
    this.funnelView = { ...this.funnelView, ...update };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  async refreshPersistedAutoTraderFunnel() {
    await this.refreshPersistedFunnelSummary();
  }

  async refreshPersistedDecisionAuditLossWatermark() {
    if (
      !this.persistedDecisionAuditLossWatermarkRunning ||
      this.persistedDecisionAuditLossWatermarkInFlight
    )
      return;
    const requestId = ++this.persistedDecisionAuditLossWatermarkRequestId;
    this.persistedDecisionAuditLossWatermarkInFlight = true;
    const previous = this.persistedDecisionAuditLossWatermark;
    this.persistedDecisionAuditLossWatermark = {
      ...previous,
      status: previous.data ? previous.status : 'loading',
      error: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    try {
      const response = await this.fetchPersistedDecisionAuditLossWatermark();
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = parsePersistedDecisionAuditLossWatermarkPage(
        await response.json(),
        this.now(),
      );
      if (!data)
        throw new Error(
          'No valid persisted queue-loss watermark record is available',
        );
      if (
        requestId !== this.persistedDecisionAuditLossWatermarkRequestId ||
        !this.persistedDecisionAuditLossWatermarkRunning
      )
        return;
      this.persistedDecisionAuditLossWatermark = {
        status: data.status,
        data,
        fetchedAtMs: this.now(),
      };
    } catch (error) {
      if (
        requestId !== this.persistedDecisionAuditLossWatermarkRequestId ||
        !this.persistedDecisionAuditLossWatermarkRunning
      )
        return;
      this.persistedDecisionAuditLossWatermark = {
        ...previous,
        status: previous.data ? 'stale' : 'unavailable',
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      if (requestId === this.persistedDecisionAuditLossWatermarkRequestId) {
        this.persistedDecisionAuditLossWatermarkInFlight = false;
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
      }
    }
  }

  async refreshLearningEvidenceGains() {
    if (
      !this.learningEvidenceGainsRunning ||
      this.learningEvidenceGainsInFlight
    )
      return;
    const requestId = ++this.learningEvidenceGainsRequestId;
    this.learningEvidenceGainsInFlight = true;
    const previous = this.learningEvidenceGains;
    this.learningEvidenceGains = {
      ...previous,
      status: previous.data ? previous.status : 'loading',
      error: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    try {
      // The retained-window summary is cursor independent. Keep recent detail
      // bounded, and never substitute the page summary for the retained one.
      const response = await this.fetchLearningEvidenceGains(
        '/learning/evidence-gains?limit=25',
      );
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = parseLearningEvidenceGainWindow(await response.json());
      if (!data)
        throw new Error(
          'Learning evidence-gains response did not match its contract',
        );
      if (
        requestId !== this.learningEvidenceGainsRequestId ||
        !this.learningEvidenceGainsRunning
      )
        return;
      this.learningEvidenceGains = {
        status: 'available',
        data,
        fetchedAtMs: this.now(),
      };
    } catch (error) {
      if (
        requestId !== this.learningEvidenceGainsRequestId ||
        !this.learningEvidenceGainsRunning
      )
        return;
      this.learningEvidenceGains = {
        ...previous,
        status: previous.data ? 'stale' : 'unavailable',
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      if (requestId === this.learningEvidenceGainsRequestId) {
        this.learningEvidenceGainsInFlight = false;
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
      }
    }
  }

  private async refreshPersistedFunnelSummary(skipWhenInFlight = false) {
    if (!this.persistedFunnelRunning) return;
    if (
      this.funnelView.timeRange === 'last_cycle' ||
      this.funnelView.timeRange === 'latest'
    )
      return;
    if (this.persistedFunnelInFlight) {
      if (!skipWhenInFlight) this.persistedFunnelRefreshPending = true;
      return;
    }
    const requestId = ++this.persistedFunnelRequestId;
    this.persistedFunnelInFlight = true;
    const previous = this.persistedAutoTraderFunnel;
    this.persistedAutoTraderFunnel = {
      ...previous,
      status: previous.data ? previous.status : 'loading',
      error: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    try {
      const response = await this.fetchPersistedFunnelSummary();
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = parsePersistedAutoTraderFunnelSnapshot(
        await response.json(),
      );
      if (!data)
        throw new Error('AutoTrader funnel summary did not match its contract');
      if (
        requestId !== this.persistedFunnelRequestId ||
        !this.persistedFunnelRunning
      )
        return;
      const current = this.persistedAutoTraderFunnel;
      this.persistedAutoTraderFunnel = {
        ...current,
        status: 'available',
        data,
        fetchedAtMs: this.now(),
        error: undefined,
      };
    } catch (error) {
      if (
        requestId !== this.persistedFunnelRequestId ||
        !this.persistedFunnelRunning
      )
        return;
      this.persistedAutoTraderFunnel = {
        ...previous,
        status: previous.data ? 'stale' : 'unavailable',
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      if (requestId === this.persistedFunnelRequestId) {
        this.persistedFunnelInFlight = false;
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
        if (this.persistedFunnelRefreshPending && this.persistedFunnelRunning) {
          this.persistedFunnelRefreshPending = false;
          void this.refreshPersistedFunnelSummary();
        }
      }
    }
  }

  private async refreshScoutDecisionFunnel(skipWhenInFlight = false) {
    if (!this.scoutFunnelRunning) return;
    if (this.scoutFunnelInFlight) {
      if (skipWhenInFlight) return;
      // Filter changes supersede the active query. Keep only one expensive
      // worker fanout in flight, then issue one request for the latest view.
      this.scoutFunnelRefreshPending = true;
      this.scoutFunnelRequestId++;
      return;
    }
    const requestId = ++this.scoutFunnelRequestId;
    this.scoutFunnelInFlight = true;
    const view = this.funnelView;
    const query = new URLSearchParams({
      window: view.timeRange,
      group_by:
        view.dimension === 'pair'
          ? 'pair'
          : view.dimension === 'symbol'
            ? 'symbol'
            : 'strategy',
      detail_source: view.scoutDetailSource ?? 'planner_candidates',
      page: String(view.scoutPage ?? 0),
      page_size: '25',
    });
    const previous = this.scoutDecisionFunnel;
    this.scoutDecisionFunnel = {
      ...previous,
      status: 'loading',
      error: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    try {
      const response = await this.fetchScoutDecisionFunnel(
        `/decision-funnel?${query.toString()}`,
      );
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = parseScoutDecisionFunnel(await response.json());
      if (!data)
        throw new Error('Scout funnel response did not match its contract');
      if (requestId === this.scoutFunnelRequestId && this.scoutFunnelRunning)
        this.scoutDecisionFunnel = {
          status: 'available',
          data,
          fetchedAtMs: this.now(),
        };
    } catch (error) {
      if (requestId === this.scoutFunnelRequestId && this.scoutFunnelRunning)
        this.scoutDecisionFunnel = {
          ...previous,
          status: previous.data ? 'stale' : 'unavailable',
          error: error instanceof Error ? error.message : String(error),
        };
    } finally {
      this.scoutFunnelInFlight = false;
      const refreshPending =
        this.scoutFunnelRefreshPending &&
        this.scoutFunnelRunning &&
        this.funnelView.sourceMode === 'scout';
      this.scoutFunnelRefreshPending = false;
      if (requestId === this.scoutFunnelRequestId)
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
      if (refreshPending) void this.refreshScoutDecisionFunnel();
    }
  }

  toggleGroup(symbol: string, direction: string) {
    const key = symbol + ':' + direction;
    if (this.expandedGroups.has(key)) this.expandedGroups.delete(key);
    else this.expandedGroups.add(key);
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  private project(
    state: AutoTraderState,
    scoutState: typeof autoTraderScoutModel.state$.value,
  ): AutoTraderDiagnosticsState {
    const nowMs = this.now();
    // Downstream freshness is displayed at a five-second cadence. Keep its
    // projection stable between those ticks when unrelated sources emit.
    const freshnessNowMs = Math.floor(nowMs / 5_000) * 5_000;
    const diagnosticRows = buildAutoTraderDiagnosticRows(
      state.symbolGateHits,
      this.expandedGroups,
    );
    if (
      state.entryDiagnosticHistory !== this.lastFunnelHistorySource ||
      state.latestEntryDiagnostic !== this.lastFunnelLatestSource
    ) {
      this.cachedFunnelHistory = boundedFunnelHistory(
        state.entryDiagnosticHistory,
        state.latestEntryDiagnostic,
      );
      this.lastFunnelHistorySource = state.entryDiagnosticHistory;
      this.lastFunnelLatestSource = state.latestEntryDiagnostic;
    }
    const funnelHistory = this.cachedFunnelHistory;
    return {
      ...state,
      diagnosticRows,
      symbolGroupCount: diagnosticRows.filter((row) => row.kind === 'symbol')
        .length,
      funnelHistory,
      availableFromApiCount: state.entryDiagnosticHistory.length,
      displayedCycleCount: funnelHistory.length,
      funnelView: { ...this.funnelView },
      decisionExplorer: { ...this.decisionExplorer },
      selectedActivityOrderFilter: this.selectedActivityOrderFilter,
      strategyRejectionAudit: this.strategyRejectionAudit,
      strategyRejectionAuditExpanded: this.strategyRejectionAuditExpanded,
      strategyRejectionAuditVisibleLimit: Math.min(
        this.strategyRejectionAuditVisibleLimit,
        Math.max(
          STRATEGY_REJECTION_AUDIT_PAGE_SIZE,
          this.strategyRejectionAudit.records.length,
        ),
      ),
      selectedStrategyRejectionAuditRecord:
        this.funnelView.timeRange === 'last_cycle'
          ? null
          : (this.strategyRejectionAudit.records.find(
              (record) =>
                record.recordKey ===
                this.selectedStrategyRejectionAuditRecordKey,
            ) ?? null),
      strategyRejectionAuditTab: this.strategyRejectionAuditTab,
      scoutDecisionFunnel: this.scoutDecisionFunnel,
      persistedAutoTraderFunnel: this.persistedAutoTraderFunnel,
      learningEvidenceGains: this.learningEvidenceGains,
      persistedDecisionAuditLossWatermark:
        this.persistedDecisionAuditLossWatermark,
      downstreamRuntime: projectDownstreamRuntime(
        state,
        freshnessNowMs,
        scoutState,
        this.funnelView.timeRange,
        this.selectedActivityOrderFilter,
      ),
      nowMs,
    };
  }
}
