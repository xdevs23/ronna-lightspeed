# Ronna harness manual

`execute_code` runs TypeScript in a sandboxed Deno runtime. The `Ronna` global is your only API. Read these before reaching for trial-and-error.

Four things that bite every time:

1. **Output contract** — only `export default` and `Ronna.submit()` return data. `console.log` is invisible. A bare last expression is discarded → result is `{}`.
2. **Fresh scope** — every `execute_code` call is a new module. A `const` from one call does not exist in the next.
3. **`Ronna.web.search` is an async iterable**, not a Promise — `for await...of`, never `await`.
4. **`Ronna.web.fetch` returns a `WebPage`** object — `text()` is an async method, not a string.

## Pages

- getting-started.md — the loop: enumerate → inspect → use; fresh scope; invisible console
- returning-data.md — export default vs Ronna.submit(value, priority?); deep merge; why you got `{}`
- web.md — search (async iterable) and fetch (→ WebPage, text/lines/findSnippets)
- lsp.md — inspect(reference): discover any method's real type signature
- store.md — persistent key-value: get/set/del/list
- recipes.md — copy-paste patterns end-to-end
