# web

```ts
Ronna.web.search(query): AsyncIterable<SearchResult>   // for await — NOT a Promise
Ronna.web.fetch(url): Promise<WebPage>

interface SearchResult { title: string; url: string; snippet: string }
```

## search — async iterable

`search` yields results on demand. `await Ronna.web.search(...)` **throws** — iterate with `for await...of`. Break to cancel the remaining search.

```ts
const hits: SearchResult[] = [];
for await (const result of Ronna.web.search("rust async patterns")) {
  hits.push(result);
  if (hits.length >= 5) break; // cancels remaining providers
}
export default { hits };
```

## fetch → WebPage

```ts
interface WebPage {
  readonly id: string;
  readonly url: string;
  readonly title: string;
  readonly contentLength: number;
  readonly contentType: string;
  readonly kind: "markdown" | "plain";
  text(opts?: { raw?: boolean }): Promise<string>;          // async METHOD, not a property
  lines(opts?: { raw?: boolean }): AsyncIterable<string>;   // for await — NOT a Promise
  findSnippets(query: string): Promise<string[]>;
}
```

Page content lives server-side; the page methods call back to fetch it.

```ts
const page = await Ronna.web.fetch("https://example.com/docs");
const snippets = await page.findSnippets("useEffect");
export default { title: page.title, snippets };
```

`text()` returns the first 32KB (truncated with a notice). For the whole page, stream with `lines()`:

```ts
const page = await Ronna.web.fetch(url);
let matches = 0;
for await (const line of page.lines()) {
  if (line.includes("export")) matches++;
}
export default { matches };
```

## Gotchas

- `await Ronna.web.search(q)` → throws. Use `for await`.
- `page.text` is a method: `await page.text()`, not `page.text`.
- `page.lines()` is an async iterable, same rule as `search`.
