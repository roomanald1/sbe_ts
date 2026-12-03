import { BehaviorSubject, type Subscription } from 'rxjs';
import {
  AutoTraderModel,
  type ActivitySnapshotState,
  parseAuditQueueLossWatermark,
  type AuditQueueLossWatermark,
  type AutoTraderDecisionQuality,
  type AutoTraderExecutionQuality,
  type AutoTraderOrder,
  type AutoTraderState,
} from './AutoTraderModel';
import { classifyExecutionOutcome } from './AutoTraderExecutionQualityModel';
import type { ExecutionOutcome } from './AutoTraderExecutionQualityModel';
import type { LatestEntryDiagnostic } from './AutoTraderModel';
import { insightsFetch } from '../insights_rsocket';
import { learningRpc, scoutWorkerRpc } from '../learning_rsocket';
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
  timeRange: 'latest' | '1h' | '24h' | '7d';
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
    simulatedInstanceRecords: number;
    distinctDecisionIds: number;
    evaluatedInstanceRecords: number;
    stillOpenInstanceRecords: number;
  };
  outcomes: {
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

export type PersistedFunnelWindowName = '1h' | '24h' | '7d';
export type PersistedFunnelCoverageStatus =
  | 'stored_source_records_complete'
  | 'partial'
  | 'unavailable';
export type PersistedOpportunityIdentityStatus =
  | 'complete'
  | 'partial'
  | 'unavailable';
export type PersistedDecisionAuditLossWatermark = {
  status: 'complete' | 'partial' | 'stale' | 'unavailable';
  sourceTimestampMs: number | null;
  sampleAgeMs: number | null;
  staleAfterMs: number | null;
  observedAtMs: number | null;
  queueStartedAtMs: number | null;
  sourceWindowDurationMs: number | null;
  sourceWindowStartMs: number | null;
  sourceWindowCoverageStartMs: number | null;
  sourceWindowEndMs: number | null;
  droppedEvents: number | null;
  coalescedDecisions: number | null;
  sourceWindowComplete: boolean | null;
  retainedLossEvents: number | null;
  retainedLossHistoryCapacity: number | null;
  retainedLossHistoryTruncatedThroughMs: number | null;
  sourceWindowHistoryTruncatedThroughMs: number | null;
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
/** Known audit families remain explicit while later backend families stay representable. */
export type PersistedAutoTraderFunnelStageFamily =
  | 'decision'
  | 'strategy_evaluation'
  | 'strategy_rejection'
  | 'entry'
  | 'entry_fill'
  | 'entry_status'
  | 'exit'
  | 'dated_carry_entry'
  | 'dated_carry_exit'
  | 'other'
  | (string & {});
export type PersistedAutoTraderFunnelGroupCount = {
  stageFamily: PersistedAutoTraderFunnelStageFamily;
  symbol: string | null;
  strategy: string | null;
  reasonCode: string | null;
  count: number;
  knownDistinctOpportunityCount: number | null;
  opportunityIdentityStatus: PersistedOpportunityIdentityStatus;
  opportunityIdentityAvailableEventCount: number;
  opportunityIdentityUnavailableEventCount: number;
};
export type PersistedAutoTraderFunnelSnapshot = {
  schemaVersion: 1;
  source: 'insights.auto_trader_audit';
  captureStatus: 'per_window';
  upstreamCompleteness: 'unknown';
  completeFromMs: number;
  retainedFromMs: number;
  opportunityIdentityCompleteFromMs: number;
  opportunityIdentityRetainedFromMs: number;
  asOfMs: number;
  stageDefinitions: Array<{
    stageFamily: PersistedAutoTraderFunnelStageFamily;
    population: string;
    sourceStagePattern: string;
    supported: boolean;
    definition: string;
  }>;
  windows: Array<{
    window: PersistedFunnelWindowName;
    windowStartMs: number;
    windowEndMs: number;
    captureStatus: PersistedFunnelCoverageStatus;
    opportunityIdentityCaptureStatus: PersistedFunnelCoverageStatus;
    stageCounts: PersistedAutoTraderFunnelGroupCount[];
    symbolCounts: PersistedAutoTraderFunnelGroupCount[];
    strategyCounts: PersistedAutoTraderFunnelGroupCount[];
    symbolStrategyCounts: PersistedAutoTraderFunnelGroupCount[];
    reasonCounts: PersistedAutoTraderFunnelGroupCount[];
    truncated: boolean;
    omittedGroupsByDimension: Record<string, number>;
    decisionAuditLossWatermark: PersistedDecisionAuditLossWatermark;
  }>;
};
export type PersistedAutoTraderFunnelDetailSelection = {
  stageFamily: PersistedAutoTraderFunnelStageFamily;
  symbol?: string | null;
  strategy?: string | null;
  reasonCode?: string | null;
  label: string;
};
export type PersistedAutoTraderFunnelDetailPage = {
  schemaVersion: 1;
  source: 'insights.auto_trader_audit';
  captureStatus: PersistedFunnelCoverageStatus;
  upstreamCompleteness: 'unknown';
  completeFromMs: number;
  retainedFromMs: number;
  opportunityIdentityCompleteFromMs: number;
  opportunityIdentityRetainedFromMs: number;
  opportunityIdentityCaptureStatus: PersistedFunnelCoverageStatus;
  window: PersistedFunnelWindowName;
  windowStartMs: number;
  windowEndMs: number;
  totalCount: number;
  detailAvailableCount: number;
  detailUnavailableCount: number;
  detailTruncatedCount: number;
  records: Array<{
    decisionId: string;
    sourceStage: string;
    stageFamily: PersistedAutoTraderFunnelStageFamily;
    timestampMs: number;
    symbol: string | null;
    strategy: string | null;
    opportunityId: string | null;
    opportunityIdentityVersion: number | null;
    reasonCode: string;
    detail: {
      status: string | null;
      reason: string | null;
      gates: Array<{
        gateId: string;
        observed: number | null;
        operator: string | null;
        required: number | null;
        unit: string | null;
        status: string | null;
      }>;
    };
    detailTruncated: boolean;
  }>;
  returnedCount: number;
  nextCursor: {
    timestampMs: number;
    decisionId: string;
    sourceStage: string;
  } | null;
  truncated: boolean;
};
export type PersistedAutoTraderFunnelState = {
  status: 'loading' | 'available' | 'stale' | 'unavailable';
  data: PersistedAutoTraderFunnelSnapshot | null;
  fetchedAtMs: number | null;
  error?: string;
  selectedDetail: PersistedAutoTraderFunnelDetailSelection | null;
  detailStatus: 'idle' | 'loading' | 'available' | 'stale' | 'unavailable';
  detailPage: PersistedAutoTraderFunnelDetailPage | null;
  detailError?: string;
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
  const summary = parseLearningEvidenceGainSummary(
    row?.retained_window_summary,
  );
  if (
    !row ||
    row.schema_version !== 1 ||
    !funnelSafeNumber(row.as_of_ms) ||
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

function persistedFunnelWindowAdvanced(
  previous: PersistedAutoTraderFunnelSnapshot | null,
  next: PersistedAutoTraderFunnelSnapshot,
  windowName: DecisionFunnelViewState['timeRange'],
): boolean {
  if (windowName === 'latest') return false;
  const previousWindow = previous?.windows.find(
    (window) => window.window === windowName,
  );
  const nextWindow = next.windows.find(
    (window) => window.window === windowName,
  );
  return Boolean(
    previousWindow &&
      nextWindow &&
      nextWindow.windowEndMs > previousWindow.windowEndMs,
  );
}

function funnelRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function funnelSafeNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function funnelSafeNumberOrNull(value: unknown): value is number | null {
  return value === null || funnelSafeNumber(value);
}

function funnelNullableText(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

function persistedFunnelCoverageStatus(
  value: unknown,
): value is PersistedFunnelCoverageStatus {
  return (
    value === 'stored_source_records_complete' ||
    value === 'partial' ||
    value === 'unavailable'
  );
}

function persistedOpportunityIdentityStatus(
  value: unknown,
): value is PersistedOpportunityIdentityStatus {
  return value === 'complete' || value === 'partial' || value === 'unavailable';
}

function persistedStageFamily(
  value: unknown,
): value is PersistedAutoTraderFunnelStageFamily {
  return typeof value === 'string' && value.trim().length > 0;
}

function parsePersistedFunnelCounts(
  value: unknown,
): PersistedAutoTraderFunnelGroupCount[] | null {
  if (!Array.isArray(value)) return null;
  const rows: PersistedAutoTraderFunnelGroupCount[] = [];
  for (const raw of value) {
    const row = funnelRecord(raw);
    const stageFamily = row?.stageFamily;
    const symbol = row?.symbol;
    const strategy = row?.strategy;
    const reasonCode = row?.reasonCode;
    const count = row?.count;
    const knownDistinctOpportunityCount = row?.knownDistinctOpportunityCount;
    const opportunityIdentityStatus = row?.opportunityIdentityStatus;
    const opportunityIdentityAvailableEventCount =
      row?.opportunityIdentityAvailableEventCount;
    const opportunityIdentityUnavailableEventCount =
      row?.opportunityIdentityUnavailableEventCount;
    if (
      !row ||
      !persistedStageFamily(stageFamily) ||
      !funnelNullableText(symbol) ||
      !funnelNullableText(strategy) ||
      !funnelNullableText(reasonCode) ||
      !funnelSafeNumber(count) ||
      !funnelSafeNumberOrNull(knownDistinctOpportunityCount) ||
      !persistedOpportunityIdentityStatus(opportunityIdentityStatus) ||
      !funnelSafeNumber(opportunityIdentityAvailableEventCount) ||
      !funnelSafeNumber(opportunityIdentityUnavailableEventCount) ||
      opportunityIdentityAvailableEventCount +
        opportunityIdentityUnavailableEventCount !==
        count ||
      (knownDistinctOpportunityCount !== null &&
        knownDistinctOpportunityCount >
          opportunityIdentityAvailableEventCount) ||
      (opportunityIdentityStatus === 'unavailable' &&
        knownDistinctOpportunityCount !== null) ||
      (opportunityIdentityStatus !== 'unavailable' &&
        knownDistinctOpportunityCount === null) ||
      (opportunityIdentityStatus === 'complete' &&
        opportunityIdentityUnavailableEventCount !== 0)
    )
      return null;
    rows.push({
      stageFamily,
      symbol,
      strategy,
      reasonCode,
      count,
      knownDistinctOpportunityCount,
      opportunityIdentityStatus,
      opportunityIdentityAvailableEventCount,
      opportunityIdentityUnavailableEventCount,
    });
  }
  return rows;
}

function unavailablePersistedDecisionAuditLossWatermark(): PersistedDecisionAuditLossWatermark {
  return {
    status: 'unavailable',
    sourceTimestampMs: null,
    sampleAgeMs: null,
    staleAfterMs: null,
    observedAtMs: null,
    queueStartedAtMs: null,
    sourceWindowDurationMs: null,
    sourceWindowStartMs: null,
    sourceWindowCoverageStartMs: null,
    sourceWindowEndMs: null,
    droppedEvents: null,
    coalescedDecisions: null,
    sourceWindowComplete: null,
    retainedLossEvents: null,
    retainedLossHistoryCapacity: null,
    retainedLossHistoryTruncatedThroughMs: null,
    sourceWindowHistoryTruncatedThroughMs: null,
  };
}

function parsePersistedDecisionAuditLossWatermark(
  value: unknown,
): PersistedDecisionAuditLossWatermark {
  const row = funnelRecord(value);
  if (
    !row ||
    !['complete', 'partial', 'stale', 'unavailable'].includes(
      String(row.status),
    )
  )
    return unavailablePersistedDecisionAuditLossWatermark();
  const numberFields = [
    'sourceTimestampMs',
    'sampleAgeMs',
    'staleAfterMs',
    'observedAtMs',
    'queueStartedAtMs',
    'sourceWindowDurationMs',
    'sourceWindowStartMs',
    'sourceWindowCoverageStartMs',
    'sourceWindowEndMs',
    'droppedEvents',
    'coalescedDecisions',
    'retainedLossEvents',
    'retainedLossHistoryCapacity',
    'retainedLossHistoryTruncatedThroughMs',
    'sourceWindowHistoryTruncatedThroughMs',
  ] as const;
  if (
    numberFields.some(
      (key) => row[key] !== null && !funnelSafeNumber(row[key]),
    ) ||
    (row.sourceWindowComplete !== null &&
      typeof row.sourceWindowComplete !== 'boolean')
  )
    return unavailablePersistedDecisionAuditLossWatermark();
  return {
    status: row.status as PersistedDecisionAuditLossWatermark['status'],
    sourceTimestampMs: row.sourceTimestampMs as number | null,
    sampleAgeMs: row.sampleAgeMs as number | null,
    staleAfterMs: row.staleAfterMs as number | null,
    observedAtMs: row.observedAtMs as number | null,
    queueStartedAtMs: row.queueStartedAtMs as number | null,
    sourceWindowDurationMs: row.sourceWindowDurationMs as number | null,
    sourceWindowStartMs: row.sourceWindowStartMs as number | null,
    sourceWindowCoverageStartMs: row.sourceWindowCoverageStartMs as
      | number
      | null,
    sourceWindowEndMs: row.sourceWindowEndMs as number | null,
    droppedEvents: row.droppedEvents as number | null,
    coalescedDecisions: row.coalescedDecisions as number | null,
    sourceWindowComplete: row.sourceWindowComplete as boolean | null,
    retainedLossEvents: row.retainedLossEvents as number | null,
    retainedLossHistoryCapacity: row.retainedLossHistoryCapacity as
      | number
      | null,
    retainedLossHistoryTruncatedThroughMs:
      row.retainedLossHistoryTruncatedThroughMs as number | null,
    sourceWindowHistoryTruncatedThroughMs:
      row.sourceWindowHistoryTruncatedThroughMs as number | null,
  };
}

export function parsePersistedDecisionAuditLossWatermarkPage(
  value: unknown,
  nowMs: number,
): PersistedDecisionAuditLossWatermarkSnapshot | null {
  const page = funnelRecord(value);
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
  const validOmitted = (value: unknown): value is Record<string, number> => {
    const omitted = funnelRecord(value);
    return omitted !== null && Object.values(omitted).every(funnelSafeNumber);
  };
  if (
    !row ||
    row.schemaVersion !== 1 ||
    row.source !== 'insights.auto_trader_audit' ||
    row.captureStatus !== 'per_window' ||
    row.upstreamCompleteness !== 'unknown' ||
    !funnelSafeNumber(row.completeFromMs) ||
    !funnelSafeNumber(row.retainedFromMs) ||
    !funnelSafeNumber(row.opportunityIdentityCompleteFromMs) ||
    !funnelSafeNumber(row.opportunityIdentityRetainedFromMs) ||
    !funnelSafeNumber(row.asOfMs) ||
    !Array.isArray(row.stageDefinitions) ||
    !Array.isArray(row.windows)
  )
    return null;
  const stageDefinitions = row.stageDefinitions.flatMap((raw) => {
    const definition = funnelRecord(raw);
    return definition &&
      persistedStageFamily(definition.stageFamily) &&
      typeof definition.population === 'string' &&
      typeof definition.sourceStagePattern === 'string' &&
      typeof definition.supported === 'boolean' &&
      typeof definition.definition === 'string'
      ? [
          {
            stageFamily: definition.stageFamily,
            population: definition.population,
            sourceStagePattern: definition.sourceStagePattern,
            supported: definition.supported,
            definition: definition.definition,
          },
        ]
      : [];
  });
  if (stageDefinitions.length !== row.stageDefinitions.length) return null;
  const windows: PersistedAutoTraderFunnelSnapshot['windows'] =
    row.windows.flatMap((raw) => {
      const window = funnelRecord(raw);
      if (
        !window ||
        (window.window !== '1h' &&
          window.window !== '24h' &&
          window.window !== '7d') ||
        !funnelSafeNumber(window.windowStartMs) ||
        !funnelSafeNumber(window.windowEndMs) ||
        !persistedFunnelCoverageStatus(window.captureStatus) ||
        !persistedFunnelCoverageStatus(
          window.opportunityIdentityCaptureStatus,
        ) ||
        typeof window.truncated !== 'boolean' ||
        !validOmitted(window.omittedGroupsByDimension)
      )
        return [];
      const stageCounts = parsePersistedFunnelCounts(window.stageCounts);
      const symbolCounts = parsePersistedFunnelCounts(window.symbolCounts);
      const strategyCounts = parsePersistedFunnelCounts(window.strategyCounts);
      const symbolStrategyCounts = parsePersistedFunnelCounts(
        window.symbolStrategyCounts,
      );
      const reasonCounts = parsePersistedFunnelCounts(window.reasonCounts);
      if (
        !stageCounts ||
        !symbolCounts ||
        !strategyCounts ||
        !symbolStrategyCounts ||
        !reasonCounts
      )
        return [];
      const allCounts = [
        ...stageCounts,
        ...symbolCounts,
        ...strategyCounts,
        ...symbolStrategyCounts,
        ...reasonCounts,
      ];
      if (
        allCounts.some(
          (count) =>
            (count.opportunityIdentityStatus === 'complete' &&
              window.opportunityIdentityCaptureStatus !==
                'stored_source_records_complete') ||
            ((count.stageFamily === 'strategy_evaluation' ||
              count.stageFamily === 'other') &&
              (count.opportunityIdentityStatus !== 'unavailable' ||
                count.knownDistinctOpportunityCount !== null ||
                count.opportunityIdentityAvailableEventCount !== 0 ||
                count.opportunityIdentityUnavailableEventCount !==
                  count.count)),
        )
      )
        return [];
      return [
        {
          window: window.window as PersistedFunnelWindowName,
          windowStartMs: window.windowStartMs,
          windowEndMs: window.windowEndMs,
          captureStatus: window.captureStatus,
          opportunityIdentityCaptureStatus:
            window.opportunityIdentityCaptureStatus,
          stageCounts,
          symbolCounts,
          strategyCounts,
          symbolStrategyCounts,
          reasonCounts,
          truncated: window.truncated,
          omittedGroupsByDimension: window.omittedGroupsByDimension,
          decisionAuditLossWatermark: parsePersistedDecisionAuditLossWatermark(
            window.decisionAuditLossWatermark,
          ),
        },
      ];
    });
  if (
    windows.length !== 3 ||
    new Set(windows.map(({ window }) => window)).size !== 3
  )
    return null;
  return {
    schemaVersion: 1,
    source: 'insights.auto_trader_audit',
    captureStatus: 'per_window',
    upstreamCompleteness: 'unknown',
    completeFromMs: row.completeFromMs,
    retainedFromMs: row.retainedFromMs,
    opportunityIdentityCompleteFromMs: row.opportunityIdentityCompleteFromMs,
    opportunityIdentityRetainedFromMs: row.opportunityIdentityRetainedFromMs,
    asOfMs: row.asOfMs,
    stageDefinitions,
    windows,
  };
}

export function parsePersistedAutoTraderFunnelDetailPage(
  value: unknown,
): PersistedAutoTraderFunnelDetailPage | null {
  const row = funnelRecord(value);
  const captureStatus = row?.captureStatus;
  const window = row?.window;
  if (
    !row ||
    row.schemaVersion !== 1 ||
    row.source !== 'insights.auto_trader_audit' ||
    (captureStatus !== 'stored_source_records_complete' &&
      captureStatus !== 'partial' &&
      captureStatus !== 'unavailable') ||
    row.upstreamCompleteness !== 'unknown' ||
    !funnelSafeNumber(row.completeFromMs) ||
    !funnelSafeNumber(row.retainedFromMs) ||
    !funnelSafeNumber(row.opportunityIdentityCompleteFromMs) ||
    !funnelSafeNumber(row.opportunityIdentityRetainedFromMs) ||
    !persistedFunnelCoverageStatus(row.opportunityIdentityCaptureStatus) ||
    (window !== '1h' && window !== '24h' && window !== '7d') ||
    !funnelSafeNumber(row.windowStartMs) ||
    !funnelSafeNumber(row.windowEndMs) ||
    !funnelSafeNumber(row.totalCount) ||
    !funnelSafeNumber(row.detailAvailableCount) ||
    !funnelSafeNumber(row.detailUnavailableCount) ||
    !funnelSafeNumber(row.detailTruncatedCount) ||
    !Array.isArray(row.records) ||
    !funnelSafeNumber(row.returnedCount) ||
    typeof row.truncated !== 'boolean'
  )
    return null;
  const records: PersistedAutoTraderFunnelDetailPage['records'] = [];
  for (const raw of row.records) {
    const record = funnelRecord(raw);
    const detail = funnelRecord(record?.detail);
    const stageFamily = record?.stageFamily;
    const timestampMs = record?.timestampMs;
    const symbol = record?.symbol;
    const strategy = record?.strategy;
    const opportunityId = record?.opportunityId;
    const opportunityIdentityVersion = record?.opportunityIdentityVersion;
    const reasonCode = record?.reasonCode;
    const detailTruncated = record?.detailTruncated;
    if (
      !record ||
      typeof record.decisionId !== 'string' ||
      typeof record.sourceStage !== 'string' ||
      !persistedStageFamily(stageFamily) ||
      !funnelSafeNumber(timestampMs) ||
      !funnelNullableText(symbol) ||
      !funnelNullableText(strategy) ||
      !funnelNullableText(opportunityId) ||
      !funnelSafeNumberOrNull(opportunityIdentityVersion) ||
      (opportunityIdentityVersion !== null &&
        (opportunityIdentityVersion < 1 ||
          opportunityIdentityVersion > 65_535)) ||
      (opportunityId === null) !== (opportunityIdentityVersion === null) ||
      (opportunityId !== null && opportunityId.trim().length === 0) ||
      typeof reasonCode !== 'string' ||
      !detail ||
      !funnelNullableText(detail.status) ||
      !funnelNullableText(detail.reason) ||
      !Array.isArray(detail.gates) ||
      typeof detailTruncated !== 'boolean'
    )
      return null;
    const gates = detail.gates.flatMap((rawGate) => {
      const gate = funnelRecord(rawGate);
      const nullableNumber = (field: unknown): field is number | null =>
        field === null || (typeof field === 'number' && Number.isFinite(field));
      const gateId = gate?.gateId;
      const observed = gate?.observed;
      const operator = gate?.operator;
      const required = gate?.required;
      const unit = gate?.unit;
      const status = gate?.status;
      if (
        typeof gateId !== 'string' ||
        !nullableNumber(observed) ||
        !funnelNullableText(operator) ||
        !nullableNumber(required) ||
        !funnelNullableText(unit) ||
        !funnelNullableText(status)
      )
        return [];
      return [{ gateId, observed, operator, required, unit, status }];
    });
    if (gates.length !== detail.gates.length) return null;
    records.push({
      decisionId: record.decisionId,
      sourceStage: record.sourceStage,
      stageFamily,
      timestampMs,
      symbol,
      strategy,
      opportunityId,
      opportunityIdentityVersion,
      reasonCode,
      detail: {
        status: detail.status,
        reason: detail.reason,
        gates,
      },
      detailTruncated,
    });
  }
  const cursor = row.nextCursor === null ? null : funnelRecord(row.nextCursor);
  if (
    row.nextCursor !== null &&
    (!cursor ||
      !funnelSafeNumber(cursor.timestampMs) ||
      typeof cursor.decisionId !== 'string' ||
      typeof cursor.sourceStage !== 'string')
  )
    return null;
  return {
    schemaVersion: 1,
    source: 'insights.auto_trader_audit',
    captureStatus,
    upstreamCompleteness: 'unknown',
    completeFromMs: row.completeFromMs,
    retainedFromMs: row.retainedFromMs,
    opportunityIdentityCompleteFromMs: row.opportunityIdentityCompleteFromMs,
    opportunityIdentityRetainedFromMs: row.opportunityIdentityRetainedFromMs,
    opportunityIdentityCaptureStatus: row.opportunityIdentityCaptureStatus,
    window,
    windowStartMs: row.windowStartMs,
    windowEndMs: row.windowEndMs,
    totalCount: row.totalCount,
    detailAvailableCount: row.detailAvailableCount,
    detailUnavailableCount: row.detailUnavailableCount,
    detailTruncatedCount: row.detailTruncatedCount,
    records,
    returnedCount: row.returnedCount,
    nextCursor:
      cursor === null
        ? null
        : {
            timestampMs: cursor.timestampMs as number,
            decisionId: cursor.decisionId as string,
            sourceStage: cursor.sourceStage as string,
          },
    truncated: row.truncated,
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
            Object.values(part).every(
              (count) => typeof count === 'number' && Number.isFinite(count),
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
  const items = (value as { items?: unknown }).items;
  if (!Array.isArray(items)) return null;
  const records = items.flatMap(
    (item, index): StrategyRejectionAuditRecord[] => {
      if (typeof item !== 'object' || item === null || Array.isArray(item))
        return [];
      const row = item as Record<string, unknown>;
      if (row.stage !== 'strategy_rejection') return [];
      const entryGate =
        typeof row.entry_gate === 'object' &&
        row.entry_gate !== null &&
        !Array.isArray(row.entry_gate)
          ? (row.entry_gate as Record<string, unknown>)
          : null;
      return [
        {
          recordKey: `${index}:${typeof row.decision_id === 'string' ? row.decision_id : ''}:${typeof row.timestamp === 'number' ? row.timestamp : ''}`,
          decisionId:
            typeof row.decision_id === 'string' ? row.decision_id : null,
          timestampMs:
            typeof row.timestamp === 'number' && Number.isFinite(row.timestamp)
              ? row.timestamp
              : null,
          symbol: typeof row.symbol === 'string' ? row.symbol : null,
          strategy: typeof row.strategy === 'string' ? row.strategy : null,
          reason: typeof row.reason === 'string' ? row.reason : null,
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
  timeRange: 'latest',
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
  const cutoff =
    timeRange === '1h'
      ? nowMs - 60 * 60 * 1000
      : timeRange === '24h'
        ? nowMs - 24 * 60 * 60 * 1000
        : timeRange === '7d'
          ? nowMs - 7 * 24 * 60 * 60 * 1000
          : undefined;
  const selected =
    timeRange === 'latest'
      ? latest
        ? [latest]
        : []
      : cycles.filter(
          (cycle) => cycle.timestampMs >= cutoff! && cycle.timestampMs <= nowMs,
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
  insightsDecisionQuality: {
    available: boolean;
    snapshot: AutoTraderDecisionQuality;
    freshness: string;
    truncation: 'truncated' | 'not reported truncated' | 'unavailable';
    unavailableReason?: string;
  };
  scoutDecisionQuality: {
    available: boolean;
    filledEntrySamples: number | null;
    unresolvedTradeSamples: number | null;
    unpricedClosedTradeSamples: number | null;
    completedTradeSamples: number | null;
    freshness: string;
    truncation: 'truncated' | 'not reported truncated' | 'unavailable';
    unavailableReason?: string;
  };
  insightsExecutionQuality: {
    available: boolean;
    snapshot: AutoTraderExecutionQuality;
    freshness: string;
    truncation: 'truncated' | 'not reported truncated' | 'unavailable';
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
  downstreamRuntime: DownstreamRuntimeSummary;
  selectedActivityOrderFilter: ActivityOrderFilter | null;
  strategyRejectionAudit: StrategyRejectionAuditState;
  strategyRejectionAuditExpanded: boolean;
  strategyRejectionAuditVisibleLimit: number;
  selectedStrategyRejectionAuditRecord: StrategyRejectionAuditRecord | null;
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
  const decisionQuality = state.decisionQuality;
  const decisionQualityAvailable =
    decisionQuality.history_truncated ||
    decisionQuality.cohorts.length > 0 ||
    [
      decisionQuality.decision_samples,
      decisionQuality.filled_entry_samples,
      decisionQuality.unresolved_trade_samples,
      decisionQuality.unpriced_closed_trade_samples,
      decisionQuality.completed_trade_samples,
    ].some((count) => count > 0);
  const scoutValues = [
    decisionQuality.scout_filled_entry_samples,
    decisionQuality.scout_unresolved_trade_samples,
    decisionQuality.scout_unpriced_closed_trade_samples,
    decisionQuality.scout_completed_trade_samples,
  ];
  const scoutDecisionQualityAvailable = scoutValues.some(
    (count) => typeof count === 'number' && Number.isFinite(count),
  );
  const executionQuality = state.executionQuality;
  const executionQualityAvailable =
    typeof executionQuality.last_updated_at === 'number' ||
    executionQuality.history_truncated ||
    [
      executionQuality.order_samples,
      executionQuality.filled_order_samples,
      executionQuality.partial_fill_samples,
      executionQuality.unfilled_order_samples,
      executionQuality.measured_fill_samples,
      executionQuality.response_latency_samples,
    ].some((count) => count > 0);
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
    insightsDecisionQuality: {
      available: decisionQualityAvailable,
      snapshot: decisionQuality,
      freshness:
        'As-of timestamp not provided by Insights decision-quality data',
      truncation: decisionQualityAvailable
        ? decisionQuality.history_truncated
          ? 'truncated'
          : 'not reported truncated'
        : 'unavailable',
      unavailableReason: decisionQualityAvailable
        ? undefined
        : 'No populated decision-quality snapshot is available; zero defaults cannot be distinguished from a missing stream snapshot.',
    },
    scoutDecisionQuality: {
      available: scoutDecisionQualityAvailable,
      filledEntrySamples: decisionQuality.scout_filled_entry_samples ?? null,
      unresolvedTradeSamples:
        decisionQuality.scout_unresolved_trade_samples ?? null,
      unpricedClosedTradeSamples:
        decisionQuality.scout_unpriced_closed_trade_samples ?? null,
      completedTradeSamples:
        decisionQuality.scout_completed_trade_samples ?? null,
      freshness:
        'As-of timestamp not provided by Insights decision-quality data',
      truncation: scoutDecisionQualityAvailable
        ? decisionQuality.history_truncated
          ? 'truncated'
          : 'not reported truncated'
        : 'unavailable',
      unavailableReason: scoutDecisionQualityAvailable
        ? undefined
        : 'No Scout-specific decision-quality counters are present; AutoTrader counts are not reused.',
    },
    insightsExecutionQuality: {
      available: executionQualityAvailable,
      snapshot: executionQuality,
      freshness: sourceAge(executionQuality.last_updated_at, nowMs),
      truncation: executionQualityAvailable
        ? executionQuality.history_truncated
          ? 'truncated'
          : 'not reported truncated'
        : 'unavailable',
      unavailableReason: executionQualityAvailable
        ? undefined
        : 'No populated Insights execution-quality snapshot or source timestamp is available.',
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
  private readonly fetchStrategyRejectionAudit: () => Promise<Response>;
  private readonly scheduleInterval: IntervalScheduler;
  private readonly cancelInterval: IntervalCanceller;
  private clockTimer?: ReturnType<typeof setInterval>;
  private rejectionAuditTimer?: ReturnType<typeof setInterval>;
  private rejectionAuditInFlight = false;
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
    selectedDetail: null,
    detailStatus: 'idle',
    detailPage: null,
  };
  private persistedFunnelRequestId = 0;
  private persistedFunnelInFlight = false;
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
  private persistedDetailRequestId = 0;
  private persistedDetailInFlight = false;
  private readonly fetchPersistedFunnelSummary: () => Promise<Response>;
  private readonly fetchPersistedFunnelDetails: (
    path: string,
  ) => Promise<Response>;
  private readonly fetchLearningEvidenceGains: (
    path: string,
  ) => Promise<Response>;
  private readonly fetchPersistedDecisionAuditLossWatermark: () => Promise<Response>;
  private selectedActivityOrderFilter: ActivityOrderFilter | null = null;

  constructor(
    source: AutoTraderModel = new AutoTraderModel(),
    now: () => number = Date.now,
    scheduleInterval: IntervalScheduler = (callback, intervalMs) =>
      setInterval(callback, intervalMs),
    cancelInterval: IntervalCanceller = (timer) => clearInterval(timer),
    scoutSource: ScoutSource = autoTraderScoutModel,
    fetchStrategyRejectionAudit: () => Promise<Response> = () =>
      insightsFetch(
        `/signals/auto-trader-audit?stage=strategy_rejection&limit=${STRATEGY_REJECTION_AUDIT_LIMIT}`,
      ),
    fetchScoutDecisionFunnel: (path: string) => Promise<Response> = (path) =>
      scoutWorkerRpc('GET', path),
    fetchPersistedFunnelSummary: () => Promise<Response> = () =>
      insightsFetch('/signals/auto-trader-funnel'),
    fetchPersistedFunnelDetails: (path: string) => Promise<Response> = (path) =>
      insightsFetch(path),
    fetchLearningEvidenceGains: (path: string) => Promise<Response> = (path) =>
      learningRpc('GET', path),
    fetchPersistedDecisionAuditLossWatermark: () => Promise<Response> = () =>
      insightsFetch(
        '/signals/auto-trader-audit?stage=decision_queue_loss_watermark&limit=1',
      ),
  ) {
    this.source = source;
    this.now = now;
    this.scheduleInterval = scheduleInterval;
    this.cancelInterval = cancelInterval;
    this.scoutSource = scoutSource;
    this.fetchStrategyRejectionAudit = fetchStrategyRejectionAudit;
    this.fetchScoutDecisionFunnel = fetchScoutDecisionFunnel;
    this.fetchPersistedFunnelSummary = fetchPersistedFunnelSummary;
    this.fetchPersistedFunnelDetails = fetchPersistedFunnelDetails;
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
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
    if (
      this.funnelView.sourceMode === 'auto_trader' &&
      this.funnelView.timeRange !== 'latest'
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
        this.funnelView.timeRange !== 'latest'
      )
        void this.refreshPersistedFunnelSummary();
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
    this.persistedFunnelRequestId++;
    this.persistedDecisionAuditLossWatermarkRunning = false;
    this.persistedDecisionAuditLossWatermarkInFlight = false;
    this.persistedDecisionAuditLossWatermarkRequestId++;
    this.learningEvidenceGainsRunning = false;
    this.learningEvidenceGainsInFlight = false;
    this.learningEvidenceGainsRequestId++;
    this.persistedDetailInFlight = false;
    this.persistedDetailRequestId++;
    if (
      this.persistedAutoTraderFunnel.selectedDetail &&
      this.persistedAutoTraderFunnel.detailStatus === 'loading'
    ) {
      this.persistedAutoTraderFunnel = {
        ...this.persistedAutoTraderFunnel,
        detailStatus: 'idle',
        detailPage: null,
      };
    }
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
    if (
      this.funnelView.sourceMode === 'auto_trader' &&
      this.funnelView.timeRange !== 'latest'
    )
      this.clearPersistedFunnelDetail();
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
    this.clearPersistedFunnelDetail();
    this.updateFunnelView({
      sourceMode,
      selectedStage: null,
      ...(sourceMode === 'scout' ? { tab: 'funnel' as const } : {}),
    });
    if (sourceMode === 'scout') void this.refreshScoutDecisionFunnel();
    else {
      this.scoutFunnelRequestId++;
      this.scoutFunnelRefreshPending = false;
      if (this.funnelView.timeRange !== 'latest')
        void this.refreshPersistedAutoTraderFunnel();
    }
  }

  setFunnelTimeRange(timeRange: DecisionFunnelViewState['timeRange']) {
    this.selectedActivityOrderFilter = null;
    this.clearPersistedFunnelDetail();
    this.updateFunnelView({
      timeRange,
      cycleFilter: 'all',
      selectedStage: null,
      scoutPage: 0,
      ...(timeRange !== 'latest' && this.funnelView.sourceMode === 'auto_trader'
        ? { tab: 'funnel' as const }
        : {}),
    });
    if (this.funnelView.sourceMode === 'scout')
      void this.refreshScoutDecisionFunnel();
    else if (timeRange !== 'latest')
      void this.refreshPersistedAutoTraderFunnel();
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
    this.selectedStrategyRejectionAuditRecordKey =
      this.selectedStrategyRejectionAuditRecordKey === recordKey
        ? null
        : recordKey;
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  private async refreshStrategyRejectionAudit() {
    if (!this.rejectionAuditRunning || this.rejectionAuditInFlight) return;
    this.rejectionAuditInFlight = true;
    const previous = this.strategyRejectionAudit;
    if (previous.fetchedAtMs === null) {
      this.strategyRejectionAudit = { ...previous, status: 'loading' };
      this.state$.next(
        this.project(this.source.state$.value, this.scoutSource.state$.value),
      );
    }
    try {
      const response = await this.fetchStrategyRejectionAudit();
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const parsed = parseStrategyRejectionAuditRecords(await response.json());
      if (!parsed)
        throw new Error('Audit response did not contain an items list');
      if (!this.rejectionAuditRunning) return;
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
      this.strategyRejectionAudit = {
        ...previous,
        status: previous.fetchedAtMs === null ? 'unavailable' : 'stale',
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      this.rejectionAuditInFlight = false;
      if (this.rejectionAuditRunning)
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
    }
  }

  private updateFunnelView(update: Partial<DecisionFunnelViewState>) {
    this.funnelView = { ...this.funnelView, ...update };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
  }

  private clearPersistedFunnelDetail() {
    this.persistedDetailRequestId++;
    this.persistedDetailInFlight = false;
    this.persistedAutoTraderFunnel = {
      ...this.persistedAutoTraderFunnel,
      selectedDetail: null,
      detailStatus: 'idle',
      detailPage: null,
      detailError: undefined,
    };
  }

  selectPersistedFunnelStage(stageFamily: string) {
    this.selectPersistedFunnelDetail({
      stageFamily,
      label: `${stageFamily} audit records`,
    });
  }

  selectPersistedFunnelGroup(
    selection: PersistedAutoTraderFunnelDetailSelection,
  ) {
    this.selectPersistedFunnelDetail(selection);
  }

  private selectPersistedFunnelDetail(
    selection: PersistedAutoTraderFunnelDetailSelection,
  ) {
    this.persistedDetailRequestId++;
    this.persistedDetailInFlight = false;
    this.persistedAutoTraderFunnel = {
      ...this.persistedAutoTraderFunnel,
      selectedDetail: selection,
      detailStatus: 'loading',
      detailPage: null,
      detailError: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    void this.refreshPersistedFunnelDetails(false);
  }

  loadMorePersistedFunnelDetails() {
    const current = this.persistedAutoTraderFunnel;
    if (!current.selectedDetail || !current.detailPage?.nextCursor) return;
    void this.refreshPersistedFunnelDetails(true);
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
        '/evidence-gains?limit=25',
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

  private async refreshPersistedFunnelSummary() {
    if (!this.persistedFunnelRunning || this.persistedFunnelInFlight) return;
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
    let refreshSelectedDetails = false;
    try {
      const response = await this.fetchPersistedFunnelSummary();
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const data = parsePersistedAutoTraderFunnelSnapshot(
        await response.json(),
      );
      if (!data)
        throw new Error('Insights funnel summary did not match its contract');
      if (
        requestId !== this.persistedFunnelRequestId ||
        !this.persistedFunnelRunning
      )
        return;
      const current = this.persistedAutoTraderFunnel;
      refreshSelectedDetails =
        current.selectedDetail !== null &&
        (current.detailStatus === 'idle' ||
          persistedFunnelWindowAdvanced(
            current.data,
            data,
            this.funnelView.timeRange,
          ));
      if (refreshSelectedDetails) {
        // Invalidate any in-flight page and drop its cursor so the selected
        // filter is queried from the first page against the advanced snapshot.
        this.persistedDetailRequestId++;
        this.persistedDetailInFlight = false;
      }
      this.persistedAutoTraderFunnel = {
        ...current,
        status: 'available',
        data,
        fetchedAtMs: this.now(),
        error: undefined,
        ...(refreshSelectedDetails
          ? {
              detailStatus: 'loading' as const,
              detailPage: null,
              detailError: undefined,
            }
          : {}),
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
        if (refreshSelectedDetails && this.persistedFunnelRunning)
          void this.refreshPersistedFunnelDetails(false);
      }
    }
  }

  private async refreshPersistedFunnelDetails(append: boolean) {
    if (this.persistedDetailInFlight) return;
    const current = this.persistedAutoTraderFunnel;
    const selection = current.selectedDetail;
    const window = this.funnelView.timeRange;
    if (
      !selection ||
      window === 'latest' ||
      (window !== '1h' && window !== '24h' && window !== '7d')
    )
      return;
    const prior = current.detailPage;
    const cursor = append ? prior?.nextCursor : null;
    if (append && !cursor) return;
    const requestId = ++this.persistedDetailRequestId;
    this.persistedDetailInFlight = true;
    this.persistedAutoTraderFunnel = {
      ...current,
      detailStatus: prior ? 'available' : 'loading',
      detailError: undefined,
    };
    this.state$.next(
      this.project(this.source.state$.value, this.scoutSource.state$.value),
    );
    const query = new URLSearchParams({
      window,
      stage_family: selection.stageFamily,
      limit: '64',
    });
    if (Object.hasOwn(selection, 'symbol')) {
      if (selection.symbol === null) query.set('symbol_unavailable', 'true');
      else if (selection.symbol !== undefined)
        query.set('symbol', selection.symbol);
    }
    if (Object.hasOwn(selection, 'strategy')) {
      if (selection.strategy === null)
        query.set('strategy_unavailable', 'true');
      else if (selection.strategy !== undefined)
        query.set('strategy', selection.strategy);
    }
    if (selection.reasonCode !== undefined && selection.reasonCode !== null)
      query.set('reason_code', selection.reasonCode);
    if (cursor) {
      query.set('before_timestamp_ms', String(cursor.timestampMs));
      query.set('before_decision_id', cursor.decisionId);
      query.set('before_stage', cursor.sourceStage);
    }
    try {
      const response = await this.fetchPersistedFunnelDetails(
        `/signals/auto-trader-funnel-details?${query.toString()}`,
      );
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const page = parsePersistedAutoTraderFunnelDetailPage(
        await response.json(),
      );
      if (!page || page.window !== window)
        throw new Error(
          'Insights funnel detail page did not match its contract',
        );
      if (
        requestId !== this.persistedDetailRequestId ||
        this.persistedAutoTraderFunnel.selectedDetail !== selection
      )
        return;
      this.persistedAutoTraderFunnel = {
        ...this.persistedAutoTraderFunnel,
        detailStatus: 'available',
        detailPage:
          append && prior
            ? { ...page, records: [...prior.records, ...page.records] }
            : page,
        detailError: undefined,
      };
    } catch (error) {
      if (
        requestId !== this.persistedDetailRequestId ||
        this.persistedAutoTraderFunnel.selectedDetail !== selection
      )
        return;
      this.persistedAutoTraderFunnel = {
        ...this.persistedAutoTraderFunnel,
        detailStatus: prior ? 'stale' : 'unavailable',
        detailError: error instanceof Error ? error.message : String(error),
      };
    } finally {
      if (requestId === this.persistedDetailRequestId) {
        this.persistedDetailInFlight = false;
        this.state$.next(
          this.project(this.source.state$.value, this.scoutSource.state$.value),
        );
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
        this.strategyRejectionAudit.records.find(
          (record) =>
            record.recordKey === this.selectedStrategyRejectionAuditRecordKey,
        ) ?? null,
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
