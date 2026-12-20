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
});
