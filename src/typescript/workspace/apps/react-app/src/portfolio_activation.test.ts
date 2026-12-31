import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  activatePortfolioEntry,
  portfolioEntryProposal,
  rollbackPortfolioRevision,
  type PortfolioRevisionState,
  type PortfolioRuntimeState,
} from './portfolio_activation';

const activeRevision: PortfolioRevisionState = {
  schemaVersion: 1,
  revisionId: 'portfolio-r7-test',
  revision: 7,
  createdAtMs: 100,
  provenance: 'test',
  entries: {
    DAY001: {
      strategyId: 'DAY001',
      implementationVersion: '1',
      status: 'disabled',
      configurationHash: 'sha256:frozen-day001',
      parameters: { market: { symbols: ['BTCUSDT'], signalTimeframe: '1d' } },
      symbols: ['BTCUSDT'],
      timeframe: '1d',
      executionMode: 'disabled',
      executionDestination: null,
      allocationPoolId: null,
    },
    'live-momentum': {
      strategyId: 'live-momentum',
      implementationVersion: '1',
      status: 'disabled',
      configurationHash: 'sha256:frozen-live-momentum',
      parameters: { parameters: { momentum_floor: 0.1 } },
      symbols: [],
      timeframe: null,
      executionMode: 'disabled',
      executionDestination: null,
      allocationPoolId: null,
    },
  },
};

const runtimeState = (
  revision: PortfolioRevisionState,
): PortfolioRuntimeState => ({
  activeRevision: revision,
  revisionHistory: { [activeRevision.revisionId]: activeRevision },
  learningPromotionEnabled: false,
});

describe('canonical portfolio activation client', () => {
  it('changes only execution state and preserves frozen identity, parameters and market', () => {
    const proposed = portfolioEntryProposal(
      activeRevision,
      'DAY001',
      true,
      'configuration_fixture',
    );
    const before = activeRevision.entries.DAY001;
    const after = proposed.entries.DAY001;
    assert.equal(after.configurationHash, before.configurationHash);
    assert.deepEqual(after.parameters, before.parameters);
    assert.deepEqual(after.symbols, before.symbols);
    assert.equal(after.timeframe, before.timeframe);
    assert.equal(after.status, 'enabled');
    assert.equal(after.executionMode, 'paper');
    assert.equal(after.executionDestination, 'paper_exchange');
    assert.equal(after.allocationPoolId, 'qepr_shared');
    assert.equal(activeRevision.entries.DAY001.status, 'disabled');
  });

  it('does not assign QEPR pool settings to historical strategy revisions', () => {
    const proposed = portfolioEntryProposal(
      activeRevision,
      'live-momentum',
      true,
      'historical',
    );
    assert.equal(proposed.entries['live-momentum'].allocationPoolId, null);
    assert.equal(
      proposed.entries['live-momentum'].executionDestination,
      'paper_exchange',
    );
  });

  it('uses the authoritative paper_long_only mode for a bidirectional live evaluator', () => {
    const proposed = portfolioEntryProposal(
      activeRevision,
      'live-momentum',
      true,
      'historical',
      'paper_long_only',
    );
    assert.equal(
      proposed.entries['live-momentum'].executionMode,
      'paper_long_only',
    );
    assert.equal(proposed.entries['live-momentum'].status, 'enabled');
    assert.equal(
      proposed.entries['live-momentum'].executionDestination,
      'paper_exchange',
    );
  });

  it('sends a single expected-revision activation and returns authoritative refreshed state', async () => {
    const nextRevision = {
      ...activeRevision,
      revisionId: 'portfolio-r8-test',
      revision: 8,
    };
    let requestBody: unknown;
    const result = await activatePortfolioEntry(
      activeRevision,
      'DAY001',
      true,
      'configuration_fixture',
      async (method, path, body) => {
        assert.equal(method, 'PUT');
        assert.equal(path, '/positions/auto-trader/portfolio');
        requestBody = body;
        return new Response(JSON.stringify(runtimeState(nextRevision)), {
          status: 200,
        });
      },
    );
    assert.equal(
      (requestBody as { expectedActiveRevisionId: string })
        .expectedActiveRevisionId,
      'portfolio-r7-test',
    );
    assert.equal(result.activeRevision?.revisionId, 'portfolio-r8-test');
  });

  it('fails closed on a stale concurrent revision and does not retry a write', async () => {
    let calls = 0;
    await assert.rejects(
      activatePortfolioEntry(
        activeRevision,
        'DAY001',
        true,
        'configuration_fixture',
        async () => {
          calls += 1;
          return new Response(
            'active portfolio revision changed; reload before activation',
            {
              status: 409,
            },
          );
        },
      ),
      /active portfolio revision changed/,
    );
    assert.equal(calls, 1);
  });

  it('allows only one of two concurrent edits based on the same active revision', async () => {
    let currentRevisionId = activeRevision.revisionId;
    let nextRevisionNumber = activeRevision.revision;
    let serialized = Promise.resolve();
    const request = async (_method: string, _path: string, body?: unknown) => {
      let resolveReply!: (response: Response) => void;
      const reply = new Promise<Response>((resolve) => {
        resolveReply = resolve;
      });
      serialized = serialized.then(() => {
        const expected = (body as { expectedActiveRevisionId: string })
          .expectedActiveRevisionId;
        if (expected !== currentRevisionId) {
          resolveReply(
            new Response(
              'active portfolio revision changed; reload before activation',
              {
                status: 409,
              },
            ),
          );
          return;
        }
        const proposed = (body as { proposedRevision: PortfolioRevisionState })
          .proposedRevision;
        nextRevisionNumber += 1;
        const activated = {
          ...proposed,
          revision: nextRevisionNumber,
          revisionId: `portfolio-r${nextRevisionNumber}-test`,
        };
        currentRevisionId = activated.revisionId;
        resolveReply(
          new Response(JSON.stringify(runtimeState(activated)), {
            status: 200,
          }),
        );
      });
      return reply;
    };
    const outcomes = await Promise.allSettled([
      activatePortfolioEntry(
        activeRevision,
        'DAY001',
        true,
        'configuration_fixture',
        request,
      ),
      activatePortfolioEntry(
        activeRevision,
        'live-momentum',
        true,
        'historical',
        request,
      ),
    ]);
    assert.equal(
      outcomes.filter((outcome) => outcome.status === 'fulfilled').length,
      1,
    );
    assert.equal(
      outcomes.filter((outcome) => outcome.status === 'rejected').length,
      1,
    );
    const rejected = outcomes.find((outcome) => outcome.status === 'rejected');
    assert.match(
      String(rejected?.status === 'rejected' && rejected.reason),
      /revision changed/,
    );
    assert.equal(nextRevisionNumber, activeRevision.revision + 1);
  });

  it('surfaces validation failures without fabricating an active revision', async () => {
    await assert.rejects(
      activatePortfolioEntry(
        activeRevision,
        'DAY001',
        true,
        'configuration_fixture',
        async () =>
          new Response('exact-hash approval is expired', { status: 422 }),
      ),
      /exact-hash approval is expired/,
    );
  });

  it('rolls back through the existing revision API and receives the new revision', async () => {
    const nextRevision = {
      ...activeRevision,
      revisionId: 'portfolio-r9-test',
      revision: 9,
    };
    let requestBody: unknown;
    const result = await rollbackPortfolioRevision(
      { ...activeRevision, revisionId: 'portfolio-r8-test', revision: 8 },
      'portfolio-r6-test',
      async (method, path, body) => {
        assert.equal(method, 'POST');
        assert.equal(path, '/positions/auto-trader/portfolio');
        requestBody = body;
        return new Response(JSON.stringify(runtimeState(nextRevision)), {
          status: 200,
        });
      },
    );
    assert.deepEqual(requestBody, {
      expectedActiveRevisionId: 'portfolio-r8-test',
      targetRevisionId: 'portfolio-r6-test',
    });
    assert.equal(result.activeRevision?.revisionId, 'portfolio-r9-test');
  });
});
