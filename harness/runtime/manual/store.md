# store

Persistent key-value store. Survives across `execute_code` calls (which otherwise share no scope).

```ts
Ronna.store.get(key: string): Promise<unknown>
Ronna.store.set(key: string, value: unknown): Promise<void>
Ronna.store.del(key: string): Promise<void>
Ronna.store.list(): Promise<Record<string, unknown>>
```

```ts
await Ronna.store.set("cursor", 10);
const cursor = await Ronna.store.get("cursor");
export default { cursor };
```

Carry state between calls:

```ts
// call 1
await Ronna.store.set("seen", ["a", "b"]);

// call 2 (fresh scope — but the store persists)
const seen = (await Ronna.store.get("seen")) as string[];
export default { seen };
```

```ts
await Ronna.store.del("cursor");
export default { all: await Ronna.store.list() };
```
