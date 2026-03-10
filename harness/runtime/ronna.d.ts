import type * as _store from "./sdk/store.ts";
import type * as _lsp from "./sdk/lsp.ts";
import type * as _agent from "./sdk/agent.ts";
import type * as _web from "./sdk/web.ts";

type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

declare global {
  const Ronna: {
    readonly store: typeof _store;
    readonly lsp: typeof _lsp;
    readonly agent: typeof _agent;
    readonly web: typeof _web;
    submit(value: JsonValue, priority?: number): void;
    enumerateSdk(): string[];
  };
}

export {};
