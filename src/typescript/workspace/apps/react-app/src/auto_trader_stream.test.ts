import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { assembleAutoTraderSnapshot } from './auto_trader_stream';

describe('assembleAutoTraderSnapshot', () => {
  const valid = {
    status: {},
    activity: { orders: [{ timestamp: 1 }] },
    parameters: {},
    dated_carry: {},
    execution_audit: { items: [] },
  };
  const run = (orders: unknown) =>
    assembleAutoTraderSnapshot({
      type: 'snapshot',
      state: { ...valid, activity: { orders } } as never,
    });
  it('accepts complete populated and empty snapshots; rejects missing, null and non-array orders', () => {
    assert.ok(assembleAutoTraderSnapshot({ type: 'snapshot', state: valid }));
    assert.deepEqual(run([])?.activity.orders, []);
    assert.equal(
      assembleAutoTraderSnapshot({
        type: 'snapshot',
        state: { ...valid, activity: {} } as never,
      }),
      undefined,
    );
    assert.equal(run(null), undefined);
    assert.equal(run({}), undefined);
  });
  it('preserves prior valid activity for unrelated partial deltas and recovers after invalid activity', () => {
    const prior = assembleAutoTraderSnapshot({
      type: 'snapshot',
      state: valid,
    })!;
    assert.equal(
      assembleAutoTraderSnapshot(
        { type: 'delta', changes: { activity: { orders: null } } as never },
        prior,
      ),
      undefined,
    );
    const stillValid = assembleAutoTraderSnapshot(
      { type: 'delta', changes: { status: { fresh: true } } },
      prior,
    );
    assert.deepEqual(stillValid?.activity, valid.activity);
    assert.deepEqual(
      assembleAutoTraderSnapshot(
        { type: 'delta', changes: { activity: { orders: [] } } as never },
        prior,
      )?.activity.orders,
      [],
    );
  });
});
