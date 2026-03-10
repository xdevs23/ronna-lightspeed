/**
 * Proxy bridge: sends JSON-RPC 2.0 requests to the Rust host via stdout,
 * receives responses via stdin. Each request gets a unique numeric ID and
 * a Promise that resolves when the host responds.
 */

import {
  makeRequest,
  makeResponse,
  makeErrorResponse,
  INTERNAL_ERROR,
  type InboundMessage,
} from "./jsonrpc.ts";

const encoder = new TextEncoder();

const pending = new Map<
  number,
  { resolve: (v: unknown) => void; reject: (e: Error) => void }
>();

function writeLine(obj: unknown): void {
  const line = JSON.stringify(obj) + "\n";
  Deno.stdout.writeSync(encoder.encode(line));
}

/** Send a JSON-RPC request to Rust and await the response. */
export function proxyCall(
  method: string,
  params: Record<string, unknown> = {},
): Promise<unknown> {
  const msg = makeRequest(method, params);
  writeLine(msg);

  return new Promise((resolve, reject) => {
    pending.set(msg.id, { resolve, reject });
  });
}

/** Resolve a pending proxy call when a JSON-RPC response arrives from stdin. */
export function resolveResponse(msg: InboundMessage): void {
  if (msg.kind === "response") {
    const entry = pending.get(msg.id);
    if (!entry) return;
    pending.delete(msg.id);
    entry.resolve(msg.result);
  } else if (msg.kind === "error_response") {
    const entry = pending.get(msg.id);
    if (!entry) return;
    pending.delete(msg.id);
    entry.reject(new Error(msg.error.message));
  }
}

/** Send a JSON-RPC success response to Rust. */
export function sendResponse(id: number, result: unknown): void {
  writeLine(makeResponse(id, result));
}

/** Send a JSON-RPC error response to Rust. */
export function sendErrorResponse(id: number, message: string): void {
  writeLine(makeErrorResponse(id, INTERNAL_ERROR, message));
}

export { writeLine };
