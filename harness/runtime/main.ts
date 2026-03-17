import { TextLineStream } from "@std/streams/text-line-stream";
import {
  store, lsp, web,
  resolveResponse, sendResponse, sendErrorResponse,
  writeLine, parseMessage, makeNotification,
} from "./sdk/mod.ts";
import { createRonna } from "./sdk/ronna.ts";
import { EXECUTION_ERROR } from "./sdk/jsonrpc.ts";
import type { InboundMessage } from "./sdk/jsonrpc.ts";

// Override console methods — capture as diagnostics + forward as notifications
const diagnostics: string[] = [];
let consoleCaptureActive = false;

for (const level of ["log", "warn", "error", "info", "debug"] as const) {
  console[level] = (...args: unknown[]) => {
    writeLine(makeNotification("console", { level, args }));
    if (consoleCaptureActive) {
      diagnostics.push(
        "console." + level + "() is not visible to the user — use export default or Ronna.submit() to return data"
      );
    }
  };
}

// Expose SDK as Ronna.* on globalThis so user code can access it without imports
const ronna = createRonna();
const modules: Record<string, object> = { store, lsp, web };

function enumerate(): string[] {
  return Object.keys(modules);
}

const RonnaGlobal: Record<string, unknown> = {
  submit: ronna.submit.bind(ronna),
  store, lsp, web,
  enumerate,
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

interface CallSite { getFileName(): string | null; getLineNumber(): number | null; getColumnNumber(): number | null }

const _originalPrepare = Error.prepareStackTrace;
Error.prepareStackTrace = (err: Error, sites: CallSite[]) => {
  Object.defineProperty(err, '__sites', { value: sites, configurable: true });
  return _originalPrepare?.(err, sites as never);
};

consoleCaptureActive = true;

try {
  const mod = await import(toDataUrl(code));

  // Detect unresolved Promises in the default export
  if (mod.default !== undefined && mod.default !== null && typeof mod.default === "object") {
    for (const [key, val] of Object.entries(mod.default)) {
      if (val instanceof Promise) {
        diagnostics.push(
          `export default contains an unresolved Promise for '${key}' — use await before exporting`
        );
        mod.default[key] = null;
      }
    }
  }

  const result = ronna._collect(mod.default);
  const response = diagnostics.length > 0
    ? { ...result, diagnostics: [...new Set(diagnostics)] }
    : result;
  sendResponse(execId, response);
} catch (e) {
  const data: Record<string, unknown> = {
    name: e instanceof Error ? e.name : "Error",
    message: e instanceof Error ? e.message : String(e),
  };

  if (e instanceof Error) {
    void e.stack;
    const sites = (e as Record<string, unknown>).__sites as CallSite[] | undefined;
    const frame = sites?.find(s => (s.getFileName() ?? '').startsWith('data:'));
    if (frame) {
      const line = frame.getLineNumber();
      const col = frame.getColumnNumber();
      if (line != null) data.line = line;
      if (col != null) data.column = col;
    }
  }

  writeLine({
    jsonrpc: "2.0",
    id: execId,
    error: {
      code: EXECUTION_ERROR,
      message: data.message as string,
      data,
    },
  });
} finally {
  Error.prepareStackTrace = _originalPrepare;
}
