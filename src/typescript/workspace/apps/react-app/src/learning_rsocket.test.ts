import { afterEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  learningRpc,
  scoutWorkerRpc,
  setLearningRSocketConnectorForTests,
  setLearningRpcRequesterForTests,
  setScoutWorkerRpcRequesterForTests,
} from './learning_rsocket';

afterEach(() => {
  setLearningRpcRequesterForTests();
  setScoutWorkerRpcRequesterForTests();
  setLearningRSocketConnectorForTests();
});

describe('shared Learning RSocket', () => {
  it('keeps the shared socket after a stream-scoped route error', async () => {
    let connections = 0;
    let closes = 0;
    let requestCount = 0;
    const operations: string[] = [];
    const client = {
      connectionStatus: () => ({
        subscribe(observer: {
          onSubscribe: (subscription: {
            request: (count: number) => void;
          }) => void;
          onNext: (status: { kind: string }) => void;
        }) {
          observer.onSubscribe({ request: () => {} });
          observer.onNext({ kind: 'OPEN' });
          return { unsubscribe: () => {} };
        },
      }),
      requestResponse: (payload: { data: Buffer }) => {
        const request = JSON.parse(payload.data.toString()) as {
          operation: string;
        };
        operations.push(request.operation);
        requestCount += 1;
        return {
          subscribe(observer: {
            onComplete: (payload: { data: Buffer }) => void;
            onError: (error: Error) => void;
          }) {
            if (requestCount === 1) {
              observer.onError(new Error('route-level application error'));
            } else {
              observer.onComplete({
                data: Buffer.from(
                  JSON.stringify({
                    operation: request.operation,
                    response: { status: 200, body: { healthy: true } },
                  }),
                ),
              });
            }
            return { unsubscribe: () => {} };
          },
        };
      },
      close: () => {
        closes += 1;
      },
    };
    setLearningRSocketConnectorForTests(async () => {
      connections += 1;
      return client as never;
    });

    const first = await learningRpc('GET', '/route-that-errors-once');
    const second = await scoutWorkerRpc('GET', '/outcomes');

    assert.equal(first.status, 200);
    assert.equal(second.status, 200);
    assert.equal(connections, 1);
    assert.equal(closes, 0);
    assert.deepEqual(operations, [
      'learning_route',
      'learning_route',
      'worker_route',
    ]);
  });
});
