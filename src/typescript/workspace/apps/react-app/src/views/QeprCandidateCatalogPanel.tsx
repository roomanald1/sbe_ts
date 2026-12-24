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
  parityValidatedCandidateCount: number;
  observationReadyCandidateCount: number;
  sourceStatus: string;
  candidates: QeprCandidate[];
};

type CandidateFilter = 'all' | 'blocked' | 'registered' | 'evaluating';
type CandidateSort = 'id' | 'readiness' | 'last-evaluation';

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
  if (!candidate.executableConfigurationAvailable)
    return 'Native semantics missing';
  if (!candidate.parityValidated) return 'Parity blocked';
  if (candidate.registrationStatus === 'unknown') return 'Runtime unknown';
  if (!registrationFor(candidate)) return 'Approval required';
  if (candidate.evaluating === true) return 'Evaluating';
  if (candidate.evaluating === null) return 'Evaluation unknown';
  return 'Insights subscription required';
};

const blockerLabel = (candidate: QeprCandidate) => {
  if (!candidate.executableConfigurationAvailable)
    return 'Detector / exit semantics incomplete';
  if (!candidate.parityValidated) return candidate.parityEvidence;
  if (candidate.registrationStatus === 'unknown')
    return 'Runtime registry evidence unavailable';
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

  const candidates = useMemo(() => {
    const query = search.trim().toLowerCase();
    const rows = (catalog?.candidates ?? []).filter((candidate) => {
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
  }, [catalog, filter, search, sort]);

  const selectedCandidate =
    candidates.find(
      (candidate) => candidate.candidateId === selectedCandidateId,
    ) ??
    catalog?.candidates.find(
      (candidate) => candidate.candidateId === selectedCandidateId,
    );
  const knownCandidates = catalog?.candidates ?? [];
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
            ? `${catalog.selectedCandidateCount} selected · ${catalog.observationReadyCandidateCount} observation ready`
            : error
              ? `Catalog unavailable · ${error}`
              : 'Loading QEPR readiness…'}
        </span>
      </header>

      <div className="qepr-catalog__summary" aria-label="QEPR portfolio counts">
        <div>
          <span>Selected</span>
          <strong>
            {catalog ? formatCount(catalog.selectedCandidateCount) : 'Unknown'}
          </strong>
        </div>
        <div>
          <span>Config-backed</span>
          <strong>
            {catalog
              ? formatCount(catalog.fixtureBackedCandidateCount)
              : 'Unknown'}
          </strong>
        </div>
        <div>
          <span>Parity validated</span>
          <strong>
            {catalog
              ? formatCount(catalog.parityValidatedCandidateCount)
              : 'Unknown'}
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
              : `${registeredCount} · some unknown`}
          </strong>
        </div>
        <div>
          <span>Evaluating</span>
          <strong>
            {catalog &&
            knownCandidates.every((candidate) => candidate.evaluating !== null)
              ? formatCount(evaluatingCount)
              : `${evaluatingCount} · some unknown`}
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
              : `${paperAuthorizedCount} · some unknown`}
          </strong>
        </div>
      </div>

      {catalog && (
        <details className="qepr-catalog__candidates">
          <summary>
            Browse candidates <span>{catalog.candidates.length} total</span>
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
                  <th>Readiness</th>
                  <th>Runtime</th>
                  <th>Last evaluation</th>
                  <th>Blocker</th>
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
                    <td>{blockerLabel(candidate)}</td>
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
                  <dt>Research provenance</dt>
                  <dd>
                    {selectedCandidate.sourceKind === 'configuration_fixture'
                      ? 'QEPR fixture-backed selected candidate'
                      : 'QEPR native-metadata-only selected candidate'}{' '}
                    · {catalog?.catalogVersion} · {catalog?.sourceStatus}
                  </dd>
                </div>
                <div>
                  <dt>Configuration hash</dt>
                  <dd>
                    {selectedCandidate.configurationHash ??
                      'Unavailable — native metadata only'}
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
                      selectedCandidate.researchDescriptor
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
