import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  setUiReadRequesterForTests,
  UI_READ_REQUEST_TIMEOUT_MS,
  uiReadRpc,
} from './ui_read_api';

afterEach(() => setUiReadRequesterForTests());

describe('uiReadRpc', () => {
  it('allows the Read Service bounded queue and SQLite deadline to finish', () => {
    assert.equal(UI_READ_REQUEST_TIMEOUT_MS, 15_000);
    assert.ok(UI_READ_REQUEST_TIMEOUT_MS > 10_000 + 3_000);
  });

  it('uses the versioned same-origin read-service API and forwards cancellation', async () => {
    let requestedUrl = '';
    let requestSignal: AbortSignal | undefined;
    setUiReadRequesterForTests(async (url, signal) => {
      requestedUrl = url;
      requestSignal = signal;
      return new Response('{"items":[]}');
    });

    const response = await uiReadRpc('/autotrader/audit?limit=20');
    assert.equal(response.status, 200);
    assert.equal(requestedUrl, '/api/ui/v1/autotrader/audit?limit=20');
    assert.ok(requestSignal);

    const controller = new AbortController();
    setUiReadRequesterForTests(async (_url, signal) => {
      return new Promise<Response>((_resolve, reject) => {
        signal.addEventListener(
          'abort',
          () => reject(new DOMException('aborted', 'AbortError')),
          { once: true },
        );
      });
    });
    const pending = uiReadRpc(
      '/autotrader/funnel?window=1h',
      1000,
      controller.signal,
    );
    controller.abort();
    await assert.rejects(pending, { name: 'AbortError' });
  });

  it('coalesces identical in-flight reads but does not cache completed reads', async () => {
    let calls = 0;
    let release!: (response: Response) => void;
    setUiReadRequesterForTests(() => {
      calls += 1;
      if (calls > 1) return Promise.resolve(new Response('{"count":12}'));
      return new Promise<Response>((resolve) => {
        release = resolve;
      });
    });

    const first = uiReadRpc('/autotrader/funnel?window=24h');
    const second = uiReadRpc('/autotrader/funnel?window=24h');
    await Promise.resolve();
    assert.equal(calls, 1);
    release(new Response('{"count":12}'));
    assert.deepEqual(
      await Promise.all(
        [first, second].map(async (pendingResponse) =>
          (await pendingResponse).json(),
        ),
      ),
      [{ count: 12 }, { count: 12 }],
    );

    await uiReadRpc('/autotrader/funnel?window=24h');
    assert.equal(calls, 2);
  });

  it('does not coalesce callers with independent cancellation signals', async () => {
    let calls = 0;
    setUiReadRequesterForTests(async () => {
      calls += 1;
      return new Response('{"ok":true}');
    });
    const firstController = new AbortController();
    const secondController = new AbortController();

    await Promise.all([
      uiReadRpc('/autotrader/funnel?window=1h', 1000, firstController.signal),
      uiReadRpc('/autotrader/funnel?window=1h', 1000, secondController.signal),
    ]);
    assert.equal(calls, 2);
  });
});
