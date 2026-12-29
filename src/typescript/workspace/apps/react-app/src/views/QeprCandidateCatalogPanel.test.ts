import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { after, before } from 'node:test';
import { readFileSync } from 'node:fs';
import { createServer, type ViteDevServer } from 'vite';

let viteServer: ViteDevServer;
let qeprCandidateFamily: (id: string) => string;
let qeprExecutionStatus: (candidate: unknown) => string;
let qeprJsonOrUnavailable: (value: unknown, label: string) => string;
let qeprResearchCandidate: (id: string) =>
  | {
      candidateId: string;
      tradeCount: number;
      meanNetReturnPerTradePct: string;
      annualResults: readonly { year: number; trades: number }[];
    }
  | undefined;

before(async () => {
  viteServer = await createServer({
    configFile: './vite.config.ts',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  const module = await viteServer.ssrLoadModule(
    '/src/views/QeprCandidateCatalogPanel.tsx',
  );
  qeprCandidateFamily =
    module.qeprCandidateFamily as typeof qeprCandidateFamily;
  qeprExecutionStatus =
    module.qeprExecutionStatus as typeof qeprExecutionStatus;
  qeprJsonOrUnavailable =
    module.qeprJsonOrUnavailable as typeof qeprJsonOrUnavailable;
  qeprResearchCandidate =
    module.qeprResearchCandidate as typeof qeprResearchCandidate;
});

after(async () => {
  await viteServer?.close();
});

describe('QEPR candidate inspector formatting', () => {
  it('shows executable status from runtime identity while distinguishing observation-only candidates', () => {
    const source = readFileSync(
      new URL('./QeprCandidateCatalogPanel.tsx', import.meta.url),
      'utf8',
    );
    assert.match(source, /exact-hash registration and/);
    assert.match(
      source,
      /Executable status is read from AutoTrader's exact-hash registration/,
    );
    assert.match(source, /approvalExpiresAtMs/);
    assert.match(source, /entryPermitted/);
    assert.match(source, /Historical new entries: \{historicalEntriesStatus\}/);
    assert.doesNotMatch(source, /Legacy new entries:/);
    assert.match(source, /attributedActivityStatus/);
    assert.match(source, /predicate\.predicateId \?\? predicate\.predicate_id/);
    assert.match(
      source,
      /predicate\.observedValue \?\? predicate\.observed_value/,
    );
    assert.match(
      source,
      /Inspect \$\{candidate\.candidateId\} rules and parameters/,
    );
    assert.match(
      source,
      /View \$\{candidate\.candidateId\} persisted observation decisions/,
    );
    assert.match(source, /url\.searchParams\.set\('source', 'qepr'\)/);
    assert.match(source, /Exact entry rules &amp; parameters/);
    assert.match(source, /Exact exit, stop, target and holding rules/);
  });

  it('fails closed across unapproved, paused, observation-only and paper-enabled states', () => {
    const base = { observationRegistered: true };
    assert.equal(
      qeprExecutionStatus({ ...base, execution: { stateAvailable: false } }),
      'Unknown',
    );
    assert.equal(qeprExecutionStatus(base), 'Observation-only');
    assert.equal(
      qeprExecutionStatus({
        ...base,
        execution: { registered: true, approvalStatus: 'unapproved' },
      }),
      'Blocked',
    );
    assert.equal(
      qeprExecutionStatus({
        ...base,
        execution: { registered: true, approvalStatus: 'disabled' },
      }),
      'Blocked',
    );
    assert.equal(
      qeprExecutionStatus({
        ...base,
        execution: {
          registered: true,
          approvalStatus: 'paper_enabled',
          entriesPaused: true,
        },
      }),
      'Paused',
    );
    assert.equal(
      qeprExecutionStatus({
        ...base,
        execution: {
          registered: true,
          approvalStatus: 'paper_enabled',
          entriesPaused: false,
          entryPermitted: true,
        },
      }),
      'Paper-enabled',
    );
    assert.equal(
      qeprExecutionStatus({
        ...base,
        execution: {
          registered: true,
          approvalStatus: 'paper_enabled',
          entriesPaused: false,
          entryPermitted: true,
          currentPositionCount: 1,
        },
      }),
      'In open position',
    );
  });

  it('maps all frozen candidate identity families without changing their IDs', () => {
    const cases = [
      ['DAY001', 'Daily explicit'],
      ['DE005', 'Dynamic exit'],
      ['MR004', 'Market regime'],
      ['MT007', 'Multitimeframe'],
      ['QEPR00270', 'Native QEPR'],
    ] as const;
    for (const [id, family] of cases) {
      assert.equal(qeprCandidateFamily(id), family);
    }
  });

  it('prints authoritative configuration objects as-is and labels missing fields unavailable', () => {
    const entry = {
      operator: 'rising_edge',
      conditions: { operator: 'component' },
    };
    assert.equal(
      qeprJsonOrUnavailable(entry, 'Entry rule'),
      JSON.stringify(entry, null, 2),
    );
    assert.equal(
      qeprJsonOrUnavailable(undefined, 'Stop-loss rule'),
      'Stop-loss rule unavailable in the executable candidate configuration.',
    );
  });

  it('joins research results by exact candidate identity and keeps annual results trade-level', () => {
    const selectedIds = [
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
    ];
    for (const id of selectedIds) {
      const candidate = qeprResearchCandidate(id);
      assert.equal(candidate?.candidateId, id, `${id} joins by exact identity`);
      assert.equal(
        candidate?.annualResults.length,
        5,
        `${id} has 2022–2026 rows`,
      );
    }

    const day001 = qeprResearchCandidate('DAY001');
    const mr004 = qeprResearchCandidate('MR004');
    const native = qeprResearchCandidate('QEPR00270');

    assert.equal(day001?.candidateId, 'DAY001');
    assert.equal(day001?.tradeCount, 42);
    assert.equal(day001?.meanNetReturnPerTradePct, '+3.159%');
    assert.equal(day001?.annualResults.length, 5);
    assert.deepEqual(
      day001?.annualResults.map(({ year }) => year),
      [2022, 2023, 2024, 2025, 2026],
    );
    assert.equal(mr004?.candidateId, 'MR004');
    assert.equal(mr004?.tradeCount, 24);
    assert.equal(native?.candidateId, 'QEPR00270');
    assert.equal(native?.tradeCount, 25);
    assert.equal(qeprResearchCandidate('NOT-SELECTED'), undefined);
  });
});
