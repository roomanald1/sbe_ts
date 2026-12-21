const API_ROOT = '/api/ui/v1';
// The Read Service may wait up to 10s for one of its bounded slots and then
// perform a SQLite read with a separate 3s query deadline. Leave a small
// transport margin so the browser receives the service's explicit retryable
// saturation response instead of aborting while it is still queued.
export const UI_READ_REQUEST_TIMEOUT_MS = 15_000;
type UiReadRequester = (url: string, signal: AbortSignal) => Promise<Response>;
let requestUiRead: UiReadRequester = (url, signal) =>
  fetch(url, {
    method: 'GET',
    headers: { accept: 'application/json' },
    signal,
  });
const inFlightUiReads = new Map<string, Promise<Response>>();

export function setUiReadRequesterForTests(requester?: UiReadRequester) {
  inFlightUiReads.clear();
  requestUiRead =
    requester ??
    ((url, signal) =>
      fetch(url, {
        method: 'GET',
        headers: { accept: 'application/json' },
        signal,
      }));
}

/** Browser-only analytical reads; operational commands remain on their owner APIs. */
export function uiReadRpc(
  path: string,
  timeoutMs = UI_READ_REQUEST_TIMEOUT_MS,
  signal?: AbortSignal,
): Promise<Response> {
  // Dashboard widgets can mount more than one model for the same persisted
  // read. Share only identical, non-cancellable GETs while they are in flight;
  // never reuse a completed response or couple callers with independent abort
  // signals. Each consumer gets its own readable Response clone.
  if (!signal) {
    const key = `${timeoutMs}:${API_ROOT}${path}`;
    const pending = inFlightUiReads.get(key);
    if (pending) return pending.then((response) => response.clone());

    const shared = startUiRead(path, timeoutMs).finally(() => {
      if (inFlightUiReads.get(key) === shared) inFlightUiReads.delete(key);
    });
    inFlightUiReads.set(key, shared);
    return shared.then((response) => response.clone());
  }
  return startUiRead(path, timeoutMs, signal);
}

function startUiRead(
  path: string,
  timeoutMs: number,
  signal?: AbortSignal,
): Promise<Response> {
  const controller = new AbortController();
  const abortFromCaller = () => controller.abort(signal?.reason);
  if (signal?.aborted) abortFromCaller();
  else signal?.addEventListener('abort', abortFromCaller, { once: true });
  const timeout = setTimeout(
    () => controller.abort(new Error('UI read request timed out')),
    timeoutMs,
  );
  return requestUiRead(`${API_ROOT}${path}`, controller.signal).finally(() => {
    clearTimeout(timeout);
    signal?.removeEventListener('abort', abortFromCaller);
  });
}
