import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { after, before } from 'node:test';
import { readFileSync } from 'node:fs';
import { createServer, type ViteDevServer } from 'vite';

let viteServer: ViteDevServer;
let qeprCandidateFamily: (id: string) => string;
let qeprExecutionStatus: (candidate: unknown, activeStatus?: string) => string;
let strategyActivationBlocker: (candidate: unknown) => string;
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
  strategyActivationBlocker =
    module.strategyActivationBlocker as typeof strategyActivationBlocker;
  qeprJsonOrUnavailable =
    module.qeprJsonOrUnavailable as typeof qeprJsonOrUnavailable;
  qeprResearchCandidate =
    module.qeprResearchCandidate as typeof qeprResearchCandidate;
});

after(async () => {
  await viteServer?.close();
});

describe('strategy performance inspector formatting', () => {
  it('keeps the screen to one compact performance table and a details inspector', () => {
    const source = readFileSync(
      new URL('./QeprCandidateCatalogPanel.tsx', import.meta.url),
      'utf8',
    );
    assert.match(source, /Strategy actual and backtested performance/);
    assert.match(source, /qepr-catalog__inspector/);
    assert.match(source, /Candidate ID/);
    assert.match(source, /Configuration hash/);
    assert.match(source, /approvalExpiresAtMs/);
    assert.match(source, /entryPermitted/);
    assert.match(source, /attributedActivityStatus/);
    assert.match(source, /predicate\.predicateId \?\? predicate\.predicate_id/);
    assert.match(
      source,
      /predicate\.observedValue \?\? predicate\.observed_value/,
    );
    assert.doesNotMatch(source, /Strategy performance views/);
    assert.doesNotMatch(source, /Recent history|Coverage|Browse strategies/);
    assert.match(source, /uiReadRpc\('\/strategy-catalogue'/);
    assert.match(source, /window\.confirm\(/);
    assert.match(source, /activatePortfolioEntry\(/);
    assert.match(source, /rollbackPortfolioRevision/);
    assert.match(source, /Existing positions will remain open and managed/);
    assert.match(source, /setPortfolio\(result\)/);
    assert.match(source, /strategy-catalogue\?refresh=\$\{Date\.now\(\)\}/);
    assert.match(
      source,
      /setCatalog\(\(await response\.json\(\)\) as QeprCatalog\)/,
    );
  });

  it('renders effective historical portfolio state and precise runtime blockers', () => {
    const live = {
      sourceKind: 'historical',
      blockedReason: '',
      execution: {
        stateAvailable: true,
        portfolioStatus: 'enabled',
        activationEligible: true,
        entriesPaused: false,
        autoTraderEnabled: true,
        exploratoryExecutionEnabled: false,
        executionDestination: 'Paper Exchange',
        entryPermitted: true,
      },
    };
    assert.equal(qeprExecutionStatus(live), 'Enabled');
    assert.equal(qeprExecutionStatus(live, 'disabled'), 'Disabled');
    assert.match(
      strategyActivationBlocker({
        ...live,
        execution: { ...live.execution, entriesPaused: true },
      }),
      /Global entry pause is active/,
    );
    assert.match(
      strategyActivationBlocker({
        ...live,
        execution: {
          ...live.execution,
          activationEligible: false,
          activationBlockers: [
            'Historical evaluator has no live signal contract',
          ],
        },
      }),
      /no live signal contract/,
    );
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

  it('shows native detector and exit blockers instead of treating catalogue presence as eligibility', () => {
    assert.equal(
      qeprExecutionStatus({
        sourceKind: 'native_metadata_only',
        blockedReason:
          'Authoritative detector and causal exit semantics are missing',
      }),
      'Blocked',
    );
    assert.match(
      strategyActivationBlocker({
        sourceKind: 'native_metadata_only',
        blockedReason:
          'Authoritative detector and causal exit semantics are missing',
      }),
      /Authoritative detector and causal exit semantics are missing/,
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
