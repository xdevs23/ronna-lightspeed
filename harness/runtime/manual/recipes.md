# Recipes

Copy-paste patterns. Each returns data — no bare expressions.

## Enumerate, then inspect

```ts
export default {
  namespaces: Ronna.enumerate(),
  searchSig: await Ronna.lsp.inspect(Ronna.web.search),
};
```

## Search → collect → submit

```ts
const results: { title: string; url: string }[] = [];
for await (const r of Ronna.web.search("tauri ipc channel")) {
  results.push({ title: r.title, url: r.url });
  if (results.length >= 8) break;
}
Ronna.submit({ results });
```

## Fetch → text → submit

```ts
const page = await Ronna.web.fetch("https://example.com/docs");
export default {
  title: page.title,
  contentLength: page.contentLength,
  excerpt: (await page.text()).slice(0, 500),
};
```

## Fetch → findSnippets → submit

```ts
const page = await Ronna.web.fetch("https://react.dev/reference/react/useEffect");
export default {
  url: page.url,
  snippets: await page.findSnippets("cleanup function"),
};
```

## Search then fetch the top hit

```ts
let top: { title: string; url: string } | null = null;
for await (const r of Ronna.web.search("rust edition 2024 unsafe set_var")) {
  top = { title: r.title, url: r.url };
  break;
}
// `export default` is module-level only — it cannot go inside a block.
// Use `Ronna.submit()` to return from inside a branch.
if (!top) {
  Ronna.submit({ found: false });
} else {
  const page = await Ronna.web.fetch(top.url);
  Ronna.submit({ top, snippets: await page.findSnippets("set_var") });
}
```

## Persist a cursor across calls

```ts
const seen = ((await Ronna.store.get("seen")) as string[]) ?? [];
seen.push("next-item");
await Ronna.store.set("seen", seen);
export default { count: seen.length };
```
