import { defineStore } from 'pinia'
import { ref, shallowRef, computed } from 'vue'
import type { ModelEntry, ModelInfo, ProviderInstance, ReasoningCapability } from '@/lib/types'
import { listProviderInstances, listModels } from '@/lib/tauri'

type ProviderLoadState = 'loading' | 'ready' | 'error'

export type ModelPhase =
  | 'loading'           // providers not fetched yet
  | 'provider_missing'  // provider no longer exists
  | 'pending'           // provider exists, models loading
  | 'model_missing'     // models loaded, this model not among them
  | 'error'             // model load failed
  | 'ready'             // good to go

export const useModelCatalog = defineStore('modelCatalog', () => {
  const providerModels = shallowRef(new Map<string, ModelEntry[]>())
  const providerState = shallowRef(new Map<string, ProviderLoadState>())
  const providerErrors = shallowRef(new Map<string, string>())
  const providersFetched = ref(false)

  const models = computed<ModelEntry[]>(() => {
    const all: ModelEntry[] = []
    for (const entries of providerModels.value.values()) {
      all.push(...entries)
    }
    return all
  })

  const loadingCount = computed(() => {
    let n = 0
    for (const state of providerState.value.values()) {
      if (state === 'loading') n++
    }
    return n
  })

  function setState(id: string, state: ProviderLoadState) {
    const next = new Map(providerState.value)
    next.set(id, state)
    providerState.value = next
  }

  function setError(id: string, message: string) {
    const next = new Map(providerErrors.value)
    next.set(id, message)
    providerErrors.value = next
  }

  function clearError(id: string) {
    const next = new Map(providerErrors.value)
    next.delete(id)
    providerErrors.value = next
  }

  function setModels(id: string, entries: ModelEntry[]) {
    const next = new Map(providerModels.value)
    next.set(id, entries)
    providerModels.value = next
  }

  function toEntries(provider: ProviderInstance, infos: ModelInfo[]): ModelEntry[] {
    return infos.map((m) => ({
      external_id: m.id,
      display_name: m.name,
      vendor: m.vendor,
      provider_id: provider.id,
      provider_name: provider.name,
      reasoning: m.reasoning,
    }))
  }

  async function loadProvider(provider: ProviderInstance) {
    setState(provider.id, 'loading')
    clearError(provider.id)
    try {
      const infos = await listModels(provider.id)
      setModels(provider.id, toEntries(provider, infos))
      setState(provider.id, 'ready')
      console.info(`[catalog] provider ready: ${provider.name} (${provider.id}) — ${infos.length} models`)
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e)
      console.error(`[catalog] loadProvider failed: ${provider.name} (${provider.id})`, e)
      setState(provider.id, 'error')
      setError(provider.id, message)
    }
  }

  function modelPhase(entry: ModelEntry | null): ModelPhase {
    if (!entry) return 'ready'
    if (!providersFetched.value) return 'loading'

    const state = providerState.value.get(entry.provider_id)
    if (state === undefined) return 'provider_missing'
    if (state === 'error') return 'error'
    if (state === 'loading') return 'pending'

    const models = providerModels.value.get(entry.provider_id) ?? []
    if (!models.some((m) => m.external_id === entry.external_id)) return 'model_missing'
    return 'ready'
  }

  async function load() {
    const providers = await listProviderInstances()

    // Register all providers before signaling fetch complete,
    // so modelPhase sees them as 'loading' rather than 'provider_missing'.
    const next = new Map(providerState.value)
    for (const p of providers) {
      if (!next.has(p.id)) next.set(p.id, 'loading')
    }
    providerState.value = next
    providersFetched.value = true

    const pending = providers.filter(
      (p) => providerState.value.get(p.id) !== 'ready',
    )

    await Promise.allSettled(pending.map(loadProvider))
  }

  function providerError(id: string): string | undefined {
    return providerErrors.value.get(id)
  }

  // Live reasoning capability for a model, resolved from the catalog by
  // provider + external_id. The active model may be a lean persisted entry
  // (recents/frequents) that carries no capability, so the picker reads it
  // from here rather than trusting entry.reasoning directly.
  function reasoningFor(entry: ModelEntry | null): ReasoningCapability | undefined {
    if (!entry) return undefined
    const fromCatalog = providerModels.value
      .get(entry.provider_id)
      ?.find((m) => m.external_id === entry.external_id)?.reasoning
    return fromCatalog ?? entry.reasoning
  }

  function invalidate() {
    providerModels.value = new Map()
    providerState.value = new Map()
    providerErrors.value = new Map()
    providersFetched.value = false
  }

  return { models, loadingCount, modelPhase, providerError, reasoningFor, load, invalidate }
})
