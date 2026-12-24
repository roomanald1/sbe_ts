import { useEffect, useMemo, useState } from 'react';
import { uiReadRpc } from '../ui_read_api';
import '../styles/qepr_candidate_catalog.css';

type QeprCandidate = {
  candidateId: string;
  sourceKind: 'configuration_fixture' | 'native_metadata_only';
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
  evaluating: boolean | null;
  observationRecordCount: number | null;
  evaluationCount: number | null;
  evaluationCountStatus: string;
  lastEvaluationAtMs: number | null;
  paperOrdersAttempted: number | null;
  paperOrderEvidenceStatus: string;
  blockedStage: string;
  blockedReason: string;
};

type QeprCatalog = {
  schemaVersion: number;
  catalogVersion: string;
  selectedCandidateCount: number;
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

const record = (value: unknown): Record<string, unknown> | undefined =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;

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

// Identity-only frozen research inventory; never use this fallback for parity,
// registration, evaluation, authorization, or order counts.
const QEPR_SELECTED_IDS = [
  'DAY001',
  'DAY004',
  'DAY005',
  'DAY009',
  'DAY010',
  'DE001',
  'DE005',
  'DE008',
  'DE010',
  'DE011',
  'DE017',
  'MR001',
  'MR003',
  'MR004',
  'MR010',
  'MR011',
  'MR012',
  'MR021',
  'MR026',
  'MT001',
  'MT002',
  'MT006',
  'MT007',
  'QEPR00270',
  'QEPR00459',
  'QEPR00743',
] as const;
const QEPR_NATIVE_IDS = new Set<string>([
  'QEPR00270',
  'QEPR00459',
  'QEPR00743',
]);

const unavailableCatalog = (): QeprCatalog => ({
  schemaVersion: 1,
  catalogVersion: 'qepr-frozen-26-v1',
  selectedCandidateCount: 26,
  fixtureBackedCandidateCount: 23,
  nativeMetadataOnlyCandidateCount: 3,
  parityValidatedCandidateCount: null,
  observationReadyCandidateCount: null,
  sourceStatus: 'unavailable',
  candidates: QEPR_SELECTED_IDS.map((candidateId) => ({
    candidateId,
    sourceKind: QEPR_NATIVE_IDS.has(candidateId)
      ? 'native_metadata_only'
      : 'configuration_fixture',
    selectedInResearch: true,
    executableConfigurationAvailable: !QEPR_NATIVE_IDS.has(candidateId),
    parityValidated: false,
    parityStatus: 'unknown',
    parityEvidence: 'Read Service unavailable; parity evidence was not loaded.',
    configurationHash: null,
    registrations: [],
    registrationStatus: 'unknown',
    paperGateStatus: 'unknown',
    observationStatus: 'unknown',
    evaluating: null,
    observationRecordCount: null,
    evaluationCount: null,
    evaluationCountStatus: 'Read Service unavailable; count is unknown.',
    lastEvaluationAtMs: null,
    paperOrdersAttempted: null,
    paperOrderEvidenceStatus:
      'Read Service unavailable; paper-order evidence is unknown.',
    blockedStage: 'catalog_read',
    blockedReason: 'Read Service unavailable; runtime evidence is unknown.',
  })),
});

const formatCount = (value: number | null | undefined) =>
  typeof value === 'number' && Number.isFinite(value)
    ? value.toLocaleString()
    : 'Unknown';

const registrationFor = (candidate: QeprCandidate) =>
  candidate.registrations.at(-1);

const runtimeStatus = (candidate: QeprCandidate) => {
  if (candidate.registrationStatus === 'unknown') return 'Unknown';
  const registration = registrationFor(candidate);
  if (!registration) return 'Not registered';
  if (registration.loaded) return 'Registered · loaded';
  return 'Registered · not loaded';
};

const readiness = (candidate: QeprCandidate) => {
  if (candidate.registrationStatus === 'unknown') return 'Evidence unavailable';
  if (!candidate.executableConfigurationAvailable)
    return 'Native semantics missing';
  if (!candidate.parityValidated) return 'Parity blocked';
  if (!registrationFor(candidate)) return 'Approval required';
  if (candidate.evaluating === true) return 'Evaluating';
  if (candidate.evaluating === null) return 'Evaluation unknown';
  return 'Insights subscription required';
};

const blockerLabel = (candidate: QeprCandidate) => {
  if (candidate.registrationStatus === 'unknown')
    return 'Read Service unavailable; runtime and parity evidence unknown';
  if (!candidate.executableConfigurationAvailable)
    return 'Detector / exit semantics incomplete';
  if (!candidate.parityValidated) return candidate.parityEvidence;
  if (!registrationFor(candidate)) return 'Manual exact-hash approval required';
  if (candidate.evaluating === true) return 'No current blocker recorded';
  if (candidate.evaluating === null) return 'Evaluation evidence unavailable';
  return 'Normal Insights subscription is not connected';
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

  useEffect(() => {
    const controller = new AbortController();
    void uiReadRpc('/autotrader/qepr-catalog', undefined, controller.signal)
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
      if (filter === 'blocked') return readiness(candidate) !== 'Evaluating';
      if (filter === 'registered') return candidate.registrations.length > 0;
      if (filter === 'evaluating') return candidate.evaluating === true;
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
          (right.lastEvaluationAtMs ?? -1) - (left.lastEvaluationAtMs ?? -1) ||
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
  const knownCandidates = displayCatalog?.candidates ?? [];
  const registeredCount = knownCandidates.filter(
    (candidate) =>
      candidate.registrationStatus === 'available' &&
      candidate.registrations.length > 0,
  ).length;
  const evaluatingCount = knownCandidates.filter(
    (candidate) => candidate.evaluating === true,
  ).length;
  const paperAuthorizedCount = knownCandidates.filter(
    (candidate) =>
      candidate.paperGateStatus === 'available' &&
      registrationFor(candidate)?.paperAuthorized === true,
  ).length;

  return (
    <section
      className="qepr-catalog"
      aria-label="QEPR selected portfolio readiness"
    >
      <header className="qepr-catalog__heading">
        <div>
          <h2>QEPR selected portfolio</h2>
          <p>
            Research candidates are separate from runtime activity and
            paper/live execution.
          </p>
        </div>
        <span role="status">
          {catalog
            ? `${catalog.selectedCandidateCount} selected · ${formatCount(catalog.observationReadyCandidateCount)} observation ready`
            : error
              ? `Catalog unavailable · ${error}`
              : 'Loading QEPR readiness…'}
        </span>
      </header>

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
              (candidate) => candidate.registrationStatus === 'available',
            )
              ? formatCount(registeredCount)
              : catalog
                ? `${registeredCount} · ${knownCandidates.filter((candidate) => candidate.registrationStatus === 'unknown').length} unknown`
                : 'Unknown'}
          </strong>
        </div>
        <div>
          <span>Evaluating</span>
          <strong>
            {catalog &&
            knownCandidates.every((candidate) => candidate.evaluating !== null)
              ? formatCount(evaluatingCount)
              : catalog
                ? `${evaluatingCount} · ${knownCandidates.filter((candidate) => candidate.evaluating === null).length} unknown`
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
            Browse candidates{' '}
            <span>{displayCatalog.candidates.length} selected</span>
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
                <option value="blocked">Not evaluating / blocked</option>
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
                  <th>ID</th>
                  <th>Family · identity</th>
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
                        onClick={() =>
                          setSelectedCandidateId(candidate.candidateId)
                        }
                      >
                        {candidate.candidateId}
                      </button>
                    </th>
                    <td>
                      <strong>
                        {qeprCandidateFamily(candidate.candidateId)}
                      </strong>
                      <br />
                      {researchIdentity(candidate)}
                    </td>
                    <td>{readiness(candidate)}</td>
                    <td>{runtimeStatus(candidate)}</td>
                    <td>
                      {candidate.lastEvaluationAtMs
                        ? new Date(
                            candidate.lastEvaluationAtMs,
                          ).toLocaleString()
                        : candidate.observationStatus === 'unknown'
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
                  <dt>Research identity</dt>
                  <dd>
                    {qeprCandidateFamily(selectedCandidate.candidateId)} ·{' '}
                    {researchIdentity(selectedCandidate)}
                  </dd>
                </div>
                <div>
                  <dt>Entry configuration</dt>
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
                  <dt>Regime / gates</dt>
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
                  <dt>Exit, stop, take-profit and holding rules</dt>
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
                    Net per trade: unavailable · Frequency: unavailable · Trade
                    count: unavailable · Annual performance: unavailable · +20
                    bps cost stress: unavailable. The read-only catalog response
                    does not carry the frozen portfolio ledger metrics.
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
                  <dt>Research configuration / native metadata</dt>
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
