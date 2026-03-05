import { TextLineStream } from "@std/streams/text-line-stream";
import { fs, shell, http, store, lsp, agent, resolveProxy } from "./sdk/mod.ts";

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

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;

type ExecMsg = { id: string; code: string };

// Queue for execute commands — filled by the stdin reader, drained by the executor.
const execQueue: ExecMsg[] = [];
let execWake: (() => void) | null = null;

function enqueueExec(msg: ExecMsg): void {
  execQueue.push(msg);
  execWake?.();
}

async function nextExec(): Promise<ExecMsg> {
  while (execQueue.length === 0) {
    await new Promise<void>((resolve) => {
      execWake = resolve;
    });
  }
  execWake = null;
  return execQueue.shift()!;
}

// Stdin reader — dispatches proxy responses immediately, queues execute commands.
// Runs concurrently with the executor so proxy responses arrive while code is awaiting.
async function readStdin(): Promise<void> {
  const lines = Deno.stdin.readable
    .pipeThrough(new TextDecoderStream())
    .pipeThrough(new TextLineStream());

  for await (const line of lines) {
    if (!line.trim()) continue;

    let msg: { type: string; id?: string; code?: string; result?: unknown; error?: string };
    try {
      msg = JSON.parse(line);
    } catch {
      writeLine({ type: "result", id: "?", ok: false, error: `Invalid JSON: ${line}` });
      continue;
    }

    if (msg.type === "execute" && msg.id && msg.code !== undefined) {
      enqueueExec({ id: msg.id, code: msg.code });
    } else if (msg.type === "proxy_response" && msg.id) {
      resolveProxy(msg.id, { result: msg.result, error: msg.error });
    }
  }
}

// Executor — processes one execute command at a time, sequentially.
async function runExecutor(): Promise<void> {
  while (true) {
    const { id, code } = await nextExec();
    try {
      const fn = new AsyncFunction(
        "fs", "shell", "http", "store", "lsp", "agent",
        code,
      );
      const result = await fn(fs, shell, http, store, lsp, agent);
      writeLine({ type: "result", id, ok: true, value: result ?? null });
    } catch (e) {
      writeLine({
        type: "result",
        id,
        ok: false,
        error: e instanceof Error ? { message: e.message, name: e.name } : { message: String(e), name: "Error" },
      });
    }
  }
}

// Run both concurrently — stdin reader feeds proxy responses and exec queue,
// executor drains exec queue. When stdin closes, readStdin completes and the
// process exits.
await Promise.race([readStdin(), runExecutor()]);
