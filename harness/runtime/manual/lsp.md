# lsp

The escape hatch. Discover any SDK value's real type signature and docs without guessing.

```ts
Ronna.lsp.inspect(target): Promise<string | null>
```

Pass the **SDK reference**, not a string name. `inspect` reads the call site and hovers the expression.

```ts
export default { sig: await Ronna.lsp.inspect(Ronna.web.search) };
```

Works on namespaces and individual methods:

```ts
await Ronna.lsp.inspect(Ronna.store);       // the whole namespace
await Ronna.lsp.inspect(Ronna.store.get);   // one method
await Ronna.lsp.inspect(Ronna.web.fetch);
```

## Gotcha

A string or primitive argument throws — it expects an expression to hover, not a name.

```ts
// Wrong:   await Ronna.lsp.inspect("store")
// Correct: await Ronna.lsp.inspect(Ronna.store)
```

When unsure how to call anything, `inspect` it first instead of guessing the shape.
