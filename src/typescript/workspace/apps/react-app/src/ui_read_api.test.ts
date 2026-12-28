import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  setUiReadRequesterForTests,
  setUiReadCachePolicyForTests,
  invalidateUiReadCache,
  UI_READ_REQUEST_TIMEOUT_MS,
  uiReadRpc,
} from './ui_read_api';

afterEach(() => {
  setUiReadRequesterForTests();
  setUiReadCachePolicyForTests();
});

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

  it('coalesces identical in-flight reads and reuses the completed response', async () => {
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
    assert.equal(calls, 1);
  });

  it('serves stale content immediately while a single revalidation updates the cache', async () => {
    let calls = 0;
    let releaseRefresh!: (response: Response) => void;
    setUiReadRequesterForTests(async () => {
      calls += 1;
      if (calls === 1) return new Response('{"value":"old"}');
      return new Promise<Response>((resolve) => {
        releaseRefresh = resolve;
      });
    });
    setUiReadCachePolicyForTests((path) =>
      path.startsWith('/autotrader/funnel')
        ? { freshMs: 10, staleMs: 10_000 }
        : undefined,
    );

    assert.equal(
      (await (await uiReadRpc('/autotrader/funnel?window=1h')).json()).value,
      'old',
    );
    await new Promise<void>((resolve) => setTimeout(resolve, 15));
    const stale = await uiReadRpc('/autotrader/funnel?window=1h');
    assert.equal(stale.headers.get('x-ui-read-cache'), 'stale');
    assert.equal((await stale.json()).value, 'old');
    assert.equal(calls, 2);

    releaseRefresh(new Response('{"value":"new"}'));
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    const refreshed = await uiReadRpc('/autotrader/funnel?window=1h');
    assert.equal((await refreshed.json()).value, 'new');
    assert.equal(calls, 2);
  });

  it('keys cached responses by query parameters and supports path invalidation', async () => {
    let calls = 0;
    setUiReadRequesterForTests(async () => {
      calls += 1;
      return new Response(JSON.stringify({ calls }));
    });
    const first = await uiReadRpc('/autotrader/audit?stage=decision&limit=20');
    const equivalent = await uiReadRpc(
      '/autotrader/audit?limit=20&stage=decision',
    );
    assert.equal((await first.json()).calls, 1);
    assert.equal((await equivalent.json()).calls, 1);
    invalidateUiReadCache('/autotrader/audit');
    assert.equal(
      (
        await (
          await uiReadRpc('/autotrader/audit?stage=decision&limit=20')
        ).json()
      ).calls,
      2,
    );
  });

  it('bounds the total cached response size and evicts least-recently-used entries', async () => {
    let calls = 0;
    setUiReadRequesterForTests(async () => {
      calls += 1;
      return new Response('x'.repeat(1_400_000));
    });
    setUiReadCachePolicyForTests((path) =>
      path.startsWith('/autotrader/funnel')
        ? { freshMs: 60_000, staleMs: 60_000 }
        : undefined,
    );

    for (const window of ['1h', '6h', '24h']) {
      await uiReadRpc(`/autotrader/funnel?window=${window}`);
    }
    await uiReadRpc('/autotrader/funnel?window=1h');

    assert.equal(calls, 4);
  });

  it('coalesces abortable callers without letting one cancellation cancel another', async () => {
    let calls = 0;
    let requestSignal: AbortSignal | undefined;
    let release!: (response: Response) => void;
    setUiReadRequesterForTests((_url, signal) => {
      calls += 1;
      requestSignal = signal;
      return new Promise<Response>((resolve) => {
        release = resolve;
      });
    });
    const firstController = new AbortController();
    const secondController = new AbortController();
    const first = uiReadRpc(
      '/autotrader/funnel?window=1h',
      1000,
      firstController.signal,
    );
    const second = uiReadRpc(
      '/autotrader/funnel?window=1h',
      1000,
      secondController.signal,
    );
    await Promise.resolve();
    assert.equal(calls, 1);

    firstController.abort();
    await assert.rejects(first, { name: 'AbortError' });
    assert.equal(requestSignal?.aborted, false);

    release(new Response('{"ok":true}'));
    assert.equal((await (await second).json()).ok, true);
    assert.equal(calls, 1);
  });

  it('aborts a shared request after its final abortable consumer leaves', async () => {
    let requestSignal: AbortSignal | undefined;
    setUiReadRequesterForTests((_url, signal) => {
      requestSignal = signal;
      return new Promise<Response>((_resolve, reject) => {
        signal.addEventListener(
          'abort',
          () => reject(new DOMException('aborted', 'AbortError')),
          { once: true },
        );
      });
    });
    const controller = new AbortController();
    const pending = uiReadRpc(
      '/autotrader/funnel?window=1h',
      1000,
      controller.signal,
    );
    await Promise.resolve();
    controller.abort();
    await assert.rejects(pending, { name: 'AbortError' });
    assert.equal(requestSignal?.aborted, true);
  });

  it('keeps a shared request alive when a non-cancellable caller joins', async () => {
    let requestSignal: AbortSignal | undefined;
    let release!: (response: Response) => void;
    setUiReadRequesterForTests((_url, signal) => {
      requestSignal = signal;
      return new Promise<Response>((resolve) => {
        release = resolve;
      });
    });
    const controller = new AbortController();
    const abortable = uiReadRpc(
      '/autotrader/funnel?window=1h',
      1000,
      controller.signal,
    );
    const durable = uiReadRpc('/autotrader/funnel?window=1h');
    await Promise.resolve();
    controller.abort();
    await assert.rejects(abortable, { name: 'AbortError' });
    assert.equal(requestSignal?.aborted, false);

    release(new Response('{"ok":true}'));
    assert.equal((await (await durable).json()).ok, true);
  });
});
