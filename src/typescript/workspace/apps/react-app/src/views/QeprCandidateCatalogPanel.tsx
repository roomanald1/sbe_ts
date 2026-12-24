import { useEffect, useState } from 'react';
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
  latestEligibleObservationRecordCount?: number | null;
  lastEvaluationAtMs: number | null;
  paperOrdersAttempted: number | null;
  paperOrderEvidenceStatus: string;
  evaluationCountSemantics?: string;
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

const formatCount = (value: number | null | undefined) =>
  typeof value === 'number' && Number.isFinite(value)
    ? value.toLocaleString()
    : 'Unknown';

export function QeprCandidateCatalogPanel() {
  const [catalog, setCatalog] = useState<QeprCatalog | null>(null);
  const [error, setError] = useState<string | null>(null);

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

  return (
    <section
      className="qepr-catalog"
      aria-label="QEPR selected portfolio runtime coverage"
    >
      <header className="qepr-catalog__heading">
        <div>
          <h2>QEPR selected portfolio</h2>
          <p>
            Research selection is separate from runtime registration, evaluation
            and paper authorization.
          </p>
        </div>
        <span role="status">
          {catalog
            ? `${catalog.selectedCandidateCount} selected · ${catalog.parityValidatedCandidateCount} parity validated · ${catalog.observationReadyCandidateCount} observation ready`
            : error
              ? `Catalog unavailable · ${error}`
              : 'Loading read-only catalog…'}
        </span>
      </header>
      {catalog && (
        <div className="qepr-catalog__table-wrap">
          <table>
            <thead>
              <tr>
                <th>Candidate</th>
                <th>Selected</th>
                <th>Executable config</th>
                <th>Parity</th>
                <th>Registered / loaded</th>
                <th>Evaluation count</th>
                <th>Evaluating</th>
                <th>Retained observations</th>
                <th>Last evaluation</th>
                <th>Paper authorization</th>
                <th>Paper orders attempted</th>
                <th>Blocked stage / reason</th>
                <th>Research identity</th>
              </tr>
            </thead>
            <tbody>
              {catalog.candidates.map((candidate) => {
                const registration = candidate.registrations.at(-1);
                const registered =
                  candidate.registrationStatus === 'unknown'
                    ? 'Unknown'
                    : registration
                      ? `${registration.registered ? 'Yes' : 'No'} / ${registration.loaded ? 'Yes' : 'No'}`
                      : 'No / No';
                const paper =
                  candidate.paperGateStatus === 'unknown' ||
                  registration?.paperAuthorized === null
                    ? 'Unknown'
                    : registration?.paperAuthorized === true
                      ? 'Authorized'
                      : 'Not authorized';
                const config = candidate.configuration;
                return (
                  <tr key={candidate.candidateId}>
                    <th scope="row">{candidate.candidateId}</th>
                    <td>{candidate.selectedInResearch ? 'Yes' : 'No'}</td>
                    <td>
                      {candidate.executableConfigurationAvailable
                        ? 'Available'
                        : 'Unavailable'}
                    </td>
                    <td title={candidate.parityEvidence}>
                      {candidate.parityStatus}
                    </td>
                    <td>{registered}</td>
                    <td title={candidate.evaluationCountStatus}>
                      {formatCount(candidate.evaluationCount)}
                    </td>
                    <td>
                      {candidate.evaluating === null
                        ? 'Unknown'
                        : candidate.evaluating
                          ? 'Yes'
                          : 'No'}
                    </td>
                    <td>
                      {candidate.observationStatus === 'unknown'
                        ? 'Unknown'
                        : formatCount(candidate.observationRecordCount)}
                    </td>
                    <td>
                      {candidate.lastEvaluationAtMs
                        ? new Date(candidate.lastEvaluationAtMs).toISOString()
                        : candidate.observationStatus === 'unknown'
                          ? 'Unknown'
                          : 'None recorded'}
                    </td>
                    <td>{paper}</td>
                    <td title={candidate.paperOrderEvidenceStatus}>
                      {formatCount(candidate.paperOrdersAttempted)}
                    </td>
                    <td>
                      <strong>{candidate.blockedStage}</strong>
                      <br />
                      {candidate.blockedReason}
                    </td>
                    <td>
                      {config ? (
                        <details>
                          <summary>
                            {candidate.configurationHash ?? 'Hash unavailable'}
                          </summary>
                          <pre>{JSON.stringify(config, null, 2)}</pre>
                          {candidate.evaluationCountSemantics && (
                            <small>{candidate.evaluationCountSemantics}</small>
                          )}
                        </details>
                      ) : (
                        <span>
                          {candidate.researchDescriptor ??
                            'Native executable semantics unavailable'}
                        </span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          <p className="qepr-catalog__note">
            No candidate is activated by this view. Observation records are
            retained latest source-candle snapshots, not cumulative evaluation
            counts; unknown runtime evidence remains unknown.
          </p>
        </div>
      )}
    </section>
  );
}
