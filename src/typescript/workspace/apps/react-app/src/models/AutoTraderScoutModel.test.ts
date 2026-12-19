import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  AutoTraderScoutModel,
  pairedScoutDeltas,
} from './AutoTraderScoutModel';
import { setUiReadRequesterForTests } from '../ui_read_api';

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
    setUiReadRequesterForTests((url) => {
      const parsed = new URL(url, 'http://local');
      const path = parsed.pathname + parsed.search;
      requests.push(path);
      const query = new URL(path, 'http://local').searchParams;
      const page = Number(query.get('page'));
      return Promise.resolve(
        new Response(
          JSON.stringify({
            rows: [
              {
                decisionId: 'resolved-page-0',
                status: 'Won',
                openedAt: 1_000,
                closedAt: 61_000,
                netReturnPercent: 0.42,
                horizonMarkouts: {
                  '1m': {
                    horizonSeconds: 60,
                    netReturnPercent: 0.42,
                    grossReturnPercent: 0.5,
                    executionCostPercent: 0.08,
                    bestFavorablePercent: 0.75,
                    worstAdversePercent: -0.2,
                    timeToPositiveNetSeconds: 12,
                    postExitNetReturnPercent: -0.1,
                    observedAt: 61_000,
                    takerFeeRate: 0.001,
                    scoutPathEvidence: {
                      schema_version: 1,
                      status: 'incomplete',
                      reason: null,
                      completeness_reason: 'maximum_gap_exceeded',
                      executable_side: 'bid',
                      sample_count: 6,
                      maximum_gap_ms: 2_000,
                      maximum_favorable_excursion_percent: 0.8,
                      maximum_adverse_excursion_percent: -0.25,
                    },
                    executablePathComparisonEligible: false,
                    executableMaximumFavorableExcursionPercent: null,
                    executableMaximumAdverseExcursionPercent: null,
                  },
                },
              },
            ],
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
      assert.match(requests[0]!, /^\/api\/ui\/v1\/scout\/outcomes\?/);
      assert.equal(
        new URL(requests[0]!, 'http://local').searchParams.get('status'),
        'closed',
      );
      assert.equal(
        new URL(requests[0]!, 'http://local').searchParams.get('since_ms'),
        '0',
      );
      assert.equal(model.state$.value.status, 'closed');
      assert.equal(model.state$.value.summary.all.resolved, 6_748);
      assert.equal(model.state$.value.totalRows, 254);
      assert.equal(model.state$.value.rows[0]?.openedAt, 1_000);
      assert.equal(model.state$.value.rows[0]?.closedAt, 61_000);
      assert.equal(
        model.state$.value.rows[0]?.horizonMarkouts?.['1m']?.scoutPathEvidence
          ?.completeness_reason,
        'maximum_gap_exceeded',
      );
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
      setUiReadRequesterForTests();
    }
  });

  it('retries an open-only closed page with status ordering to reveal resolved outcomes', async () => {
    const requests: string[] = [];
    setUiReadRequesterForTests((url) => {
      const parsed = new URL(url, 'http://local');
      const path = parsed.pathname + parsed.search;
      requests.push(path);
      const query = new URL(path, 'http://local').searchParams;
      const rows =
        query.get('sort_by') === 'status'
          ? [{ decisionId: 'resolved-1', status: 'Won' }]
          : [{ decisionId: 'open-1', status: 'Open' }];
      return Promise.resolve(
        new Response(
          JSON.stringify({
            rows,
            summary: {
              all: {
                total: 3,
                open: 1,
                resolved: 2,
                wins: 1,
                losses: 1,
                flats: 0,
                unavailable: 0,
              },
              live: {
                total: 0,
                open: 0,
                resolved: 0,
                wins: 0,
                losses: 0,
                flats: 0,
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
            page: 0,
            pageNumber: 1,
            pageSize: 50,
            pageCount: 1,
            totalRows: 2,
            hasPrevious: false,
            hasNext: false,
            sortBy: query.get('sort_by') ?? 'openedAt',
            sortDirection: query.get('sort_direction') ?? 'desc',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        ),
      );
    });

    const model = new AutoTraderScoutModel();
    try {
      model.setFilters({ source: 'all', status: 'closed', page: 0 });
      await tick();
      assert.equal(requests.length, 2);
      const fallbackQuery = new URL(requests[1]!, 'http://local').searchParams;
      assert.equal(fallbackQuery.get('status'), 'closed');
      assert.equal(fallbackQuery.get('source'), 'all');
      assert.equal(fallbackQuery.get('page'), '0');
      assert.equal(fallbackQuery.get('sort_by'), 'status');
      assert.deepEqual(
        model.state$.value.rows.map((row) => row.status),
        ['Won'],
      );
      assert.equal(model.state$.value.status, 'closed');
      assert.equal(model.state$.value.page, 0);
    } finally {
      model.stop();
      setUiReadRequesterForTests();
    }
  });

  it('marks the resolved page incomplete when its bounded retry still returns no closed rows', async () => {
    const requests: string[] = [];
    const summary = {
      all: {
        total: 3,
        open: 1,
        resolved: 2,
        wins: 1,
        losses: 1,
        flats: 0,
        unavailable: 0,
      },
      live: {
        total: 0,
        open: 0,
        resolved: 0,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
    };
    setUiReadRequesterForTests((url) => {
      const parsed = new URL(url, 'http://local');
      const path = parsed.pathname + parsed.search;
      requests.push(path);
      const isRetry =
        new URL(path, 'http://local').searchParams.get('sort_by') === 'status';
      return Promise.resolve(
        new Response(
          JSON.stringify({
            rows: isRetry ? [] : [{ decisionId: 'open-1', status: 'Open' }],
            summary,
            learningRows: [],
            symbols: [],
            learningSymbol: null,
            learningOutcomes: [],
            updatedAt: 1_000,
            source: 'all',
            status: 'closed',
            page: 0,
            pageNumber: 1,
            pageSize: 50,
            pageCount: 1,
            totalRows: 2,
            hasPrevious: false,
            hasNext: false,
            sortBy: isRetry ? 'status' : 'openedAt',
            sortDirection: 'desc',
            coverage: {
              complete: true,
              status: 'complete',
              targetWorkers: 1,
              respondedWorkers: 1,
              failedWorkers: 0,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        ),
      );
    });

    const model = new AutoTraderScoutModel();
    try {
      model.setFilters({ source: 'all', status: 'closed', page: 0 });
      await tick();
      assert.equal(requests.length, 2);
      assert.equal(model.state$.value.source, 'all');
      assert.equal(model.state$.value.status, 'closed');
      assert.equal(model.state$.value.summary.all.resolved, 2);
      assert.equal(model.state$.value.rows.length, 0);
      assert.equal(model.state$.value.coverage?.complete, false);
      assert.equal(model.state$.value.coverage?.status, 'incomplete');
      assert.match(
        model.state$.value.error ?? '',
        /Resolved Scout rows unavailable after a bounded retry \(2 reported\)/,
      );
    } finally {
      model.stop();
      setUiReadRequesterForTests();
    }
  });

  it('preserves positive resolved summary and marks coverage incomplete when the bounded retry fails', async () => {
    const requests: string[] = [];
    const summary = {
      all: {
        total: 3,
        open: 1,
        resolved: 2,
        wins: 1,
        losses: 1,
        flats: 0,
        unavailable: 0,
      },
      live: {
        total: 0,
        open: 0,
        resolved: 0,
        wins: 0,
        losses: 0,
        flats: 0,
        unavailable: 0,
      },
    };
    setUiReadRequesterForTests((url) => {
      const parsed = new URL(url, 'http://local');
      const path = parsed.pathname + parsed.search;
      requests.push(path);
      const isRetry =
        new URL(path, 'http://local').searchParams.get('sort_by') === 'status';
      if (isRetry) {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              error: 'resolved page worker failed',
              coverage: {
                complete: false,
                status: 'incomplete',
                targetWorkers: 1,
                respondedWorkers: 0,
                failedWorkers: 1,
              },
              workerErrors: [
                {
                  strategy: 'live-momentum',
                  status: 503,
                  error: 'timeout',
                },
              ],
            }),
            { status: 503, headers: { 'content-type': 'application/json' } },
          ),
        );
      }
      return Promise.resolve(
        new Response(
          JSON.stringify({
            rows: [{ decisionId: 'open-1', status: 'Open' }],
            summary,
            learningRows: [],
            symbols: [],
            learningSymbol: null,
            learningOutcomes: [],
            updatedAt: 1_000,
            source: 'all',
            status: 'closed',
            page: 0,
            pageNumber: 1,
            pageSize: 50,
            pageCount: 1,
            totalRows: 2,
            hasPrevious: false,
            hasNext: false,
            sortBy: 'openedAt',
            sortDirection: 'desc',
            coverage: {
              complete: true,
              status: 'complete',
              targetWorkers: 1,
              respondedWorkers: 1,
              failedWorkers: 0,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        ),
      );
    });

    const model = new AutoTraderScoutModel();
    try {
      model.setFilters({ source: 'all', status: 'closed', page: 0 });
      await tick();
      assert.equal(requests.length, 2);
      assert.equal(model.state$.value.summary.all.resolved, 2);
      assert.equal(model.state$.value.coverage?.complete, false);
      assert.equal(model.state$.value.coverage?.status, 'incomplete');
      assert.equal(
        model.state$.value.workerErrors?.[0]?.strategy,
        'live-momentum',
      );
      assert.match(
        model.state$.value.error ?? '',
        /Resolved Scout rows unavailable after a bounded retry \(2 reported\)/,
      );
    } finally {
      model.stop();
      setUiReadRequesterForTests();
    }
  });

  it('keeps all-worker failure details when no outcomes page is available', async () => {
    setUiReadRequesterForTests(() =>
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
      setUiReadRequesterForTests();
    }
  });

  it('coalesces filter changes while an outcomes fanout is still in flight', async () => {
    const requests: Array<{
      path: string;
      finish: (response: Response) => void;
    }> = [];
    let activeRequests = 0;
    let maximumConcurrentRequests = 0;
    setUiReadRequesterForTests((url) => {
      const parsed = new URL(url, 'http://local');
      const path = parsed.pathname + parsed.search;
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
      setUiReadRequesterForTests();
    }
  });
});
