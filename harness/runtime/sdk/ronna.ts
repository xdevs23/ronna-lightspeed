type JsonObject = { [key: string]: JsonValue };
type JsonValue = string | number | boolean | null | JsonValue[] | JsonObject;

/** Diagnostics collected during execution, surfaced in the tool result. */
export const diagnostics: string[] = [];

interface SubmitEntry {
  value: JsonObject;
  priority: number;
  order: number;
}

export interface RonnaGlobal {
  submit(value: JsonValue, priority?: number): void;
  /** @internal */
  _reset(): void;
  /** @internal */
  _collect(defaultExport: JsonValue | undefined): JsonObject;
}

function rejectUndefined(obj: Record<string, unknown>, context: string): void {
  for (const [key, val] of Object.entries(obj)) {
    if (val === undefined) {
      throw new Error(
        `${context}: property '${key}' is undefined. ` +
        `This usually means you accessed a property that doesn't exist. ` +
        `Use Ronna.lsp.inspect() to discover available properties.`,
      );
    }
  }
}

function toObject(value: JsonValue): JsonObject {
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    return value as JsonObject;
  }
  return { value };
}

function mergeDeep(target: JsonObject, source: JsonObject): JsonObject {
  const result: JsonObject = { ...target };
  for (const key of Object.keys(source)) {
    const t = result[key];
    const s = source[key];
    if (
      t !== null && s !== null &&
      typeof t === "object" && typeof s === "object" &&
      !Array.isArray(t) && !Array.isArray(s)
    ) {
      result[key] = mergeDeep(t as JsonObject, s as JsonObject);
    } else {
      result[key] = s;
    }
  }
  return result;
}

export function createRonna(): RonnaGlobal {
  let submits: SubmitEntry[] = [];
  let callOrder = 0;

  return {
    submit(value: JsonValue, priority = 0): void {
      if (value !== null && typeof value === "object" && !Array.isArray(value)) {
        rejectUndefined(value as Record<string, unknown>, "Ronna.submit()");
        for (const [key, val] of Object.entries(value as Record<string, unknown>)) {
          if (val instanceof Promise) {
            diagnostics.push(
              `Ronna.submit() contains an unresolved Promise for '${key}' — use await before submitting`
            );
            (value as Record<string, unknown>)[key] = null;
          }
        }
      }
      submits.push({ value: toObject(value), priority, order: callOrder++ });
    },

    _reset(): void {
      submits = [];
      callOrder = 0;
    },

    _collect(defaultExport: JsonValue | undefined): JsonObject {
      if (defaultExport === null || defaultExport === undefined) {
        if (submits.length === 0) {
          diagnostics.push(
            "nothing was returned — wrap the value you want back in export default, e.g. export default { modules: Ronna.enumerate() }, or call Ronna.submit()"
          );
        }
      } else if (typeof defaultExport === "object" && !Array.isArray(defaultExport)) {
        rejectUndefined(defaultExport as Record<string, unknown>, "export default");
      }
      const entries: SubmitEntry[] = [
        { value: toObject(defaultExport ?? {}), priority: 0, order: -1 },
        ...submits,
      ];

      // Sort: lower priority first, then by call order (earlier = lower precedence)
      entries.sort((a, b) => a.priority !== b.priority ? a.priority - b.priority : a.order - b.order);

      return entries.reduce<JsonObject>(
        (acc, entry) => mergeDeep(acc, entry.value),
        {},
      );
    },
  };
}
