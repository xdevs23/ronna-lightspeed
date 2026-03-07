import { proxyCall } from "./proxy.ts";

// V8 CallSite — available via Error.prepareStackTrace
interface CallSite {
  getFileName(): string | null;
  getLineNumber(): number | null;
  getColumnNumber(): number | null;
  getFunctionName(): string | null;
}

function captureCallerSite(): CallSite | null {
  const original = Error.prepareStackTrace;
  Error.prepareStackTrace = (_err, sites) => sites;
  const err = new Error();
  const sites = err.stack as unknown as CallSite[];
  Error.prepareStackTrace = original;
  // [0] = captureCallerSite, [1] = inspect, [2] = agent code
  return sites[2] ?? null;
}

const PRIMITIVE_TYPES = new Set(["string", "number", "boolean", "undefined"]);

function validateTarget(target: unknown): void {
  if (target === null || PRIMITIVE_TYPES.has(typeof target)) {
    throw new TypeError(
      `Ronna.lsp.inspect() expects an SDK expression as its argument, not a ${target === null ? "null" : typeof target} literal. ` +
        `Pass the actual SDK reference you want to inspect.\n` +
        `  Correct: await Ronna.lsp.inspect(Ronna.store)\n` +
        `  Correct: await Ronna.lsp.inspect(Ronna.store.get)\n` +
        `  Wrong:   await Ronna.lsp.inspect("store")`,
    );
  }
}

/**
 * Inspect any SDK value via LSP hover.
 *
 * Usage: `await Ronna.lsp.inspect(Ronna.store.get)`
 *
 * Pass the SDK reference directly — not a string name.
 * Captures the call-site position from the stack trace and asks the LSP
 * to hover on the argument expression, returning its type signature and docs.
 */
export async function inspect(target: unknown): Promise<string | null> {
  validateTarget(target);

  const site = captureCallerSite();
  if (!site) return null;

  const line = site.getLineNumber();
  const column = site.getColumnNumber();
  if (line === null || column === null) return null;

  // V8 reports 1-based, LSP uses 0-based
  return (await proxyCall("lsp.hover", {
    line: line - 1,
    column: column - 1,
  })) as string | null;
}
