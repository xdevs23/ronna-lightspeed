export function useLazyLoad(fetchFn: () => Promise<void>) {
  let loaded = false

  async function load() {
    await fetchFn()
    loaded = true
  }

  async function ensureLoaded() {
    if (!loaded) await load()
  }

  return { load, ensureLoaded }
}
