import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { UsersModel } from './UsersModel';

function jsonResponse(body: unknown, ok = true, status = 200) {
  return {
    ok,
    status,
    statusText: ok ? 'OK' : 'Failure',
    json: async () => body,
    text: async () => (typeof body === 'string' ? body : JSON.stringify(body)),
  } as Response;
}
async function withFetch(impl: typeof fetch, run: () => Promise<void>) {
  const original = globalThis.fetch;
  globalThis.fetch = impl;
  try {
    await run();
  } finally {
    globalThis.fetch = original;
  }
}
describe('UsersModel API behavior', () => {
  it('maps valid page rows into a grid and rejects invalid timestamps', async () => {
    let result: unknown = {
      data: [{ id: 7, last_logged_in: 1_700_000_000 }],
      has_more: true,
    };
    await withFetch(
      async () => jsonResponse(result),
      async () => {
        const model = new UsersModel();
        await model.refresh();
        assert.equal(model.state$.value.rowData[0].users[0]?.id, 7);
        assert.equal(model.state$.value.hasMore, true);
        result = {
          data: [{ id: 8, last_logged_in: Number.NaN }],
          has_more: false,
        };
        await model.refresh();
        assert.equal(model.state$.value.isError, true);
        assert.match(model.state$.value.error ?? '', /invalid data/);
        model.stop();
      },
    );
  });
});
