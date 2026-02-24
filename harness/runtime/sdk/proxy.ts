/**
 * Proxy bridge: sends requests to the Rust host via stdout NDJSON,
 * receives responses via stdin. Each request gets a unique ID and
 * a Promise that resolves when the host responds.
 */

const encoder = new TextEncoder();

let nextId = 1;
const pending = new Map<
  string,
  { resolve: (v: unknown) => void; reject: (e: Error) => void }
>();

/** Send a proxy request to Rust and await the response. */
export function proxyCall(
  method: string,
  params: Record<string, unknown> = {},
): Promise<unknown> {
  const id = `proxy-${nextId++}`;

  const line = JSON.stringify({
    type: "proxy_request",
    id,
    method,
    params,
  });
  Deno.stdout.writeSync(encoder.encode(line + "\n"));

  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
  });
}

/** Resolve a pending proxy call when a proxy_response arrives from stdin. */
export function resolveProxy(
  id: string,
  msg: { result?: unknown; error?: string },
): void {
  const entry = pending.get(id);
  if (!entry) return;
  pending.delete(id);

  if (msg.error) {
    entry.reject(new Error(msg.error));
  } else {
    entry.resolve(msg.result ?? null);
  }
}
