/**
 * JSON-RPC 2.0 types and helpers for the Rust ↔ Deno NDJSON transport.
 *
 * Both sides speak the same protocol: requests, responses, and notifications.
 * Requests carry an `id` and expect a response. Notifications have no `id`.
 */

// ---------------------------------------------------------------------------
// Outbound types (Deno → Rust via stdout)
// ---------------------------------------------------------------------------

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id: number;
  method: string;
  params?: Record<string, unknown>;
}

export interface JsonRpcNotification {
  jsonrpc: "2.0";
  method: string;
  params?: Record<string, unknown>;
}

export interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: number;
  result: unknown;
}

export interface JsonRpcErrorResponse {
  jsonrpc: "2.0";
  id: number;
  error: JsonRpcError;
}

export interface JsonRpcError {
  code: number;
  message: string;
  data?: unknown;
}

// ---------------------------------------------------------------------------
// Inbound parsing
// ---------------------------------------------------------------------------

export type InboundMessage =
  | { kind: "request"; id: number; method: string; params: unknown }
  | { kind: "response"; id: number; result: unknown }
  | { kind: "error_response"; id: number; error: JsonRpcError }
  | { kind: "notification"; method: string; params: unknown };

export function parseMessage(raw: string): InboundMessage | null {
  let obj: Record<string, unknown>;
  try {
    obj = JSON.parse(raw);
  } catch {
    return null;
  }

  const hasId = "id" in obj;
  const hasMethod = "method" in obj;
  const hasResult = "result" in obj;
  const hasError = "error" in obj;

  if (hasId && hasMethod) {
    return {
      kind: "request",
      id: obj.id as number,
      method: obj.method as string,
      params: obj.params ?? null,
    };
  }

  if (hasId && hasError) {
    return {
      kind: "error_response",
      id: obj.id as number,
      error: obj.error as JsonRpcError,
    };
  }

  if (hasId && hasResult) {
    return {
      kind: "response",
      id: obj.id as number,
      result: obj.result,
    };
  }

  if (hasMethod && !hasId) {
    return {
      kind: "notification",
      method: obj.method as string,
      params: obj.params ?? null,
    };
  }

  return null;
}

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

let nextId = 1;

export function makeRequest(
  method: string,
  params?: Record<string, unknown>,
): JsonRpcRequest {
  return { jsonrpc: "2.0", id: nextId++, method, params };
}

export function makeNotification(
  method: string,
  params?: Record<string, unknown>,
): JsonRpcNotification {
  return { jsonrpc: "2.0", method, params };
}

export function makeResponse(id: number, result: unknown): JsonRpcResponse {
  return { jsonrpc: "2.0", id, result };
}

export function makeErrorResponse(
  id: number,
  code: number,
  message: string,
  data?: unknown,
): JsonRpcErrorResponse {
  return { jsonrpc: "2.0", id, error: { code, message, data } };
}

// Error codes matching the Rust side
export const PARSE_ERROR = -32700;
export const INVALID_REQUEST = -32600;
export const METHOD_NOT_FOUND = -32601;
export const INTERNAL_ERROR = -32603;
export const EXECUTION_ERROR = -1;
