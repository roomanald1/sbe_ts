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
