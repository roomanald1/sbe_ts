import { useEffect, useRef, useState } from 'react';
import { uiReadRpc } from '../ui_read_api';
import { autoTraderRpc } from '../auto_trader_rsocket';
import {
  activatePortfolioEntry,
  loadPortfolioRuntimeState,
  rollbackPortfolioRevision,
  type PortfolioRuntimeState,
} from '../portfolio_activation';
import { qeprFinalSelection } from './qepr-final-selection-v1';
import '../styles/qepr_candidate_catalog.css';

type QeprCandidate = {
  candidateId: string;
  // Native and historical catalogue rows can expose market identity without
  // an executable configuration payload; configured QEPR rows prefer config.
  symbol?: string;
  timeframe?: string;
  sourceKind: 'historical' | 'configuration_fixture' | 'native_metadata_only';
  selectedInResearch: boolean;
  executableConfigurationAvailable: boolean;
  parityValidated: boolean | null;
  parityStatus: string;
  parityEvidence: string;
  executionContract?: {
    kind?: string;
    entry?: unknown;
    exit?: unknown;
    symbolPolicy?: string;
    timeframePolicy?: string;
    directionPolicy?: string;
    sourceDirectionSemantics?: string;
    recommendedExecutionMode?: string;
    bearishEntryPolicy?: string;
    shortOpenCapabilityRequired?: boolean;
  };
  configurationHash: string | null;
  configuration?: Record<string, unknown>;
  researchDescriptor?: string;
  registrations: Array<{
    configurationVersion?: number;
    contentHash?: string;
    hashMatchesResearchFixture?: boolean;
    registered?: boolean;
    loaded?: boolean;
    enabled?: boolean;
    automaticPromotion?: boolean;
    paperAuthorized?: boolean | null;
    validationState?: string;
    promotionState?: string;
  }>;
  registrationStatus: 'available' | 'unknown';
  paperGateStatus: 'available' | 'unknown';
  observationStatus: 'available' | 'unknown';
  observationRegistered: boolean | null;
  observationRegistrationHashMatchesResearchFixture: boolean | null;
  observationRegistrationAtMs: number | null;
  observationEvaluationCount: number | null;
  observationEvaluationCountStatus: string;
  observationRecordsRetained: number | null;
  observationLastEvaluationAtMs: number | null;
  observationLastBlocker: Record<string, unknown> | null;
  observationRuntimeStatus: string;
  evaluating: boolean | null;
  observationRecordCount: number | null;
  evaluationCount: number | null;
  evaluationCountStatus: string;
  lastEvaluationAtMs: number | null;
  paperOrdersAttempted: number | null;
  paperOrderEvidenceStatus: string;
  blockedStage: string;
  blockedReason: string;
  execution?: {
    registered?: boolean;
    loaded?: boolean;
    configurationHash?: string | null;
    exactHashMatchesFrozen?: boolean;
    approvalStatus?:
      | 'unapproved'
      | 'paper_enabled'
      | 'expired_or_invalid'
      | 'disabled';
    approvalEnabled?: boolean;
    approvalExpiresAtMs?: number | null;
    strictExecutionEligible?: boolean;
    stateAvailable?: boolean;
    executionDestination?: string | null;
    entriesPaused?: boolean | null;
    autoTraderEnabled?: boolean | null;
    entryPermitted?: boolean | null;
    portfolioStatus?: 'enabled' | 'disabled' | 'blocked' | 'paused' | string;
    activationEligible?: boolean;
    activationBlockers?: string[];
    exploratoryExecutionEnabled?: boolean | null;
    lastEvaluationAtMs?: number | null;
    lastDecision?: {
      entryConditionsMet?: boolean;
      regimeConditionsMet?: boolean;
      eligible?: boolean;
      eligibleSignalEmitted?: boolean;
      symbol?: string;
      timeframe?: string;
      sourceCandleIdentity?: string;
      predicateEvidence?: Array<{
        predicateId?: string;
        predicate_id?: string;
        outcome?: string;
        observedValue?: boolean | null;
        observed_value?: boolean | null;
      }>;
    } | null;
    evaluationCount24h?: number | null;
    eligibleSignalCount24h?: number | null;
    lastEligibleSignalAtMs?: number | null;
    evaluationEvidenceStatus?: string;
    observationLastEvaluationAtMs?: number | null;
    currentPositionCount?: number | null;
    openPositions?: Array<{
      symbol: string;
      side: 'long' | 'short';
      quantity: number;
      averageEntryPrice?: number | null;
      realizedPnl?: number | null;
    }> | null;
    openOrderCount?: number | null;
    orderRealizedPnl?: number | null;
    positionRealizedPnl?: number | null;
    attributedActivityStatus?: string;
  };
};

type QeprCatalog = {
  schemaVersion: number;
  catalogVersion: string;
  strategyCount?: number;
  selectedCandidateCount: number | null;
  fixtureBackedCandidateCount: number;
  nativeMetadataOnlyCandidateCount: number;
  parityValidatedCandidateCount: number | null;
  observationReadyCandidateCount: number | null;
  sourceStatus: string;
  candidates: QeprCandidate[];
};

export const qeprCandidateFamily = (id: string) => {
  if (id.startsWith('DAY')) return 'Daily explicit';
  if (id.startsWith('DE')) return 'Dynamic exit';
  if (id.startsWith('MR')) return 'Market regime';
  if (id.startsWith('MT')) return 'Multitimeframe';
  return 'Native QEPR';
};
const strategyFamily = (candidate: QeprCandidate) =>
  candidate.sourceKind === 'historical'
    ? candidate.candidateId
        .replaceAll('-', ' ')
        .replace(/\b\w/g, (letter) => letter.toUpperCase())
    : candidate.sourceKind === 'native_metadata_only'
      ? (candidate.researchDescriptor ?? 'Native strategy')
      : qeprCandidateFamily(candidate.candidateId);

const record = (value: unknown): Record<string, unknown> | undefined =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;

export const qeprResearchCandidate = (candidateId: string) =>
  qeprFinalSelection.candidates.find(
    (candidate) => candidate.candidateId === candidateId,
  );

const researchForRow = (candidate: QeprCandidate) =>
  candidate.sourceKind === 'historical'
    ? undefined
    : qeprResearchCandidate(candidate.candidateId);

export const strategyResearchLabel = (candidate: QeprCandidate) =>
  candidate.sourceKind === 'historical'
    ? 'Historical evaluator; QEPR final-selection evidence is not applicable'
    : qeprResearchCandidate(candidate.candidateId)
      ? 'QEPR final-selection evidence available'
      : 'No matching QEPR final-selection record';

/** Historical strategies expose realized P&L from their attributed positions;
 * QEPR candidates expose it from attributable order history. Keep these
 * populations separate rather than presenting an order-only null as no P&L. */
export const strategyActualRealizedPnl = (candidate: QeprCandidate) =>
  candidate.sourceKind === 'historical'
    ? candidate.execution?.positionRealizedPnl
    : candidate.execution?.orderRealizedPnl;

const researchIdentity = (candidate: QeprCandidate) => {
  if (candidate.sourceKind === 'historical') {
    const contract = candidate.executionContract;
    return [
      contract?.symbolPolicy ??
        'Historical evaluator market scope not declared',
      contract?.timeframePolicy ??
        'Historical evaluator timeframe not declared',
      contract?.directionPolicy ??
        'Historical evaluator direction not declared',
    ].join(' · ');
  }
  const market = record(candidate.configuration?.market);
  const symbols = Array.isArray(market?.symbols)
    ? market.symbols.filter(
        (symbol): symbol is string => typeof symbol === 'string',
      )
    : [];
  const timeframe =
    typeof market?.signalTimeframe === 'string' ? market.signalTimeframe : null;
  const direction =
    typeof market?.direction === 'string' ? market.direction : null;
  if (candidate.sourceKind === 'native_metadata_only')
    return candidate.researchDescriptor ?? 'Native descriptor unavailable';
  return [
    symbols.length ? symbols.join(', ') : 'Symbols unavailable',
    timeframe ?? 'Timeframe unavailable',
    direction ?? 'Direction unavailable',
  ].join(' · ');
};

export const qeprJsonOrUnavailable = (value: unknown, label: string) =>
  value === undefined || value === null
    ? `${label} unavailable in the executable candidate configuration.`
    : JSON.stringify(value, null, 2);

const unavailableCatalog = (): QeprCatalog => ({
  schemaVersion: 1,
  catalogVersion: 'unavailable',
  selectedCandidateCount: null,
  fixtureBackedCandidateCount: 0,
  nativeMetadataOnlyCandidateCount: 0,
  parityValidatedCandidateCount: null,
  observationReadyCandidateCount: null,
  sourceStatus: 'unavailable',
  // No fallback identity list: unavailable backend means no catalogue rows.
  candidates: [],
});

const formatCount = (value: number | null | undefined) =>
  typeof value === 'number' && Number.isFinite(value)
    ? value.toLocaleString()
    : 'Unknown';

const annualResearchSummary = (candidateId: string) => {
  const candidate = qeprResearchCandidate(candidateId);
  if (!candidate) return 'No matching final-selection evidence.';
  return candidate.annualResults
    .map(
      (year) =>
        `${year.year}: ${year.trades} trades · mean ${year.meanNetReturnPerTradePct} · sum ${year.sumNetTradeReturnsPct}`,
    )
    .join('\n');
};

const registrationFor = (candidate: QeprCandidate) =>
  candidate.registrations.at(-1);

export const qeprExecutionStatus = (
  candidate: QeprCandidate,
  activeStatus?: string,
) => {
  const execution = candidate.execution;
  if (candidate.sourceKind === 'historical') {
    if (execution?.stateAvailable === false) return 'Unknown';
    const status = activeStatus ?? execution?.portfolioStatus;
    if (status === 'blocked') return 'Blocked';
    if (status !== 'enabled') return 'Disabled';
    if (
      execution?.entriesPaused !== false ||
      execution?.autoTraderEnabled === false
    )
      return 'Paused';
    return execution?.entryPermitted === true ? 'Enabled' : 'Blocked';
  }
  if (candidate.sourceKind === 'native_metadata_only') return 'Blocked';
  if (
    execution?.stateAvailable === false ||
    (!execution && candidate.observationRegistered === null)
  )
    return 'Unknown';
  if ((execution?.currentPositionCount ?? 0) > 0) return 'In open position';
  const status = activeStatus ?? execution?.portfolioStatus;
  if (status === 'blocked') return 'Blocked';
  if (status === 'disabled' && execution?.activationEligible === true)
    return 'Disabled';
  if (!execution?.registered) {
    return candidate.observationRegistered === true
      ? 'Observation-only'
      : 'Blocked';
  }
  if (execution.approvalStatus !== 'paper_enabled') return 'Blocked';
  if (
    execution.entriesPaused !== false ||
    execution.autoTraderEnabled === false
  )
    return 'Paused';
  return execution.entryPermitted === true ? 'Paper-enabled' : 'Blocked';
};

export const strategyActivationBlocker = (candidate: QeprCandidate) => {
  if (candidate.sourceKind === 'native_metadata_only')
    return (
      candidate.blockedReason ||
      'Executable detector and exit semantics are unavailable.'
    );
  const execution = candidate.execution;
  if (!execution || execution.stateAvailable === false)
    return 'Authoritative runtime state is unavailable.';
  if (execution.entriesPaused === true)
    return 'Global entry pause is active; enabled strategies cannot open new positions.';
  if (execution.autoTraderEnabled === false) return 'AutoTrader is disabled.';
  if (execution.exploratoryExecutionEnabled !== false)
    return 'Exploratory execution is not confirmed disabled.';
  if (execution.executionDestination !== 'Paper Exchange')
    return 'Paper Exchange-only routing is not confirmed.';
  if (execution.activationBlockers?.length)
    return execution.activationBlockers.join('; ');
  if (
    candidate.sourceKind === 'historical' &&
    execution.activationEligible !== true
  )
    return 'Historical execution eligibility is not present in the authoritative Read Service projection.';
  if (
    execution.activationEligible === true &&
    execution.portfolioStatus !== 'enabled' &&
    execution.entryPermitted === false
  )
    return 'Eligible to enable; new entries remain disabled until portfolio activation.';
  if (execution.entryPermitted === false)
    return 'Strict execution admission is blocked; inspect approval and runtime gates.';
  return candidate.blockedReason || 'No activation blocker reported.';
};

export const configMarket = (candidate: QeprCandidate) => {
  if (candidate.sourceKind === 'historical') {
    const contract = candidate.executionContract;
    return `${contract?.symbolPolicy ?? 'Historical evaluator market scope not declared'} · ${contract?.timeframePolicy ?? 'timeframe not declared'}`;
  }
  const market = record(candidate.configuration?.market);
  const symbols = Array.isArray(market?.symbols)
    ? market.symbols.filter(
        (symbol): symbol is string => typeof symbol === 'string',
      )
    : [];
  const timeframe =
    typeof market?.signalTimeframe === 'string'
      ? market.signalTimeframe
      : (candidate.timeframe ?? 'timeframe unavailable');
  const visibleSymbols = symbols.slice(0, 2).join(', ');
  const remainingSymbols = symbols.length - 2;
  const compactSymbols =
    remainingSymbols > 0
      ? `${visibleSymbols} +${remainingSymbols} more`
      : visibleSymbols || candidate.symbol || 'Market unavailable';
  return `${compactSymbols} · ${timeframe}`;
};

const decisionSummary = (candidate: QeprCandidate) => {
  const decision = candidate.execution?.lastDecision;
  if (!decision) return 'No persisted candidate decision';
  const failedPredicates = (decision.predicateEvidence ?? [])
    .filter((predicate) => predicate.outcome === 'fail')
    .map((predicate) => {
      const predicateId = predicate.predicateId ?? predicate.predicate_id;
      const observedValue = predicate.observedValue ?? predicate.observed_value;
      return predicateId
        ? `${predicateId}=${observedValue ?? 'unavailable'}`
        : undefined;
    })
    .filter((predicateId): predicateId is string => Boolean(predicateId));
  const predicateReason = failedPredicates.length
    ? ` · failed: ${failedPredicates.join(', ')}`
    : '';
  const signal =
    decision.eligibleSignalEmitted === true
      ? 'qualifying signal emitted; downstream admission/order evidence is shown separately'
      : decision.eligible === false
        ? 'no qualifying signal emitted'
        : 'signal outcome unknown';
  return `entry ${decision.entryConditionsMet === true ? 'pass' : decision.entryConditionsMet === false ? 'fail' : 'unknown'} · regime ${decision.regimeConditionsMet === true ? 'pass' : decision.regimeConditionsMet === false ? 'fail' : 'unknown'} · ${signal}${predicateReason}`;
};

const blockerLabel = (candidate: QeprCandidate) => {
  if (candidate.sourceKind === 'historical')
    return candidate.execution?.entryPermitted === true
      ? 'Historical strategy selected in runtime controls'
      : 'Historical strategy is disabled for new entries';
  if (candidate.observationRegistered === null)
    return 'Read Service unavailable; runtime and parity evidence unknown';
  if (!candidate.executableConfigurationAvailable)
    return 'Detector / exit semantics incomplete';
  if (!candidate.parityValidated) return candidate.parityEvidence;
  if (candidate.observationLastBlocker) {
    const explanation = candidate.observationLastBlocker.explanation;
    return typeof explanation === 'string'
      ? explanation
      : 'Observation blocker is recorded; explanation unavailable';
  }
  if (!candidate.observationRegistered)
    return 'Not registered in the separate observation-only registry';
  if ((candidate.observationEvaluationCount ?? 0) > 0)
    return 'No current observation blocker is recorded';
  return 'Registered, but no persisted completed-candle evaluation is recorded';
};

export function QeprCandidateCatalogPanel() {
  const [catalog, setCatalog] = useState<QeprCatalog | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selectedCandidateId, setSelectedCandidateId] = useState<string | null>(
    null,
  );
  const [portfolio, setPortfolio] = useState<PortfolioRuntimeState | null>(
    null,
  );
  const [portfolioError, setPortfolioError] = useState<string | null>(null);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [busyCandidateId, setBusyCandidateId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const inspectorRef = useRef<HTMLElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    void uiReadRpc('/strategy-catalogue', undefined, controller.signal)
      .then(async (response) => {
        if (!response.ok)
          throw new Error(`Read Service returned ${response.status}`);
        setCatalog((await response.json()) as QeprCatalog);
        setError(null);
      })
      .catch((reason: unknown) => {
        if (!controller.signal.aborted) {
          setCatalog(null);
          setError(
            reason instanceof Error ? reason.message : 'Catalog unavailable',
          );
        }
      });
    void autoTraderRpc('GET', '/positions/auto-trader/portfolio')
      .then(async (response) => {
        if (!response.ok) {
          const detail = await response.text();
          throw new Error(detail || `AutoTrader returned ${response.status}`);
        }
        setPortfolio((await response.json()) as PortfolioRuntimeState);
        setPortfolioError(null);
      })
      .catch((reason: unknown) => {
        setPortfolio(null);
        setPortfolioError(
          reason instanceof Error
            ? reason.message
            : 'Portfolio runtime state unavailable',
        );
      });
    return () => controller.abort();
  }, []);

  const refreshPortfolioView = async () => {
    setRefreshing(true);
    try {
      const [catalogueResponse, nextPortfolio] = await Promise.all([
        uiReadRpc(`/strategy-catalogue?refresh=${Date.now()}`),
        loadPortfolioRuntimeState(),
      ]);
      if (!catalogueResponse.ok)
        throw new Error(
          `Catalogue refresh returned ${catalogueResponse.status}`,
        );
      setCatalog((await catalogueResponse.json()) as QeprCatalog);
      setPortfolio(nextPortfolio);
      setError(null);
      setPortfolioError(null);
    } catch (reason) {
      setPortfolioError(
        reason instanceof Error ? reason.message : 'Portfolio refresh failed',
      );
    } finally {
      setRefreshing(false);
    }
  };

  const changePortfolioEntry = async (candidate: QeprCandidate) => {
    const activeRevision = portfolio?.activeRevision;
    const currentEntry = activeRevision?.entries[candidate.candidateId];
    if (!activeRevision || !currentEntry) {
      setPortfolioError(
        'Authoritative active portfolio revision is unavailable.',
      );
      return;
    }
    const enabling = currentEntry.status !== 'enabled';
    const blockers = candidate.execution?.activationBlockers ?? [];
    if (enabling && candidate.execution?.activationEligible !== true) {
      setPortfolioError(
        blockers.length
          ? blockers.join('; ')
          : 'Strategy activation is not eligible.',
      );
      return;
    }
    const hash =
      currentEntry.configurationHash ??
      candidate.configurationHash ??
      candidate.execution?.configurationHash ??
      'unavailable hash';
    const confirmed = window.confirm(
      enabling
        ? `Enable ${candidate.candidateId} (${hash}) for new Paper Exchange entries in a new immutable portfolio revision? Existing positions will not be changed.`
        : `Disable ${candidate.candidateId} for new entries in a new immutable portfolio revision? Existing positions will remain open and managed.`,
    );
    if (!confirmed) return;

    setBusyCandidateId(candidate.candidateId);
    setPortfolioError(null);
    setActionMessage(null);
    try {
      const result = await activatePortfolioEntry(
        activeRevision,
        candidate.candidateId,
        enabling,
        candidate.sourceKind,
        autoTraderRpc,
        candidate.executionContract?.recommendedExecutionMode ?? 'paper',
      );
      setPortfolio(result);
      setActionMessage(
        `${candidate.candidateId} ${enabling ? 'enabled' : 'disabled'} in authoritative revision ${result.activeRevision?.revisionId ?? 'unknown'}. Existing positions were not closed or reconfigured.`,
      );
      // Fetch a fresh projection after the durable activation. The query key
      // is unique so the browser does not reuse a pre-activation cache entry.
      const response = await uiReadRpc(
        `/strategy-catalogue?refresh=${Date.now()}`,
      );
      if (!response.ok)
        throw new Error(`Catalogue refresh returned ${response.status}`);
      setCatalog((await response.json()) as QeprCatalog);
    } catch (reason) {
      setPortfolioError(
        reason instanceof Error
          ? reason.message
          : 'Portfolio activation failed',
      );
      // The durable API rejects stale edits before mutation. Refresh so the
      // displayed revision and blockers are current after any failure.
      try {
        setPortfolio(await loadPortfolioRuntimeState());
      } catch {
        // Keep the original activation error visible; unavailable state stays
        // fail-closed and can be refreshed explicitly.
      }
    } finally {
      setBusyCandidateId(null);
    }
  };

  const rollbackPortfolio = async (targetRevisionId: string) => {
    const activeRevision = portfolio?.activeRevision;
    if (!activeRevision) {
      setPortfolioError(
        'Authoritative active portfolio revision is unavailable.',
      );
      return;
    }
    if (
      !window.confirm(
        `Create a new immutable revision by rolling back to ${targetRevisionId}? Existing positions will retain their current configuration and exit management.`,
      )
    )
      return;
    setBusyCandidateId(`rollback:${targetRevisionId}`);
    setPortfolioError(null);
    setActionMessage(null);
    try {
      const result = await rollbackPortfolioRevision(
        activeRevision,
        targetRevisionId,
      );
      setPortfolio(result);
      setActionMessage(
        `Rollback activated as revision ${result.activeRevision?.revisionId ?? 'unknown'} (target ${targetRevisionId}).`,
      );
      const response = await uiReadRpc(
        `/strategy-catalogue?refresh=${Date.now()}`,
      );
      if (!response.ok)
        throw new Error(`Catalogue refresh returned ${response.status}`);
      setCatalog((await response.json()) as QeprCatalog);
    } catch (reason) {
      setPortfolioError(
        reason instanceof Error ? reason.message : 'Portfolio rollback failed',
      );
      try {
        setPortfolio(await loadPortfolioRuntimeState());
      } catch {
        // Keep the original rollback error visible and leave controls fail-closed.
      }
    } finally {
      setBusyCandidateId(null);
    }
  };

  const displayCatalog = catalog ?? (error ? unavailableCatalog() : null);
  const knownCandidates = displayCatalog?.candidates ?? [];
  const selectedCandidate = knownCandidates.find(
    (candidate) => candidate.candidateId === selectedCandidateId,
  );
  const selectedResearch = selectedCandidate
    ? researchForRow(selectedCandidate)
    : undefined;

  useEffect(() => {
    if (!selectedCandidateId) return;
    inspectorRef.current?.focus({ preventScroll: true });
  }, [selectedCandidateId]);

  return (
    <section className="qepr-catalog" aria-label="Strategy performance">
      <header className="qepr-catalog__heading">
        <div>
          <h2>Strategy performance</h2>
          <p>Realized paper P&amp;L beside retrospective backtest results.</p>
        </div>
        <span role="status">
          {catalog
            ? `${catalog.strategyCount ?? catalog.candidates.length} strategies · ${catalog.selectedCandidateCount ?? 'Unknown'} selected · active revision ${portfolio?.activeRevision?.revisionId ?? 'Unknown'}`
            : error
              ? `Data unavailable · ${error}`
              : 'Loading strategies…'}
        </span>
      </header>

      <div className="qepr-catalog__portfolio-toolbar">
        <span>
          Active portfolio revision:{' '}
          <strong>
            {portfolio?.activeRevision?.revisionId ?? 'Unavailable'}
          </strong>
        </span>
        <button
          type="button"
          onClick={() => void refreshPortfolioView()}
          disabled={refreshing}
        >
          {refreshing ? 'Refreshing…' : 'Refresh portfolio state'}
        </button>
      </div>
      {!!portfolio?.revisionHistory &&
        Object.keys(portfolio.revisionHistory).length > 0 && (
          <details className="qepr-catalog__revision-history">
            <summary>Immutable revision history · rollback</summary>
            <ul>
              {Object.values(portfolio.revisionHistory)
                .sort((left, right) => right.revision - left.revision)
                .map((revision) => (
                  <li key={revision.revisionId}>
                    <code>{revision.revisionId}</code>
                    <span>
                      {revision.provenance} ·{' '}
                      {new Date(revision.createdAtMs).toLocaleString()}
                    </span>
                    <button
                      type="button"
                      disabled={busyCandidateId !== null}
                      onClick={() =>
                        void rollbackPortfolio(revision.revisionId)
                      }
                    >
                      Roll back to revision
                    </button>
                  </li>
                ))}
            </ul>
          </details>
        )}
      {portfolioError && (
        <p className="qepr-catalog__portfolio-message is-error" role="alert">
          {portfolioError}
        </p>
      )}
      {actionMessage && (
        <p className="qepr-catalog__portfolio-message" role="status">
          {actionMessage}
        </p>
      )}

      <div className="qepr-catalog__performance-layout">
        <div className="qepr-catalog__table-wrap qepr-catalog__execution-table-wrap">
          <table aria-label="Strategy actual and backtested performance">
            <colgroup>
              <col className="qepr-catalog__column-strategy" />
              <col className="qepr-catalog__column-actual" />
              <col className="qepr-catalog__column-backtest" />
              <col className="qepr-catalog__column-evidence" />
              <col className="qepr-catalog__column-runtime" />
            </colgroup>
            <thead>
              <tr>
                <th>Strategy</th>
                <th>Actual · net realized P&amp;L*</th>
                <th>Backtest · mean / win rate</th>
                <th>Evidence</th>
                <th>Runtime · portfolio control</th>
              </tr>
            </thead>
            <tbody>
              {knownCandidates.map((candidate) => {
                const execution = candidate.execution;
                const activeEntry =
                  portfolio?.activeRevision?.entries[candidate.candidateId];
                const currentPortfolioStatus =
                  activeEntry?.status ?? execution?.portfolioStatus;
                const blockers = execution?.activationBlockers ?? [];
                const activationTitle =
                  execution?.activationEligible === true
                    ? 'Eligible after explicit confirmation; activation creates a new immutable revision.'
                    : blockers.length
                      ? blockers.join('; ')
                      : strategyActivationBlocker(candidate);
                const research = researchForRow(candidate);
                const realizedPnl = strategyActualRealizedPnl(candidate);
                const inspected = selectedCandidateId === candidate.candidateId;
                return (
                  <tr
                    key={`performance-${candidate.candidateId}`}
                    className={inspected ? 'is-selected' : undefined}
                  >
                    <th scope="row">
                      <button
                        type="button"
                        className="qepr-catalog__candidate-link"
                        aria-label={`Inspect ${strategyFamily(candidate)} details`}
                        aria-expanded={inspected}
                        onClick={() =>
                          setSelectedCandidateId(
                            inspected ? null : candidate.candidateId,
                          )
                        }
                      >
                        <span>{strategyFamily(candidate)}</span>
                        <small title={researchIdentity(candidate)}>
                          {configMarket(candidate)}
                        </small>
                      </button>
                    </th>
                    <td
                      className={
                        realizedPnl == null
                          ? 'is-unavailable'
                          : realizedPnl >= 0
                            ? 'is-positive'
                            : 'is-negative'
                      }
                    >
                      <strong>
                        {realizedPnl == null
                          ? 'Unavailable'
                          : `${realizedPnl >= 0 ? '+' : ''}${realizedPnl.toFixed(2)}`}
                      </strong>
                      <small>
                        {execution?.currentPositionCount == null
                          ? 'position count unknown'
                          : `${execution.currentPositionCount} open position${execution.currentPositionCount === 1 ? '' : 's'}`}
                      </small>
                      {execution?.openPositions?.length ? (
                        <small className="qepr-catalog__actual-position-list">
                          {execution.openPositions
                            .map(
                              (position) =>
                                `${position.symbol} ${position.side} ${position.quantity.toLocaleString(undefined, { maximumFractionDigits: 8 })}`,
                            )
                            .join(' · ')}
                        </small>
                      ) : null}
                    </td>
                    <td
                      className={
                        candidate.sourceKind === 'historical'
                          ? 'is-unavailable'
                          : research
                            ? (Number.parseFloat(
                                research.meanNetReturnPerTradePct,
                              ) || 0) >= 0
                              ? 'is-positive'
                              : 'is-negative'
                            : 'is-unavailable'
                      }
                    >
                      <strong>
                        {candidate.sourceKind === 'historical'
                          ? 'Not applicable'
                          : (research?.meanNetReturnPerTradePct ??
                            'No backtest')}
                      </strong>
                      <small>
                        {candidate.sourceKind === 'historical' ? (
                          strategyResearchLabel(candidate)
                        ) : research ? (
                          <>
                            <span
                              className={
                                (Number.parseFloat(research.winRatePct) || 0) >=
                                50
                                  ? 'qepr-catalog__win-rate is-positive'
                                  : 'qepr-catalog__win-rate is-negative'
                              }
                            >
                              {research.winRatePct}
                            </span>{' '}
                            wins · {research.tradeCount} trades
                          </>
                        ) : (
                          'No matching final-selection record'
                        )}
                      </small>
                    </td>
                    <td>
                      <span
                        className={`qepr-catalog__status qepr-catalog__status--${candidate.parityValidated === true ? 'pass' : candidate.parityValidated === false ? 'fail' : 'unknown'}`}
                      >
                        {candidate.sourceKind === 'historical'
                          ? 'Historical contract'
                          : candidate.parityValidated === true
                            ? 'Parity passed'
                            : candidate.parityValidated === false
                              ? 'Not validated'
                              : 'Unknown'}
                      </span>
                    </td>
                    <td>
                      <span
                        className={`qepr-catalog__status qepr-catalog__status--${execution?.entryPermitted ? 'pass' : execution?.entryPermitted === false ? 'fail' : 'unknown'}`}
                      >
                        {qeprExecutionStatus(candidate, currentPortfolioStatus)}
                      </span>
                      <small className="qepr-catalog__portfolio-blockers">
                        {currentPortfolioStatus === 'enabled'
                          ? execution?.entryPermitted === true
                            ? 'New entries permitted'
                            : strategyActivationBlocker(candidate)
                          : execution?.activationEligible === true
                            ? 'Eligible to enable; confirmation required'
                            : strategyActivationBlocker(candidate)}
                      </small>
                      <button
                        type="button"
                        className="qepr-catalog__portfolio-action"
                        disabled={
                          busyCandidateId !== null ||
                          !activeEntry ||
                          (currentPortfolioStatus !== 'enabled' &&
                            execution?.activationEligible !== true)
                        }
                        title={activationTitle}
                        onClick={() => void changePortfolioEntry(candidate)}
                      >
                        {busyCandidateId === candidate.candidateId
                          ? 'Saving…'
                          : currentPortfolioStatus === 'enabled'
                            ? 'Disable new entries'
                            : execution?.activationEligible === true
                              ? 'Enable paper entries'
                              : 'Blocked'}
                      </button>
                    </td>
                  </tr>
                );
              })}
              {knownCandidates.length === 0 && (
                <tr>
                  <td colSpan={5} className="qepr-catalog__empty-state">
                    {error
                      ? 'Strategy data is unavailable.'
                      : 'Loading strategy performance…'}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
        {selectedCandidate && (
          <aside
            ref={inspectorRef}
            tabIndex={-1}
            className="qepr-catalog__inspector"
            role="dialog"
            aria-modal="false"
            aria-label={`${selectedCandidate.candidateId} research and runtime details`}
          >
            <header>
              <div>
                <h3>{strategyFamily(selectedCandidate)}</h3>
                <p>{researchIdentity(selectedCandidate)}</p>
              </div>
              <button
                type="button"
                onClick={() => setSelectedCandidateId(null)}
              >
                Close
              </button>
            </header>
            <dl>
              <div>
                <dt>Open position count</dt>
                <dd>
                  {selectedCandidate.execution?.currentPositionCount == null
                    ? 'Unavailable'
                    : selectedCandidate.execution.currentPositionCount}
                </dd>
              </div>
              <div>
                <dt>
                  Net realized P&amp;L ·{' '}
                  {selectedCandidate.sourceKind === 'historical'
                    ? 'positions'
                    : 'orders'}
                </dt>
                <dd>
                  {strategyActualRealizedPnl(selectedCandidate) == null
                    ? 'Unavailable'
                    : strategyActualRealizedPnl(selectedCandidate)?.toFixed(2)}
                </dd>
              </div>
              <div>
                <dt>Actual position details</dt>
                <dd>
                  {selectedCandidate.execution?.openPositions == null ? (
                    'Position details unavailable'
                  ) : selectedCandidate.execution.openPositions.length === 0 ? (
                    'No open positions'
                  ) : (
                    <ul className="qepr-catalog__actual-position-list">
                      {selectedCandidate.execution.openPositions.map(
                        (position) => (
                          <li key={position.symbol}>
                            <strong>{position.symbol}</strong> · {position.side}{' '}
                            · qty{' '}
                            {position.quantity.toLocaleString(undefined, {
                              maximumFractionDigits: 8,
                            })}
                            {position.averageEntryPrice == null
                              ? ' · entry unavailable'
                              : ` · entry ${position.averageEntryPrice.toLocaleString(undefined, { maximumFractionDigits: 8 })}`}
                            {position.realizedPnl == null
                              ? ' · net realized P&L unavailable'
                              : ` · net realized P&L ${position.realizedPnl >= 0 ? '+' : ''}${position.realizedPnl.toFixed(2)}`}
                          </li>
                        ),
                      )}
                    </ul>
                  )}
                </dd>
              </div>
              <div>
                <dt>Backtest mean net return / trade</dt>
                <dd>
                  {selectedResearch?.meanNetReturnPerTradePct ??
                    'No matching backtest'}
                </dd>
              </div>
              <div>
                <dt>Backtest win rate · sample</dt>
                <dd>
                  {selectedResearch
                    ? `${selectedResearch.winRatePct} · ${selectedResearch.tradeCount} trades`
                    : 'Unavailable'}
                </dd>
              </div>
              <div>
                <dt>Execution state</dt>
                <dd>
                  {qeprExecutionStatus(selectedCandidate)} ·{' '}
                  {selectedCandidate.execution?.entryPermitted == null
                    ? 'entry permission unknown'
                    : selectedCandidate.execution.entryPermitted
                      ? 'entry permitted'
                      : 'entry blocked'}
                </dd>
              </div>
              {selectedCandidate.sourceKind === 'historical' && (
                <div>
                  <dt>Historical execution contract</dt>
                  <dd>
                    {selectedCandidate.executionContract?.directionPolicy ??
                      'Direction policy unavailable'}
                    {' · '}
                    {selectedCandidate.executionContract
                      ?.recommendedExecutionMode === 'paper_long_only'
                      ? 'paper_long_only; bearish entries rejected before order admission'
                      : selectedCandidate.executionContract
                            ?.shortOpenCapabilityRequired
                        ? 'short-open capability required'
                        : 'no short-open capability requirement recorded'}
                    <details>
                      <summary>Entry and exit semantics</summary>
                      <pre>
                        {JSON.stringify(
                          {
                            entry: selectedCandidate.executionContract?.entry,
                            exit: selectedCandidate.executionContract?.exit,
                          },
                          null,
                          2,
                        )}
                      </pre>
                    </details>
                  </dd>
                </div>
              )}
              <div>
                <dt>Latest evaluation</dt>
                <dd>
                  {selectedCandidate.execution?.lastEvaluationAtMs
                    ? new Date(
                        selectedCandidate.execution.lastEvaluationAtMs,
                      ).toLocaleString()
                    : 'No executable evaluation recorded'}{' '}
                  · {decisionSummary(selectedCandidate)}
                </dd>
              </div>
              <div>
                <dt>Attribution coverage</dt>
                <dd>
                  {selectedCandidate.execution?.attributedActivityStatus ??
                    'Unavailable'}
                </dd>
              </div>
              <div>
                <dt>Candidate ID</dt>
                <dd>
                  <code>{selectedCandidate.candidateId}</code>
                </dd>
              </div>
              <div>
                <dt>Configuration hash</dt>
                <dd>
                  <code>
                    {selectedCandidate.execution?.configurationHash ??
                      selectedCandidate.configurationHash ??
                      'Unavailable'}
                  </code>
                </dd>
              </div>
            </dl>
            <details className="qepr-catalog__detail-evidence">
              <summary>Inspect backtest and strategy definition</summary>
              {selectedResearch ? (
                <>
                  <p>
                    {selectedResearch.researchFamily} ·{' '}
                    {selectedResearch.symbols.join(', ')} ·{' '}
                    {selectedResearch.direction} ·{' '}
                    {selectedResearch.timeframeMinutes} min
                  </p>
                  <p>
                    Mean {selectedResearch.meanNetReturnPerTradePct} · median{' '}
                    {selectedResearch.medianNetReturnPerTradePct} · win rate{' '}
                    {selectedResearch.winRatePct} ·{' '}
                    {selectedResearch.tradeCount} trades ·{' '}
                    {selectedResearch.tradesPerYear}/year
                  </p>
                  <pre>
                    {annualResearchSummary(selectedCandidate.candidateId)}
                  </pre>
                  <p>
                    Retrospective, selection-biased trade-level evidence;
                    returns are per-trade notional returns, not a portfolio
                    forecast.
                  </p>
                </>
              ) : (
                <p>No matching final-selection backtest record.</p>
              )}
              <h4>Executable configuration</h4>
              <pre>
                {selectedCandidate.configuration
                  ? JSON.stringify(selectedCandidate.configuration, null, 2)
                  : (selectedCandidate.researchDescriptor ??
                    'Configuration unavailable')}
              </pre>
              <h4>Runtime evidence</h4>
              <p>
                {selectedCandidate.parityStatus}:{' '}
                {selectedCandidate.parityEvidence}
              </p>
              <p>
                Observation evaluations:{' '}
                {formatCount(selectedCandidate.observationEvaluationCount)} ·
                executable evaluations:{' '}
                {formatCount(selectedCandidate.evaluationCount)}
                {' · '}paper orders attempted:{' '}
                {formatCount(selectedCandidate.paperOrdersAttempted)}
              </p>
              <p>
                Approval:{' '}
                {selectedCandidate.execution?.approvalStatus ?? 'unknown'}
                {' · '}expires{' '}
                {selectedCandidate.execution?.approvalExpiresAtMs
                  ? new Date(
                      selectedCandidate.execution.approvalExpiresAtMs,
                    ).toLocaleString()
                  : 'unavailable'}
                {' · '}blocker: {blockerLabel(selectedCandidate)}
              </p>
              <p>
                Runtime registration: loaded{' '}
                {registrationFor(selectedCandidate)?.loaded == null
                  ? 'unknown'
                  : String(registrationFor(selectedCandidate)?.loaded)}
                {' · '}enabled{' '}
                {registrationFor(selectedCandidate)?.enabled == null
                  ? 'unknown'
                  : String(registrationFor(selectedCandidate)?.enabled)}
              </p>
            </details>
          </aside>
        )}
      </div>

      <p className="qepr-catalog__note">
        * Net realized P&amp;L comes from attributed position records for
        historical strategies and exact-identity orders for QEPR candidates, in
        source quote currency. It excludes unrealized mark-to-market. Backtest
        metrics are retrospective trade-level evidence, not a forecast or
        portfolio return.
      </p>
    </section>
  );
}
