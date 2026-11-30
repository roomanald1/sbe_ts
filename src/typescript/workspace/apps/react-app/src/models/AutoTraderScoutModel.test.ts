import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  AutoTraderScoutModel,
  pairedScoutDeltas,
} from './AutoTraderScoutModel';
import { setScoutWorkerRpcRequesterForTests } from '../learning_rsocket';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('pairedScoutDeltas', () => {
  it('shows a positive comparison when both raw outcomes are losses', () => {
    const deltas = pairedScoutDeltas([
      {
        stage: 'scout-outcome',
        scout_comparison_id: 'pair-1',
        scout_comparison_role: 'baseline',
        scout_net_return_percent: -0.609,
      },
      {
        stage: 'scout-outcome',
        scout_comparison_id: 'pair-1',
        scout_comparison_role: 'variant',
        scout_net_return_percent: -0.578,
      },
    ]);
    assert.ok(Math.abs((deltas.get('pair-1') ?? 0) - 0.031) < 1e-9);
  });

  it('uses the server-computed delta when a rejected side has no outcome row', () => {
    const deltas = pairedScoutDeltas([
      {
        stage: 'scout-outcome',
        scout_comparison_id: 'pair-2',
        scout_comparison_role: 'baseline',
        scout_net_return_percent: -0.4,
        paired_delta_percent: 0.4,
      },
    ]);
    assert.equal(deltas.get('pair-2'), 0.4);
  });

  it('does not infer a delta from an incomplete pair without a server result', () => {
    const deltas = pairedScoutDeltas([
      {
        stage: 'scout-outcome',
        scout_comparison_id: 'pair-3',
        scout_comparison_role: 'baseline',
        scout_net_return_percent: -0.4,
      },
    ]);
    assert.equal(deltas.has('pair-3'), false);
  });
});

describe('AutoTraderScoutModel', () => {
  it('requests every resolved page with the closed status and preserves worker coverage', async () => {
    const requests: string[] = [];
    setScoutWorkerRpcRequesterForTests((_method, path) => {
      requests.push(path);
      const query = new URL(path, 'http://local').searchParams;
      const page = Number(query.get('page'));
      return Promise.resolve(
        new Response(
          JSON.stringify({
            rows: [],
            summary: {
              all: {
                total: 8_034,
                open: 1_286,
                resolved: 6_748,
                wins: 4_000,
                losses: 2_000,
                flats: 748,
                unavailable: 0,
              },
              live: {
                total: 254,
                open: 0,
                resolved: 254,
                wins: 120,
                losses: 100,
                flats: 34,
                unavailable: 0,
              },
            },
            learningRows: [],
            symbols: [],
            learningSymbol: null,
            learningOutcomes: [],
            updatedAt: 1_000,
            source: 'all',
            status: 'closed',
            page,
            pageNumber: page + 1,
            pageSize: 50,
            pageCount: 6,
            totalRows: 254,
            hasPrevious: page > 0,
            hasNext: page < 5,
            sortBy: 'openedAt',
            sortDirection: 'desc',
            coverage: {
              complete: false,
              status: 'incomplete',
              targetWorkers: 18,
              respondedWorkers: 17,
              failedWorkers: 1,
            },
            workerErrors: [
              { strategy: 'live-order-book', status: 503, error: 'timeout' },
            ],
            workerTimings: [
              { strategy: 'live-momentum', elapsedMs: 18 },
              { strategy: 'live-order-book', elapsedMs: 64 },
            ],
          }),
          { status: 207, headers: { 'content-type': 'application/json' } },
        ),
      );
    });

    const model = new AutoTraderScoutModel();
    try {
      model.setFilters({ source: 'all', status: 'closed', page: 0 });
      await tick();
      assert.equal(requests.length, 1);
      assert.equal(
        new URL(requests[0]!, 'http://local').searchParams.get('status'),
        'closed',
      );
      assert.equal(model.state$.value.status, 'closed');
      assert.equal(model.state$.value.summary.all.resolved, 6_748);
      assert.equal(model.state$.value.totalRows, 254);
      assert.equal(
        model.state$.value.workerErrors?.[0]?.strategy,
        'live-order-book',
      );
      assert.equal(model.state$.value.coverage?.respondedWorkers, 17);
      assert.deepEqual(model.state$.value.workerTimings, [
        { strategy: 'live-momentum', elapsedMs: 18 },
        { strategy: 'live-order-book', elapsedMs: 64 },
      ]);

      model.setFilters({ page: 1 });
      await tick();
      assert.equal(requests.length, 2);
      const secondPage = new URL(requests[1]!, 'http://local').searchParams;
      assert.equal(secondPage.get('page'), '1');
      assert.equal(secondPage.get('status'), 'closed');
      assert.equal(secondPage.get('source'), 'all');
    } finally {
      model.stop();
      setScoutWorkerRpcRequesterForTests();
    }
  });

  it('keeps all-worker failure details when no outcomes page is available', async () => {
    setScoutWorkerRpcRequesterForTests(() =>
      Promise.resolve(
        new Response(
          JSON.stringify({
            error: 'No Scout workers returned outcomes',
            coverage: {
              complete: false,
              status: 'incomplete',
              targetWorkers: 2,
              respondedWorkers: 0,
              failedWorkers: 2,
            },
            workerErrors: [
              { strategy: 'live-momentum', status: 503, error: 'timeout' },
              { strategy: 'live-order-book', status: 503, error: 'closed' },
            ],
            workerTimings: [
              { strategy: 'live-momentum', elapsedMs: 60_000 },
              { strategy: 'live-order-book', elapsedMs: 61_000 },
            ],
          }),
          { status: 503, headers: { 'content-type': 'application/json' } },
        ),
      ),
    );
    const model = new AutoTraderScoutModel();
    try {
      model.setFilters({ source: 'all', status: 'closed' });
      await tick();
      assert.match(
        model.state$.value.error ?? '',
        /live-momentum, live-order-book/,
      );
      assert.deepEqual(
        model.state$.value.workerErrors?.map((worker) => worker.strategy),
        ['live-momentum', 'live-order-book'],
      );
      assert.equal(model.state$.value.coverage?.failedWorkers, 2);
      assert.equal(model.state$.value.rows.length, 0);
      assert.equal(model.state$.value.workerTimings?.length, 2);
    } finally {
      model.stop();
      setScoutWorkerRpcRequesterForTests();
    }
  });

  it('coalesces filter changes while an outcomes fanout is still in flight', async () => {
    const requests: Array<{
      path: string;
      finish: (response: Response) => void;
    }> = [];
    let activeRequests = 0;
    let maximumConcurrentRequests = 0;
    setScoutWorkerRpcRequesterForTests((_method, path) => {
      activeRequests += 1;
      maximumConcurrentRequests = Math.max(
        maximumConcurrentRequests,
        activeRequests,
      );
      return new Promise<Response>((resolve) => {
        requests.push({
          path,
          finish: (response) => {
            activeRequests -= 1;
            resolve(response);
          },
        });
      });
    });

    const model = new AutoTraderScoutModel();
    try {
      model.start();
      await tick();
      assert.equal(requests.length, 1);

      model.setFilters({ source: 'all' });
      model.setFilters({ page: 2 });
      await tick();
      assert.equal(requests.length, 1, 'a second worker fanout must wait');

      requests[0]!.finish(new Response('{}'));
      await tick();
      await tick();
      assert.equal(requests.length, 2);
      assert.match(requests[1]!.path, /source=all/);
      assert.match(requests[1]!.path, /page=2/);
      assert.equal(maximumConcurrentRequests, 1);
    } finally {
      model.stop();
      requests.at(-1)?.finish(new Response('{}'));
      setScoutWorkerRpcRequesterForTests();
    }
  });
});
