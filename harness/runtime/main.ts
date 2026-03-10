import { TextLineStream } from "@std/streams/text-line-stream";
import {
  store, lsp, agent, web,
  resolveResponse, sendResponse, sendErrorResponse,
  writeLine, parseMessage, makeNotification,
} from "./sdk/mod.ts";
import { createRonna } from "./sdk/ronna.ts";
import { EXECUTION_ERROR } from "./sdk/jsonrpc.ts";
import type { InboundMessage } from "./sdk/jsonrpc.ts";

// Override console methods to forward output as JSON-RPC notifications
const originalConsole = { ...console };
for (const level of ["log", "warn", "error", "info", "debug"] as const) {
  console[level] = (...args: unknown[]) => {
    originalConsole[level](...args);
    writeLine(makeNotification("console", { level, args }));
  };
}

// Expose SDK as Ronna.* on globalThis so user code can access it without imports
const ronna = createRonna();
const sdkModules: Record<string, object> = { store, lsp, agent, web };

function enumerateSdk(): string[] {
  return Object.keys(sdkModules);
}

const RonnaGlobal: Record<string, unknown> = {
  submit: ronna.submit.bind(ronna),
  store, lsp, agent, web,
  enumerateSdk,
};
Object.defineProperty(RonnaGlobal, "_reset", { value: ronna._reset.bind(ronna), enumerable: false });
Object.defineProperty(RonnaGlobal, "_collect", { value: ronna._collect.bind(ronna), enumerable: false });
(globalThis as Record<string, unknown>).Ronna = RonnaGlobal;

function toDataUrl(code: string): string {
  const bytes = new TextEncoder().encode(code);
  let binary = "";
  for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
  return `data:application/typescript;base64,${btoa(binary)}`;
}

// Single stdin event loop — runs independently for the lifetime of the process.
// Routes JSON-RPC messages: requests trigger execution, responses resolve proxy calls.
let resolveExec: ((msg: { id: number; code: string }) => void) | null = null;
const execPromise = new Promise<{ id: number; code: string }>((resolve) => {
  resolveExec = resolve;
});

(async () => {
  const lines = Deno.stdin.readable
    .pipeThrough(new TextDecoderStream())
    .pipeThrough(new TextLineStream());

  for await (const line of lines) {
    if (!line.trim()) continue;

    const msg: InboundMessage | null = parseMessage(line);
    if (!msg) continue;

    switch (msg.kind) {
      case "request": {
        if (msg.method === "execute") {
          const params = msg.params as Record<string, unknown>;
          resolveExec!({ id: msg.id, code: params.code as string });
        } else {
          sendErrorResponse(msg.id, `unknown method: ${msg.method}`);
        }
        break;
      }
      case "response":
      case "error_response": {
        resolveResponse(msg);
        break;
      }
      case "notification": {
        // No inbound notifications from Rust currently
        break;
      }
    }
  }
})();

const { id: execId, code } = await execPromise;
ronna._reset();

try {
  const mod = await import(toDataUrl(code));
  const result = ronna._collect(mod.default);
  sendResponse(execId, result);
} catch (e) {
  const error = e instanceof Error
    ? { message: e.message, name: e.name }
    : { message: String(e), name: "Error" };
  writeLine({
    jsonrpc: "2.0",
    id: execId,
    error: {
      code: EXECUTION_ERROR,
      message: error.message,
      data: error,
    },
  });
}
