import { TextLineStream } from "@std/streams/text-line-stream";
import { store, lsp, agent, resolveProxy } from "./sdk/mod.ts";
import { createRonna } from "./sdk/ronna.ts";

const encoder = new TextEncoder();

function writeLine(obj: unknown): void {
  const line = JSON.stringify(obj) + "\n";
  Deno.stdout.writeSync(encoder.encode(line));
}

// Override console methods to forward output to the host
const originalConsole = { ...console };
for (const level of ["log", "warn", "error", "info", "debug"] as const) {
  console[level] = (...args: unknown[]) => {
    originalConsole[level](...args);
    writeLine({ type: "console", level, args });
  };
}

// Expose SDK as Ronna.* on globalThis so user code can access it without imports
const ronna = createRonna();
const sdkModules: Record<string, object> = { store, lsp, agent };

function enumerateSdk(): string[] {
  return Object.keys(sdkModules);
}

const RonnaGlobal: Record<string, unknown> = {
  submit: ronna.submit.bind(ronna),
  store, lsp, agent,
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
// Emits execute messages via a promise, routes proxy responses to resolveProxy.
let resolveExec: ((msg: { id: string; code: string }) => void) | null = null;
const execPromise = new Promise<{ id: string; code: string }>((resolve) => {
  resolveExec = resolve;
});

(async () => {
  const lines = Deno.stdin.readable
    .pipeThrough(new TextDecoderStream())
    .pipeThrough(new TextLineStream());

  for await (const line of lines) {
    if (!line.trim()) continue;
    let msg: { type: string; id?: string; code?: string; result?: unknown; error?: string };
    try { msg = JSON.parse(line); } catch { continue; }

    if (msg.type === "execute" && msg.id && msg.code !== undefined) {
      resolveExec!({ id: msg.id, code: msg.code });
    } else if (msg.type === "proxy_response" && msg.id) {
      resolveProxy(msg.id, { result: msg.result, error: msg.error });
    }
  }
})();

const { id, code } = await execPromise;
ronna._reset();

try {
  const mod = await import(toDataUrl(code));
  const result = ronna._collect(mod.default);
  writeLine({ type: "result", id, ok: true, value: result });
} catch (e) {
  writeLine({
    type: "result",
    id,
    ok: false,
    error: e instanceof Error ? { message: e.message, name: e.name } : { message: String(e), name: "Error" },
  });
}
