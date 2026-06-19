# Getting started

The `Ronna` global is the whole API. Discover it, inspect a method, use it.

## 1. See what's there

`enumerate()` returns the namespace names. Return it — don't just type it as a bare expression.

```ts
Ronna.submit(Ronna.enumerate()); // → { value: ["store", "lsp", "web"] }
```

## 2. Inspect before you call

Pass the **reference**, not a string. `inspect` returns the real type signature and docs.

```ts
export default { sig: await Ronna.lsp.inspect(Ronna.web.search) };
```

## 3. Use it

```ts
const hits: { title: string; url: string }[] = [];
for await (const r of Ronna.web.search("rust async patterns")) {
  hits.push({ title: r.title, url: r.url });
  if (hits.length >= 5) break;
}
export default { hits };
```

## Gotchas

**Output contract.** Only `export default` and `Ronna.submit()` reach the user. A bare last expression is thrown away — the result is `{}`. See returning-data.md.

**Fresh scope every call.** Each `execute_code` is a brand-new module. Variables, imports, and state from a previous call are gone. Persist across calls with `Ronna.store` (see store.md).

**`console.log` is invisible.** It's captured as a diagnostic, never shown as output. Use `export default` or `Ronna.submit()`.
