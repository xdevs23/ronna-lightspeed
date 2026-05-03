import { proxyCall } from "./proxy.ts";
import { makeNotification } from "./jsonrpc.ts";

export interface SearchResult {
  title: string;
  url: string;
  snippet: string;
}

export type TextKind = "markdown" | "plain";

export interface TextOptions {
  raw?: boolean;
}

export interface WebPage {
  readonly id: string;
  readonly url: string;
  readonly title: string;
  readonly contentLength: number;
  readonly contentType: string;
  readonly kind: TextKind;
  /** First 32KB of converted content. Truncated with notice if larger. */
  text(opts?: TextOptions): Promise<string>;
  /** Streaming async iterator over converted text chunks.
   * Note: `await` will throw — use `for await...of` to consume lines.
   */
  lines(opts?: TextOptions): AsyncIterable<string> & PromiseLike<string[]>;
  findSnippets(query: string): Promise<string[]>;
}

/**
 * Wrap an async iterable so that `for await...of` streams items as usual,
 * but `await` (or `Promise.all`) throws a clear error explaining how to
 * iterate correctly. This forces the model to fix its code instead of
 * silently getting partial results.
 */
function makeThenableAsyncIterable<T>(
  factory: () => AsyncIterable<T>,
  errorMessage?: string,
): AsyncIterable<T> & PromiseLike<T[]> {
  return {
    [Symbol.asyncIterator](): AsyncIterator<T> {
      const iterable = factory();
      return iterable[Symbol.asyncIterator]();
    },
    then<TResult1 = T[], TResult2 = never>(
      _onfulfilled?:
        | ((value: T[]) => TResult1 | PromiseLike<TResult1>)
        | undefined
        | null,
      onrejected?:
        | ((reason: unknown) => TResult2 | PromiseLike<TResult2>)
        | undefined
        | null,
    ): PromiseLike<TResult1 | TResult2> {
      const err = new Error(
        errorMessage ??
          "This value is an async iterable, not a Promise. Use `for await...of` to iterate.",
      );
      if (onrejected) {
        return onrejected(err) as PromiseLike<TResult1 | TResult2>;
      }
      throw err;
    },
  };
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
 * Note: `await` will throw — use `for await...of` to consume results.
 *
 * ```ts
 * for await (const result of Ronna.web.search("rust async patterns")) {
 *   console.log(result.title, result.url);
 *   if (found) break; // cancels remaining providers
 * }
 * ```
 */
export function search(
  query: string,
): AsyncIterable<SearchResult> & PromiseLike<SearchResult[]> {
  return makeThenableAsyncIterable(
    () => {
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

              return {
                value: undefined as unknown as SearchResult,
                done: true,
              };
            },

            async return(): Promise<IteratorResult<SearchResult>> {
              cancel();
              return {
                value: undefined as unknown as SearchResult,
                done: true,
              };
            },
          };
        },
      };
    },
    "Ronna.web.search() returns an async iterable, not a Promise. Use `for await (const result of Ronna.web.search(query)) { ... }` to iterate results.",
  );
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

  const TEXT_LIMIT = 32 * 1024;

  function makeLines(
    opts?: TextOptions,
  ): AsyncIterable<string> & PromiseLike<string[]> {
    return makeThenableAsyncIterable(
      () => {
        let subscription: number | null = null;
        let done = false;
        let buffer: string[] = [];
        let initialized = false;

        async function init(): Promise<void> {
          if (initialized) return;
          initialized = true;
          const resp = (await proxyCall("web.pageText", {
            pageId: meta.id,
            raw: opts?.raw ?? false,
          })) as { subscription: number };
          subscription = resp.subscription;
        }

        async function pullBatch(): Promise<void> {
          if (done || subscription === null) return;
          const resp = (await proxyCall("stream.pull", {
            subscription,
          })) as { results: string[]; done: boolean };
          buffer.push(...resp.results);
          if (resp.done) done = true;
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
          [Symbol.asyncIterator](): AsyncIterator<string> {
            return {
              async next(): Promise<IteratorResult<string>> {
                await init();
                if (buffer.length > 0) {
                  return { value: buffer.shift()!, done: false };
                }
                if (!done) {
                  await pullBatch();
                  if (buffer.length > 0) {
                    return { value: buffer.shift()!, done: false };
                  }
                }
                return { value: undefined as unknown as string, done: true };
              },
              async return(): Promise<IteratorResult<string>> {
                cancel();
                return { value: undefined as unknown as string, done: true };
              },
            };
          },
        };
      },
      "page.lines() returns an async iterable, not a Promise. Use `for await (const line of page.lines()) { ... }` to iterate lines.",
    );
  }

  return {
    id: meta.id,
    url: meta.url,
    title: meta.title,
    contentLength: meta.contentLength,
    contentType: meta.contentType,
    kind: meta.kind,

    async text(opts?: TextOptions): Promise<string> {
      let result = "";
      for await (const chunk of makeLines(opts)) {
        result += chunk;
        if (result.length > TEXT_LIMIT) {
          return result.slice(0, TEXT_LIMIT) +
            "\n\n... truncated at 32KB, use page.lines() for full content";
        }
      }
      return result;
    },

    lines(
      opts?: TextOptions,
    ): AsyncIterable<string> & PromiseLike<string[]> {
      return makeLines(opts);
    },

    async findSnippets(query: string): Promise<string[]> {
      return (await proxyCall("web.findSnippets", {
        pageId: meta.id,
        query,
      })) as string[];
    },
  };
}
