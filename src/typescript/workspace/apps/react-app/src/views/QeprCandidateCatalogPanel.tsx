import { useEffect, useMemo, useRef, useState } from 'react';
import { uiReadRpc } from '../ui_read_api';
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
  parityValidated: boolean;
  parityStatus: string;
  parityEvidence: string;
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

type CandidateFilter = 'all' | 'blocked' | 'registered' | 'evaluating';
type CandidateSort = 'id' | 'readiness' | 'last-evaluation';

export const qeprCandidateFamily = (id: string) => {
  if (id.startsWith('DAY')) return 'Daily explicit';
  if (id.startsWith('DE')) return 'Dynamic exit';
  if (id.startsWith('MR')) return 'Market regime';
  if (id.startsWith('MT')) return 'Multitimeframe';
  return 'Native QEPR';
};
const strategyFamily = (candidate: QeprCandidate) =>
  candidate.sourceKind === 'historical'
    ? 'Historical strategy'
    : qeprCandidateFamily(candidate.candidateId);

const record = (value: unknown): Record<string, unknown> | undefined =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;

const decisionUrl = (candidateId: string) => {
  const url = new URL(window.location.href);
  url.searchParams.set('screen', 'decisions');
  url.searchParams.set('source', 'qepr');
  url.searchParams.set('strategy', candidateId);
  return `${url.pathname}${url.search}${url.hash}`;
};

export const qeprResearchCandidate = (candidateId: string) =>
  qeprFinalSelection.candidates.find(
    (candidate) => candidate.candidateId === candidateId,
  );

const researchIdentity = (candidate: QeprCandidate) => {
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

const runtimeStatus = (candidate: QeprCandidate) => {
  if (candidate.observationRegistered === null) return 'Unknown';
  if (!candidate.observationRegistered) return 'Not observation-registered';
  if ((candidate.observationEvaluationCount ?? 0) > 0)
    return `Observation evaluating · ${candidate.observationEvaluationCount}`;
  return 'Observation registered · awaiting evaluation';
};

export const qeprExecutionStatus = (candidate: QeprCandidate) => {
  const execution = candidate.execution;
  if (candidate.sourceKind === 'historical') {
    if (execution?.stateAvailable === false) return 'Unknown';
    if (execution?.entriesPaused !== false) return 'Paused';
    return execution?.entryPermitted === true ? 'Enabled' : 'Disabled';
  }
  if (candidate.sourceKind === 'native_metadata_only') return 'Blocked';
  if (
    execution?.stateAvailable === false ||
    (!execution && candidate.observationRegistered === null)
  )
    return 'Unknown';
  if ((execution?.currentPositionCount ?? 0) > 0) return 'In open position';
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

const configMarket = (candidate: QeprCandidate) => {
  const market = record(candidate.configuration?.market);
  const symbols = Array.isArray(market?.symbols)
    ? market.symbols.filter(
        (symbol): symbol is string => typeof symbol === 'string',
      )
    : [];
  return `${symbols.join(', ') || candidate.symbol || 'Symbol unavailable'} · ${typeof market?.signalTimeframe === 'string' ? market.signalTimeframe : (candidate.timeframe ?? 'timeframe unavailable')}`;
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

const readiness = (candidate: QeprCandidate) => {
  if (candidate.sourceKind === 'historical')
    return qeprExecutionStatus(candidate);
  if (candidate.observationRegistered === null) return 'Evidence unavailable';
  if (!candidate.executableConfigurationAvailable)
    return 'Native semantics missing';
  if (!candidate.parityValidated) return 'Parity blocked';
  if (!candidate.observationRegistered)
    return 'Observation registration pending';
  if ((candidate.observationEvaluationCount ?? 0) > 0) return 'Evaluating';
  return 'Registered · evaluation not recorded';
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
  const [filter, setFilter] = useState<CandidateFilter>('all');
  const [sort, setSort] = useState<CandidateSort>('id');
  const [search, setSearch] = useState('');
  const [selectedCandidateId, setSelectedCandidateId] = useState<string | null>(
    null,
  );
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
    return () => controller.abort();
  }, []);

  const displayCatalog = catalog ?? (error ? unavailableCatalog() : null);

  const candidates = useMemo(() => {
    const query = search.trim().toLowerCase();
    const rows = (displayCatalog?.candidates ?? []).filter((candidate) => {
      if (query && !candidate.candidateId.toLowerCase().includes(query))
        return false;
      if (filter === 'blocked')
        return (
          candidate.sourceKind === 'native_metadata_only' ||
          readiness(candidate) !== 'Evaluating'
        );
      if (filter === 'registered')
        return candidate.observationRegistered === true;
      if (filter === 'evaluating')
        return (candidate.observationEvaluationCount ?? 0) > 0;
      return true;
    });
    return rows.toSorted((left, right) => {
      if (sort === 'readiness')
        return (
          readiness(left).localeCompare(readiness(right)) ||
          left.candidateId.localeCompare(right.candidateId)
        );
      if (sort === 'last-evaluation')
        return (
          (right.observationLastEvaluationAtMs ?? -1) -
            (left.observationLastEvaluationAtMs ?? -1) ||
          left.candidateId.localeCompare(right.candidateId)
        );
      return left.candidateId.localeCompare(right.candidateId);
    });
  }, [displayCatalog, filter, search, sort]);

  const selectedCandidate =
    candidates.find(
      (candidate) => candidate.candidateId === selectedCandidateId,
    ) ??
    displayCatalog?.candidates.find(
      (candidate) => candidate.candidateId === selectedCandidateId,
    );
  const selectedResearch = selectedCandidate
    ? qeprResearchCandidate(selectedCandidate.candidateId)
    : undefined;
  const knownCandidates = displayCatalog?.candidates ?? [];
  const registeredCount = knownCandidates.filter(
    (candidate) => candidate.observationRegistered === true,
  ).length;
  const evaluatingCount = knownCandidates.filter(
    (candidate) => (candidate.observationEvaluationCount ?? 0) > 0,
  ).length;
  const paperAuthorizedCount = knownCandidates.filter(
    (candidate) => candidate.execution?.approvalStatus === 'paper_enabled',
  ).length;
  const controls = knownCandidates.find(
    (candidate) => candidate.execution,
  )?.execution;
  const historicalCandidates = knownCandidates.filter(
    (candidate) => candidate.sourceKind === 'historical',
  );
  const historicalEntriesStatus =
    historicalCandidates.length > 0 &&
    historicalCandidates.every(
      (candidate) =>
        candidate.execution?.portfolioStatus === 'disabled' &&
        candidate.execution.entryPermitted === false,
    )
      ? 'Disabled'
      : historicalCandidates.some(
            (candidate) => candidate.execution?.entryPermitted === true,
          )
        ? 'Enabled'
        : 'Unknown';

  useEffect(() => {
    if (!selectedCandidateId) return;
    inspectorRef.current?.scrollIntoView?.({
      behavior: 'smooth',
      block: 'nearest',
    });
  }, [selectedCandidateId]);

  return (
    <section className="qepr-catalog" aria-label="Canonical strategy catalogue">
      <header className="qepr-catalog__heading">
        <div>
          <h2>Strategies and portfolio</h2>
          <p>
            One canonical catalogue; portfolio membership and execution state
            are runtime controls, separate from strategy definitions.
          </p>
        </div>
        <span role="status">
          {catalog
            ? `${catalog.strategyCount ?? catalog.candidates.length} strategies · ${catalog.selectedCandidateCount ?? 'Unknown'} QEPR selected · ${formatCount(registeredCount)} observation-registered · ${formatCount(evaluatingCount)} evaluating`
            : error
              ? `Catalog unavailable · ${error}`
              : 'Loading QEPR readiness…'}
        </span>
      </header>

      <p className="qepr-catalog__execution-note" role="note">
        Executable status is read from AutoTrader's exact-hash registration and
        approval state; observation activity alone never means live.
        Paper-enabled QEPR:{' '}
        {catalog ? formatCount(paperAuthorizedCount) : 'Unknown'}. Historical
        strategies remain in the same catalogue and are disabled independently.
        Expand the catalogue list and choose <strong>Inspect rules</strong> to
        review exact configured entry, regime and exit rules, parameters and
        research evidence.
      </p>
      <p
        className="qepr-catalog__control-note"
        aria-label="QEPR execution controls"
      >
        Destination: {controls?.executionDestination ?? 'Unknown'} · AutoTrader:{' '}
        {controls?.autoTraderEnabled == null
          ? 'Unknown'
          : controls.autoTraderEnabled
            ? 'Enabled'
            : 'Disabled'}{' '}
        · Global entry pause:{' '}
        {controls?.entriesPaused == null
          ? 'Unknown'
          : controls.entriesPaused
            ? 'On'
            : 'Off'}{' '}
        · Historical new entries: {historicalEntriesStatus} · Exploratory
        execution:{' '}
        {controls?.exploratoryExecutionEnabled == null
          ? 'Unknown'
          : controls.exploratoryExecutionEnabled
            ? 'Enabled'
            : 'Disabled'}
      </p>

      <div className="qepr-catalog__table-wrap qepr-catalog__execution-table-wrap">
        <table aria-label="Canonical strategy catalogue and execution status">
          <thead>
            <tr>
              <th>Strategy · provenance</th>
              <th>Symbol · timeframe</th>
              <th>Registered config hash</th>
              <th>Execution status</th>
              <th>Entry permitted</th>
              <th>Last executable evaluation · decision</th>
              <th>Observation-only evaluation</th>
              <th>Attributed activity</th>
            </tr>
          </thead>
          <tbody>
            {knownCandidates.map((candidate) => {
              const execution = candidate.execution;
              const status = qeprExecutionStatus(candidate);
              const evaluatedAt = execution?.lastEvaluationAtMs;
              return (
                <tr key={`execution-${candidate.candidateId}`}>
                  <th scope="row">
                    {candidate.candidateId}
                    <br />
                    <small>{strategyFamily(candidate)}</small>
                  </th>
                  <td>{configMarket(candidate)}</td>
                  <td className="qepr-catalog__hash">
                    {execution?.registered && execution.configurationHash
                      ? execution.configurationHash
                      : 'Not executable-registered'}
                  </td>
                  <td>
                    <strong>{status}</strong>
                    <br />
                    {execution?.approvalStatus === 'paper_enabled' &&
                    execution.approvalExpiresAtMs
                      ? `approval expires ${new Date(execution.approvalExpiresAtMs).toLocaleString()}`
                      : (execution?.approvalStatus ??
                        'execution state unavailable')}
                  </td>
                  <td>
                    {execution?.entryPermitted === null ||
                    execution?.entryPermitted === undefined
                      ? 'Unknown'
                      : execution.entryPermitted
                        ? 'Yes'
                        : 'No'}
                  </td>
                  <td>
                    {evaluatedAt
                      ? new Date(evaluatedAt).toLocaleString()
                      : execution?.evaluationEvidenceStatus
                        ? 'No executable evaluation recorded'
                        : 'Executable evaluation evidence unavailable'}
                    <br />
                    {decisionSummary(candidate)}
                    <br />
                    <small>
                      24h retained evaluations:{' '}
                      {execution?.evaluationCount24h ?? 'unknown'} · qualifying
                      signals: {execution?.eligibleSignalCount24h ?? 'unknown'}
                    </small>
                    <br />
                    <small>
                      {execution?.evaluationEvidenceStatus ??
                        'Execution evidence unavailable'}
                    </small>
                  </td>
                  <td>
                    {candidate.observationLastEvaluationAtMs
                      ? new Date(
                          candidate.observationLastEvaluationAtMs,
                        ).toLocaleString()
                      : 'No observation evaluation recorded'}
                    <br />
                    <small>
                      Observation-only; not an AutoTrader executable evaluation.
                    </small>
                  </td>
                  <td>
                    {execution?.currentPositionCount == null
                      ? 'Positions unknown'
                      : `${execution.currentPositionCount} position(s)`}
                    <br />
                    {execution?.openOrderCount == null
                      ? 'Orders unknown'
                      : `${execution.openOrderCount} open order(s)`}
                    <br />
                    {execution?.orderRealizedPnl == null
                      ? 'Realized P&L unknown'
                      : `Order P&L ${execution.orderRealizedPnl.toFixed(2)} · position P&L ${execution.positionRealizedPnl?.toFixed(2) ?? 'unknown'}`}
                    <br />
                    <small>
                      {execution?.attributedActivityStatus ??
                        'Candidate activity attribution unavailable'}
                    </small>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <div className="qepr-catalog__summary" aria-label="QEPR portfolio counts">
        <div>
          <span>Selected</span>
          <strong>{formatCount(displayCatalog?.selectedCandidateCount)}</strong>
        </div>
        <div>
          <span>Config-backed</span>
          <strong>
            {formatCount(displayCatalog?.fixtureBackedCandidateCount)}
          </strong>
        </div>
        <div>
          <span>Parity validated</span>
          <strong>
            {formatCount(displayCatalog?.parityValidatedCandidateCount)}
          </strong>
        </div>
        <div>
          <span>Registered</span>
          <strong>
            {catalog &&
            knownCandidates.every(
              (candidate) => candidate.observationRegistered !== null,
            )
              ? formatCount(registeredCount)
              : catalog
                ? `${registeredCount} · ${knownCandidates.filter((candidate) => candidate.observationRegistered === null).length} unknown`
                : 'Unknown'}
          </strong>
        </div>
        <div>
          <span>Evaluating</span>
          <strong>
            {catalog &&
            knownCandidates.every(
              (candidate) => candidate.observationEvaluationCount !== null,
            )
              ? formatCount(evaluatingCount)
              : catalog
                ? `${evaluatingCount} · ${knownCandidates.filter((candidate) => candidate.observationEvaluationCount === null).length} unknown`
                : 'Unknown'}
          </strong>
        </div>
        <div>
          <span>Paper authorised</span>
          <strong>
            {catalog &&
            knownCandidates.every(
              (candidate) => candidate.paperGateStatus === 'available',
            )
              ? formatCount(paperAuthorizedCount)
              : catalog
                ? `${paperAuthorizedCount} · ${knownCandidates.filter((candidate) => candidate.paperGateStatus === 'unknown').length} unknown`
                : 'Unknown'}
          </strong>
        </div>
      </div>

      {displayCatalog && (
        <details className="qepr-catalog__candidates">
          <summary>
            Browse strategies &amp; inspect definitions{' '}
            <span>{displayCatalog.candidates.length} catalogue entries</span>
          </summary>
          <div className="qepr-catalog__tools">
            <label>
              Find ID{' '}
              <input
                value={search}
                onChange={(event) => setSearch(event.target.value)}
                placeholder="e.g. DE005"
              />
            </label>
            <label>
              Show{' '}
              <select
                value={filter}
                disabled={displayCatalog.sourceStatus === 'unavailable'}
                onChange={(event) =>
                  setFilter(event.target.value as CandidateFilter)
                }
              >
                <option value="all">All candidates</option>
                <option value="blocked">
                  Disabled / blocked / not evaluating
                </option>
                <option value="registered">Registered</option>
                <option value="evaluating">Evaluating</option>
              </select>
            </label>
            <label>
              Sort by{' '}
              <select
                value={sort}
                onChange={(event) =>
                  setSort(event.target.value as CandidateSort)
                }
              >
                <option value="id">Candidate ID</option>
                <option value="readiness">Readiness</option>
                <option value="last-evaluation">Latest evaluation</option>
              </select>
            </label>
            <span role="status">{candidates.length} shown</span>
          </div>
          <div className="qepr-catalog__table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Strategy · definition</th>
                  <th>Family · identity</th>
                  <th>Research mean / frequency</th>
                  <th>Readiness</th>
                  <th>Runtime</th>
                  <th>Latest activity</th>
                </tr>
              </thead>
              <tbody>
                {candidates.map((candidate) => (
                  <tr
                    key={candidate.candidateId}
                    className={
                      selectedCandidateId === candidate.candidateId
                        ? 'is-selected'
                        : undefined
                    }
                  >
                    <th scope="row">
                      <button
                        type="button"
                        className="qepr-catalog__candidate-link"
                        aria-label={`Inspect ${candidate.candidateId} rules and parameters`}
                        onClick={() =>
                          setSelectedCandidateId(candidate.candidateId)
                        }
                      >
                        <span>{candidate.candidateId}</span>
                        <span className="qepr-catalog__inspect-hint">
                          Inspect rules →
                        </span>
                      </button>
                      <a
                        className="qepr-catalog__decision-link"
                        href={decisionUrl(candidate.candidateId)}
                        aria-label={`View ${candidate.candidateId} persisted observation decisions`}
                      >
                        View decisions →
                      </a>
                    </th>
                    <td>
                      <strong>{strategyFamily(candidate)}</strong>
                      <br />
                      {researchIdentity(candidate)}
                    </td>
                    <td>
                      {(() => {
                        const research = qeprResearchCandidate(
                          candidate.candidateId,
                        );
                        return research ? (
                          <>
                            <strong>{research.meanNetReturnPerTradePct}</strong>
                            <br />
                            {research.tradeCount} trades ·{' '}
                            {research.tradesPerYear}
                            /year
                          </>
                        ) : (
                          'Unavailable'
                        );
                      })()}
                    </td>
                    <td>{readiness(candidate)}</td>
                    <td>{runtimeStatus(candidate)}</td>
                    <td>
                      {candidate.observationLastEvaluationAtMs
                        ? new Date(
                            candidate.observationLastEvaluationAtMs,
                          ).toLocaleString()
                        : candidate.observationRegistered === null
                          ? 'Unknown'
                          : 'None recorded'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {selectedCandidate && (
            <aside
              ref={inspectorRef}
              tabIndex={-1}
              className="qepr-catalog__inspector"
              aria-label={`${selectedCandidate.candidateId} research and runtime details`}
            >
              <header>
                <div>
                  <h3>{selectedCandidate.candidateId}</h3>
                  <p>
                    {readiness(selectedCandidate)} ·{' '}
                    {runtimeStatus(selectedCandidate)}
                  </p>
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
                  <dt>QEPR execution runtime</dt>
                  <dd>
                    {qeprExecutionStatus(selectedCandidate)} · observation
                    count:{' '}
                    {formatCount(selectedCandidate.observationEvaluationCount)}{' '}
                    · retained records:{' '}
                    {formatCount(selectedCandidate.observationRecordsRetained)}
                    <br />
                    {selectedCandidate.observationEvaluationCountStatus}
                    <br />
                    Last evaluation:{' '}
                    {selectedCandidate.observationLastEvaluationAtMs
                      ? new Date(
                          selectedCandidate.observationLastEvaluationAtMs,
                        ).toISOString()
                      : 'None recorded'}
                    <br />
                    Blocker: {blockerLabel(selectedCandidate)}
                    <br />
                    Approval:{' '}
                    {selectedCandidate.execution?.approvalStatus ?? 'unknown'} ·
                    expires:{' '}
                    {selectedCandidate.execution?.approvalExpiresAtMs
                      ? new Date(
                          selectedCandidate.execution.approvalExpiresAtMs,
                        ).toISOString()
                      : 'unavailable'}
                    <br />
                    {selectedCandidate.execution?.attributedActivityStatus ??
                      'Candidate-linked orders, positions and realized P&L unavailable'}
                    {selectedCandidate.observationRegistrationHashMatchesResearchFixture ===
                      false && (
                      <p>
                        Registered runtime identity hash differs from the
                        tracked fixture hash.
                      </p>
                    )}
                  </dd>
                </div>
                <div>
                  <dt>Research identity</dt>
                  <dd>
                    {qeprCandidateFamily(selectedCandidate.candidateId)} ·{' '}
                    {researchIdentity(selectedCandidate)}
                  </dd>
                </div>
                <div>
                  <dt>Final-selection research specification</dt>
                  <dd>
                    {selectedResearch ? (
                      <>
                        <p>
                          Research family: {selectedResearch.researchFamily} ·{' '}
                          symbols: {selectedResearch.symbols.join(', ')} ·{' '}
                          {selectedResearch.direction} ·{' '}
                          {selectedResearch.timeframeMinutes} min.
                        </p>
                        <p>
                          Research entry label: {selectedResearch.researchEntry}
                          . Regime gate: {selectedResearch.researchRegime}. Exit
                          label: {selectedResearch.researchExit} · timestamp
                          convention:{' '}
                          {selectedResearch.exitTimestampConvention ??
                            'not recorded'}
                          .
                        </p>
                        {(
                          selectedResearch.researchNotes as readonly {
                            type: string;
                            text: string;
                          }[]
                        ).map((note) => (
                          <p
                            key={`${selectedResearch.candidateId}-${note.type}`}
                          >
                            {note.type}: {note.text}
                          </p>
                        ))}
                      </>
                    ) : (
                      'No final-selection performance row matches this identity.'
                    )}
                  </dd>
                </div>
                <div>
                  <dt>Exact entry rules &amp; parameters</dt>
                  <dd>
                    <pre>
                      {qeprJsonOrUnavailable(
                        selectedCandidate.configuration?.entry,
                        'Entry rule',
                      )}
                    </pre>
                  </dd>
                </div>
                <div>
                  <dt>Exact regime / gate rules &amp; parameters</dt>
                  <dd>
                    <pre>
                      {qeprJsonOrUnavailable(
                        selectedCandidate.configuration?.regime ??
                          selectedCandidate.configuration?.gates,
                        'Regime and gate rules',
                      )}
                    </pre>
                  </dd>
                </div>
                <div>
                  <dt>Exact exit, stop, target and holding rules</dt>
                  <dd>
                    <pre>
                      {qeprJsonOrUnavailable(
                        selectedCandidate.configuration?.exits,
                        'Exit rules',
                      )}
                    </pre>
                    <p className="qepr-catalog__note">
                      Candidate-specific stop, take-profit and holding horizon
                      are only shown when present in this configuration; no
                      platform defaults are inferred.
                    </p>
                  </dd>
                </div>
                <div>
                  <dt>Research performance (separate from Paper / Live)</dt>
                  <dd>
                    {selectedResearch ? (
                      <>
                        <p>
                          Historical mean net return per trade:{' '}
                          {selectedResearch.meanNetReturnPerTradePct}; median:{' '}
                          {selectedResearch.medianNetReturnPerTradePct}; win
                          rate: {selectedResearch.winRatePct}. Historical trade
                          count: {selectedResearch.tradeCount}; frequency:{' '}
                          {selectedResearch.tradesPerYear}/year and{' '}
                          {selectedResearch.tradesPerCalendarDay}/calendar day.
                        </p>
                        <p>Annual trade-level results:</p>
                        <pre>
                          {annualResearchSummary(selectedCandidate.candidateId)}
                        </pre>
                        <p>
                          Existing 20 bps cost scenario; it is already applied.
                          These are retrospective trade-level results, not
                          forecasts. Annual sums are sums of individual trade
                          returns, not portfolio returns.
                        </p>
                      </>
                    ) : (
                      'No matching final-selection research metrics; unavailable rather than inferred.'
                    )}
                  </dd>
                </div>
                <div>
                  <dt>Research provenance</dt>
                  <dd>
                    {selectedCandidate.sourceKind === 'configuration_fixture'
                      ? 'QEPR fixture-backed selected candidate'
                      : 'QEPR native-metadata-only selected candidate'}{' '}
                    · {displayCatalog.catalogVersion} ·{' '}
                    {displayCatalog.sourceStatus}
                    {selectedResearch && (
                      <>
                        <br />
                        Final-selection artifact:{' '}
                        {qeprFinalSelection.researchIdentity}; observed{' '}
                        {qeprFinalSelection.observedPeriod}; source SHA-256:{' '}
                        {qeprFinalSelection.sourceSha256}; ledger SHA-256:{' '}
                        {qeprFinalSelection.selectionLedgerSha256}.
                        <br />
                        The final-selection artifacts are keyed by candidate ID
                        and do not provide a per-candidate research
                        configuration hash. The configuration hash above is the
                        tracked runtime fixture hash from the Read Service, not
                        a source-side hash binding.
                      </>
                    )}
                  </dd>
                </div>
                <div>
                  <dt>Configuration hash</dt>
                  <dd>
                    {selectedCandidate.configurationHash ??
                      (selectedCandidate.sourceKind === 'native_metadata_only'
                        ? 'Unavailable — native metadata only'
                        : 'Unavailable — Read Service did not provide the fixture hash')}
                  </dd>
                </div>
                <div>
                  <dt>Configuration provenance</dt>
                  <dd>
                    {selectedCandidate.sourceKind === 'configuration_fixture'
                      ? `Tracked Strategy fixture: src/rust/strategy/tests/fixtures/qepr_v1/configurations/${selectedCandidate.candidateId.toLowerCase()}.json · source=${String(selectedCandidate.configuration?.source ?? 'unknown')}`
                      : 'No tracked executable configuration; native detector and exit semantics are unavailable.'}
                  </dd>
                </div>
                <div>
                  <dt>Parity</dt>
                  <dd>
                    {selectedCandidate.parityStatus} —{' '}
                    {selectedCandidate.parityEvidence}
                  </dd>
                </div>
                <div>
                  <dt>Evaluation count</dt>
                  <dd>
                    {formatCount(selectedCandidate.evaluationCount)} ·{' '}
                    {selectedCandidate.evaluationCountStatus}
                  </dd>
                </div>
                <div>
                  <dt>Paper orders attempted</dt>
                  <dd>
                    {formatCount(selectedCandidate.paperOrdersAttempted)} ·{' '}
                    {selectedCandidate.paperOrderEvidenceStatus}
                  </dd>
                </div>
                <div>
                  <dt>Blocker</dt>
                  <dd>{blockerLabel(selectedCandidate)}</dd>
                </div>
                <div>
                  <dt>Runtime registration</dt>
                  <dd>
                    <pre>
                      {JSON.stringify(selectedCandidate.registrations, null, 2)}
                    </pre>
                  </dd>
                </div>
                <div>
                  <dt>Runtime state</dt>
                  <dd>
                    Registration: {selectedCandidate.registrationStatus};
                    loaded:{' '}
                    {registrationFor(selectedCandidate)?.loaded === undefined
                      ? 'Unknown'
                      : String(registrationFor(selectedCandidate)?.loaded)}
                    ; enabled:{' '}
                    {registrationFor(selectedCandidate)?.enabled === undefined
                      ? 'Unknown'
                      : String(registrationFor(selectedCandidate)?.enabled)}
                    ; automatic promotion:{' '}
                    {registrationFor(selectedCandidate)?.automaticPromotion ===
                    undefined
                      ? 'Unknown'
                      : String(
                          registrationFor(selectedCandidate)
                            ?.automaticPromotion,
                        )}
                    ; paper authorization:{' '}
                    {registrationFor(selectedCandidate)?.paperAuthorized ===
                      undefined ||
                    registrationFor(selectedCandidate)?.paperAuthorized === null
                      ? 'Unknown'
                      : String(
                          registrationFor(selectedCandidate)?.paperAuthorized,
                        )}
                    .
                  </dd>
                </div>
                <div>
                  <dt>Full exact configuration / native metadata</dt>
                  <dd>
                    {selectedCandidate.configuration ? (
                      <pre>
                        {JSON.stringify(
                          selectedCandidate.configuration,
                          null,
                          2,
                        )}
                      </pre>
                    ) : (
                      (selectedCandidate.researchDescriptor ??
                      'Configuration metadata unavailable while the Read Service is offline.')
                    )}
                  </dd>
                </div>
              </dl>
              <p className="qepr-catalog__note">
                Selection and parity evidence do not imply runtime registration,
                evaluation, or execution. This view cannot activate a candidate.
              </p>
            </aside>
          )}
        </details>
      )}
    </section>
  );
}
