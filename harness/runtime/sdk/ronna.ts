type JsonObject = { [key: string]: JsonValue };
type JsonValue = string | number | boolean | null | JsonValue[] | JsonObject;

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
      submits.push({ value: toObject(value), priority, order: callOrder++ });
    },

    _reset(): void {
      submits = [];
      callOrder = 0;
    },

    _collect(defaultExport: JsonValue | undefined): JsonObject {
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
