export interface HttpResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

/** Perform an HTTP request. Wraps the native fetch API. */
export async function request(
  url: string,
  opts: {
    method?: string;
    headers?: Record<string, string>;
    body?: string;
    timeout?: number;
  } = {},
): Promise<HttpResponse> {
  const controller = new AbortController();
  const timer = opts.timeout
    ? setTimeout(() => controller.abort(), opts.timeout)
    : undefined;

  try {
    const response = await fetch(url, {
      method: opts.method ?? "GET",
      headers: opts.headers,
      body: opts.body,
      signal: controller.signal,
    });

    const headers: Record<string, string> = {};
    response.headers.forEach((v, k) => {
      headers[k] = v;
    });

    return {
      status: response.status,
      headers,
      body: await response.text(),
    };
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/** Shorthand GET. */
export async function get(
  url: string,
  headers?: Record<string, string>,
): Promise<HttpResponse> {
  return request(url, { headers });
}

/** Shorthand POST with JSON body. */
export async function post(
  url: string,
  body: unknown,
  headers?: Record<string, string>,
): Promise<HttpResponse> {
  return request(url, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}
