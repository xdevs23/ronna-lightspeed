import { defineStore } from 'pinia'
import { ref, shallowRef, computed } from 'vue'
import type { ModelEntry, ModelInfo, ProviderInstance } from '@/lib/types'
import { listProviderInstances, listModels } from '@/lib/tauri'

type ProviderLoadState = 'loading' | 'ready' | 'error'

export const useModelCatalog = defineStore('modelCatalog', () => {
  const providerModels = shallowRef(new Map<string, ModelEntry[]>())
  const providerState = shallowRef(new Map<string, ProviderLoadState>())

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

  function isProviderReady(providerId: string): boolean {
    return providerState.value.get(providerId) === 'ready'
  }

  function setState(id: string, state: ProviderLoadState) {
    const next = new Map(providerState.value)
    next.set(id, state)
    providerState.value = next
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
    }))
  }

  async function loadProvider(provider: ProviderInstance) {
    setState(provider.id, 'loading')
    try {
      const infos = await listModels(provider.id)
      setModels(provider.id, toEntries(provider, infos))
      setState(provider.id, 'ready')
    } catch {
      setState(provider.id, 'error')
    }
  }

  async function load() {
    const providers = await listProviderInstances()

    const pending = providers.filter(
      (p) => providerState.value.get(p.id) !== 'ready',
    )

    await Promise.allSettled(pending.map(loadProvider))
  }

  function invalidate() {
    providerModels.value = new Map()
    providerState.value = new Map()
  }

  return { models, loadingCount, providerState, isProviderReady, load, invalidate }
})
