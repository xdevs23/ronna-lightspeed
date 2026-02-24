import { proxyCall } from "./proxy.ts";

/** Get a value from the persistent key-value store. */
export async function get(key: string): Promise<unknown> {
  return await proxyCall("store.get", { key });
}

/** Set a value in the persistent key-value store. */
export async function set(key: string, value: unknown): Promise<void> {
  await proxyCall("store.set", { key, value });
}

/** Delete a key from the persistent store. */
export async function del(key: string): Promise<void> {
  await proxyCall("store.delete", { key });
}

/** List all entries in the persistent store. */
export async function list(): Promise<Record<string, unknown>> {
  return (await proxyCall("store.list")) as Record<string, unknown>;
}
