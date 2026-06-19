# Returning data

Two ways out. Nothing else is visible.

```ts
export default value;            // the module's result
Ronna.submit(value, priority?);  // push a result; call repeatedly
```

`console.log` / `console.warn` / etc. are **not** returned — they only emit a diagnostic telling you to use the above.

## export default

```ts
export default { count: 42, items: ["a", "b"] };
// → { count: 42, items: ["a", "b"] }
```

A non-object default is wrapped under `value`:

```ts
export default Ronna.enumerate(); // → { value: ["store", "lsp", "web"] }
```

## Ronna.submit

`export default` is module-level only — it **cannot** appear inside an `if`, `else`, loop, or any block (a parse error). `Ronna.submit` can be called anywhere, so it is the way to return from inside control flow, or to layer partial outputs.

```ts
Ronna.submit({ a: 1 });
Ronna.submit({ b: 2 });
// → { a: 1, b: 2 }
```

## Merge order

`export default` and every `submit` are **deep-merged** into one object. Order:

1. lower `priority` first (default `0`),
2. then call order — `export default` is earliest, later `submit` calls win ties.

```ts
Ronna.submit({ tag: "low" }, 0);
Ronna.submit({ tag: "high" }, 10);
export default { tag: "default" };
// → { tag: "high" }   // highest priority wins the key
```

## Why you got `{}`

You returned nothing — no `export default`, no `submit`. A bare last expression (`Ronna.enumerate()` on its own line) is discarded. Wrap it: `Ronna.submit(Ronna.enumerate())`.

## Await before returning

An unresolved `Promise` in your output is nulled out and flagged. Resolve it first.

```ts
// Wrong: export default { page: Ronna.web.fetch(url) }
export default { page: await Ronna.web.fetch(url) };
```
