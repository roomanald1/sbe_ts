import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createDemandManagedPositionStreamObserver } from './position_stream';

describe('Position stream demand ownership', () => {
  it('replenishes exactly one demand slot after ignored and malformed payloads', () => {
    let requested = 0;
    const ignoredPayloadObserver = createDemandManagedPositionStreamObserver(
      () => true,
      () => requested++,
      () => {},
    );
    const malformedPayloadObserver = createDemandManagedPositionStreamObserver(
      () => true,
      () => requested++,
      () => {
        throw new Error('invalid JSON payload');
      },
    );

    ignoredPayloadObserver({ data: new Uint8Array() });
    assert.equal(requested, 1);
    malformedPayloadObserver({ data: new Uint8Array() });
    assert.equal(requested, 2);
  });

  it('does not send a stale stream callback’s demand to a replacement subscription', () => {
    let activeSubscription = 'replacement';
    let oldRequests = 0;
    let oldCancellations = 0;
    let replacementRequests = 0;
    const oldObserver = createDemandManagedPositionStreamObserver(
      () => activeSubscription === 'old',
      () => oldRequests++,
      () => {},
      () => oldCancellations++,
    );

    oldObserver({ data: new Uint8Array() });

    assert.equal(oldRequests, 0);
    assert.equal(oldCancellations, 1);
    assert.equal(replacementRequests, 0);
    activeSubscription = 'replacement';
    const replacementObserver = createDemandManagedPositionStreamObserver(
      () => activeSubscription === 'replacement',
      () => replacementRequests++,
      () => {},
    );
    replacementObserver({ data: new Uint8Array() });
    assert.equal(replacementRequests, 1);
  });
});
