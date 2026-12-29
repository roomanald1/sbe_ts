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
      if (
        query &&
        ![
          candidate.candidateId,
          strategyFamily(candidate),
          researchIdentity(candidate),
          configMarket(candidate),
        ].some((value) => value.toLowerCase().includes(query))
      )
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
    inspectorRef.current?.focus({ preventScroll: true });
  }, [selectedCandidateId]);

  return (
    <section className="qepr-catalog" aria-label="Canonical strategy catalogue">
      <header className="qepr-catalog__heading">
        <div>
          <h2>Strategy performance</h2>
          <p>
            One canonical catalogue; portfolio membership and execution state
            are runtime controls, separate from strategy definitions.
          </p>
        </div>
        <span role="status">
          {catalog
            ? `${catalog.strategyCount ?? catalog.candidates.length} strategies · ${catalog.selectedCandidateCount ?? 'Unknown'} selected · ${formatCount(registeredCount)} observation-registered · ${formatCount(evaluatingCount)} evaluating`
            : error
              ? `Catalog unavailable · ${error}`
              : 'Loading QEPR readiness…'}
        </span>
      </header>

      <p className="qepr-catalog__execution-note" role="note">
        Compare realized paper-trading P&amp;L with retrospective backtest
        results. Backtest returns are per-trade notional returns, not portfolio
        returns; missing live attribution stays unavailable rather than being
        estimated.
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
        · Strategy entries: {historicalEntriesStatus} · Exploratory execution:{' '}
        {controls?.exploratoryExecutionEnabled == null
          ? 'Unknown'
          : controls.exploratoryExecutionEnabled
            ? 'Enabled'
            : 'Disabled'}
      </p>

      <div
        className={`qepr-catalog__performance-layout${selectedCandidate ? ' has-selection' : ''}`}
      >
        <div className="qepr-catalog__table-wrap qepr-catalog__execution-table-wrap">
          <table aria-label="Strategy actual and backtested performance">
            <thead>
              <tr>
                <th>Strategy</th>
                <th>Actual · realized P&amp;L*</th>
                <th>Backtest · mean return / trade</th>
                <th>Backtest · win rate</th>
                <th>Evidence</th>
                <th>Runtime</th>
              </tr>
            </thead>
            <tbody>
              {knownCandidates.map((candidate) => {
                const execution = candidate.execution;
                const research = qeprResearchCandidate(candidate.candidateId);
                const realizedPnl = execution?.orderRealizedPnl;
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
                        <small>{configMarket(candidate)}</small>
                        <span className="qepr-catalog__inspect-hint">
                          {inspected ? 'Close details' : 'Details →'}
                        </span>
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
                    </td>
                    <td
                      className={
                        research
                          ? (Number.parseFloat(
                              research.meanNetReturnPerTradePct,
                            ) || 0) >= 0
                            ? 'is-positive'
                            : 'is-negative'
                          : 'is-unavailable'
                      }
                    >
                      <strong>
                        {research?.meanNetReturnPerTradePct ?? 'No backtest'}
                      </strong>
                      <small>
                        {research
                          ? `${research.tradeCount} historical trades · ${research.tradesPerYear}/year`
                          : 'No matching final-selection record'}
                      </small>
                    </td>
                    <td
                      className={
                        research
                          ? (Number.parseFloat(research.winRatePct) || 0) >= 50
                            ? 'is-positive'
                            : 'is-negative'
                          : 'is-unavailable'
                      }
                    >
                      <strong>{research?.winRatePct ?? '—'}</strong>
                      <small>
                        {research ? 'retrospective selection' : 'unavailable'}
                      </small>
                    </td>
                    <td>
                      <span
                        className={`qepr-catalog__status qepr-catalog__status--${candidate.parityValidated ? 'pass' : 'unknown'}`}
                      >
                        {candidate.parityValidated
                          ? 'Parity passed'
                          : 'Not validated'}
                      </span>
                    </td>
                    <td>
                      <span
                        className={`qepr-catalog__status qepr-catalog__status--${execution?.entryPermitted ? 'pass' : execution?.entryPermitted === false ? 'fail' : 'unknown'}`}
                      >
                        {qeprExecutionStatus(candidate)}
                      </span>
                    </td>
                  </tr>
                );
              })}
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
                <dt>Actual realized P&amp;L · orders</dt>
                <dd>
                  {selectedCandidate.execution?.orderRealizedPnl == null
                    ? 'Unavailable'
                    : selectedCandidate.execution.orderRealizedPnl.toFixed(2)}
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
        * Actual values come from exact-identity realized order records, in
        source quote currency (not FX-normalized). Backtest metrics are
        retrospective trade-level evidence, not a forecast or portfolio return.
      </p>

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
              Search strategies{' '}
              <input
                value={search}
                onChange={(event) => setSearch(event.target.value)}
                placeholder="Name, symbol, or ID"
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
                        aria-label={`Inspect ${strategyFamily(candidate)} rules and parameters`}
                        onClick={() =>
                          setSelectedCandidateId(candidate.candidateId)
                        }
                      >
                        <span>{strategyFamily(candidate)}</span>
                        <small>{configMarket(candidate)}</small>
                        <span className="qepr-catalog__inspect-hint">
                          Inspect rules →
                        </span>
                      </button>
                      <a
                        className="qepr-catalog__decision-link"
                        href={decisionUrl(candidate.candidateId)}
                        aria-label={`View ${strategyFamily(candidate)} persisted observation decisions`}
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
        </details>
      )}
    </section>
  );
}
