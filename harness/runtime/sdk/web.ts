import { proxyCall } from "./proxy.ts";
import { makeNotification } from "./jsonrpc.ts";

export interface SearchResult {
  title: string;
  url: string;
  snippet: string;
}

export type TextKind = 'markdown' | 'plain';

export interface WebPage {
  readonly id: string;
  readonly url: string;
  readonly title: string;
  readonly contentLength: number;
  readonly contentType: string;
  readonly kind: TextKind;
  text(): Promise<string>;
  findSnippets(query: string): Promise<string[]>;
}

/**
 * Search the web using the user-configured search provider.
 *
 * Returns an AsyncIterable that yields SearchResult items on demand.
 * Results are fetched in batches from Rust — backpressure is automatic.
 *
 * Supports early termination: breaking out of the loop cancels the
 * remaining search.
 *
 * ```ts
 * for await (const result of Ronna.web.search("rust async patterns")) {
 *   console.log(result.title, result.url);
 *   if (found) break; // cancels remaining providers
 * }
 * ```
 */
export function search(query: string): AsyncIterable<SearchResult> {
  let subscription: number | null = null;
  let done = false;
  let buffer: SearchResult[] = [];
  let initialized = false;

  async function init(): Promise<void> {
    if (initialized) return;
    initialized = true;
    const resp = (await proxyCall("web.search", { query })) as {
      subscription: number;
    };
    subscription = resp.subscription;
  }

  async function pullBatch(): Promise<void> {
    if (done || subscription === null) return;
    const resp = (await proxyCall("stream.pull", {
      subscription,
    })) as {
      results: SearchResult[];
      done: boolean;
    };
    buffer.push(...resp.results);
    if (resp.done) {
      done = true;
    }
  }

  function cancel(): void {
    if (subscription !== null && !done) {
      const encoder = new TextEncoder();
      const msg = makeNotification("stream.cancel", { subscription });
      Deno.stdout.writeSync(encoder.encode(JSON.stringify(msg) + "\n"));
      done = true;
    }
  }

  return {
    [Symbol.asyncIterator](): AsyncIterator<SearchResult> {
      return {
        async next(): Promise<IteratorResult<SearchResult>> {
          await init();

          // Serve from buffer first
          if (buffer.length > 0) {
            return { value: buffer.shift()!, done: false };
          }

          // Pull more if not exhausted
          if (!done) {
            await pullBatch();
            if (buffer.length > 0) {
              return { value: buffer.shift()!, done: false };
            }
          }

          return { value: undefined as unknown as SearchResult, done: true };
        },

        async return(): Promise<IteratorResult<SearchResult>> {
          cancel();
          return { value: undefined as unknown as SearchResult, done: true };
        },
      };
    },
  };
}

/**
 * Fetch a web page and return a handle for content extraction.
 *
 * The page content is held server-side (Rust) — Deno never touches the
 * network directly. Methods like `findSnippets` send proxy calls back
 * to Rust to search the cached content.
 *
 * ```ts
 * const page = await Ronna.web.fetch("https://example.com/docs");
 * const snippets = await page.findSnippets("useEffect");
 * ```
 */
export async function fetch(url: string): Promise<WebPage> {
  const meta = (await proxyCall("web.fetch", { url })) as {
    id: string;
    url: string;
    title: string;
    contentLength: number;
    contentType: string;
    kind: TextKind;
  };

  return {
    id: meta.id,
    url: meta.url,
    title: meta.title,
    contentLength: meta.contentLength,
    contentType: meta.contentType,
    kind: meta.kind,
    async text(): Promise<string> {
      return (await proxyCall("web.pageText", { pageId: meta.id })) as string;
    },
    async findSnippets(query: string): Promise<string[]> {
      return (await proxyCall("web.findSnippets", {
        pageId: meta.id,
        query,
      })) as string[];
    },
  };
}
