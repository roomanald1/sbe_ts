const API_ROOT = '/api/ui/v1';
type UiReadRequester = (url: string, signal: AbortSignal) => Promise<Response>;
let requestUiRead: UiReadRequester = (url, signal) =>
  fetch(url, {
    method: 'GET',
    headers: { accept: 'application/json' },
    signal,
  });

export function setUiReadRequesterForTests(requester?: UiReadRequester) {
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
  timeoutMs = 5000,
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
