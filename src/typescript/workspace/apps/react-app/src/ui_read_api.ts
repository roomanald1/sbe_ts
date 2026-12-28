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
type InFlightUiRead = {
  promise: Promise<Response>;
  controller: AbortController;
  consumers: number;
  cancelWhenUnused: boolean;
  settled: boolean;
};
const inFlightUiReads = new Map<string, InFlightUiRead>();
type UiReadCachePolicy = { freshMs: number; staleMs: number };
type CachedUiRead = {
  body: string;
  status: number;
  statusText: string;
  headers: [string, string][];
  cachedAt: number;
  freshUntil: number;
  staleUntil: number;
};
const cachedUiReads = new Map<string, CachedUiRead>();
const MAX_CACHED_UI_READS = 128;
const MAX_CACHED_UI_READ_CHARS = 1_500_000;
const MAX_CACHED_UI_READ_TOTAL_CHARS = 4_000_000;
let cachedUiReadChars = 0;
const CACHE_HEADER = 'x-ui-read-cache';
const CACHED_AT_HEADER = 'x-ui-read-cached-at';
export const UI_READ_CACHE_EVENT = 'ui-read-cache-state';
let testCachePolicy:
  | ((path: string) => UiReadCachePolicy | undefined)
  | undefined;

function notifyCacheState(
  path: string,
  state: 'stale' | 'fresh' | 'refresh-failed',
  cachedAt?: number,
) {
  if (typeof window === 'undefined') return;
  window.dispatchEvent(
    new CustomEvent(UI_READ_CACHE_EVENT, { detail: { path, state, cachedAt } }),
  );
}

function cachePolicy(path: string): UiReadCachePolicy | undefined {
  if (testCachePolicy) return testCachePolicy(path);
  const pathname = new URL(path, 'http://localhost').pathname;
  if (pathname === '/strategy-catalogue')
    return { freshMs: 60_000, staleMs: 5 * 60_000 };
  if (pathname === '/autotrader/learning-summary')
    return { freshMs: 10_000, staleMs: 60_000 };
  if (
    pathname === '/autotrader/funnel' ||
    pathname === '/scout/decision-funnel'
  )
    return { freshMs: 10_000, staleMs: 60_000 };
  if (pathname === '/autotrader/audit' || pathname === '/autotrader/decisions')
    return { freshMs: 10_000, staleMs: 30_000 };
  if (pathname === '/position-management/portfolio-risk-metrics')
    return { freshMs: 5_000, staleMs: 60_000 };
  if (pathname === '/autotrader/qepr-observations')
    return { freshMs: 30_000, staleMs: 5 * 60_000 };
  if (pathname === '/scout/outcomes')
    return { freshMs: 5_000, staleMs: 15_000 };
  if (pathname === '/paper-exchange/fills')
    return { freshMs: 5_000, staleMs: 15_000 };
  return undefined;
}

function readKey(path: string, timeoutMs: number): string {
  const url = new URL(`${API_ROOT}${path}`, 'http://localhost');
  url.searchParams.sort();
  return `${timeoutMs}:${url.pathname}${url.search}`;
}

function cachedResponse(
  path: string,
  entry: CachedUiRead,
  freshness: 'fresh' | 'stale',
) {
  const headers = new Headers(entry.headers);
  headers.set(CACHE_HEADER, freshness);
  headers.set(CACHED_AT_HEADER, String(entry.cachedAt));
  if (freshness === 'stale') notifyCacheState(path, 'stale', entry.cachedAt);
  return new Response(entry.body, {
    status: entry.status,
    statusText: entry.statusText,
    headers,
  });
}

function cloneResponse(response: Response): Response {
  return typeof response.clone === 'function' ? response.clone() : response;
}

function cacheResponse(
  key: string,
  path: string,
  response: Response,
  policy: UiReadCachePolicy,
) {
  if (
    !response.ok ||
    response.status === 204 ||
    typeof response.clone !== 'function'
  )
    return response;
  const contentLength = Number(response.headers.get('content-length'));
  if (
    Number.isFinite(contentLength) &&
    contentLength > MAX_CACHED_UI_READ_CHARS
  )
    return response;
  return response
    .clone()
    .text()
    .then((body) => {
      if (body.length > MAX_CACHED_UI_READ_CHARS) return response;
      const cachedAt = Date.now();
      const previous = cachedUiReads.get(key);
      if (previous) cachedUiReadChars -= previous.body.length;
      cachedUiReads.delete(key);
      cachedUiReads.set(key, {
        body,
        status: response.status,
        statusText: response.statusText,
        headers: [...response.headers.entries()],
        cachedAt,
        freshUntil: cachedAt + policy.freshMs,
        staleUntil: cachedAt + policy.freshMs + policy.staleMs,
      });
      cachedUiReadChars += body.length;
      notifyCacheState(path, 'fresh', cachedAt);
      while (
        cachedUiReads.size > MAX_CACHED_UI_READS ||
        cachedUiReadChars > MAX_CACHED_UI_READ_TOTAL_CHARS
      ) {
        const oldest = cachedUiReads.keys().next().value;
        if (oldest === undefined) break;
        const evicted = cachedUiReads.get(oldest);
        if (evicted) cachedUiReadChars -= evicted.body.length;
        cachedUiReads.delete(oldest);
      }
      return response;
    });
}

export function setUiReadRequesterForTests(requester?: UiReadRequester) {
  for (const pending of inFlightUiReads.values()) pending.controller.abort();
  inFlightUiReads.clear();
  cachedUiReads.clear();
  cachedUiReadChars = 0;
  testCachePolicy = undefined;
  requestUiRead =
    requester ??
    ((url, signal) =>
      fetch(url, {
        method: 'GET',
        headers: { accept: 'application/json' },
        signal,
      }));
}

export function setUiReadCachePolicyForTests(
  policy?: (path: string) => { freshMs: number; staleMs: number } | undefined,
) {
  cachedUiReads.clear();
  cachedUiReadChars = 0;
  testCachePolicy = policy;
}

/** Invalidate matching UI Read responses after a mutation; no-op without a path. */
export function invalidateUiReadCache(pathPrefix?: string) {
  if (!pathPrefix) {
    cachedUiReads.clear();
    cachedUiReadChars = 0;
    return;
  }
  const requestedPath = new URL(pathPrefix, 'http://localhost').pathname;
  const pathname = requestedPath.startsWith(API_ROOT)
    ? requestedPath
    : `${API_ROOT}${requestedPath}`;
  for (const key of cachedUiReads.keys()) {
    const cachedPath = key.slice(key.indexOf(':') + 1).split('?')[0];
    if (cachedPath === pathname || cachedPath.startsWith(`${pathname}/`)) {
      const removed = cachedUiReads.get(key);
      if (removed) cachedUiReadChars -= removed.body.length;
      cachedUiReads.delete(key);
    }
  }
}

/** Browser-only analytical reads; operational commands remain on their owner APIs. */
export function uiReadRpc(
  path: string,
  timeoutMs = UI_READ_REQUEST_TIMEOUT_MS,
  signal?: AbortSignal,
): Promise<Response> {
  if (signal?.aborted)
    return Promise.reject(new DOMException('aborted', 'AbortError'));
  const policy = cachePolicy(path);
  const key = readKey(path, timeoutMs);
  const cached = policy ? cachedUiReads.get(key) : undefined;
  if (cached && Date.now() < cached.staleUntil) {
    cachedUiReads.delete(key);
    cachedUiReads.set(key, cached);
    if (Date.now() >= cached.freshUntil) {
      // Serve immediately, then refresh once in the background. The next model
      // poll observes the updated response; analytical reads are never used to
      // authorize or submit an order.
      void startSharedUiRead(path, timeoutMs, key, policy, false).promise.catch(
        () => undefined,
      );
      return Promise.resolve(cachedResponse(path, cached, 'stale'));
    }
    return Promise.resolve(cachedResponse(path, cached, 'fresh'));
  }
  if (cached) cachedUiReads.delete(key);

  // Dashboard widgets can mount more than one model for the same persisted
  // read. Share identical GETs and only cancel an abortable shared request once
  // every consumer has left.
  // Every consumer receives an independent readable Response clone.
  const pending = inFlightUiReads.get(key);
  if (!signal) {
    // A caller without a cancellation signal is a durable consumer of the
    // shared request, so abortable peers must not cancel it on their behalf.
    if (pending) pending.cancelWhenUnused = false;
    return (
      pending?.promise ??
      startSharedUiRead(path, timeoutMs, key, policy, false).promise
    ).then(cloneResponse);
  }
  const shared =
    pending ?? startSharedUiRead(path, timeoutMs, key, policy, true);
  return withCallerCancellation(shared, signal);
}

function withCallerCancellation(
  shared: InFlightUiRead,
  signal: AbortSignal,
): Promise<Response> {
  if (signal.aborted)
    return Promise.reject(new DOMException('aborted', 'AbortError'));
  shared.consumers += 1;
  return new Promise<Response>((resolve, reject) => {
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      signal.removeEventListener('abort', abort);
      shared.consumers -= 1;
    };
    const abort = () => {
      release();
      if (shared.cancelWhenUnused && shared.consumers === 0 && !shared.settled)
        shared.controller.abort(signal.reason);
      reject(new DOMException('aborted', 'AbortError'));
    };
    signal.addEventListener('abort', abort, { once: true });
    shared.promise.then(
      (response) => {
        if (signal.aborted) return abort();
        release();
        resolve(cloneResponse(response));
      },
      (error) => {
        release();
        reject(error);
      },
    );
  });
}

function startSharedUiRead(
  path: string,
  timeoutMs: number,
  key: string,
  policy: UiReadCachePolicy | undefined,
  cancelWhenUnused: boolean,
): InFlightUiRead {
  const pending = inFlightUiReads.get(key);
  if (pending) return pending;
  const shared: InFlightUiRead = {
    promise: Promise.resolve(new Response()),
    controller: new AbortController(),
    consumers: 0,
    cancelWhenUnused,
    settled: false,
  };
  shared.promise = startUiRead(path, timeoutMs, shared.controller.signal)
    .then((response) => {
      if (!response.ok && cachedUiReads.has(key))
        notifyCacheState(
          path,
          'refresh-failed',
          cachedUiReads.get(key)?.cachedAt,
        );
      return policy ? cacheResponse(key, path, response, policy) : response;
    })
    .catch((error) => {
      if (cachedUiReads.has(key))
        notifyCacheState(
          path,
          'refresh-failed',
          cachedUiReads.get(key)?.cachedAt,
        );
      throw error;
    })
    .finally(() => {
      shared.settled = true;
      if (inFlightUiReads.get(key) === shared) inFlightUiReads.delete(key);
    });
  inFlightUiReads.set(key, shared);
  return shared;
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
