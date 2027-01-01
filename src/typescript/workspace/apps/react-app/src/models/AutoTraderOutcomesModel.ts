import { BehaviorSubject } from 'rxjs';
import type { Position, PositionTrade } from './PositionTypes';
import {
  currentPositionSnapshot,
  subscribePositionStream,
  waitForPositionSnapshot,
  type PositionUiSnapshot,
} from '../position_stream';
import {
  currentAutoTraderSnapshot,
  isAutoTraderSnapshotFresh,
  subscribeAutoTraderStream,
  waitForAutoTraderSnapshot,
  type AutoTraderUiSnapshot,
} from '../auto_trader_stream';
import { sharedGet } from '../shared_get';

import { paperExchangeFetch } from '../paper_exchange_api';
import { autoTraderRpc } from '../auto_trader_rsocket';
import { uiReadRpc } from '../ui_read_api';

const AUTO_TRADER_REFRESH_MS = 10_000;
const ENTRY_AUDIT_URL_PREFIX = '/autotrader/audit?execution=true&decision_ids=';
// Leave headroom for request-line and intermediary limits. The previous
// 8-KiB URL budget still produced HTTP 431 responses before routing.
const MAX_ENTRY_AUDIT_URL_LENGTH = 4_000;

export function chunkEntryAuditDecisionIds(
  decisionIds: string[],
  maxUrlLength = MAX_ENTRY_AUDIT_URL_LENGTH,
): string[] {
  const uniqueIds = [...new Set(decisionIds)];
  const urls: string[] = [];
  let batch: string[] = [];
  for (const decisionId of uniqueIds) {
    const candidate = [...batch, decisionId];
    const url = `${ENTRY_AUDIT_URL_PREFIX}${encodeURIComponent(candidate.join(','))}`;
    if (url.length <= maxUrlLength) {
      batch = candidate;
      continue;
    }
    if (batch.length) {
      urls.push(
        `${ENTRY_AUDIT_URL_PREFIX}${encodeURIComponent(batch.join(','))}`,
      );
      batch = [];
    }
    const singleUrl = `${ENTRY_AUDIT_URL_PREFIX}${encodeURIComponent(decisionId)}`;
    if (singleUrl.length > maxUrlLength)
      throw new Error(
        'A decision ID exceeds the supported audit request URL length',
      );
    batch = [decisionId];
  }
  if (batch.length)
    urls.push(
      `${ENTRY_AUDIT_URL_PREFIX}${encodeURIComponent(batch.join(','))}`,
    );
  return urls;
}

type LedgerLifecycleIdentity = {
  schema_version?: number | null;
  opportunity_id?: string | null;
  episode_id?: string | null;
  trade_id?: string | null;
  profile_id?: string | null;
  profile_hash?: string | null;
  profile_version?: number | null;
  execution_mode?: string | null;
  entry_policy?: string | null;
  source?: string | null;
  structure_attribution?: RawStructureAttribution | null;
  structure_policy_reference?: RawStructurePolicyReference | null;
};
type RawStructureAttribution = {
  schema_version?: string;
  catalogue_id?: string;
  detector_id?: string;
  detector_version?: string;
  variant_id?: string;
  parameters_sha256?: string;
  parameters?: Record<string, number> | null;
  opportunity_cluster_id?: string;
  arm_role?: string;
  context?: {
    timeframe?: string | null;
    direction?: string | null;
    market_regime?: string | null;
    horizon_seconds?: number | null;
    level?: number | null;
    sweep_extreme?: number | null;
    target_level?: number | null;
    atr_at_sweep?: number | null;
    atr_at_structure?: number | null;
    penetration_atr?: number | null;
    retest_tolerance_atr?: number | null;
    occurred_at_ms?: number | null;
    detected_at_ms?: number | null;
    confirmed_at_ms?: number | null;
    invalidated_at_ms?: number | null;
    expired_at_ms?: number | null;
    expiry_at_ms?: number | null;
    confirmation_bars?: number | null;
    structure_geometry?: {
      point1?: [number, number] | null;
      point2?: [number, number] | null;
      point3?: [number, number] | null;
      invalidation_level?: number | null;
      pivots?: Array<[number, number]> | null;
    } | null;
    structure_pattern_geometry?: {
      detector_id?: string;
      observed_at_ms?: number | null;
      pivots?: Array<[number, number]> | null;
      pivot_detection_at_ms?: number[] | null;
      pivot_confirmation_at_ms?: number[] | null;
      invalidation_anchor_index?: number | null;
      invalidation_level?: number | null;
      target_level?: number | null;
      occurred_at_ms?: number | null;
      detected_at_ms?: number | null;
      confirmed_at_ms?: number | null;
      invalidated_at_ms?: number | null;
      expired_at_ms?: number | null;
      expiry_at_ms?: number | null;
      harmonic_geometry?: {
        measured_ratios?: Record<string, number>;
        ratio_residuals?: Record<string, number>;
        completion_zone_lower?: number | null;
        completion_zone_upper?: number | null;
        completion_zone_atr?: number | null;
      } | null;
    } | null;
  } | null;
};
type RawStructurePolicyReference = {
  policy_id?: string;
  policy_version?: number;
  policy_hash?: string;
  profile_id?: string;
  profile_version?: number;
};
export type StructureAttribution = {
  schemaVersion?: string;
  catalogueId?: string;
  detectorId?: string;
  detectorVersion?: string;
  variantId?: string;
  parametersSha256?: string;
  parameters?: Record<string, number>;
  opportunityClusterId?: string;
  armRole?: string;
  context?: NonNullable<RawStructureAttribution['context']>;
};
export type StructurePolicyReference = {
  policyId?: string;
  policyVersion?: number;
  policyHash?: string;
  profileId?: string;
  profileVersion?: number;
};
type LedgerLifecycleProvenance = {
  opportunityId?: string | null;
  episodeId?: string | null;
  tradeId?: string | null;
  profileId?: string | null;
  profileHash?: string | null;
  profileVersion?: number | null;
  executionMode?: string | null;
  entryPolicy?: string | null;
  source?: string | null;
  structureAttribution?: RawStructureAttribution | null;
  structurePolicyReference?: RawStructurePolicyReference | null;
};

type ExitParameterSelection = {
  source?: string | null;
  selected_percent?: number | null;
  profile_percent?: number | null;
  global_fallback_percent?: number | null;
};

type RawInitialRiskReference = {
  schema_version?: number;
  quote_currency?: string | null;
  stop_loss_percent?: number | null;
  quote_amount?: number | null;
  fill_ids?: string[];
  status?: string | null;
};

type RawPricePathEvidence = {
  initial_risk_reference?: RawInitialRiskReference | null;
  initial_risk_complete?: boolean;
  initial_risk_evidence_status?: string | null;
  complete?: boolean;
  gross_executable_mfe_percent?: number | null;
  gross_executable_mae_percent?: number | null;
  net_executable_mfe_percent?: number | null;
  net_executable_mae_percent?: number | null;
  fee_adjusted_mfe_mae_status?: string | null;
  retained_sample_count?: number | null;
  total_sample_count?: number | null;
  source_fresh_sample_count?: number | null;
  missing_coverage?: string[];
  threshold_crossings?: unknown[];
  threshold_crossing_evidence_status?: string | null;
};
type RawOpenPathProgress = {
  coverage_status?: string;
  history_complete?: boolean;
  total_sample_count?: number;
  acquisition_classification?: string;
  storage_identity_status?: string;
  storage_trade_id?: string;
  durable_read_at_ms?: number;
  missing_reasons?: string[];
  replay_eligibility?: { status?: string; reason?: string };
  lifetime_excursion_evidence?: {
    gross_mfe_percent?: number | null;
    gross_mae_percent?: number | null;
    event_sample_count?: number;
    event_maximum_gap_ms?: number | null;
    complete?: boolean;
  };
};
type RawRunningExcursionEvidence = {
  gross_mfe_percent?: number | null;
  gross_mae_percent?: number | null;
  gross_mfe_at_ms?: number | null;
  gross_mae_at_ms?: number | null;
  event_sample_count?: number;
  complete?: boolean;
  missing_reasons?: string[];
};

export type ExitParameterProvenance = {
  schema_version?: number;
  selected_at_ms?: number;
  profile_id?: string | null;
  profile_version?: number | null;
  exit_policy_as_of_ms?: number | null;
  risk_appetite_at_selection?: number | null;
  stop_loss?: ExitParameterSelection | null;
  take_profit?: ExitParameterSelection | null;
  maximum_holding_duration?: {
    source?: string | null;
    selected_ms?: number | null;
    selected_days?: number | null;
  } | null;
  trailing_protection?: {
    source?: string | null;
    activation_percent?: number | null;
    distance_percent?: number | null;
  } | null;
  breakeven_protection?: {
    source?: string | null;
    activation_percent?: number | null;
  } | null;
  profit_protection?: {
    source?: string | null;
    activation_percent?: number | null;
    activation_price?: number | null;
    activation_price_basis?: string | null;
    giveback_percent?: number | null;
    minimum_lock_percent?: number | null;
  } | null;
  protection_adjustments?: ExitProtectionAdjustment[];
  protection_adjustments_dropped?: number;
};

export type ExitProtectionAdjustment = {
  reason?: string | null;
  previous_trigger_price?: number | null;
  trigger_price?: number | null;
  policy_source?: string | null;
  updated_at_ms?: number | null;
  request_id?: string | null;
  barrier_id?: string | null;
};

export type PmTriggerAdjustment = {
  reason?: string | null;
  expected_trigger_price?: number | null;
  new_trigger_price?: number | null;
  policy_source?: string | null;
  adjusted_at_ms?: number | null;
  request_id?: string | null;
  barrier_id?: string | null;
  profile_id?: string | null;
  profile_version?: number | null;
};

export type PmProtectiveBarrier = {
  id?: string | null;
  status?: string | null;
  trigger_price?: number | null;
  profile_id?: string | null;
  profile_version?: number | null;
  trigger_adjustments?: PmTriggerAdjustment[];
};

export type InitialRiskEvidence = {
  eligibilityStatus: string;
  referenceStatus?: string;
  eligibleForRMultiple: boolean;
  quoteCurrency?: string;
  quoteAmount?: number;
  stopLossPercent?: number;
  fillIdCount?: number;
  source?: string;
};

export type ExecutablePricePathEvidence = {
  source?: 'persisted_canonical_summary' | 'exit_audit_fallback';
  sourceStatus?: string;
  complete?: boolean;
  grossExecutableMfePercent?: number;
  grossExecutableMaePercent?: number;
  netExecutableMfePercent?: number;
  netExecutableMaePercent?: number;
  feeAdjustedMfeMaeStatus?: string;
  retainedSampleCount?: number;
  totalSampleCount?: number;
  freshSampleCount?: number;
  missingCoverage?: string[];
  thresholdCrossingEvidenceStatus?: string;
  thresholdCrossings?: ExecutableThresholdCrossing[];
};

export type OpenPathAcquisitionProgress = {
  coverageStatus?: string;
  historyComplete?: boolean;
  totalSampleCount?: number;
  acquisitionClassification?: string;
  storageIdentityStatus?: string;
  storageTradeId?: string;
  durableReadAtMs?: number;
  missingReasons?: string[];
  lifetimeEventSampleCount?: number;
  lifetimeEventMaximumGapMs?: number;
  lifetimeEventComplete?: boolean;
  lifetimeEventMfePercent?: number;
  lifetimeEventMaePercent?: number;
  replayEligibilityStatus?: string;
  replayEligibilityReason?: string;
};

export type LifetimeExcursionEvidence = {
  complete?: boolean;
  source?: string;
  measurement?: string;
  sampleCount?: number;
  maximumGapMs?: number;
  grossMfeAtMs?: number;
  grossMaeAtMs?: number;
  eventMetricsComplete?: boolean;
  netStatus?: string;
  thresholdCrossings?: ExecutableThresholdCrossing[];
  missingReasons?: string[];
};

export type ExtendedObservationEvidence = {
  status: 'pending' | 'collecting' | 'complete' | 'interrupted' | 'unavailable';
  source?: string;
  referenceBasis?: 'entry_price' | 'exit_fill_price' | string;
  sampleCount?: number;
  elapsedMs?: number;
  targetHorizonMs?: number;
  progressPercent?: number;
  complete?: boolean;
  missingReasons: string[];
  netStatus?: string;
  netMissingReason?: string;
};

export type ContinuousExcursionPath = {
  side?: string;
  entryPrice?: number;
  entryTimestampMs?: number;
  exitPrice?: number;
  exitTimestampMs?: number;
  direction?: number;
  originalMfeAtMs?: number;
  originalMaeAtMs?: number;
  extendedMfeAtMs?: number;
  extendedMaeAtMs?: number;
  resolution?: string;
  quotes: Array<{
    timestamp?: number;
    bid?: number;
    ask?: number;
    pathEpoch?: string;
  }>;
};

type RawClosedLedgerRow = Omit<
  AutoTraderOutcome,
  | 'lifetimeExcursionEvidence'
  | 'extendedObservation'
  | 'executablePricePathEvidence'
> & {
  entryRiskQuoteAmount?: number | null;
  entryRiskSource?: string | null;
  realizedREvidence?: { source?: string; status?: string } | null;
  grossMfePercent?: number | null;
  grossMaePercent?: number | null;
  lifetimeExcursionEvidence?: {
    gross_mfe_percent?: number | null;
    gross_mae_percent?: number | null;
    source?: string;
    measurement?: string;
    candle_count?: number;
    net_mfe_percent?: number | null;
    net_mae_percent?: number | null;
    net_excursion_status?: string | null;
    complete?: boolean;
    event_sample_count?: number;
    event_maximum_gap_ms?: number | null;
    gross_mfe_at_ms?: number | null;
    gross_mae_at_ms?: number | null;
    event_metrics_complete?: boolean;
    threshold_crossings?: unknown[];
    missing_reasons?: string[];
  };
  extendedObservation?: {
    status?: string;
    source?: string;
    referenceBasis?: 'entry_price' | 'exit_fill_price' | string;
    sampleCount?: number;
    elapsedMs?: number;
    targetHorizonMs?: number;
    progressPercent?: number;
    complete?: boolean;
    missingReasons?: string[];
    netStatus?: string;
    netMissingReason?: string;
  };
  learningIngestion?: {
    status?: string;
    eventId?: string;
    missingReason?: string | null;
  };
  extendedMfePercent?: number | null;
  extendedMaePercent?: number | null;
  extendedGrossMfePercent?: number | null;
  extendedGrossMaePercent?: number | null;
  extendedExcursionEvidence?: {
    potential_missed_profit_percent?: number | null;
    additional_adverse_movement_percent?: number | null;
    avoided_loss_percent?: number | null;
    net_missing_reason?: string | null;
  };
  continuousPricePath?: ContinuousExcursionPath;
  executablePricePathEvidence?: ExecutablePricePathEvidence;
};

export type ExecutableThresholdCrossing = {
  thresholdType: string;
  thresholdSource?: string;
  thresholdPercent?: number;
  observedNetReturnPercent?: number;
  thresholdComparator?: string;
  timestampMs: number;
  positionPathEpoch?: string;
  quoteSide?: string;
  closeMark?: number;
  quoteSourceSystem?: string;
  quoteSourceEpoch?: string;
  quoteSourceCursor?: number;
  quoteSourceRecordId?: string;
  feeRate?: number;
  feeRateAttribution?: string;
  crossingEvidenceStatus?: string;
};

export function projectInitialRiskEvidence(
  reference: RawInitialRiskReference | null | undefined,
  eligibilityStatus: string | null | undefined,
  source = 'activity.initial_risk_reference',
): InitialRiskEvidence {
  const fillIdCount = Array.isArray(reference?.fill_ids)
    ? reference.fill_ids.filter(
        (fillId) => typeof fillId === 'string' && fillId.length > 0,
      ).length
    : 0;
  const quoteAmount = reference?.quote_amount;
  const quoteCurrency = reference?.quote_currency?.trim();
  const stopLossPercent = reference?.stop_loss_percent;
  const eligibleForRMultiple =
    eligibilityStatus === 'eligible_for_r_multiple' &&
    reference?.schema_version === 1 &&
    reference.status === 'complete' &&
    typeof quoteAmount === 'number' &&
    Number.isFinite(quoteAmount) &&
    quoteAmount > 0 &&
    Boolean(quoteCurrency) &&
    fillIdCount > 0;
  return {
    eligibilityStatus: eligibilityStatus ?? 'unavailable',
    referenceStatus: reference?.status ?? undefined,
    eligibleForRMultiple,
    ...(eligibleForRMultiple
      ? {
          quoteCurrency,
          quoteAmount,
          ...(typeof stopLossPercent === 'number' &&
          Number.isFinite(stopLossPercent)
            ? { stopLossPercent }
            : {}),
          fillIdCount,
        }
      : {}),
    source: reference ? source : undefined,
  };
}

export function projectOpenPositionLifecycleIdentity<
  T extends AutoTraderOutcome,
>(row: T, lifecycle: LedgerLifecycleIdentity | null | undefined): T {
  if (!lifecycle) return row;
  return {
    ...row,
    ...(typeof lifecycle.opportunity_id === 'string' && lifecycle.opportunity_id
      ? { opportunityId: lifecycle.opportunity_id }
      : {}),
    ...(typeof lifecycle.episode_id === 'string' && lifecycle.episode_id
      ? { episodeId: lifecycle.episode_id }
      : {}),
    ...(typeof lifecycle.trade_id === 'string' && lifecycle.trade_id
      ? { tradeId: lifecycle.trade_id }
      : {}),
    ...(typeof lifecycle.profile_id === 'string' && lifecycle.profile_id
      ? { entryProfileId: lifecycle.profile_id }
      : {}),
    ...(typeof lifecycle.profile_hash === 'string' && lifecycle.profile_hash
      ? { entryProfileHash: lifecycle.profile_hash }
      : {}),
    ...(typeof lifecycle.profile_version === 'number' &&
    Number.isSafeInteger(lifecycle.profile_version) &&
    lifecycle.profile_version >= 0
      ? { entryProfileVersion: lifecycle.profile_version }
      : {}),
    ...(typeof lifecycle.execution_mode === 'string' && lifecycle.execution_mode
      ? { executionMode: lifecycle.execution_mode }
      : {}),
    ...(typeof lifecycle.entry_policy === 'string' && lifecycle.entry_policy
      ? { entryPolicy: lifecycle.entry_policy }
      : {}),
    ...(typeof lifecycle.source === 'string' && lifecycle.source
      ? { lifecycleSource: lifecycle.source }
      : {}),
    ...(lifecycle.structure_attribution
      ? {
          structureAttribution: normalizeStructureAttribution(
            lifecycle.structure_attribution,
          ),
        }
      : {}),
    ...(lifecycle.structure_policy_reference
      ? {
          structurePolicyReference: normalizeStructurePolicyReference(
            lifecycle.structure_policy_reference,
          ),
        }
      : {}),
  };
}

function normalizeStructureAttribution(
  source: RawStructureAttribution,
): StructureAttribution {
  return {
    ...(source.schema_version ? { schemaVersion: source.schema_version } : {}),
    ...(source.catalogue_id ? { catalogueId: source.catalogue_id } : {}),
    ...(source.detector_id ? { detectorId: source.detector_id } : {}),
    ...(source.detector_version
      ? { detectorVersion: source.detector_version }
      : {}),
    ...(source.variant_id ? { variantId: source.variant_id } : {}),
    ...(source.parameters_sha256
      ? { parametersSha256: source.parameters_sha256 }
      : {}),
    ...(source.parameters ? { parameters: source.parameters } : {}),
    ...(source.opportunity_cluster_id
      ? { opportunityClusterId: source.opportunity_cluster_id }
      : {}),
    ...(source.arm_role ? { armRole: source.arm_role } : {}),
    ...(source.context ? { context: source.context } : {}),
  };
}

function normalizeStructurePolicyReference(
  source: RawStructurePolicyReference,
): StructurePolicyReference {
  return {
    ...(source.policy_id ? { policyId: source.policy_id } : {}),
    ...(source.policy_version === undefined
      ? {}
      : { policyVersion: source.policy_version }),
    ...(source.policy_hash ? { policyHash: source.policy_hash } : {}),
    ...(source.profile_id ? { profileId: source.profile_id } : {}),
    ...(source.profile_version === undefined
      ? {}
      : { profileVersion: source.profile_version }),
  };
}

export type AutoTraderOutcome = {
  rowId: string;
  status: 'Open' | 'Partially closed' | 'Closed';
  decisionId: string;
  symbol: string;
  side: string;
  openedAt: number;
  /** Exact decision-stage signal timestamp; never inferred from first fill. */
  decisionAt?: number;
  closedAt?: number;
  /** Latest observed timestamp of the path-free extended excursion summary. */
  extendedObservedAtMs?: number;
  extendedMfeAtMs?: number;
  extendedMaeAtMs?: number;
  quantity: number;
  remainingQuantity?: number;
  signedQuantity: number;
  entryPrice: number;
  pnl: number;
  entryFees: number;
  totalFees?: number;
  estimatedExitFeeRate: number;
  estimatedExitSlippageBps: number;
  feesUsd?: number;
  netPnlUsd?: number;
  realizedNetReturnPercent?: number;
  realizedRMultiple?: number;
  realizedRSource?: string;
  independentReconciliation?: { status?: string; source?: string };
  todayRealizedUsd?: number;
  strategyInstanceId?: string;
  candidateId?: string;
  ledgerSource?: string;
  ledgerOrderType?: string;
  manuallyClosed?: boolean;
  ledgerTrade?: PositionTrade & { lifecycle?: LedgerLifecycleIdentity | null };
  provenance?: LedgerLifecycleProvenance | null;
  structureAttribution?: StructureAttribution;
  structurePolicyReference?: StructurePolicyReference;
  opportunityId?: string;
  episodeId?: string;
  tradeId?: string;
  entryProfileId?: string;
  entryProfileHash?: string;
  entryProfileVersion?: number;
  exitProfileId?: string;
  exitProfileVersion?: number;
  exitPolicyAsOfMs?: number;
  executionMode?: string;
  entryPolicy?: string;
  lifecycleSource?: string;
  exitParameterProvenance?: ExitParameterProvenance;
  currentPmBarrier?: PmProtectiveBarrier;
  operationalPosition?: OperationalPosition;
  selectedStopLossPercent?: number;
  selectedTakeProfitPercent?: number;
  selectedStopLossSource?: string;
  selectedTakeProfitSource?: string;
  selectedStopLossEvidenceSource?: string;
  selectedTakeProfitEvidenceSource?: string;
  fallbackStopLossPercent?: number;
  fallbackTakeProfitPercent?: number;
  currentEffectiveStopLossPercent?: number;
  currentEffectiveTakeProfitPercent?: number;
  currentThresholdCompatibility?: boolean;
  initialRiskEvidence?: InitialRiskEvidence;
  executablePricePathEvidence?: ExecutablePricePathEvidence;
  grossMfePercent?: number | null;
  grossMaePercent?: number | null;
  lifetimeExcursionEvidence?: LifetimeExcursionEvidence;
  extendedObservation?: ExtendedObservationEvidence;
  learningIngestion?: {
    status?: string;
    eventId?: string;
    missingReason?: string | null;
  };
  extendedMfePercent?: number | null;
  extendedMaePercent?: number | null;
  extendedGrossMfePercent?: number | null;
  extendedGrossMaePercent?: number | null;
  extendedExcursionEvidence?: {
    potential_missed_profit_percent?: number | null;
    additional_adverse_movement_percent?: number | null;
    avoided_loss_percent?: number | null;
    net_missing_reason?: string | null;
  };
  continuousPricePath?: ContinuousExcursionPath;
  extendedPathStatus?:
    | 'pending'
    | 'collecting'
    | 'complete'
    | 'interrupted'
    | 'unavailable';
  extendedPathMissingReasons?: string[];
  openPathAcquisitionProgress?: OpenPathAcquisitionProgress;
  marketRegime?: string;
  entryNotionalUsd?: number;
  feePercent?: number;
  pnlQuoteCurrency: string;
  quoteUsdRate?: number;
  strategy: string;
  direction: string;
  exitControlMode?: string;
  signalDirection?: string;
  strength: number | null;
  stopLossPercent?: number;
  takeProfitPercent?: number;
  stopLossActive?: boolean;
  takeProfitActive?: boolean;
  exitReason?: string;
  profitProtection?: {
    activationPercent?: number;
    givebackPercent?: number;
    minimumLockPercent?: number;
    peakReturnPercent?: number;
    exitReturnPercent?: number;
    triggered?: boolean;
  };
  postExitMissedReturnPercent?: number;
  postExitMissedPnlQuote?: number;
  postExitBestReturnPercent?: number;
  postExitWorstReturnPercent?: number;
  postExitObservedAt?: number;
  postExitHorizonMs?: number;
  explorationRisk?: {
    scale: number;
    sampleCount: number;
    weightedNetReturnPercent?: number;
    regimeScoped: boolean;
    direction?: string;
    marketRegime?: string;
  };
  entryStrategyDecision?: StrategyGateDecision;
  latestStrategyEvaluation?: StrategyGateDecision;
  carryDetails?: DatedCarryPosition;
  entryOrderType?: string;
  entryOrderTypes?: string[];
  entryOrderExpiresAt?: number;
  scout: boolean;
  source: 'scout' | 'exploratory' | 'strict' | 'paper-carry' | 'unknown';
  components: Record<string, number | null>;
};

/** Projects only explicit ledger lifecycle links; legacy rows stay unattributed. */
export function projectLedgerLifecycleIdentity<T extends AutoTraderOutcome>(
  row: T,
): T {
  if (row.status !== 'Closed') return row;
  const lifecycle = row.ledgerTrade?.lifecycle;
  const provenance = row.provenance;
  if (!lifecycle && !provenance) return row;
  if (
    !row.rowId.startsWith('ledger-trade:') &&
    !row.rowId.startsWith('ledger-summary:')
  )
    return row;
  const structureAttribution =
    lifecycle?.structure_attribution ?? provenance?.structureAttribution;
  const structurePolicyReference =
    lifecycle?.structure_policy_reference ??
    provenance?.structurePolicyReference;
  const opportunityId = lifecycle?.opportunity_id ?? provenance?.opportunityId;
  const episodeId = lifecycle?.episode_id ?? provenance?.episodeId;
  const tradeId = lifecycle?.trade_id ?? provenance?.tradeId;
  const profileId = lifecycle?.profile_id ?? provenance?.profileId;
  const profileHash = lifecycle?.profile_hash ?? provenance?.profileHash;
  const profileVersion =
    lifecycle?.profile_version ?? provenance?.profileVersion;
  const executionMode = lifecycle?.execution_mode ?? provenance?.executionMode;
  const entryPolicy = lifecycle?.entry_policy ?? provenance?.entryPolicy;
  const lifecycleSource = lifecycle?.source ?? provenance?.source;
  return {
    ...row,
    ...(typeof opportunityId === 'string' && opportunityId
      ? { opportunityId }
      : {}),
    ...(typeof episodeId === 'string' && episodeId ? { episodeId } : {}),
    ...(typeof tradeId === 'string' && tradeId ? { tradeId } : {}),
    ...(typeof profileId === 'string' && profileId
      ? { entryProfileId: profileId }
      : {}),
    ...(typeof profileHash === 'string' && profileHash
      ? { entryProfileHash: profileHash }
      : {}),
    ...(typeof profileVersion === 'number' &&
    Number.isSafeInteger(profileVersion) &&
    profileVersion >= 0
      ? { entryProfileVersion: profileVersion }
      : {}),
    ...(typeof executionMode === 'string' && executionMode
      ? { executionMode }
      : {}),
    ...(typeof entryPolicy === 'string' && entryPolicy ? { entryPolicy } : {}),
    ...(typeof lifecycleSource === 'string' && lifecycleSource
      ? { lifecycleSource }
      : {}),
    ...(row.source === 'unknown' &&
    (provenance?.entryPolicy === 'strict' ||
      provenance?.entryPolicy === 'exploratory')
      ? { source: provenance.entryPolicy }
      : {}),
    ...(structureAttribution
      ? {
          structureAttribution:
            normalizeStructureAttribution(structureAttribution),
        }
      : {}),
    ...(structurePolicyReference
      ? {
          structurePolicyReference: normalizeStructurePolicyReference(
            structurePolicyReference,
          ),
        }
      : {}),
  };
}

export function applyInstanceTodayPnl(
  rows: AutoTraderOutcome[],
  totals: Record<string, number | null>,
  usdRates: Record<string, number>,
): AutoTraderOutcome[] {
  const usdRateFor = (currency: string): number | undefined => {
    if (currency === 'USD') return 1;
    const reportedRate = usdRates[currency];
    if (typeof reportedRate === 'number' && Number.isFinite(reportedRate))
      return reportedRate;
    // Match AutoTrader's configured default quote rates when the market FX
    // endpoint omits these stablecoins. Other missing currencies stay unknown.
    return currency === 'USDT' || currency === 'USDC' ? 1 : undefined;
  };
  const individualFeesUsd = (row: AutoTraderOutcome) => {
    const trade = row.ledgerTrade;
    const fee = trade?.fee;
    if (typeof fee !== 'number' || !Number.isFinite(fee)) return undefined;
    const currency =
      trade?.fee_currency || row.pnlQuoteCurrency || quoteCurrency(row.symbol);
    const rate = usdRateFor(currency);
    return typeof rate === 'number' && Number.isFinite(rate)
      ? Math.abs(fee) * rate
      : undefined;
  };
  const ledgerFeesByTrade = new Map<string, number>();
  for (const fill of rows) {
    if (!fill.rowId.startsWith('ledger-trade:') || !fill.ledgerTrade) continue;
    const fee = fill.ledgerTrade.fee;
    if (typeof fee !== 'number' || !Number.isFinite(fee)) continue;
    const key = `${fill.decisionId}:${fill.symbol}`;
    ledgerFeesByTrade.set(
      key,
      (ledgerFeesByTrade.get(key) ?? 0) + Math.abs(fee),
    );
  }
  return rows.map((row) => {
    if (row.rowId.startsWith('ledger-trade:'))
      return { ...row, feesUsd: individualFeesUsd(row) };
    const todayTotal = totals[row.decisionId];
    const quote = row.pnlQuoteCurrency || quoteCurrency(row.symbol);
    const rate = usdRateFor(quote);
    const totalNetUsd =
      typeof row.netPnlUsd === 'number' && Number.isFinite(row.netPnlUsd)
        ? row.netPnlUsd
        : typeof row.pnl === 'number' &&
            Number.isFinite(row.pnl) &&
            typeof rate === 'number' &&
            Number.isFinite(rate)
          ? row.pnl * rate
          : undefined;
    const feeQuote =
      row.totalFees ??
      (row.rowId.startsWith('ledger-summary:')
        ? ledgerFeesByTrade.get(`${row.decisionId}:${row.symbol}`)
        : undefined);
    const feeRate = usdRateFor(quote);
    const feesUsd =
      typeof feeQuote === 'number' &&
      Number.isFinite(feeQuote) &&
      typeof feeRate === 'number' &&
      Number.isFinite(feeRate)
        ? feeQuote * feeRate
        : row.feesUsd;
    return {
      ...row,
      netPnlUsd: totalNetUsd,
      totalFees: feeQuote,
      feesUsd,
      todayRealizedUsd: todayTotal ?? undefined,
    };
  });
}

export function strategyInstanceForClose(
  rows: Array<Pick<AutoTraderOutcome, 'symbol' | 'status' | 'decisionId'>>,
  symbol: string,
): string | undefined {
  const openInstances = rows.filter(
    (row) => row.symbol === symbol && row.status === 'Open',
  );
  return openInstances.length === 1 ? openInstances[0].decisionId : undefined;
}

type AuditRecord = {
  decision_id?: string;
  stage?: string;
  status?: string;
  symbol?: string;
  timestamp?: number;
  side?: string;
  direction?: string;
  strategy?: string;
  market_regime?: string;
  exit_order_type?: string;
  reason?: string;
  effective_stop_loss_percent?: number;
  effective_take_profit_percent?: number;
  initial_risk_evidence_status?: string | null;
  price_path_evidence?: RawPricePathEvidence;
  pre_exit_price_path_evidence?: RawPricePathEvidence;
  net_return_percent?: number;
  realized_r_evidence?: {
    net_realized_r_multiple?: number | null;
  };
  independent_reconciliation?: {
    status?: string | null;
    source?: string | null;
  } | null;
  exit_rule_trace?: {
    reason?: string;
    profit_protection?: {
      activation_percent?: number;
      giveback_percent?: number;
      minimum_lock_percent?: number;
      peak_return_percent?: number | null;
      triggered?: boolean;
    };
  };
  barrier_order_id?: string;
  exit_fills?: Array<{ parent_order_id?: string }>;
  filled_quantity?: number;
  average_price?: number;
  exit_filled_quantity?: number;
  realized_pnl?: number;
  fees?: number;
  entry_fees_paid?: number;
  exit_fees?: number;
  entry_context?: {
    quantity?: number;
    average_price?: number;
    fees?: number;
    initial_entry_notional?: number;
    total_entry_fees_paid?: number;
    total_fees_paid?: number;
  };
  post_exit_observation?: {
    observation_status?: string;
    coverage_status?: string;
    missing_reasons?: string[];
    price_path_evidence?: RawPricePathEvidence;
    missed_return_percent?: number;
    missed_pnl_quote?: number;
    best_post_exit_return_percent?: number;
    worst_post_exit_return_percent?: number;
    observed_at_ms?: number;
    horizon_ms?: number;
  };
  exploration_risk?: {
    scale?: number;
    sample_count?: number;
    weighted_net_return_percent?: number | null;
    regime_scoped?: boolean;
  };
  strength?: number;
  score?: number;
  scout?: boolean;
  exploratory?: boolean | null;
  signal_components?: Record<string, number | null>;
  strategy_decision?: StrategyGateDecision;
  signal_timestamp?: number;
  entry_gate?: {
    checks?: Record<string, boolean>;
    observed?: { strength?: number; score?: number };
    thresholds?: { strength_floor?: number };
    rejection_reasons?: string[];
  };
};
function meaningfulRowText(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.trim().length > 0 &&
    value.trim() !== '—' &&
    value.trim().toLowerCase() !== 'unattributed'
  );
}

/** Fill explicit ledger placeholders from the exact decision's audits. */
export function reconcileClosedOutcomeAuditFields(
  row: AutoTraderOutcome,
  entryAudit?: AuditRecord,
  latestExit?: AuditRecord,
): AutoTraderOutcome {
  const auditedDirection = meaningfulRowText(entryAudit?.direction)
    ? entryAudit.direction
    : meaningfulRowText(entryAudit?.strategy_decision?.direction)
      ? entryAudit.strategy_decision.direction
      : undefined;
  const auditedSide = meaningfulRowText(entryAudit?.side)
    ? entryAudit.side
    : undefined;
  const directionFromSide = (side?: string) => {
    switch (side?.trim().toLowerCase()) {
      case 'buy':
      case 'long':
        return 'bullish';
      case 'sell':
      case 'short':
        return 'bearish';
      default:
        return undefined;
    }
  };
  const sideFromDirection = (direction?: string) => {
    switch (direction?.trim().toLowerCase()) {
      case 'bullish':
      case 'long':
        return 'buy';
      case 'bearish':
      case 'short':
        return 'sell';
      default:
        return undefined;
    }
  };
  const strategy = meaningfulRowText(row.strategy)
    ? row.strategy
    : meaningfulRowText(entryAudit?.strategy)
      ? entryAudit.strategy
      : meaningfulRowText(entryAudit?.strategy_decision?.strategy)
        ? entryAudit.strategy_decision.strategy
        : undefined;
  const side = meaningfulRowText(row.side)
    ? row.side
    : (auditedSide ?? sideFromDirection(auditedDirection ?? row.direction));
  const direction = meaningfulRowText(row.direction)
    ? row.direction
    : (auditedDirection ?? directionFromSide(side));
  const exitReason = meaningfulRowText(row.exitReason)
    ? row.exitReason
    : meaningfulRowText(latestExit?.reason)
      ? latestExit.reason
      : meaningfulRowText(latestExit?.exit_rule_trace?.reason)
        ? latestExit.exit_rule_trace.reason
        : undefined;
  return {
    ...row,
    ...(strategy ? { strategy } : {}),
    ...(side ? { side } : {}),
    ...(direction ? { direction } : {}),
    ...(exitReason ? { exitReason } : {}),
  };
}

function explorationRiskFromAudit(
  entry?: AuditRecord,
): AutoTraderOutcome['explorationRisk'] {
  const risk = entry?.exploration_risk;
  if (
    entry?.exploratory !== true ||
    typeof risk?.scale !== 'number' ||
    !Number.isFinite(risk.scale)
  )
    return undefined;
  return {
    scale: risk.scale,
    sampleCount: risk.sample_count ?? 0,
    weightedNetReturnPercent: risk.weighted_net_return_percent ?? undefined,
    regimeScoped: risk.regime_scoped ?? false,
    direction: entry.direction,
    marketRegime: entry.market_regime,
  };
}

function initialRiskFromAudit(audit?: AuditRecord): InitialRiskEvidence {
  const pathEvidence =
    audit?.price_path_evidence ?? audit?.pre_exit_price_path_evidence;
  return projectInitialRiskEvidence(
    pathEvidence?.initial_risk_reference,
    audit?.initial_risk_evidence_status ??
      pathEvidence?.initial_risk_evidence_status,
    'exit_audit.price_path_evidence.initial_risk_reference',
  );
}

function initialRiskFromClosedRow(
  row: RawClosedLedgerRow,
  audit?: AuditRecord,
): InitialRiskEvidence {
  const authoritative = initialRiskFromAudit(audit);
  if (authoritative.eligibleForRMultiple && authoritative.quoteAmount != null) {
    return authoritative;
  }
  const quoteAmount = finiteAuditNumber(row.entryRiskQuoteAmount);
  if (quoteAmount == null || quoteAmount <= 0) return authoritative;
  return {
    eligibilityStatus: 'derived_from_entry_order_stop',
    referenceStatus: 'derived',
    eligibleForRMultiple: false,
    quoteCurrency: row.pnlQuoteCurrency,
    quoteAmount,
    source: row.entryRiskSource ?? 'entry_order_effective_stop',
  };
}

export function executablePathFromAudit(
  audit?: AuditRecord,
): ExecutablePricePathEvidence | undefined {
  const evidence =
    audit?.price_path_evidence ?? audit?.pre_exit_price_path_evidence;
  if (!evidence) return undefined;
  return {
    complete: evidence.complete,
    grossExecutableMfePercent: finiteAuditNumber(
      evidence.gross_executable_mfe_percent,
    ),
    grossExecutableMaePercent: finiteAuditNumber(
      evidence.gross_executable_mae_percent,
    ),
    netExecutableMfePercent: finiteAuditNumber(
      evidence.net_executable_mfe_percent,
    ),
    netExecutableMaePercent: finiteAuditNumber(
      evidence.net_executable_mae_percent,
    ),
    feeAdjustedMfeMaeStatus:
      typeof evidence.fee_adjusted_mfe_mae_status === 'string'
        ? evidence.fee_adjusted_mfe_mae_status
        : undefined,
    retainedSampleCount: finiteAuditNumber(evidence.retained_sample_count),
    totalSampleCount: finiteAuditNumber(evidence.total_sample_count),
    freshSampleCount: finiteAuditNumber(evidence.source_fresh_sample_count),
    missingCoverage: evidence.missing_coverage?.filter(
      (reason): reason is string => typeof reason === 'string',
    ),
    thresholdCrossingEvidenceStatus:
      typeof evidence.threshold_crossing_evidence_status === 'string'
        ? evidence.threshold_crossing_evidence_status
        : undefined,
    thresholdCrossings: projectExecutableThresholdCrossings(
      evidence.threshold_crossings,
    ),
  };
}

export function projectExtendedPathStatus(
  observation?: Partial<NonNullable<AuditRecord['post_exit_observation']>> & {
    status?: string;
    sampleCount?: number;
    missingReasons?: string[];
  },
): {
  status: NonNullable<AutoTraderOutcome['extendedPathStatus']>;
  missingReasons: string[];
} {
  const rawStatus =
    observation?.status ??
    observation?.observation_status ??
    observation?.coverage_status;
  const accepted = [
    'pending',
    'collecting',
    'complete',
    'interrupted',
    'unavailable',
  ] as const;
  const status = accepted.find((candidate) => candidate === rawStatus);
  const evidence = observation?.price_path_evidence;
  const resolvedStatus =
    status ??
    (evidence?.complete === true
      ? 'complete'
      : evidence
        ? 'interrupted'
        : 'unavailable');
  const reasons = [
    ...(('missingReasons' in (observation ?? {})
      ? observation?.missingReasons
      : []) ?? []),
    ...(('missing_reasons' in (observation ?? {})
      ? observation?.missing_reasons
      : []) ?? []),
    ...(evidence?.missing_coverage ?? []),
  ].filter((reason): reason is string => typeof reason === 'string');
  if (!observation && resolvedStatus === 'unavailable')
    reasons.push('post_exit_observation_not_present_in_activity_response');
  return {
    status: resolvedStatus,
    missingReasons: [...new Set(reasons)],
  };
}

export function projectClosedExcursionEvidence(
  row: RawClosedLedgerRow,
  exitAudit?: AuditRecord,
  postExitObservation?: AuditRecord['post_exit_observation'],
): AutoTraderOutcome {
  const hasCanonicalSummary =
    row.grossMfePercent !== undefined ||
    row.grossMaePercent !== undefined ||
    row.lifetimeExcursionEvidence !== undefined;
  const lifetime = row.lifetimeExcursionEvidence;
  const hasHistoricalCandleSummary =
    lifetime?.source === 'okx_historical_candles';
  const auditFallback =
    !hasCanonicalSummary && !row.executablePricePathEvidence
      ? executablePathFromAudit(exitAudit)
      : undefined;
  const executablePricePathEvidence: ExecutablePricePathEvidence | undefined =
    hasCanonicalSummary && !hasHistoricalCandleSummary
      ? {
          source: 'persisted_canonical_summary',
          sourceStatus:
            lifetime?.complete === true
              ? 'complete'
              : (lifetime?.missing_reasons?.[0] ?? 'incomplete'),
          complete: lifetime?.complete,
          grossExecutableMfePercent: finiteAuditNumber(
            row.grossMfePercent ?? lifetime?.gross_mfe_percent,
          ),
          grossExecutableMaePercent: finiteAuditNumber(
            row.grossMaePercent ?? lifetime?.gross_mae_percent,
          ),
          netExecutableMfePercent: finiteAuditNumber(lifetime?.net_mfe_percent),
          netExecutableMaePercent: finiteAuditNumber(lifetime?.net_mae_percent),
          feeAdjustedMfeMaeStatus:
            typeof lifetime?.net_excursion_status === 'string'
              ? lifetime.net_excursion_status
              : undefined,
          retainedSampleCount: finiteAuditNumber(lifetime?.event_sample_count),
          missingCoverage: lifetime?.missing_reasons?.filter(
            (reason): reason is string => typeof reason === 'string',
          ),
        }
      : row.executablePricePathEvidence
        ? {
            ...row.executablePricePathEvidence,
            source:
              row.executablePricePathEvidence.source ?? 'exit_audit_fallback',
            sourceStatus:
              row.executablePricePathEvidence.sourceStatus ??
              'canonical_lifetime_summary_unavailable',
          }
        : auditFallback
          ? {
              ...auditFallback,
              source: 'exit_audit_fallback',
              sourceStatus: 'canonical_lifetime_summary_unavailable',
            }
          : undefined;
  const postExit = postExitObservation ?? exitAudit?.post_exit_observation;
  const extendedPath = projectExtendedPathStatus(
    row.extendedObservation ?? postExit,
  );
  return {
    ...row,
    extendedMfePercent: finiteAuditNumber(row.extendedMfePercent),
    extendedMaePercent: finiteAuditNumber(row.extendedMaePercent),
    extendedGrossMfePercent: finiteAuditNumber(row.extendedGrossMfePercent),
    extendedGrossMaePercent: finiteAuditNumber(row.extendedGrossMaePercent),
    realizedNetReturnPercent:
      typeof exitAudit?.net_return_percent === 'number' &&
      Number.isFinite(exitAudit.net_return_percent)
        ? exitAudit.net_return_percent
        : undefined,
    realizedRMultiple:
      typeof exitAudit?.realized_r_evidence?.net_realized_r_multiple ===
        'number' &&
      Number.isFinite(exitAudit.realized_r_evidence.net_realized_r_multiple)
        ? exitAudit.realized_r_evidence.net_realized_r_multiple
        : finiteAuditNumber(row.realizedRMultiple),
    realizedRSource:
      typeof row.realizedREvidence?.source === 'string'
        ? row.realizedREvidence.source
        : undefined,
    independentReconciliation: exitAudit?.independent_reconciliation
      ? {
          status: exitAudit.independent_reconciliation.status ?? undefined,
          source: exitAudit.independent_reconciliation.source ?? undefined,
        }
      : undefined,
    executablePricePathEvidence,
    lifetimeExcursionEvidence: hasCanonicalSummary
      ? {
          complete: lifetime?.complete,
          source: lifetime?.source ?? 'persisted_canonical_summary',
          measurement: lifetime?.measurement,
          sampleCount: finiteAuditNumber(lifetime?.event_sample_count),
          maximumGapMs: finiteAuditNumber(lifetime?.event_maximum_gap_ms),
          grossMfeAtMs: finiteAuditNumber(lifetime?.gross_mfe_at_ms),
          grossMaeAtMs: finiteAuditNumber(lifetime?.gross_mae_at_ms),
          eventMetricsComplete: lifetime?.event_metrics_complete,
          netStatus:
            typeof lifetime?.net_excursion_status === 'string'
              ? lifetime.net_excursion_status
              : undefined,
          thresholdCrossings: projectExecutableThresholdCrossings(
            lifetime?.threshold_crossings,
          ),
          missingReasons: lifetime?.missing_reasons?.filter(
            (reason): reason is string => typeof reason === 'string',
          ),
        }
      : undefined,
    extendedObservation: row.extendedObservation
      ? {
          status: extendedPath.status,
          source: row.extendedObservation.source,
          referenceBasis: row.extendedObservation.referenceBasis,
          sampleCount: finiteAuditNumber(row.extendedObservation.sampleCount),
          elapsedMs: finiteAuditNumber(row.extendedObservation.elapsedMs),
          targetHorizonMs: finiteAuditNumber(
            row.extendedObservation.targetHorizonMs,
          ),
          progressPercent: finiteAuditNumber(
            row.extendedObservation.progressPercent,
          ),
          complete: row.extendedObservation.complete,
          missingReasons: extendedPath.missingReasons,
          netStatus: row.extendedObservation.netStatus,
          netMissingReason: row.extendedObservation.netMissingReason,
        }
      : undefined,
    extendedPathStatus: extendedPath.status,
    extendedPathMissingReasons: extendedPath.missingReasons,
  };
}

export function projectOpenPathAcquisitionProgress(
  progress?: RawOpenPathProgress,
): OpenPathAcquisitionProgress | undefined {
  if (!progress) return undefined;
  const event = progress.lifetime_excursion_evidence;
  return {
    coverageStatus: progress.coverage_status,
    historyComplete: progress.history_complete,
    totalSampleCount: finiteAuditNumber(progress.total_sample_count),
    acquisitionClassification: progress.acquisition_classification,
    storageIdentityStatus: progress.storage_identity_status,
    storageTradeId: progress.storage_trade_id,
    durableReadAtMs: finiteAuditNumber(progress.durable_read_at_ms),
    missingReasons: progress.missing_reasons?.filter(
      (reason): reason is string => typeof reason === 'string',
    ),
    lifetimeEventSampleCount: finiteAuditNumber(event?.event_sample_count),
    lifetimeEventMaximumGapMs: finiteAuditNumber(event?.event_maximum_gap_ms),
    lifetimeEventComplete:
      typeof event?.complete === 'boolean' ? event.complete : undefined,
    lifetimeEventMfePercent: finiteAuditNumber(event?.gross_mfe_percent),
    lifetimeEventMaePercent: finiteAuditNumber(event?.gross_mae_percent),
    replayEligibilityStatus: progress.replay_eligibility?.status,
    replayEligibilityReason: progress.replay_eligibility?.reason,
  };
}

function executablePathFromOpenProgress(
  progress?: RawOpenPathProgress,
): ExecutablePricePathEvidence | undefined {
  if (!progress) return undefined;
  return {
    complete: progress.history_complete,
    totalSampleCount: finiteAuditNumber(progress.total_sample_count),
    grossExecutableMfePercent: finiteAuditNumber(
      progress.lifetime_excursion_evidence?.gross_mfe_percent,
    ),
    grossExecutableMaePercent: finiteAuditNumber(
      progress.lifetime_excursion_evidence?.gross_mae_percent,
    ),
    missingCoverage: progress.missing_reasons?.filter(
      (reason): reason is string => typeof reason === 'string',
    ),
  };
}

export function projectExecutableThresholdCrossings(
  value: unknown,
): ExecutableThresholdCrossing[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item): ExecutableThresholdCrossing[] => {
    if (item === null || typeof item !== 'object' || Array.isArray(item))
      return [];
    const crossing = item as Record<string, unknown>;
    const thresholdType =
      typeof crossing.threshold_type === 'string'
        ? crossing.threshold_type
        : undefined;
    const timestampMs = finiteAuditNumber(crossing.timestamp_ms);
    if (!thresholdType || timestampMs === undefined) return [];
    return [
      {
        thresholdType,
        thresholdSource:
          typeof crossing.threshold_source === 'string'
            ? crossing.threshold_source
            : undefined,
        thresholdPercent: finiteAuditNumber(crossing.threshold_percent),
        observedNetReturnPercent: finiteAuditNumber(
          crossing.observed_net_return_percent,
        ),
        thresholdComparator:
          typeof crossing.threshold_comparator === 'string'
            ? crossing.threshold_comparator
            : undefined,
        timestampMs,
        positionPathEpoch:
          typeof crossing.position_path_epoch === 'string'
            ? crossing.position_path_epoch
            : undefined,
        quoteSide:
          typeof crossing.quote_side === 'string'
            ? crossing.quote_side
            : undefined,
        closeMark: finiteAuditNumber(crossing.close_mark),
        quoteSourceSystem:
          typeof crossing.quote_source_system === 'string'
            ? crossing.quote_source_system
            : undefined,
        quoteSourceEpoch:
          typeof crossing.quote_source_epoch === 'string'
            ? crossing.quote_source_epoch
            : undefined,
        quoteSourceCursor: finiteAuditNumber(crossing.quote_source_cursor),
        quoteSourceRecordId:
          typeof crossing.quote_source_record_id === 'string'
            ? crossing.quote_source_record_id
            : undefined,
        feeRate: finiteAuditNumber(crossing.fee_rate),
        feeRateAttribution:
          typeof crossing.fee_rate_attribution === 'string'
            ? crossing.fee_rate_attribution
            : undefined,
        crossingEvidenceStatus:
          typeof crossing.crossing_evidence_status === 'string'
            ? crossing.crossing_evidence_status
            : undefined,
      },
    ];
  });
}

function finiteAuditNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value)
    ? value
    : undefined;
}
type StrategyGateDecision = {
  strategy?: string;
  symbol?: string;
  direction?: string;
  strategy_parameters?: Record<string, number | null>;
  btc_close?: number | null;
  btc_sma?: number | null;
  btc_window_days?: number | null;
  btc_gate_required?: boolean;
  btc_gate_passed?: boolean | null;
  trend_return_windows?: Array<{
    days: number;
    reference_close: number;
    return_percent: number;
  }> | null;
  observed_close?: number | null;
  cross_sectional_metric_value?: number | null;
  cross_sectional_threshold?: number | null;
  strategy_order_size_multiplier?: number | null;
  primary_rule?: string;
  primary_level?: number | null;
  primary_metric_value?: number | null;
  primary_metric_unit?: string | null;
  primary_distance_percent?: number | null;
  primary_distance_unit?: string | null;
  primary_passed?: boolean;
  secondary_rule?: string | null;
  secondary_level?: number | null;
  secondary_distance_percent?: number | null;
  secondary_passed?: boolean | null;
};

const ENTRY_THRESHOLD_PARAMETER_KEYS = [
  'minimum_momentum',
  'minimum_flow_imbalance',
  'minimum_book_imbalance',
  'minimum_vwap_dislocation_bps',
  'minimum_absorption_pressure',
] as const;

function entryThresholdRegime(regime?: string): string | undefined {
  const normalized = regime?.toLowerCase();
  if (
    normalized === 'trend' ||
    normalized === 'trending' ||
    normalized?.startsWith('btc-above-sma') ||
    normalized?.startsWith('btc-below-sma')
  )
    return 'trend';
  if (normalized === 'range' || normalized === 'ranging') return 'range';
  if (normalized === 'volatile' || normalized === 'volatility')
    return 'volatile';
  return undefined;
}

function componentsWithEffectiveEntryThresholds(
  entry?: AuditRecord,
): Record<string, number | null> {
  const components = { ...(entry?.signal_components ?? {}) };
  const parameters = entry?.strategy_decision?.strategy_parameters;
  const regime = entryThresholdRegime(entry?.market_regime);
  for (const key of ENTRY_THRESHOLD_PARAMETER_KEYS) {
    const regimeValue = regime ? parameters?.[`${key}_${regime}`] : undefined;
    const value =
      typeof regimeValue === 'number' && Number.isFinite(regimeValue)
        ? regimeValue
        : parameters?.[key];
    if (typeof value === 'number' && Number.isFinite(value))
      components[`${key}_floor`] = value;
  }
  return components;
}

export type StrictEntryGateSummary = {
  symbol: string;
  direction: string;
  strength: number;
  floor: number;
  gap: number;
  score?: number;
  observedAt: number;
  strictWalkForwardPassed?: boolean;
  rejectionReasons: string[];
};
type DecisionParametersResponse = {
  thresholds?: Array<{ section?: string; name?: string; value?: number }>;
  strategy_profiles?: Array<{
    strategy?: string;
    symbol?: string;
    parameters?: Array<{ key?: string; default_value?: number }>;
  }>;
};
export type OperationalPosition = Position & {
  trade_id?: string | null;
  position_identity?: string | null;
  canonical_trade_ids?: string[];
  quote_currency?: string | null;
  entry_value_quote?: number | null;
  entry_value_usd?: number | null;
  quote_fx_rate?: number | null;
  quote_fx_updated_at_ms?: number | null;
  quote_fx_source_record_id?: string | null;
  executable_close_side?: string | null;
  executable_mark?: number | null;
  observed_mark_price?: number | null;
  executable_bid?: number | null;
  executable_ask?: number | null;
  mark_age_ms?: number | null;
  mark_source_system?: string | null;
  mark_source_epoch?: string | null;
  mark_source_cursor?: number | null;
  mark_source_record_id?: string | null;
  mark_updated_at_ms?: number | null;
  gross_unrealized_quote?: number | null;
  net_unrealized_quote?: number | null;
  net_unrealized_usd?: number | null;
  net_pnl_cost_scope?: string;
  entry_fees_quote?: number | null;
  estimated_exit_fee_rate?: number | null;
  projected_exit_fee_rate?: number | null;
  fee_schedule_status?: string;
  exit_fee_schedule_id?: string | null;
  exit_fee_schedule_version?: string | null;
  exit_fee_schedule_ledger_epoch?: string | null;
  exit_fee_schedule_ledger_high_water_cursor?: number | null;
  exit_fee_schedule_source_epoch?: string | null;
  exit_fee_schedule_source_cursor?: number | null;
  exit_fee_schedule_source_record_id?: string | null;
  exit_fee_schedule_source_timestamp_ms?: number | null;
  known_fee_fills?: number;
  unknown_fee_fills?: number;
  signed_exposure_quote?: number | null;
  gross_exposure_quote?: number | null;
  signed_exposure_usd?: number | null;
  gross_exposure_usd?: number | null;
  breakeven_price?: number | null;
  net_edge_vs_breakeven_quote?: number | null;
  net_edge_vs_breakeven_percent?: number | null;
  protection_markers?: Array<{
    barrier_id?: string | null;
    order_kind?: string | null;
    status?: string | null;
    trigger_price?: number | null;
    projected_net_return_percent?: number | null;
  }>;
  valuation_status?: string;
  valuation_reasons?: string[];
  protection_status?: string;
  protection_exception?: boolean | null;
  protection_orders?: Array<
    PmProtectiveBarrier & {
      order_kind?: string | null;
      error?: string | null;
    }
  >;
};
export type OperationalPositionsSummary = {
  capturedAtMs?: number;
  stale?: boolean;
  grossExposureUsd?: number | null;
  netUnrealizedUsd?: number | null;
  protectionExceptionCount?: number | null;
  valuationStatus?: string;
  valuationReasons?: string[];
  error?: string;
};
export type PositionsResponse = {
  schema_version?: number;
  positions?: OperationalPosition[];
  trade_positions?: OperationalPosition[];
  trade_count?: number;
  captured_at_ms?: number;
  gross_exposure_usd?: number | null;
  net_unrealized_usd?: number | null;
  protection_exception_count?: number | null;
  aggregate_valuation_status?: string;
  aggregate_valuation_reasons?: string[];
};

const OPERATIONAL_MARK_RETRY_DELAY_MS = 1_100;

function hasActiveMarkGap(snapshot: PositionsResponse): boolean {
  return (snapshot.positions ?? []).some(
    (position) =>
      Math.abs(position.quantity) > 1e-12 &&
      (!Number.isFinite(position.executable_mark) ||
        (position.executable_mark ?? 0) <= 0),
  );
}

function activeMarkCount(snapshot: PositionsResponse): number {
  return (snapshot.positions ?? []).filter(
    (position) =>
      Math.abs(position.quantity) > 1e-12 &&
      Number.isFinite(position.executable_mark) &&
      (position.executable_mark ?? 0) > 0,
  ).length;
}

/** Re-read PM once when a quote fell just outside its strict freshness window. */
export async function retryIncompleteOperationalMarkSnapshot(
  fetchSnapshot: () => Promise<PositionsResponse | undefined>,
  wait: (milliseconds: number) => Promise<void> = (milliseconds) =>
    new Promise((resolve) => setTimeout(resolve, milliseconds)),
): Promise<PositionsResponse | undefined> {
  const first = await fetchSnapshot();
  if (!first || !hasActiveMarkGap(first)) return first;

  await wait(OPERATIONAL_MARK_RETRY_DELAY_MS);
  const retry = await fetchSnapshot();
  if (!retry) return first;
  const firstMarks = activeMarkCount(first);
  const retryMarks = activeMarkCount(retry);
  if (retryMarks > firstMarks) return retry;
  if (
    retryMarks === firstMarks &&
    Number.isFinite(retry.captured_at_ms) &&
    (!Number.isFinite(first.captured_at_ms) ||
      (retry.captured_at_ms ?? 0) >= (first.captured_at_ms ?? 0))
  ) {
    return retry;
  }
  return first;
}

/** Join an operational PM row only through one unambiguous canonical trade ID. */
export function operationalPositionForTrade(
  positions: readonly OperationalPosition[],
  tradeId: string | undefined,
  tradeIdOccurrenceCount = 1,
): OperationalPosition | undefined {
  if (!tradeId || tradeIdOccurrenceCount !== 1) return undefined;
  const matches = positions.filter(
    (position) =>
      Array.isArray(position.canonical_trade_ids) &&
      position.canonical_trade_ids.length === 1 &&
      position.canonical_trade_ids[0] === tradeId,
  );
  return matches.length === 1 ? matches[0] : undefined;
}

/** Prefer a trade-scoped row; fall back only to an unambiguous exact-ID aggregate. */
export function operationalPositionForTradeFromSnapshots(
  tradePositions: readonly OperationalPosition[],
  aggregatePositions: readonly OperationalPosition[],
  tradeId: string | undefined,
  tradeIdOccurrenceCount = 1,
): OperationalPosition | undefined {
  const tradePosition = operationalPositionForTrade(
    tradePositions,
    tradeId,
    tradeIdOccurrenceCount,
  );
  const aggregatePosition = operationalPositionForTrade(
    aggregatePositions,
    tradeId,
    tradeIdOccurrenceCount,
  );
  if (!tradePosition) return aggregatePosition;

  // A symbol aggregate is safe here only when it contains this one exact
  // trade. It can fill a transiently missing mark from the scoped projection.
  const tradeMark = tradePosition.executable_mark;
  const aggregateMark = aggregatePosition?.executable_mark;
  if (
    aggregatePosition !== undefined &&
    (typeof tradeMark !== 'number' ||
      !Number.isFinite(tradeMark) ||
      tradeMark <= 0) &&
    typeof aggregateMark === 'number' &&
    Number.isFinite(aggregateMark) &&
    aggregateMark > 0
  ) {
    return aggregatePosition;
  }
  return tradePosition;
}
type TradesResponse = {
  trades?: PositionTrade[];
  total?: number;
  next_offset?: number | null;
  has_older?: boolean;
};
type UsdRatesResponse = { rates?: Record<string, number> };

function latestAutoTradeId(snapshot?: PositionUiSnapshot): string | undefined {
  const trades = snapshot?.auto_trades?.trades;
  return trades?.length ? trades[trades.length - 1]?.id : undefined;
}
type LedgerHistoryCache = {
  dayStart?: number;
  trades?: PositionTrade[];
  recentTrades?: PositionTrade[];
  todayTradeOffset?: number;
  todayLoadedOffset?: number;
  olderTradeOffset?: number;
  olderHistoryExhausted?: boolean;
};
type StrategyLearning = {
  strategy: string;
  learning_multiplier: number;
  learning_feedback_multiplier?: number;
  learning_samples: number;
  positive_rate?: number | null;
  realized_pnl?: number;
};
export type LearningSummary = {
  strategy: string;
  learning_samples: number;
  positive_rate?: number;
  average_net_return_percent?: number;
  scout_outcome_samples?: number;
  scout_positive_rate?: number;
  scout_average_net_return_percent?: number;
  active_profile_trade_samples?: number;
  active_profile_trade_positive_rate?: number | null;
  active_profile_average_net_return_percent?: number | null;
  other_profile_trade_samples?: number;
  other_profile_trade_positive_rate?: number | null;
  other_profile_average_net_return_percent?: number | null;
  paired_scout_samples?: number;
  paired_scout_positive_rate?: number;
  average_paired_scout_lift_percent?: number;
  effective_size_multiplier?: number;
  feedback_multiplier?: number;
};
export type LearningSummaryStatus = 'available' | 'empty' | 'unavailable';

export function parseLearningSummary(payload: unknown): {
  rows: LearningSummary[];
  status: LearningSummaryStatus;
} {
  if (
    typeof payload !== 'object' ||
    payload === null ||
    Array.isArray(payload)
  ) {
    return { rows: [], status: 'unavailable' };
  }
  const response = payload as { status?: unknown; summaries?: unknown };
  if (
    !Array.isArray(response.summaries) ||
    response.summaries.some(
      (row) =>
        typeof row !== 'object' ||
        row === null ||
        typeof row.strategy !== 'string',
    )
  ) {
    return { rows: [], status: 'unavailable' };
  }
  const rows = response.summaries as LearningSummary[];
  if (response.status === 'unavailable')
    return { rows: [], status: 'unavailable' };
  if (response.status === 'empty' && rows.length === 0)
    return { rows, status: 'empty' };
  return { rows, status: rows.length ? 'available' : 'unavailable' };
}
type StrategySymbolDiagnostic = {
  symbol: string;
  close: number;
  trend_return_windows?: Array<{
    days: number;
    reference_close: number;
    return_percent: number;
  }>;
  eligible: boolean;
  primary_rule: string;
  primary_level: number | null;
  primary_distance_percent: number | null;
  primary_distance_unit?: string | null;
  primary_metric_value?: number | null;
  primary_metric_unit?: string | null;
  primary_passed: boolean;
  secondary_rule?: string | null;
  secondary_level?: number | null;
  secondary_distance_percent?: number | null;
  secondary_passed?: boolean | null;
  evaluated?: boolean;
  signal_active: boolean;
  leader_gap_percent?: number | null;
  relative_strength_gap_pp?: number | null;
  rsi_exit_level?: number | null;
  maximum_hold_days?: number | null;
};
type StrategyDiagnostic = {
  strategy: string;
  as_of_ms: number;
  btc_close?: number | null;
  btc_sma?: number | null;
  btc_distance_percent: number | null;
  btc_window_days: number | null;
  btc_gate_required: boolean;
  btc_gate_passed: boolean | null;
  symbols: StrategySymbolDiagnostic[];
};
type StrategyBlocker = {
  strategy: string;
  symbol: string;
  reason: string;
  timestamp_ms: number;
};
export type LatestStrategyEvaluation = {
  timestamp: number;
  symbols: string[];
  reason?: string;
};

export function mergeLatestStrategyDecisions(
  evaluations: Record<string, LatestStrategyEvaluation>,
  records: Array<{
    stage?: string;
    status?: string;
    timestamp?: number;
    strategy?: string;
    symbol?: string;
    reason?: string;
    entry_gate?: { rejection_reasons?: string[] };
  }>,
): Record<string, LatestStrategyEvaluation> {
  const latest = { ...evaluations };
  for (const record of records) {
    if (
      record.stage !== 'decision' ||
      !['skipped', 'rejected'].includes(record.status ?? '') ||
      !record.strategy
    )
      continue;
    const timestamp = record.timestamp ?? 0;
    const existing = latest[record.strategy];
    const reason =
      record.reason ?? record.entry_gate?.rejection_reasons?.join(', ');
    if (!existing || timestamp > existing.timestamp) {
      latest[record.strategy] = {
        timestamp,
        symbols: record.symbol ? [record.symbol] : [],
        reason,
      };
    } else if (timestamp === existing.timestamp && record.symbol) {
      latest[record.strategy] = {
        ...existing,
        symbols: existing.symbols.includes(record.symbol)
          ? existing.symbols
          : [...existing.symbols, record.symbol],
      };
    }
  }
  return latest;
}

type StrategyOrder = {
  timestamp: number;
  symbol: string;
  side: string;
  execution_order_id?: string;
  purpose?: string;
  strategy?: string;
  decision_id?: string;
  filled_quantity: number;
  quantity?: number;
  average_price?: number | null;
  status?: string;
  failure_reason?: string | null;
  order_type?: string;
  expires_at?: number | null;
};

export function resolveLedgerOrder(
  trade: PositionTrade,
  orderByLedgerId: Map<string, StrategyOrder>,
  orders: StrategyOrder[],
): StrategyOrder | undefined {
  let order = trade.parent_order_id
    ? orderByLedgerId.get(trade.parent_order_id)
    : undefined;
  if (!order && trade.parent_order_id) {
    const barrierCreatedAt = /^barrier-(\d+)-/.exec(trade.parent_order_id)?.[1];
    if (barrierCreatedAt) order = orderByLedgerId.get(barrierCreatedAt);
  }
  if (order?.decision_id || order?.purpose !== 'stop-loss' || !order.strategy)
    return order;
  const entry = orders
    .filter(
      (candidate) =>
        candidate.symbol === trade.symbol &&
        candidate.strategy === order!.strategy &&
        (candidate.purpose === 'signal' || candidate.purpose === 'scout') &&
        candidate.filled_quantity > 1e-12 &&
        candidate.timestamp <= order!.timestamp &&
        candidate.side !== order!.side &&
        Boolean(candidate.decision_id),
    )
    .sort((a, b) => b.timestamp - a.timestamp)[0];
  return entry ? { ...order, decision_id: entry.decision_id } : order;
}
type DatedCarryPosition = {
  spot_symbol: string;
  future_symbol: string;
  expiry_ms: number;
  entry_ms: number;
  quantity: number;
  spot_entry_price: number;
  future_entry_price: number;
  entry_fees: number;
  status: string;
  spot_exit_twap?: number | null;
  settlement_price?: number | null;
  net_pnl_usdt?: number | null;
  settlement_source?: string | null;
  spot_mark_bid?: number | null;
  future_mark_ask?: number | null;
  spot_leg_pnl_usdt?: number | null;
  future_leg_pnl_usdt?: number | null;
  estimated_exit_fees_usdt?: number | null;
  estimated_exit_slippage_usdt?: number | null;
  marked_net_pnl_usdt?: number | null;
  mark_checked_at_ms?: number | null;
};
type OpenStrategyPosition = {
  symbol: string;
  strategy: string;
  decision_id?: string | null;
  candidate_configuration_identity?: {
    candidate_id?: string;
    candidateId?: string;
  } | null;
  lifecycle?: LedgerLifecycleIdentity | null;
  quantity: number;
  average_entry_price: number;
  entry_fees: number;
  entry_timestamp_ms: number;
  entry_order_type?: string;
  entry_order_types?: string[];
  stop_loss_percent?: number | null;
  take_profit_percent?: number | null;
  horizon_take_profit_percent?: number | null;
  stop_loss_active?: boolean;
  take_profit_active?: boolean;
  exit_control_mode?: string | null;
  selected_stop_loss_percent?: number | null;
  selected_take_profit_percent?: number | null;
  stop_loss_source?: string | null;
  take_profit_source?: string | null;
  fallback_stop_loss_percent?: number | null;
  fallback_take_profit_percent?: number | null;
  exit_profile_id?: string | null;
  exit_profile_version?: number | null;
  exit_policy_as_of_ms?: number | null;
  effective_stop_loss_percent?: number | null;
  effective_take_profit_percent?: number | null;
  exit_parameter_provenance?: ExitParameterProvenance | null;
  protective_barrier?: PmProtectiveBarrier | null;
  initial_risk_reference?: RawInitialRiskReference | null;
  initial_risk_evidence_status?: string | null;
  carry_details?: DatedCarryPosition;
  price_path_evidence?: RawOpenPathProgress;
  running_excursion_evidence?: RawRunningExcursionEvidence;
};

export function projectCurrentEffectiveThresholds(
  position: Pick<
    OpenStrategyPosition,
    | 'exit_control_mode'
    | 'take_profit_active'
    | 'effective_stop_loss_percent'
    | 'effective_take_profit_percent'
    | 'stop_loss_percent'
    | 'take_profit_percent'
  >,
  exitPolicy?: { stop_loss_percent?: number; take_profit_percent?: number },
): Pick<
  AutoTraderOutcome,
  'currentEffectiveStopLossPercent' | 'currentEffectiveTakeProfitPercent'
> {
  if (position.exit_control_mode === 'signal_managed')
    return {
      currentEffectiveStopLossPercent: undefined,
      currentEffectiveTakeProfitPercent: undefined,
    };
  return {
    currentEffectiveStopLossPercent:
      typeof position.effective_stop_loss_percent === 'number' &&
      Number.isFinite(position.effective_stop_loss_percent)
        ? position.effective_stop_loss_percent
        : typeof position.stop_loss_percent === 'number' &&
            Number.isFinite(position.stop_loss_percent)
          ? position.stop_loss_percent
          : typeof exitPolicy?.stop_loss_percent === 'number' &&
              Number.isFinite(exitPolicy.stop_loss_percent)
            ? exitPolicy.stop_loss_percent
            : undefined,
    currentEffectiveTakeProfitPercent:
      position.take_profit_active === false
        ? undefined
        : typeof position.effective_take_profit_percent === 'number' &&
            Number.isFinite(position.effective_take_profit_percent)
          ? position.effective_take_profit_percent
          : typeof position.take_profit_percent === 'number' &&
              Number.isFinite(position.take_profit_percent)
            ? position.take_profit_percent
            : typeof exitPolicy?.take_profit_percent === 'number' &&
                Number.isFinite(exitPolicy.take_profit_percent)
              ? exitPolicy.take_profit_percent
              : undefined,
  };
}

export function projectSelectedExitParameters(
  position: Pick<
    OpenStrategyPosition,
    | 'selected_stop_loss_percent'
    | 'selected_take_profit_percent'
    | 'stop_loss_source'
    | 'take_profit_source'
    | 'exit_parameter_provenance'
  >,
  entryAudit?: Pick<
    AuditRecord,
    'effective_stop_loss_percent' | 'effective_take_profit_percent'
  >,
): Pick<
  AutoTraderOutcome,
  | 'selectedStopLossPercent'
  | 'selectedTakeProfitPercent'
  | 'selectedStopLossSource'
  | 'selectedTakeProfitSource'
  | 'selectedStopLossEvidenceSource'
  | 'selectedTakeProfitEvidenceSource'
> {
  const stop = position.selected_stop_loss_percent;
  const target = position.selected_take_profit_percent;
  const entryStop = entryAudit?.effective_stop_loss_percent;
  const entryTarget = entryAudit?.effective_take_profit_percent;
  const selectedStop =
    typeof stop === 'number' && Number.isFinite(stop)
      ? stop
      : typeof entryStop === 'number' && Number.isFinite(entryStop)
        ? entryStop
        : undefined;
  const selectedTarget =
    typeof target === 'number' && Number.isFinite(target)
      ? target
      : typeof entryTarget === 'number' && Number.isFinite(entryTarget)
        ? entryTarget
        : undefined;
  return {
    selectedStopLossPercent: selectedStop,
    selectedTakeProfitPercent: selectedTarget,
    selectedStopLossSource:
      position.stop_loss_source ??
      position.exit_parameter_provenance?.stop_loss?.source ??
      undefined,
    selectedTakeProfitSource:
      position.take_profit_source ??
      position.exit_parameter_provenance?.take_profit?.source ??
      undefined,
    selectedStopLossEvidenceSource:
      typeof stop === 'number' && Number.isFinite(stop)
        ? 'activity.strategy_positions.selected_stop_loss_percent'
        : typeof entryStop === 'number' && Number.isFinite(entryStop)
          ? 'entry audit effective_stop_loss_percent'
          : undefined,
    selectedTakeProfitEvidenceSource:
      typeof target === 'number' && Number.isFinite(target)
        ? 'activity.strategy_positions.selected_take_profit_percent'
        : typeof entryTarget === 'number' && Number.isFinite(entryTarget)
          ? 'entry audit effective_take_profit_percent'
          : undefined,
  };
}

type OpenPositionLot = {
  symbol: string;
  quantity: number;
  average_entry_price: number;
  entry_fees: number;
  estimated_exit_fee_rate: number;
  last_trade_timestamp: number;
  strategy?: string;
  candidate_configuration_identity?: OpenStrategyPosition['candidate_configuration_identity'];
  exit_control_mode?: string | null;
  decision_id?: string | null;
  lifecycle?: LedgerLifecycleIdentity | null;
  entry_order_type?: string;
  entry_order_types?: string[];
  stop_loss_percent?: number | null;
  take_profit_percent?: number | null;
  stop_loss_active?: boolean;
  take_profit_active?: boolean;
  selected_stop_loss_percent?: number | null;
  selected_take_profit_percent?: number | null;
  stop_loss_source?: string | null;
  take_profit_source?: string | null;
  fallback_stop_loss_percent?: number | null;
  fallback_take_profit_percent?: number | null;
  exit_profile_id?: string | null;
  exit_profile_version?: number | null;
  exit_policy_as_of_ms?: number | null;
  effective_stop_loss_percent?: number | null;
  effective_take_profit_percent?: number | null;
  exit_parameter_provenance?: ExitParameterProvenance | null;
  protective_barrier?: PmProtectiveBarrier | null;
  initial_risk_reference?: OpenStrategyPosition['initial_risk_reference'];
  initial_risk_evidence_status?: string | null;
  carry_details?: DatedCarryPosition;
  operational_position?: OperationalPosition;
  price_path_evidence?: RawOpenPathProgress;
  running_excursion_evidence?: RawRunningExcursionEvidence;
};
type AutoTraderLearningResponse = {
  enabled?: boolean;
  strategies?: string[];
  strategy_diagnostics?: StrategyDiagnostic[];
  latest_strategy_blockers?: StrategyBlocker[];
  latest_signal_diagnostic?: string;
  daily_strategy_budgets?: StrategyLearning[];
  intraday_strategy_budgets?: StrategyLearning[];
};
type ActivityResponse = {
  snapshot_state?: 'fresh' | 'stale' | 'warming' | null;
  snapshot_age_ms?: number | null;
  snapshot_last_error?: string | null;
  closed_ledger_rows?: RawClosedLedgerRow[];
  orders?: StrategyOrder[];
  pnl_breakdown?: Array<{
    symbol: string;
    strategy: string;
    decision_id?: string | null;
    direction: string;
    purpose: string;
    realized_pnl: number;
    outcomes: number;
  }>;
  realized_pnl_by_quote?: Record<string, number> | null;
  open_positions?: Array<{
    symbol: string;
    strategy?: string;
    decision_id?: string;
    lifecycle?: LedgerLifecycleIdentity | null;
  }>;
  strategy_positions?: OpenStrategyPosition[];
  position_exit_policies?: Array<{
    symbol: string;
    stop_loss_percent: number;
    take_profit_percent: number;
  }>;
};

export function activitySnapshotStaleMessage(
  snapshot: Pick<
    ActivityResponse,
    'snapshot_state' | 'snapshot_age_ms' | 'snapshot_last_error'
  >,
): string | undefined {
  if (snapshot.snapshot_state === 'fresh') return undefined;
  const age =
    typeof snapshot.snapshot_age_ms === 'number' &&
    Number.isFinite(snapshot.snapshot_age_ms) &&
    snapshot.snapshot_age_ms >= 0
      ? ` · last generated ${Math.floor(snapshot.snapshot_age_ms / 1_000)}s ago`
      : '';
  const reason = snapshot.snapshot_last_error?.trim();
  if (snapshot.snapshot_state === 'stale')
    return `Closed activity snapshot is stale${age}${reason ? ` · ${reason}` : ''}`;
  if (snapshot.snapshot_state === 'warming')
    return `Closed activity snapshot is warming${age}${reason ? ` · ${reason}` : ''}`;
  return `Closed activity snapshot freshness is unavailable${reason ? ` · ${reason}` : ''}`;
}
type DatedCarryDiagnostics = {
  enabled?: boolean;
  checked_at_ms?: number;
  last_error?: string | null;
  candidates?: Array<{
    spot_symbol: string;
    future_symbol: string;
    eligible: boolean;
    reason: string;
    basis_percent: number;
    net_after_budget_percent: number;
    days_to_expiry: number;
  }>;
  positions?: DatedCarryPosition[];
};
type TradeAudit = { entry?: AuditRecord; exits: AuditRecord[] };
const quoteCurrency = (symbol: string) =>
  symbol.includes('-') ? symbol.slice(symbol.lastIndexOf('-') + 1) : 'Unknown';
export class AutoTraderOutcomesModel {
  readonly state$ = new BehaviorSubject<{
    rows: AutoTraderOutcome[];
    closedLedgerRows: AutoTraderOutcome[];
    operationalSummary: OperationalPositionsSummary | null;
    learningSummary: Record<string, LearningSummary>;
    learningSummaryStatus: LearningSummaryStatus;
    strategyLearning: Record<string, StrategyLearning>;
    autoTraderEnabled: boolean;
    autoTraderStatusAvailable: boolean;
    enabledStrategies: string[];
    strategyDiagnostics: StrategyDiagnostic[];
    latestStrategyBlockers: StrategyBlocker[];
    latestSignalDiagnostic: string;
    latestStrategyEvaluations: Record<string, LatestStrategyEvaluation>;
    latestStrategyEvaluationsByPosition: Record<
      string,
      { timestamp: number; decision: StrategyGateDecision; reason?: string }
    >;
    strategyOrders: StrategyOrder[];
    strictEntryGates: Record<string, StrictEntryGateSummary>;
    strictBaseStrengthFloor?: number;
    strategyParameterDefaults: Record<string, Record<string, number>>;
    todayStrategyRealizedUsd?: Record<string, number | null>;
    datedCarryDiagnostics?: DatedCarryDiagnostics;
    openStrategyPositions: Array<{ symbol: string; strategy?: string }>;
    loading: boolean;
    error?: string;
    confirmingCloseSymbols: Set<string>;
    closingSymbols: Set<string>;
    auditCursor?: number | null;
    loadingOlderAudit: boolean;
    hasOlderLedgerTrades: boolean;
    loadingOlderLedgerTrades: boolean;
  }>({
    rows: [],
    closedLedgerRows: [],
    operationalSummary: null,
    learningSummary: {},
    learningSummaryStatus: 'unavailable',
    strategyLearning: {},
    autoTraderEnabled: false,
    autoTraderStatusAvailable: false,
    enabledStrategies: [],
    strategyDiagnostics: [],
    latestStrategyBlockers: [],
    latestSignalDiagnostic: '',
    latestStrategyEvaluations: {},
    latestStrategyEvaluationsByPosition: {},
    strategyOrders: [],
    strictEntryGates: {},
    strictBaseStrengthFloor: undefined,
    strategyParameterDefaults: {},
    todayStrategyRealizedUsd: undefined,
    datedCarryDiagnostics: undefined,
    openStrategyPositions: [],
    loading: true,
    confirmingCloseSymbols: new Set(),
    closingSymbols: new Set(),
    auditCursor: null,
    loadingOlderAudit: false,
    hasOlderLedgerTrades: false,
    loadingOlderLedgerTrades: false,
  });
  private timer?: ReturnType<typeof setInterval>;
  private stopPositionStream?: () => void;
  private stopAutoTraderStream?: () => void;
  private refreshTimer?: ReturnType<typeof setTimeout>;
  private lastStreamRefreshAt = 0;
  private positionSnapshot?: PositionUiSnapshot;
  private autoTraderSnapshot?: AutoTraderUiSnapshot;
  private autoTraderSnapshotAt = 0;
  private refreshing = false;
  private consumers = 0;
  private gateAuditCache: { records: AuditRecord[]; refreshedAt: number } = {
    records: [],
    refreshedAt: 0,
  };
  private strategyEvaluationAuditCache: {
    records: AuditRecord[];
    refreshedAt: number;
  } = { records: [], refreshedAt: 0 };
  private auditRows: AuditRecord[] = [];
  private entryAuditLookupsInFlight = new Set<string>();
  private auditRefreshInFlight = false;
  private auditLastAttemptAt = 0;
  private ledgerRowsCache: AutoTraderOutcome[] = [];
  private slippageTradeSignature = '';
  private slippageBuiltAt = 0;
  private adverseSlippageBySymbol = new Map<string, number[]>();
  private recentLedgerTrades: PositionTrade[] = [];
  private olderLedgerTrades: PositionTrade[] = [];
  private recentLedgerLoadedAt = 0;
  private recentLedgerLoaded = false;
  private ledgerDayStart = 0;
  private todayTradeOffset?: number;
  private todayLoadedOffset = 0;
  private olderTradeOffset?: number;
  private olderHistoryExhausted = false;
  private historyCacheLoaded = false;
  private auditCursor?: number | null;
  start() {
    this.consumers += 1;
    if (this.consumers > 1) return;
    this.positionSnapshot = currentPositionSnapshot();
    this.stopPositionStream = subscribePositionStream((snapshot) => {
      const previousTradeId = latestAutoTradeId(this.positionSnapshot);
      this.positionSnapshot = snapshot;
      // Position management publishes completed AutoTrader fills immediately.
      // Refresh the ledger from its activity endpoint rather than waiting for
      // the separate AutoTrader stream's next periodic snapshot.
      this.scheduleRefresh(latestAutoTradeId(snapshot) !== previousTradeId);
    });
    this.autoTraderSnapshot = currentAutoTraderSnapshot();
    if (this.autoTraderSnapshot) this.autoTraderSnapshotAt = Date.now();
    this.stopAutoTraderStream = subscribeAutoTraderStream((snapshot) => {
      this.autoTraderSnapshot = snapshot;
      this.autoTraderSnapshotAt = Date.now();
      this.scheduleRefresh();
    });
    // Refresh the executable PM marks automatically even when either stream
    // is quiet or disconnected; the stream subscriptions still refresh sooner.
    this.timer = setInterval(() => {
      if (this.consumers > 0) void this.refresh();
    }, AUTO_TRADER_REFRESH_MS);
    void Promise.all([waitForAutoTraderSnapshot(), waitForPositionSnapshot()])
      .then(() => {
        if (this.consumers > 0) void this.refresh();
      })
      .catch(() => {
        if (this.consumers > 0) void this.refresh();
      });
  }
  stop() {
    this.consumers = Math.max(0, this.consumers - 1);
    if (this.consumers > 0) return;
    if (this.timer) clearInterval(this.timer);
    this.timer = undefined;
    this.stopPositionStream?.();
    this.stopPositionStream = undefined;
    this.stopAutoTraderStream?.();
    this.stopAutoTraderStream = undefined;
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    this.refreshTimer = undefined;
  }
  async refreshNow() {
    if (this.consumers <= 0) return;
    await this.refresh();
  }
  private scheduleRefresh(immediate = false) {
    if (this.refreshTimer) return;
    const delay = immediate
      ? 0
      : Math.max(100, 10_000 - (Date.now() - this.lastStreamRefreshAt));
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = undefined;
      this.lastStreamRefreshAt = Date.now();
      void this.refresh();
    }, delay);
  }
  requestClose(symbol: string) {
    const current = this.state$.value;
    if (current.closingSymbols.has(symbol)) return;
    this.state$.next({
      ...current,
      confirmingCloseSymbols: new Set(current.confirmingCloseSymbols).add(
        symbol,
      ),
      error: undefined,
    });
  }
  cancelClose(symbol: string) {
    const current = this.state$.value;
    if (!current.confirmingCloseSymbols.has(symbol)) return;
    const confirmingCloseSymbols = new Set(current.confirmingCloseSymbols);
    confirmingCloseSymbols.delete(symbol);
    this.state$.next({ ...current, confirmingCloseSymbols });
  }
  async confirmClose(symbol: string) {
    const current = this.state$.value;
    if (
      current.closingSymbols.has(symbol) ||
      !current.confirmingCloseSymbols.has(symbol)
    )
      return;
    const confirmingCloseSymbols = new Set(current.confirmingCloseSymbols);
    confirmingCloseSymbols.delete(symbol);
    this.state$.next({
      ...current,
      confirmingCloseSymbols,
      closingSymbols: new Set(current.closingSymbols).add(symbol),
      error: undefined,
    });
    try {
      const strategyInstanceId = strategyInstanceForClose(current.rows, symbol);
      const response = await paperExchangeFetch('/positions/close-profitable', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          symbol,
          strategy_instance_id: strategyInstanceId,
        }),
      });
      if (!response.ok) {
        const detail = (await response.text()).trim();
        if (response.status === 404) {
          // The live-position snapshot can outlast the ledger inventory after
          // a close fill. Reconcile before showing the backend's stale lookup
          // error to both AutoTrader panels.
          await this.refresh(true);
          const stillOpen = this.state$.value.rows.some(
            (row) => row.symbol === symbol && row.status !== 'Closed',
          );
          if (!stillOpen) return;
        }
        throw new Error(
          detail ||
            'Close IOC failed (HTTP ' +
              response.status +
              (response.statusText ? ' ' + response.statusText : '') +
              ')',
        );
      }
      await this.refresh(true);
    } catch (reason) {
      this.state$.next({
        ...this.state$.value,
        error:
          reason instanceof Error ? reason.message : 'Could not close position',
      });
    } finally {
      const latest = this.state$.value;
      const closingSymbols = new Set(latest.closingSymbols);
      closingSymbols.delete(symbol);
      this.state$.next({ ...latest, closingSymbols });
    }
  }
  async confirmDatedCarryClose(symbol: string, futureSymbol: string) {
    const current = this.state$.value;
    if (
      current.closingSymbols.has(symbol) ||
      !current.confirmingCloseSymbols.has(symbol)
    )
      return;
    const confirmingCloseSymbols = new Set(current.confirmingCloseSymbols);
    confirmingCloseSymbols.delete(symbol);
    this.state$.next({
      ...current,
      confirmingCloseSymbols,
      closingSymbols: new Set(current.closingSymbols).add(symbol),
      error: undefined,
    });
    try {
      const response = await autoTraderRpc(
        'POST',
        '/positions/auto-trader/dated-carry',
        { future_symbol: futureSymbol },
      );
      if (!response.ok)
        throw new Error(
          (await response.text()).trim() ||
            'Could not close dated carry position',
        );
      await this.refresh(true);
    } catch (reason) {
      this.state$.next({
        ...this.state$.value,
        error:
          reason instanceof Error
            ? reason.message
            : 'Could not close dated carry position',
      });
    } finally {
      const closingSymbols = new Set(this.state$.value.closingSymbols);
      closingSymbols.delete(symbol);
      this.state$.next({ ...this.state$.value, closingSymbols });
    }
  }
  private async refresh(forceHttpPositionSnapshot = false) {
    void this.refreshInsightsAudits();
    if (this.refreshing) {
      this.scheduleRefresh();
      return;
    }
    this.refreshing = true;
    try {
      const streamSnapshot = forceHttpPositionSnapshot
        ? undefined
        : this.positionSnapshot;
      const autoSnapshot = this.autoTraderSnapshot;
      const useStreamSnapshot =
        !!autoSnapshot && isAutoTraderSnapshotFresh(this.autoTraderSnapshotAt);
      const now = new Date();
      const todayStart = Date.UTC(
        now.getUTCFullYear(),
        now.getUTCMonth(),
        now.getUTCDate(),
      );
      const dayChanged =
        this.ledgerDayStart !== 0 && this.ledgerDayStart !== todayStart;
      if (dayChanged) {
        this.todayTradeOffset = undefined;
        this.todayLoadedOffset = 0;
        this.olderTradeOffset = undefined;
        this.recentLedgerLoaded = false;
        this.historyCacheLoaded = false;
      }
      this.ledgerDayStart = todayStart;
      if (!this.historyCacheLoaded) {
        this.restoreLedgerHistory(todayStart);
        this.historyCacheLoaded = true;
      }
      const refreshRecentTrades =
        !this.recentLedgerLoaded ||
        Date.now() - this.recentLedgerLoadedAt >= 30_000;
      let operationalHttpStatus: number | undefined;
      const [
        activityResponse,
        learningResponse,
        learningSummaryResponse,
        datedCarryResponse,
        operationalSnapshot,
        tradesResponse,
        parametersResponse,
        usdRatesResponse,
      ] = await Promise.all([
        // Closed-position rows must reflect the latest fill reported by the
        // positions stream. The AutoTrader stream is still a useful fallback,
        // but its periodic snapshot can otherwise leave this screen stale.
        autoTraderRpc('GET', '/positions/auto-trader/activity').catch(
          () => undefined,
        ),
        useStreamSnapshot
          ? Promise.resolve(undefined)
          : autoTraderRpc('GET', '/positions/auto-trader').catch(
              () => undefined,
            ),
        uiReadRpc('/autotrader/learning-summary').catch(() => undefined),
        useStreamSnapshot
          ? Promise.resolve(undefined)
          : autoTraderRpc('GET', '/positions/auto-trader/dated-carry').catch(
              () => undefined,
            ),
        // The stream can lag the activity snapshot after a new AutoTrader
        // entry. Fetch the HTTP snapshot as well so a symbol missing from the
        // stream is not dropped from the live positions view.
        streamSnapshot?.operational_positions?.schema_version === 1
          ? Promise.resolve(undefined)
          : (async () => {
              const response = await sharedGet(
                '/positions/operational?source=auto',
              ).catch(() => undefined);
              operationalHttpStatus = response?.status;
              if (!response?.ok) return undefined;
              const payload = (await response.json()) as PositionsResponse;
              if (
                payload.schema_version !== 1 ||
                !Array.isArray(payload.positions)
              ) {
                throw new Error(
                  'PM operational positions contract unavailable',
                );
              }
              return payload;
            })(),
        // Fills remain useful for open position slippage; closed rows come
        // from the backend activity contract.
        refreshRecentTrades
          ? sharedGet(
              '/positions/trades?source=auto&since_ms=' +
                todayStart +
                '&limit=500',
            ).catch(() => undefined)
          : Promise.resolve(undefined),
        useStreamSnapshot
          ? Promise.resolve(undefined)
          : autoTraderRpc('GET', '/positions/auto-trader/parameters').catch(
              () => undefined,
            ),
        sharedGet('/positions/usd-rates', 30_000).catch(() => undefined),
      ]);
      if (!streamSnapshot && !operationalSnapshot)
        throw new Error('AutoTrader positions unavailable');
      const strategyEvaluationRecords =
        this.strategyEvaluationAuditCache.records;
      const streamedPositions = streamSnapshot?.auto_positions.positions ?? [];
      // Operational valuation travels with the PM position snapshot. Keep the
      // HTTP read only as a compatibility fallback for older PM stream builds.
      const streamedOperational = streamSnapshot?.operational_positions;
      const operationalPayload =
        (streamedOperational?.schema_version === 1
          ? (streamedOperational as PositionsResponse)
          : operationalSnapshot) ?? {};
      const httpPositions = operationalPayload.positions ?? [];
      const positionsBySymbol = new Map(
        httpPositions.map((position) => [position.symbol, position]),
      );
      // Keep the Position Management operational projection authoritative for
      // valuation fields; use the stream only to retain symbols absent from
      // that snapshot while its position stream catches up.
      for (const position of streamedPositions) {
        if (!positionsBySymbol.has(position.symbol))
          positionsBySymbol.set(position.symbol, position);
      }
      const positionsData: PositionsResponse = {
        ...operationalPayload,
        positions: [...positionsBySymbol.values()],
      };
      if (tradesResponse?.ok) {
        const page = (await tradesResponse.json()) as TradesResponse;
        this.recentLedgerTrades = page.trades ?? [];
        this.recentLedgerLoadedAt = Date.now();
        this.recentLedgerLoaded = true;
        if (this.todayLoadedOffset === 0)
          this.todayTradeOffset = page.next_offset ?? undefined;
        this.state$.next({
          ...this.state$.value,
          hasOlderLedgerTrades: this.todayTradeOffset !== undefined,
        });
        this.persistLedgerHistory();
      }
      const ledgerTradeMap = new Map<string, PositionTrade>();
      for (const trade of [
        ...this.olderLedgerTrades,
        ...this.recentLedgerTrades,
      ])
        ledgerTradeMap.set(trade.id, trade);
      const tradesData: TradesResponse = {
        trades: [...ledgerTradeMap.values()],
        has_older: this.state$.value.hasOlderLedgerTrades,
      };
      const streamedActivity = autoSnapshot?.activity as
        | ActivityResponse
        | undefined;
      const activityData = activityResponse?.ok
        ? ((await activityResponse.json()) as ActivityResponse)
        : streamedActivity && Object.keys(streamedActivity).length > 0
          ? streamedActivity
          : {};
      const streamedRates = streamSnapshot?.usd_rates?.rates;
      const usdRatesData =
        streamedRates && Object.keys(streamedRates).length > 0
          ? streamSnapshot!.usd_rates!
          : usdRatesResponse?.ok
            ? ((await usdRatesResponse.json()) as UsdRatesResponse)
            : {};
      const learningData = useStreamSnapshot
        ? ((autoSnapshot?.status as AutoTraderLearningResponse) ?? {})
        : learningResponse?.ok
          ? ((await learningResponse.json()) as AutoTraderLearningResponse)
          : {};
      const learningSummaryPayload = learningSummaryResponse?.ok
        ? await learningSummaryResponse.json().catch(() => undefined)
        : undefined;
      const parsedLearningSummary = parseLearningSummary(
        learningSummaryPayload,
      );
      const learningSummary =
        parsedLearningSummary.status === 'unavailable'
          ? this.state$.value.learningSummary
          : Object.fromEntries(
              parsedLearningSummary.rows.map((row) => [row.strategy, row]),
            );
      const parametersData = useStreamSnapshot
        ? ((autoSnapshot?.parameters as DecisionParametersResponse) ?? {})
        : parametersResponse?.ok
          ? ((await parametersResponse.json()) as DecisionParametersResponse)
          : {};
      const strictBaseStrengthFloor = parametersData.thresholds?.find(
        (parameter) =>
          parameter.section === 'Signal qualification' &&
          parameter.name === 'Base strict strength floor',
      )?.value;
      const strategyParameterDefaults = Object.fromEntries(
        (parametersData.strategy_profiles ?? []).map((profile) => [
          `${profile.strategy ?? ''}:${profile.symbol ?? ''}`,
          Object.fromEntries(
            (profile.parameters ?? [])
              .filter(
                (
                  parameter,
                ): parameter is { key: string; default_value: number } =>
                  typeof parameter.key === 'string' &&
                  typeof parameter.default_value === 'number',
              )
              .map((parameter) => [parameter.key, parameter.default_value]),
          ),
        ]),
      );
      const strictEntryGates: Record<string, StrictEntryGateSummary> = {};
      const recentGateCutoff = Date.now() - 10 * 60_000;
      for (const record of this.gateAuditCache.records) {
        const gate = record.entry_gate;
        const strategy = record.strategy;
        const strength = gate?.observed?.strength ?? record.strength;
        const floor = gate?.thresholds?.strength_floor;
        const observedAt = record.signal_timestamp ?? record.timestamp ?? 0;
        if (
          record.stage !== 'decision' ||
          !strategy ||
          !gate ||
          !Number.isFinite(strength) ||
          !Number.isFinite(floor) ||
          observedAt < recentGateCutoff
        )
          continue;
        const candidate: StrictEntryGateSummary = {
          symbol: record.symbol ?? '—',
          direction: record.direction ?? '—',
          strength: strength!,
          floor: floor!,
          gap: Math.max(0, floor! - strength!),
          score: gate.observed?.score ?? record.score,
          observedAt,
          strictWalkForwardPassed: gate.checks?.strict_walk_forward_pass,
          rejectionReasons: gate.rejection_reasons ?? [],
        };
        const previous = strictEntryGates[strategy];
        const closeness = floor! > 0 ? strength! / floor! : strength!;
        const previousCloseness =
          previous && previous.floor > 0
            ? previous.strength / previous.floor
            : (previous?.strength ?? -1);
        if (
          !previous ||
          closeness > previousCloseness ||
          (closeness === previousCloseness && observedAt > previous.observedAt)
        ) {
          strictEntryGates[strategy] = candidate;
        }
      }
      const datedCarryDiagnostics =
        (useStreamSnapshot
          ? (autoSnapshot?.dated_carry as DatedCarryDiagnostics)
          : undefined) ??
        (datedCarryResponse?.ok
          ? ((await datedCarryResponse.json()) as DatedCarryDiagnostics)
          : undefined);
      const strategyLearning = Object.fromEntries(
        [
          ...(learningData.daily_strategy_budgets ?? []),
          ...(learningData.intraday_strategy_budgets ?? []),
        ].map((item) => [item.strategy, item]),
      );
      const usdRates = usdRatesData.rates ?? {};
      const todayStrategyRealizedUsd:
        | Record<string, number | null>
        | undefined = Array.isArray(activityData.pnl_breakdown)
        ? (Object.create(null) as Record<string, number | null>)
        : undefined;
      const todayInstanceRealizedUsd: Record<string, number | null> =
        Object.create(null) as Record<string, number | null>;
      for (const item of activityData.pnl_breakdown ?? []) {
        const quote = quoteCurrency(item.symbol);
        const rate = quote === 'USD' ? 1 : usdRates[quote];
        if (item.decision_id) {
          const instancePrior = todayInstanceRealizedUsd[item.decision_id] ?? 0;
          todayInstanceRealizedUsd[item.decision_id] =
            typeof rate === 'number' && Number.isFinite(rate)
              ? instancePrior + item.realized_pnl * rate
              : null;
        }
        const prior =
          todayStrategyRealizedUsd &&
          Object.prototype.hasOwnProperty.call(
            todayStrategyRealizedUsd,
            item.strategy,
          )
            ? todayStrategyRealizedUsd[item.strategy]
            : 0;
        if (
          todayStrategyRealizedUsd &&
          (typeof rate !== 'number' || !Number.isFinite(rate))
        )
          todayStrategyRealizedUsd[item.strategy] = null;
        else if (todayStrategyRealizedUsd && prior !== null)
          todayStrategyRealizedUsd[item.strategy] =
            prior + item.realized_pnl * rate!;
      }
      if (todayStrategyRealizedUsd && activityData.realized_pnl_by_quote) {
        const ledgerTotalUsd = Object.entries(
          activityData.realized_pnl_by_quote,
        ).reduce<number | undefined>((sum, [quote, amount]) => {
          const rate = quote === 'USD' ? 1 : usdRates[quote];
          return sum === undefined ||
            typeof rate !== 'number' ||
            !Number.isFinite(rate)
            ? undefined
            : sum + amount * rate;
        }, 0);
        if (ledgerTotalUsd !== undefined) {
          const attributedTotalUsd = Object.values(
            todayStrategyRealizedUsd,
          ).reduce<number>((sum, amount) => sum + (amount ?? 0), 0);
          const unattributedUsd = ledgerTotalUsd - attributedTotalUsd;
          if (Math.abs(unattributedUsd) >= 0.0005)
            todayStrategyRealizedUsd['unattributed'] = unattributedUsd;
        }
      }
      const exitPolicies = new Map(
        (activityData.position_exit_policies ?? []).map((policy) => [
          policy.symbol,
          policy,
        ]),
      );
      const openPositionAttributions = new Map(
        (activityData.open_positions ?? []).map((position) => [
          position.symbol,
          position,
        ]),
      );
      const slippageTrades = tradesData.trades ?? [];
      const slippageSignature =
        slippageTrades.length +
        ':' +
        (slippageTrades[0]?.id ?? '') +
        ':' +
        (slippageTrades[slippageTrades.length - 1]?.id ?? '');
      if (
        slippageSignature !== this.slippageTradeSignature &&
        (!this.slippageTradeSignature ||
          Date.now() - this.slippageBuiltAt >= 15_000)
      ) {
        this.adverseSlippageBySymbol.clear();
        for (const trade of slippageTrades) {
          if (
            typeof trade.slippage_bps !== 'number' ||
            !Number.isFinite(trade.slippage_bps)
          )
            continue;
          const values = this.adverseSlippageBySymbol.get(trade.symbol) ?? [];
          values.push(Math.max(0, -trade.slippage_bps));
          this.adverseSlippageBySymbol.set(trade.symbol, values);
        }
        this.slippageTradeSignature = slippageSignature;
        this.slippageBuiltAt = Date.now();
      }
      const adverseSlippageBySymbol = this.adverseSlippageBySymbol;
      const latestStrategyEvaluationByPosition = new Map<
        string,
        { timestamp: number; decision: StrategyGateDecision; reason?: string }
      >();
      for (const record of strategyEvaluationRecords) {
        const decision = record.strategy_decision;
        const strategy = decision?.strategy ?? record.strategy;
        const symbol = record.symbol ?? decision?.symbol;
        if (
          record.stage !== 'strategy:evaluation' ||
          !strategy ||
          !symbol ||
          !decision
        )
          continue;
        const key = `${strategy}:${symbol}`;
        const timestamp = record.timestamp ?? 0;
        const existing = latestStrategyEvaluationByPosition.get(key);
        if (!existing || timestamp >= existing.timestamp)
          latestStrategyEvaluationByPosition.set(key, {
            timestamp,
            decision,
            reason: record.reason,
          });
      }
      const latestStrategyEvaluation = (strategy: string, symbol: string) =>
        latestStrategyEvaluationByPosition.get(`${strategy}:${symbol}`)
          ?.decision;
      const latestStrategyEvaluations: Record<
        string,
        LatestStrategyEvaluation
      > = {};
      for (const record of strategyEvaluationRecords) {
        if (record.stage !== 'strategy:evaluation') continue;
        const strategy = record.strategy ?? record.strategy_decision?.strategy;
        if (!strategy) continue;
        const timestamp = record.timestamp ?? 0;
        const existing = latestStrategyEvaluations[strategy];
        const symbol = record.symbol ?? record.strategy_decision?.symbol;
        let reason = record.reason;
        const decision = record.strategy_decision;
        const btcGateFailed =
          decision?.btc_gate_required === true &&
          decision.btc_gate_passed === false;
        const primaryFailed = decision?.primary_passed === false;
        const secondaryFailed = decision?.secondary_passed === false;
        if (!reason && !btcGateFailed && !primaryFailed && !secondaryFailed)
          continue;
        if (!reason && decision) {
          if (btcGateFailed) {
            reason =
              'BTC trend gate not passed' +
              (decision.btc_window_days
                ? ' (SMA' + decision.btc_window_days + ')'
                : '');
          } else if (primaryFailed && decision.primary_rule) {
            reason = `${decision.primary_rule} not passed`;
          } else if (secondaryFailed && decision.secondary_rule) {
            reason = `${decision.secondary_rule} not passed`;
          }
        }
        if (!existing || timestamp > existing.timestamp) {
          latestStrategyEvaluations[strategy] = {
            timestamp,
            symbols: symbol ? [symbol] : [],
            reason,
          };
        } else if (timestamp === existing.timestamp && symbol) {
          existing.symbols = existing.symbols.includes(symbol)
            ? existing.symbols
            : [...existing.symbols, symbol];
        }
      }
      const latestStrategyEvaluationsWithDecisions =
        mergeLatestStrategyDecisions(
          latestStrategyEvaluations,
          this.gateAuditCache.records,
        );
      const trades = new Map<string, TradeAudit>();
      const decisionTimes = new Map<string, number>();
      for (const record of this.gateAuditCache.records) {
        if (
          record.stage === 'decision' &&
          record.decision_id &&
          typeof record.signal_timestamp === 'number' &&
          Number.isFinite(record.signal_timestamp) &&
          record.signal_timestamp > 0
        )
          decisionTimes.set(record.decision_id, record.signal_timestamp);
      }
      for (const record of this.auditRows) {
        if (!record.decision_id) continue;
        const trade = trades.get(record.decision_id) ?? { exits: [] };
        if (
          (record.stage === 'entry' || record.stage === 'entry_fill') &&
          (!trade.entry ||
            (record.timestamp ?? 0) >= (trade.entry.timestamp ?? 0))
        )
          trade.entry = record;
        else if (record.stage?.startsWith('exit')) trade.exits.push(record);
        trades.set(record.decision_id, trade);
      }
      const openDecisionIds = new Set([
        ...(activityData.strategy_positions ?? [])
          .filter((position) => Math.abs(position.quantity) > 1e-12)
          .map((position) => position.decision_id)
          .filter(
            (decisionId): decisionId is string =>
              typeof decisionId === 'string' && decisionId.length > 0,
          ),
        ...(activityData.open_positions ?? [])
          .map((position) => position.decision_id)
          .filter(
            (decisionId): decisionId is string =>
              typeof decisionId === 'string' && decisionId.length > 0,
          ),
      ]);
      const rows: AutoTraderOutcome[] = [...trades.entries()].flatMap(
        ([decisionId, trade]) => {
          const entry = trade.entry;
          if (!entry || !trade.exits.length) return [];
          const canonicalExits = this.canonicalExits(trade.exits);
          const exited = canonicalExits.reduce(
            (sum, row) => sum + (row.exit_filled_quantity ?? 0),
            0,
          );
          const entryOrderFilledQuantity = (activityData.orders ?? [])
            .filter(
              (order) =>
                order.decision_id === decisionId &&
                ['signal', 'scout'].includes(order.purpose ?? ''),
            )
            .reduce(
              (sum, order) => sum + Math.max(0, order.filled_quantity ?? 0),
              0,
            );
          const latestEntryContext = [...canonicalExits]
            .reverse()
            .find((row) => row.entry_context);
          const entryQuantity = Math.max(
            entryOrderFilledQuantity,
            entry.filled_quantity ?? 0,
            ...canonicalExits.map((row) => row.entry_context?.quantity ?? 0),
          );
          const entryPrice =
            latestEntryContext?.entry_context?.average_price ||
            entry.average_price;
          if (
            !(
              entryQuantity > 0 &&
              typeof entryPrice === 'number' &&
              entryPrice > 0
            ) ||
            exited <= 1e-12
          )
            return [];
          const stillOpen = openDecisionIds.has(decisionId);
          const fullyClosed = !stillOpen && exited + 1e-12 >= entryQuantity;
          if (!fullyClosed && !stillOpen) return [];
          const symbol =
            entry.symbol ??
            canonicalExits.find((row) => row.symbol)?.symbol ??
            '—';
          const entryOrderTypes = [
            ...new Set(
              (activityData.orders ?? [])
                .filter(
                  (order) =>
                    order.decision_id === decisionId &&
                    ['signal', 'scout'].includes(order.purpose ?? '') &&
                    order.filled_quantity > 1e-12,
                )
                .map((order) => (order.order_type ?? '').split(' · ')[0])
                .filter(Boolean),
            ),
          ];
          const scoutEntry = (activityData.orders ?? []).some(
            (order) =>
              order.decision_id === decisionId && order.purpose === 'scout',
          );
          const pnl = canonicalExits.reduce(
            (sum, row) => sum + (row.realized_pnl ?? 0),
            0,
          );
          const auditedEntryFees = entry.fees ?? entry.entry_fees_paid;
          const contextEntryFees = canonicalExits.reduce((sum, row) => {
            const contextQuantity = row.entry_context?.quantity ?? 0;
            const exitedQuantity = row.exit_filled_quantity ?? 0;
            const contextFees = row.entry_context?.fees ?? 0;
            return contextQuantity > 0
              ? sum +
                  (Math.abs(contextFees) *
                    Math.min(exitedQuantity, contextQuantity)) /
                    contextQuantity
              : sum;
          }, 0);
          const cumulativeFees =
            latestEntryContext?.entry_context?.total_fees_paid;
          const cumulativeEntryFees =
            latestEntryContext?.entry_context?.total_entry_fees_paid;
          const entryFees =
            (cumulativeEntryFees ?? auditedEntryFees ?? 0) > 0
              ? (cumulativeEntryFees ?? auditedEntryFees!)
              : contextEntryFees;
          const exitFees = canonicalExits.map((row) => row.exit_fees);
          const fees =
            typeof cumulativeFees === 'number' &&
            Number.isFinite(cumulativeFees)
              ? cumulativeFees
              : typeof entryFees === 'number' &&
                  Number.isFinite(entryFees) &&
                  exitFees.every(
                    (value): value is number =>
                      typeof value === 'number' && Number.isFinite(value),
                  )
                ? Math.abs(entryFees) +
                  exitFees.reduce((sum, value) => sum + Math.abs(value), 0)
                : undefined;
          const quote = quoteCurrency(symbol);
          const quoteUsdRate = quote === 'USD' ? 1 : usdRates[quote];
          const pnlUsd =
            typeof quoteUsdRate === 'number' && Number.isFinite(quoteUsdRate)
              ? pnl * quoteUsdRate
              : undefined;
          const feesUsd =
            fees !== undefined &&
            typeof quoteUsdRate === 'number' &&
            Number.isFinite(quoteUsdRate)
              ? fees * quoteUsdRate
              : undefined;
          const initialEntryNotional =
            latestEntryContext?.entry_context?.initial_entry_notional;
          const entryNotionalUsd =
            typeof quoteUsdRate === 'number' && Number.isFinite(quoteUsdRate)
              ? typeof initialEntryNotional === 'number' &&
                initialEntryNotional > 0
                ? initialEntryNotional * quoteUsdRate
                : entryQuantity * (entryPrice ?? 0) * quoteUsdRate
              : undefined;
          // Canonical exit P&L already includes allocated entry and exit fees.
          const netPnlUsd = pnlUsd;
          return [
            {
              rowId: (fullyClosed ? 'closed:' : 'partial:') + decisionId,
              status: fullyClosed ? 'Closed' : 'Partially closed',
              decisionId,
              decisionAt: decisionTimes.get(decisionId),
              symbol,
              side: entry.side ?? '—',
              openedAt: entry.timestamp ?? 0,
              closedAt: fullyClosed
                ? Math.max(...canonicalExits.map((row) => row.timestamp ?? 0))
                : undefined,
              quantity: fullyClosed ? entryQuantity : exited,
              remainingQuantity: fullyClosed
                ? undefined
                : Math.max(0, entryQuantity - exited),
              signedQuantity:
                entry.side === 'sell'
                  ? -(fullyClosed ? entryQuantity : exited)
                  : fullyClosed
                    ? entryQuantity
                    : exited,
              entryPrice,
              pnl,
              entryFees: 0,
              totalFees: fees,
              estimatedExitFeeRate: 0,
              estimatedExitSlippageBps: 0,
              feesUsd,
              netPnlUsd,
              entryNotionalUsd,
              entryOrderTypes,
              pnlQuoteCurrency: quote,
              quoteUsdRate,
              strategy: entry.strategy ?? 'unattributed',
              direction: entry.direction ?? '—',
              signalDirection:
                entry.strategy_decision?.direction ?? entry.direction,
              strength: entry.strength ?? null,
              scout: scoutEntry || entry.scout === true,
              source:
                scoutEntry || entry.scout
                  ? 'scout'
                  : entry.exploratory === true
                    ? 'exploratory'
                    : entry.exploratory === false
                      ? 'strict'
                      : 'unknown',
              components: componentsWithEffectiveEntryThresholds(entry),
              entryStrategyDecision: entry.strategy_decision,
              explorationRisk: explorationRiskFromAudit(entry),
              latestStrategyEvaluation: latestStrategyEvaluation(
                entry.strategy ?? 'unattributed',
                entry.symbol ?? '',
              ),
            },
          ];
        },
      );
      // A failed activity request must not replace a populated closed grid
      // with an empty result. Keep the last successful snapshot until a newer
      // activity snapshot arrives; an explicit empty array remains valid.
      const hasClosedLedgerSnapshot = Array.isArray(
        activityData.closed_ledger_rows,
      );
      const rawClosedLedgerSource = hasClosedLedgerSnapshot
        ? activityData.closed_ledger_rows!
        : this.ledgerRowsCache;
      const activityOrders = activityData.orders ?? [];
      const ordersByLedgerId = new Map<string, StrategyOrder>();
      for (const order of activityOrders) {
        ordersByLedgerId.set(String(order.timestamp), order);
        if (order.execution_order_id)
          ordersByLedgerId.set(order.execution_order_id, order);
      }
      const orderTypeByTradeId = new Map<string, string>();
      for (const row of rawClosedLedgerSource) {
        const trade = row.ledgerTrade;
        if (!trade) continue;
        const order = resolveLedgerOrder(
          trade,
          ordersByLedgerId,
          activityOrders,
        );
        const orderType = row.ledgerOrderType ?? order?.order_type;
        if (orderType) orderTypeByTradeId.set(trade.id, orderType);
      }
      const closedLedgerSource = rawClosedLedgerSource.map((row) => {
        if (row.ledgerTrade) {
          return {
            ...row,
            ledgerOrderType:
              row.ledgerOrderType ?? orderTypeByTradeId.get(row.ledgerTrade.id),
          };
        }
        if (row.entryOrderTypes?.length) return row;
        const entryOrderTypes = [
          ...new Set(
            rawClosedLedgerSource
              .filter(
                (candidate) =>
                  candidate.decisionId === row.decisionId &&
                  candidate.symbol === row.symbol &&
                  candidate.side === row.side &&
                  candidate.ledgerTrade,
              )
              .map((candidate) =>
                candidate.ledgerTrade
                  ? orderTypeByTradeId.get(candidate.ledgerTrade.id)
                  : undefined,
              )
              .filter((orderType): orderType is string => Boolean(orderType)),
          ),
        ];
        return entryOrderTypes.length ? { ...row, entryOrderTypes } : row;
      });
      const knownEntryDecisionIds = new Set(
        this.auditRows
          .filter((record) => record.stage === 'entry')
          .map((record) => record.decision_id)
          .filter((id): id is string => typeof id === 'string'),
      );
      const knownExitDecisionIds = new Set(
        this.auditRows
          .filter(
            (record) =>
              record.stage?.startsWith('exit') &&
              !record.stage.startsWith('exit:post:'),
          )
          .map((record) => record.decision_id)
          .filter((id): id is string => typeof id === 'string'),
      );
      const missingAuditDecisionIds = [
        ...new Set(
          closedLedgerSource
            .map((row) => row.decisionId)
            .filter(
              (id): id is string =>
                typeof id === 'string' &&
                (!knownEntryDecisionIds.has(id) ||
                  !knownExitDecisionIds.has(id)),
            ),
        ),
      ];
      void this.loadMissingEntryAudits(missingAuditDecisionIds);
      const closedLedgerRows = closedLedgerSource.map((sourceRow) => {
        const entryAudit = this.auditRows.find(
          (record) =>
            record.decision_id === sourceRow.decisionId &&
            record.stage === 'entry',
        );
        const entryOrders = activityOrders.filter(
          (order) =>
            order.decision_id === sourceRow.decisionId &&
            ['signal', 'scout'].includes(order.purpose ?? ''),
        );
        const uniqueEntryValue = (key: 'side' | 'strategy') => {
          const values = new Set(
            entryOrders
              .map((order) => order[key]?.trim())
              .filter((value): value is string => Boolean(value)),
          );
          return values.size === 1 ? [...values][0] : undefined;
        };
        const activityEntrySide = uniqueEntryValue('side');
        const activityEntryStrategy = uniqueEntryValue('strategy');
        const latestExit = this.auditRows
          .filter(
            (record) =>
              record.decision_id === sourceRow.decisionId &&
              record.stage?.startsWith('exit') &&
              !record.stage.startsWith('exit:post:'),
          )
          .sort(
            (left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0),
          )[0];
        const postExit = this.auditRows
          .filter(
            (record) =>
              record.decision_id === sourceRow.decisionId &&
              record.stage?.startsWith('exit:post:'),
          )
          .sort(
            (left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0),
          )[0]?.post_exit_observation;
        const excursion = projectClosedExcursionEvidence(
          sourceRow,
          latestExit,
          postExit,
        );
        const row = reconcileClosedOutcomeAuditFields(
          projectLedgerLifecycleIdentity(excursion),
          {
            ...(activityEntrySide ? { side: activityEntrySide } : {}),
            ...(activityEntryStrategy
              ? { strategy: activityEntryStrategy }
              : {}),
            ...entryAudit,
          },
          latestExit,
        );
        if (entryAudit) {
          const components = componentsWithEffectiveEntryThresholds(entryAudit);
          const source: AutoTraderOutcome['source'] =
            entryAudit.scout === true
              ? 'scout'
              : entryAudit.exploratory === true
                ? 'exploratory'
                : entryAudit.exploratory === false
                  ? 'strict'
                  : 'unknown';
          return {
            ...row,
            scout: entryAudit.scout === true,
            source,
            components,
            signalDirection:
              entryAudit.strategy_decision?.direction ?? entryAudit.direction,
            marketRegime: entryAudit.market_regime,
            selectedStopLossPercent:
              typeof entryAudit.effective_stop_loss_percent === 'number' &&
              Number.isFinite(entryAudit.effective_stop_loss_percent)
                ? entryAudit.effective_stop_loss_percent
                : undefined,
            selectedTakeProfitPercent:
              typeof entryAudit.effective_take_profit_percent === 'number' &&
              Number.isFinite(entryAudit.effective_take_profit_percent)
                ? entryAudit.effective_take_profit_percent
                : undefined,
            selectedStopLossEvidenceSource:
              typeof entryAudit.effective_stop_loss_percent === 'number' &&
              Number.isFinite(entryAudit.effective_stop_loss_percent)
                ? 'entry audit effective_stop_loss_percent'
                : undefined,
            selectedTakeProfitEvidenceSource:
              typeof entryAudit.effective_take_profit_percent === 'number' &&
              Number.isFinite(entryAudit.effective_take_profit_percent)
                ? 'entry audit effective_take_profit_percent'
                : undefined,
            initialRiskEvidence: initialRiskFromClosedRow(row, latestExit),
            entryStrategyDecision: entryAudit.strategy_decision,
            explorationRisk: explorationRiskFromAudit(entryAudit),
            latestStrategyEvaluation: latestStrategyEvaluation(
              entryAudit.strategy ?? 'unattributed',
              entryAudit.symbol ?? row.symbol,
            ),
            stopLossPercent: latestExit?.effective_stop_loss_percent,
            takeProfitPercent: latestExit?.effective_take_profit_percent,
            exitReason:
              latestExit?.reason ??
              latestExit?.exit_rule_trace?.reason ??
              row.exitReason,
            profitProtection: latestExit?.exit_rule_trace?.profit_protection
              ? {
                  activationPercent:
                    latestExit.exit_rule_trace.profit_protection
                      .activation_percent,
                  givebackPercent:
                    latestExit.exit_rule_trace.profit_protection
                      .giveback_percent,
                  minimumLockPercent:
                    latestExit.exit_rule_trace.profit_protection
                      .minimum_lock_percent,
                  peakReturnPercent:
                    latestExit.exit_rule_trace.profit_protection
                      .peak_return_percent ?? undefined,
                  exitReturnPercent: latestExit.net_return_percent,
                  triggered:
                    latestExit.exit_rule_trace.profit_protection.triggered,
                }
              : undefined,
            postExitMissedReturnPercent: postExit?.missed_return_percent,
            postExitMissedPnlQuote: postExit?.missed_pnl_quote,
            postExitBestReturnPercent: postExit?.best_post_exit_return_percent,
            postExitWorstReturnPercent:
              postExit?.worst_post_exit_return_percent,
            postExitObservedAt: postExit?.observed_at_ms,
            postExitHorizonMs: postExit?.horizon_ms,
          };
        }
        return row;
      });
      this.ledgerRowsCache = applyInstanceTodayPnl(
        closedLedgerRows,
        todayInstanceRealizedUsd,
        usdRates,
      );
      const aggregatePositions = new Map(
        (positionsData.positions ?? []).map((position) => [
          position.symbol,
          position,
        ]),
      );
      const strategyLots = (activityData.strategy_positions ?? []).filter(
        (position) => Math.abs(position.quantity) > 1e-12,
      );
      const strategyTradeIdCounts = new Map<string, number>();
      for (const lot of strategyLots) {
        const tradeId = lot.lifecycle?.trade_id;
        if (typeof tradeId !== 'string' || !tradeId) continue;
        strategyTradeIdCounts.set(
          tradeId,
          (strategyTradeIdCounts.get(tradeId) ?? 0) + 1,
        );
      }
      const strategyPositionSymbols = new Set(
        strategyLots.map((position) => position.symbol),
      );
      const openPositions: OpenPositionLot[] = [
        ...strategyLots.map((position) => {
          return {
            symbol: position.symbol,
            quantity: position.quantity,
            average_entry_price: position.average_entry_price,
            entry_fees: position.entry_fees,
            estimated_exit_fee_rate:
              aggregatePositions.get(position.symbol)
                ?.estimated_exit_fee_rate ?? 0,
            last_trade_timestamp: position.entry_timestamp_ms,
            strategy: position.strategy,
            candidate_configuration_identity:
              position.candidate_configuration_identity,
            exit_control_mode: position.exit_control_mode,
            decision_id: position.decision_id,
            lifecycle: position.lifecycle,
            entry_order_type: position.entry_order_type,
            entry_order_types: position.entry_order_types,
            stop_loss_percent: position.stop_loss_percent,
            take_profit_percent:
              position.take_profit_percent ??
              position.horizon_take_profit_percent,
            stop_loss_active: position.stop_loss_active,
            take_profit_active: position.take_profit_active,
            selected_stop_loss_percent: position.selected_stop_loss_percent,
            selected_take_profit_percent: position.selected_take_profit_percent,
            stop_loss_source: position.stop_loss_source,
            take_profit_source: position.take_profit_source,
            fallback_stop_loss_percent: position.fallback_stop_loss_percent,
            fallback_take_profit_percent: position.fallback_take_profit_percent,
            exit_profile_id: position.exit_profile_id,
            exit_profile_version: position.exit_profile_version,
            exit_policy_as_of_ms: position.exit_policy_as_of_ms,
            effective_stop_loss_percent: position.effective_stop_loss_percent,
            effective_take_profit_percent:
              position.effective_take_profit_percent,
            exit_parameter_provenance: position.exit_parameter_provenance,
            protective_barrier: position.protective_barrier,
            initial_risk_reference: position.initial_risk_reference,
            initial_risk_evidence_status: position.initial_risk_evidence_status,
            carry_details: position.carry_details,
            price_path_evidence: position.price_path_evidence,
            running_excursion_evidence: position.running_excursion_evidence,
            operational_position: operationalPositionForTradeFromSnapshots(
              positionsData.trade_positions ?? [],
              positionsData.positions ?? [],
              position.lifecycle?.trade_id ?? undefined,
              strategyTradeIdCounts.get(position.lifecycle?.trade_id ?? '') ??
                1,
            ),
          };
        }),
        ...(positionsData.positions ?? [])
          .filter(
            (position) =>
              Math.abs(position.quantity) > 1e-12 &&
              !strategyPositionSymbols.has(position.symbol),
          )
          .map((position) => ({
            ...position,
            operational_position: position,
            strategy: openPositionAttributions.get(position.symbol)?.strategy,
            decision_id: openPositionAttributions.get(position.symbol)
              ?.decision_id,
            entry_order_type: undefined,
          })),
      ];
      for (const position of openPositions) {
        const carryDetails = position.carry_details;
        const side = carryDetails
          ? 'paired'
          : position.quantity > 0
            ? 'buy'
            : 'sell';
        const entry = position.decision_id
          ? trades.get(position.decision_id)?.entry
          : undefined;
        const latestFilledOrder = (activityData.orders ?? [])
          .filter(
            (order) =>
              order.symbol === position.symbol &&
              order.side === side &&
              (!position.strategy || order.strategy === position.strategy) &&
              order.timestamp >= position.last_trade_timestamp &&
              (order.purpose === 'signal' || order.purpose === 'scout') &&
              order.filled_quantity > 1e-12,
          )
          .sort((a, b) => b.timestamp - a.timestamp)[0];
        const filledEntryOrderTypes = (activityData.orders ?? [])
          .filter(
            (order) =>
              order.symbol === position.symbol &&
              order.side === side &&
              (!position.strategy || order.strategy === position.strategy) &&
              order.timestamp >= position.last_trade_timestamp &&
              (order.purpose === 'signal' || order.purpose === 'scout') &&
              order.filled_quantity > 1e-12,
          )
          .map((order) => (order.order_type ?? '').split(' · ')[0])
          .filter(Boolean);
        const symbol = carryDetails
          ? carryDetails.spot_symbol.replace(/(USDT|USDC)$/, '-$1')
          : position.symbol;
        const adverseSlippage = adverseSlippageBySymbol.get(symbol) ?? [];
        const estimatedExitSlippageBps = adverseSlippage.length
          ? adverseSlippage.reduce((sum, value) => sum + value, 0) /
            adverseSlippage.length
          : 0;
        const entryOrder = position.decision_id
          ? (activityData.orders ?? []).find(
              (order) => order.decision_id === position.decision_id,
            )
          : latestFilledOrder;
        const pendingEntryOrder = position.decision_id
          ? (activityData.orders ?? []).find(
              (order) =>
                order.decision_id === position.decision_id &&
                order.symbol === position.symbol &&
                (order.purpose === 'signal' || order.purpose === 'scout') &&
                order.expires_at != null &&
                [
                  'submitting',
                  'accepted',
                  'resting',
                  'partially_filled',
                ].includes(order.status ?? '') &&
                (order.quantity === undefined ||
                  order.filled_quantity < order.quantity),
            )
          : undefined;
        const isScout =
          entryOrder?.purpose === 'scout' ||
          latestFilledOrder?.purpose === 'scout' ||
          entry?.scout === true;
        const decisionId =
          position.decision_id ??
          latestFilledOrder?.decision_id ??
          'ledger:' + symbol + ':' + (position.strategy ?? 'unknown');
        const candidateId =
          position.candidate_configuration_identity?.candidate_id ??
          position.candidate_configuration_identity?.candidateId ??
          position.strategy?.match(/::qepr:([^:]+):v\d+:/)?.[1];
        const strategyLabel =
          (candidateId ? `QEPR · ${candidateId}` : undefined) ??
          position.strategy ??
          entry?.strategy ??
          entryOrder?.strategy ??
          'unattributed';
        const exitPolicy = exitPolicies.get(symbol);
        const selectedExitParameters = projectSelectedExitParameters(
          position,
          entry,
        );
        const positionTradeAudit = trades.get(decisionId);
        const initialRiskAudit = positionTradeAudit?.exits
          .filter((record) =>
            Boolean(
              record.price_path_evidence?.initial_risk_reference ??
                record.pre_exit_price_path_evidence?.initial_risk_reference,
            ),
          )
          .sort(
            (left, right) => (right.timestamp ?? 0) - (left.timestamp ?? 0),
          )[0];
        const rawInitialRisk = projectInitialRiskEvidence(
          position.initial_risk_reference ??
            initialRiskAudit?.price_path_evidence?.initial_risk_reference ??
            initialRiskAudit?.pre_exit_price_path_evidence
              ?.initial_risk_reference,
          position.initial_risk_evidence_status ??
            initialRiskAudit?.initial_risk_evidence_status ??
            initialRiskAudit?.price_path_evidence
              ?.initial_risk_evidence_status ??
            initialRiskAudit?.pre_exit_price_path_evidence
              ?.initial_risk_evidence_status,
          position.initial_risk_reference
            ? 'activity.strategy_positions.initial_risk_reference'
            : 'exit_audit.price_path_evidence.initial_risk_reference',
        );
        const rowId = position.strategy
          ? 'open:' + symbol + ':' + position.strategy
          : 'open:' + symbol;
        const openOutcome: AutoTraderOutcome = {
          rowId,
          status: 'Open',
          decisionId,
          decisionAt: decisionTimes.get(decisionId),
          symbol,
          side,
          openedAt:
            entry?.timestamp ??
            latestFilledOrder?.timestamp ??
            position.last_trade_timestamp,
          quantity: Math.abs(position.quantity),
          signedQuantity: position.quantity,
          entryPrice:
            carryDetails?.spot_entry_price ?? position.average_entry_price,
          pnl: 0,
          entryFees: position.entry_fees,
          estimatedExitFeeRate: position.estimated_exit_fee_rate,
          estimatedExitSlippageBps,
          entryOrderType:
            position.entry_order_type ?? latestFilledOrder?.order_type,
          entryOrderTypes: [
            ...new Set([
              ...(position.entry_order_types ?? []),
              ...(!position.entry_order_types?.length &&
              position.entry_order_type
                ? [position.entry_order_type.split(' · ')[0]]
                : []),
              ...filledEntryOrderTypes,
            ]),
          ],
          entryOrderExpiresAt: pendingEntryOrder?.expires_at ?? undefined,
          pnlQuoteCurrency: carryDetails ? 'USDT' : quoteCurrency(symbol),
          quoteUsdRate: carryDetails
            ? (usdRates.USDT ?? 1)
            : quoteCurrency(symbol) === 'USD'
              ? 1
              : usdRates[quoteCurrency(symbol)],
          strategy: strategyLabel,
          candidateId,
          grossMfePercent:
            position.running_excursion_evidence?.gross_mfe_percent ?? null,
          grossMaePercent:
            position.running_excursion_evidence?.gross_mae_percent ?? null,
          lifetimeExcursionEvidence: position.running_excursion_evidence
            ? {
                complete: position.running_excursion_evidence.complete,
                sampleCount: finiteAuditNumber(
                  position.running_excursion_evidence.event_sample_count,
                ),
                grossMfeAtMs: finiteAuditNumber(
                  position.running_excursion_evidence.gross_mfe_at_ms,
                ),
                grossMaeAtMs: finiteAuditNumber(
                  position.running_excursion_evidence.gross_mae_at_ms,
                ),
                eventMetricsComplete:
                  position.running_excursion_evidence.complete,
                missingReasons:
                  position.running_excursion_evidence.missing_reasons,
              }
            : undefined,
          exitControlMode: position.exit_control_mode ?? undefined,
          direction: carryDetails
            ? 'Spot long / future short'
            : (entry?.direction ?? (side === 'buy' ? 'bullish' : 'bearish')),
          signalDirection:
            entry?.strategy_decision?.direction ?? entry?.direction,
          marketRegime: entry?.market_regime,
          stopLossPercent:
            position.stop_loss_active === false
              ? undefined
              : (position.stop_loss_percent ?? exitPolicy?.stop_loss_percent),
          takeProfitPercent:
            position.take_profit_active === false
              ? undefined
              : (position.take_profit_percent ??
                exitPolicy?.take_profit_percent),
          ...selectedExitParameters,
          fallbackStopLossPercent:
            typeof position.fallback_stop_loss_percent === 'number' &&
            Number.isFinite(position.fallback_stop_loss_percent)
              ? position.fallback_stop_loss_percent
              : undefined,
          fallbackTakeProfitPercent:
            typeof position.fallback_take_profit_percent === 'number' &&
            Number.isFinite(position.fallback_take_profit_percent)
              ? position.fallback_take_profit_percent
              : undefined,
          ...projectCurrentEffectiveThresholds(position, exitPolicy),
          currentThresholdCompatibility:
            position.effective_stop_loss_percent == null ||
            position.effective_take_profit_percent == null,
          exitProfileId:
            position.exit_profile_id ??
            position.exit_parameter_provenance?.profile_id ??
            undefined,
          exitProfileVersion:
            typeof position.exit_profile_version === 'number' &&
            Number.isSafeInteger(position.exit_profile_version)
              ? position.exit_profile_version
              : typeof position.exit_parameter_provenance?.profile_version ===
                    'number' &&
                  Number.isSafeInteger(
                    position.exit_parameter_provenance.profile_version,
                  )
                ? position.exit_parameter_provenance.profile_version
                : undefined,
          exitPolicyAsOfMs:
            typeof position.exit_policy_as_of_ms === 'number' &&
            Number.isFinite(position.exit_policy_as_of_ms)
              ? position.exit_policy_as_of_ms
              : typeof position.exit_parameter_provenance
                    ?.exit_policy_as_of_ms === 'number' &&
                  Number.isFinite(
                    position.exit_parameter_provenance.exit_policy_as_of_ms,
                  )
                ? position.exit_parameter_provenance.exit_policy_as_of_ms
                : undefined,
          exitParameterProvenance:
            position.exit_parameter_provenance ?? undefined,
          currentPmBarrier: position.protective_barrier ?? undefined,
          operationalPosition: position.operational_position,
          entryNotionalUsd:
            typeof position.operational_position?.entry_value_usd ===
              'number' &&
            Number.isFinite(position.operational_position.entry_value_usd)
              ? position.operational_position.entry_value_usd
              : undefined,
          initialRiskEvidence: rawInitialRisk,
          executablePricePathEvidence:
            executablePathFromAudit(initialRiskAudit) ??
            executablePathFromOpenProgress(position.price_path_evidence),
          openPathAcquisitionProgress: projectOpenPathAcquisitionProgress(
            position.price_path_evidence,
          ),
          stopLossActive: position.stop_loss_active,
          takeProfitActive: position.take_profit_active,
          strength: entry?.strength ?? null,
          scout: isScout,
          source: carryDetails
            ? 'paper-carry'
            : isScout
              ? 'scout'
              : entry?.exploratory === true
                ? 'exploratory'
                : entry?.exploratory === false
                  ? 'strict'
                  : 'unknown',
          carryDetails,
          components: componentsWithEffectiveEntryThresholds(entry),
          entryStrategyDecision: entry?.strategy_decision,
          explorationRisk: explorationRiskFromAudit(entry),
          latestStrategyEvaluation: latestStrategyEvaluation(
            strategyLabel,
            symbol,
          ),
        };
        rows.push(
          projectOpenPositionLifecycleIdentity(openOutcome, position.lifecycle),
        );
      }
      rows.sort((a, b) =>
        a.status === b.status
          ? b.openedAt - a.openedAt
          : a.status === 'Open'
            ? -1
            : 1,
      );
      this.state$.next({
        ...this.state$.value,
        rows,
        closedLedgerRows: this.ledgerRowsCache,
        operationalSummary: {
          error:
            operationalPayload.schema_version === 1
              ? undefined
              : operationalHttpStatus !== undefined
                ? `PM operational positions unavailable (HTTP ${operationalHttpStatus})`
                : 'PM operational positions route unavailable',
          capturedAtMs:
            typeof positionsData.captured_at_ms === 'number'
              ? positionsData.captured_at_ms
              : undefined,
          grossExposureUsd: positionsData.gross_exposure_usd,
          netUnrealizedUsd: positionsData.net_unrealized_usd,
          protectionExceptionCount: positionsData.protection_exception_count,
          valuationStatus: positionsData.aggregate_valuation_status,
          valuationReasons: positionsData.aggregate_valuation_reasons,
        },
        learningSummary,
        learningSummaryStatus: learningSummaryResponse?.ok
          ? parsedLearningSummary.status
          : 'unavailable',
        strategyLearning,
        autoTraderEnabled: learningData.enabled ?? false,
        autoTraderStatusAvailable: Boolean(
          useStreamSnapshot || learningResponse?.ok,
        ),
        enabledStrategies: learningData.strategies ?? [],
        strategyDiagnostics: learningData.strategy_diagnostics ?? [],
        latestStrategyBlockers: learningData.latest_strategy_blockers ?? [],
        latestSignalDiagnostic: learningData.latest_signal_diagnostic ?? '',
        latestStrategyEvaluations: latestStrategyEvaluationsWithDecisions,
        latestStrategyEvaluationsByPosition: Object.fromEntries(
          latestStrategyEvaluationByPosition,
        ),
        strategyOrders: activityData.orders ?? [],
        strictEntryGates,
        strictBaseStrengthFloor,
        strategyParameterDefaults,
        todayStrategyRealizedUsd,
        datedCarryDiagnostics,
        openStrategyPositions: strategyLots.length
          ? strategyLots.map(({ symbol, strategy }) => ({ symbol, strategy }))
          : (activityData.open_positions ?? []),
        loading: false,
        error: activitySnapshotStaleMessage(activityData),
        auditCursor: this.auditCursor,
        hasOlderLedgerTrades: false,
      });
    } catch {
      this.state$.next({
        ...this.state$.value,
        operationalSummary: this.state$.value.operationalSummary
          ? {
              ...this.state$.value.operationalSummary,
              stale: true,
              error:
                'Latest outcomes refresh failed; displayed operational values may be stale',
            }
          : null,
        loading: false,
        error: 'AutoTrader positions or closed trade audit are unavailable.',
      });
    } finally {
      this.refreshing = false;
    }
  }

  private async loadMissingEntryAudits(decisionIds: string[]) {
    const missing = decisionIds.filter(
      (decisionId) => !this.entryAuditLookupsInFlight.has(decisionId),
    );
    if (!missing.length) return;
    for (const decisionId of missing)
      this.entryAuditLookupsInFlight.add(decisionId);
    let loadedAny = false;
    try {
      for (const auditUrl of chunkEntryAuditDecisionIds(missing)) {
        const auditResponse = await uiReadRpc(auditUrl).catch(() => undefined);
        if (!auditResponse?.ok) continue;
        try {
          const page = (await auditResponse.json()) as {
            items?: AuditRecord[];
          };
          const auditsByKey = new Map(
            this.auditRows.map((record) => [
              `${record.decision_id ?? ''}:${record.stage ?? ''}`,
              record,
            ]),
          );
          for (const record of page.items ?? [])
            auditsByKey.set(
              `${record.decision_id ?? ''}:${record.stage ?? ''}`,
              record,
            );
          this.auditRows = [...auditsByKey.values()].sort(
            (left, right) => (left.timestamp ?? 0) - (right.timestamp ?? 0),
          );
          loadedAny ||= (page.items?.length ?? 0) > 0;
        } catch {
          /* Preserve existing audit rows when a targeted lookup is malformed. */
        }
      }
    } finally {
      for (const decisionId of missing)
        this.entryAuditLookupsInFlight.delete(decisionId);
      if (loadedAny && this.consumers > 0) this.scheduleRefresh(true);
    }
  }

  private async refreshInsightsAudits() {
    const now = Date.now();
    if (this.auditRefreshInFlight || now - this.auditLastAttemptAt < 30_000)
      return;
    this.auditRefreshInFlight = true;
    this.auditLastAttemptAt = now;
    try {
      const [executionResponse, gateResponse, strategyEvaluationResponse] =
        await Promise.all([
          uiReadRpc('/autotrader/audit?execution=true&limit=500').catch(
            () => undefined,
          ),
          Date.now() - this.gateAuditCache.refreshedAt >= 30_000
            ? uiReadRpc('/autotrader/audit?stage=decision&limit=1000').catch(
                () => undefined,
              )
            : Promise.resolve(undefined),
          Date.now() - this.strategyEvaluationAuditCache.refreshedAt >= 30_000
            ? uiReadRpc(
                '/autotrader/audit?stage=strategy%3Aevaluation&limit=1000',
              ).catch(() => undefined)
            : Promise.resolve(undefined),
        ]);

      let changed = false;
      if (executionResponse?.ok) {
        try {
          const page = (await executionResponse.json()) as {
            items?: AuditRecord[];
            nextCursor?: number | null;
          };
          if (this.auditRows.length === 0)
            this.auditCursor = page.nextCursor ?? null;
          const merged = new Map<string, AuditRecord>();
          for (const record of [...this.auditRows, ...(page.items ?? [])])
            merged.set(
              `${record.decision_id ?? ''}:${record.stage ?? ''}`,
              record,
            );
          this.auditRows = [...merged.values()].sort(
            (left, right) => (left.timestamp ?? 0) - (right.timestamp ?? 0),
          );
          changed = true;
        } catch {
          /* Keep the last successful execution audit page. */
        }
      }
      if (gateResponse?.ok) {
        try {
          const page = (await gateResponse.json()) as {
            items?: AuditRecord[];
          };
          if (Array.isArray(page.items)) {
            this.gateAuditCache = { records: page.items, refreshedAt: now };
            changed = true;
          }
        } catch {
          /* Keep the last successful gate audit. */
        }
      }
      if (strategyEvaluationResponse?.ok) {
        try {
          const page = (await strategyEvaluationResponse.json()) as {
            items?: AuditRecord[];
          };
          this.strategyEvaluationAuditCache = {
            records: page.items ?? [],
            refreshedAt: now,
          };
          changed = true;
        } catch {
          /* Keep the last successful strategy evaluation audit. */
        }
      }
      if (changed && this.consumers > 0) this.scheduleRefresh(true);
    } finally {
      this.auditRefreshInFlight = false;
    }
  }

  async loadOlderLedgerTrades() {
    const current = this.state$.value;
    if (current.loadingOlderLedgerTrades || !current.hasOlderLedgerTrades)
      return;
    this.state$.next({
      ...current,
      loadingOlderLedgerTrades: true,
      error: undefined,
    });
    try {
      let url: string;
      let pageKind: 'today' | 'older';
      if (this.todayTradeOffset === undefined) {
        this.state$.next({
          ...this.state$.value,
          loadingOlderLedgerTrades: false,
          hasOlderLedgerTrades: false,
        });
        return;
      }
      pageKind = 'today';
      url =
        '/positions/trades?source=auto&since_ms=' +
        this.ledgerDayStart +
        '&limit=500&offset=' +
        this.todayTradeOffset;
      const [response, auditResponse] = await Promise.all([
        sharedGet(url),
        this.auditCursor == null
          ? Promise.resolve(undefined)
          : uiReadRpc(
              '/autotrader/audit?execution=true&cursor=' +
                this.auditCursor +
                '&limit=500',
            ).catch(() => undefined),
      ]);
      if (!response.ok)
        throw new Error('Could not load older position-ledger trades');
      const page = (await response.json()) as TradesResponse;
      if (auditResponse?.ok) {
        const auditPage = (await auditResponse.json()) as {
          items?: AuditRecord[];
          nextCursor?: number | null;
        };
        const auditRows = new Map(
          this.auditRows.map((record) => [
            record.decision_id + ':' + record.stage,
            record,
          ]),
        );
        for (const record of auditPage.items ?? [])
          auditRows.set(record.decision_id + ':' + record.stage, record);
        this.auditRows = [...auditRows.values()].sort(
          (left, right) => (left.timestamp ?? 0) - (right.timestamp ?? 0),
        );
        this.auditCursor = auditPage.nextCursor ?? null;
      }
      const fetched = page.trades ?? [];
      this.olderLedgerTrades = [...this.olderLedgerTrades, ...fetched];
      if (pageKind === 'today') {
        this.todayLoadedOffset += fetched.length;
        this.todayTradeOffset = page.next_offset ?? undefined;
      } else {
        this.olderTradeOffset = page.next_offset ?? undefined;
        if (page.next_offset == null) this.olderHistoryExhausted = true;
      }
      const hasMore = this.todayTradeOffset !== undefined;
      this.persistLedgerHistory();
      this.state$.next({
        ...this.state$.value,
        loadingOlderLedgerTrades: false,
        hasOlderLedgerTrades: hasMore,
      });
      this.slippageTradeSignature = '';
      this.scheduleRefresh();
    } catch (reason) {
      this.state$.next({
        ...this.state$.value,
        loadingOlderLedgerTrades: false,
        error:
          reason instanceof Error
            ? reason.message
            : 'Could not load older position-ledger trades',
      });
    }
  }
  private ledgerHistoryStorageKey() {
    return 'autotrader-ledger-history-v1';
  }
  private restoreLedgerHistory(dayStart: number) {
    try {
      const stored = localStorage.getItem(this.ledgerHistoryStorageKey());
      if (!stored) return;
      const cache = JSON.parse(stored) as LedgerHistoryCache;
      this.olderLedgerTrades = Array.isArray(cache.trades) ? cache.trades : [];
      const sameDay = cache.dayStart === dayStart;
      this.todayTradeOffset = sameDay ? cache.todayTradeOffset : undefined;
      this.todayLoadedOffset = sameDay ? (cache.todayLoadedOffset ?? 0) : 0;
      if (!sameDay) {
        const combined = new Map<string, PositionTrade>();
        for (const trade of [
          ...(cache.recentTrades ?? []),
          ...this.olderLedgerTrades,
        ])
          combined.set(trade.id, trade);
        this.olderLedgerTrades = [...combined.values()].sort(
          (a, b) => b.timestamp - a.timestamp,
        );
      }
      this.olderTradeOffset = sameDay
        ? cache.olderTradeOffset
        : this.olderLedgerTrades.length;
      this.olderHistoryExhausted = sameDay
        ? (cache.olderHistoryExhausted ?? false)
        : false;
    } catch {
      /* Ignore unavailable or invalid browser storage. */
    }
  }
  private persistLedgerHistory() {
    try {
      const cache: LedgerHistoryCache = {
        dayStart: this.ledgerDayStart,
        trades: this.olderLedgerTrades,
        recentTrades: this.recentLedgerTrades,
        todayTradeOffset: this.todayTradeOffset,
        todayLoadedOffset: this.todayLoadedOffset,
        olderTradeOffset: this.olderTradeOffset,
        olderHistoryExhausted: this.olderHistoryExhausted,
      };
      localStorage.setItem(
        this.ledgerHistoryStorageKey(),
        JSON.stringify(cache),
      );
    } catch {
      /* Keep pagination working if browser storage is full or unavailable. */
    }
  }
  async loadOlderAudit() {
    const cursor = this.state$.value.auditCursor;
    if (cursor == null || this.state$.value.loadingOlderAudit) return;
    this.state$.next({ ...this.state$.value, loadingOlderAudit: true });
    try {
      const response = await uiReadRpc(
        `/autotrader/audit?execution=true&cursor=${cursor}&limit=500`,
      );
      if (!response.ok)
        throw new Error('Could not load older execution history');
      const page = (await response.json()) as {
        items?: AuditRecord[];
        nextCursor?: number | null;
      };
      const rows = new Map(
        this.auditRows.map((record) => [
          `${record.decision_id ?? ''}:${record.stage ?? ''}`,
          record,
        ]),
      );
      for (const record of page.items ?? [])
        rows.set(`${record.decision_id ?? ''}:${record.stage ?? ''}`, record);
      this.auditRows = [...rows.values()].sort(
        (left, right) => (left.timestamp ?? 0) - (right.timestamp ?? 0),
      );
      this.auditCursor = page.nextCursor ?? null;
      this.state$.next({ ...this.state$.value, loadingOlderAudit: false });
      await this.refresh();
    } catch (error) {
      this.state$.next({
        ...this.state$.value,
        loadingOlderAudit: false,
        error:
          error instanceof Error
            ? error.message
            : 'Could not load older execution history',
      });
    }
  }
  private canonicalExits(exits: AuditRecord[]) {
    const externalFillIds = new Set(
      exits
        .filter((row) => row.exit_order_type === 'external-ledger-fill')
        .flatMap(
          (row) =>
            row.exit_fills
              ?.map((fill) => fill.parent_order_id)
              .filter((id): id is string => Boolean(id)) ?? [],
        ),
    );
    return exits.filter(
      (row) =>
        !(
          row.exit_order_type === 'StopMarket' &&
          row.barrier_order_id &&
          externalFillIds.has(row.barrier_order_id)
        ),
    );
  }
}
