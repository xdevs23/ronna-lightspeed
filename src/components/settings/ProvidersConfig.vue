<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import type { ModelProvider, ProviderType } from '@/lib/types'
import { listProviders, saveProvider, deleteProvider } from '@/lib/tauri'
import { X, Plus, Trash2, Server, ChevronDown, Check } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const providers = ref<ModelProvider[]>([])
const editing = ref<ModelProvider | null>(null)
const isNew = ref(false)

onMounted(async () => {
  providers.value = await listProviders()
})

const providerTypeLabels: Record<ProviderType, string> = {
  openai: 'OpenAI',
  anthropic: 'Anthropic',
  openrouter: 'OpenRouter',
}

const providerTypes: { id: ProviderType; label: string; description: string }[] = [
  { id: 'anthropic', label: 'Anthropic', description: 'Claude models via Messages API' },
  { id: 'openai', label: 'OpenAI', description: 'GPT, o-series, or any compatible API' },
  { id: 'openrouter', label: 'OpenRouter', description: 'Unified access to hundreds of models' },
]

const vendorOpen = ref(false)

function selectVendor(id: ProviderType) {
  if (!editing.value) return
  editing.value.type = id
  vendorOpen.value = false
}

const canSave = computed(() => {
  if (!editing.value) return false
  return editing.value.name.trim() !== '' && editing.value.api_key.trim() !== ''
})

function addProvider() {
  editing.value = {
    id: crypto.randomUUID(),
    name: '',
    type: 'anthropic',
    api_key: '',
    base_url: undefined,
  }
  isNew.value = true
}

function editProvider(provider: ModelProvider) {
  editing.value = { ...provider }
  isNew.value = false
}

function cancelEdit() {
  editing.value = null
  isNew.value = false
  vendorOpen.value = false
}

async function saveEdit() {
  if (!editing.value || !canSave.value) return

  await saveProvider(editing.value)

  const idx = providers.value.findIndex((p) => p.id === editing.value!.id)
  if (idx >= 0) {
    providers.value[idx] = { ...editing.value }
  } else {
    providers.value.push({ ...editing.value })
  }

  editing.value = null
  isNew.value = false
  vendorOpen.value = false
}

async function removeProvider(id: string) {
  await deleteProvider(id)
  providers.value = providers.value.filter((p) => p.id !== id)
  if (editing.value?.id === id) {
    editing.value = null
    isNew.value = false
  }
}

function mask(key: string): string {
  if (!key || key.length < 12) return '••••••••'
  return key.slice(0, 7) + '•••' + key.slice(-4)
}
</script>

<template>
  <div class="space-y-4">
    <!-- Provider list -->
    <div v-if="providers.length > 0" class="space-y-2">
      <div
        v-for="provider in providers"
        :key="provider.id"
        @click="editProvider(provider)"
        class="group flex items-center gap-4 px-4 py-3.5 rounded-2xl cursor-pointer transition-all duration-150 bg-bg hover:bg-surface-hover"
      >
        <div class="flex-1 min-w-0">
          <div class="flex items-center gap-2.5">
            <span class="text-sm font-medium text-text-primary">{{ provider.name }}</span>
            <span class="px-2 py-0.5 rounded-lg text-[11px] font-medium text-text-muted bg-border-subtle">
              {{ providerTypeLabels[provider.type] }}
            </span>
          </div>
          <span class="text-xs font-mono text-text-muted mt-0.5 block">{{ mask(provider.api_key) }}</span>
        </div>
        <ActionButton
          @click.stop="removeProvider(provider.id)"
          class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg opacity-0 group-hover:opacity-100 text-text-muted hover:text-red-500 transition-all duration-150"
        >
          <Trash2 class="w-4 h-4" />
        </ActionButton>
      </div>
    </div>

    <!-- Empty state -->
    <div v-if="providers.length === 0 && !editing" class="flex flex-col items-center py-16">
      <div class="w-12 h-12 rounded-2xl bg-bg flex items-center justify-center mb-4">
        <Server class="w-6 h-6 text-text-muted" />
      </div>
      <p class="text-sm font-medium text-text-secondary mb-1">No providers configured</p>
      <p class="text-xs text-text-muted mb-6">Add an API provider to start using models</p>
      <ActionButton
        @click="addProvider"
        class="flex items-center gap-2 px-4 py-2 rounded-xl text-sm font-medium bg-ronna-600 text-white hover:bg-ronna-700 transition-colors duration-150"
      >
        <Plus class="w-4 h-4" />
        Add provider
      </ActionButton>
    </div>

    <!-- Add button (when providers exist) -->
    <ActionButton
      v-if="providers.length > 0 && !editing"
      @click="addProvider"
      class="flex items-center gap-2 px-4 py-2.5 rounded-xl text-sm font-medium text-text-muted hover:text-text-secondary hover:bg-bg transition-all duration-150"
    >
      <Plus class="w-4 h-4" />
      Add provider
    </ActionButton>

    <!-- Modal -->
    <Teleport to="body">
      <Transition
        enter-active-class="duration-200"
        enter-from-class="opacity-0"
        enter-to-class="opacity-100"
        leave-active-class="duration-150"
        leave-from-class="opacity-100"
        leave-to-class="opacity-0"
      >
        <div v-if="editing" class="fixed inset-0 z-50 flex items-center justify-center">
          <div class="absolute inset-0 bg-black/40 backdrop-blur-sm" @click="cancelEdit" />

          <Transition
            enter-active-class="duration-200 ease-out"
            enter-from-class="opacity-0 scale-95"
            enter-to-class="opacity-100 scale-100"
            leave-active-class="duration-150 ease-in"
            leave-from-class="opacity-100 scale-100"
            leave-to-class="opacity-0 scale-95"
          >
            <div v-if="editing" class="relative w-full max-w-md rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-5">
              <!-- Header -->
              <div class="flex items-center justify-between">
                <h2 class="text-lg font-semibold text-text-primary">
                  {{ isNew ? 'New Provider' : 'Edit Provider' }}
                </h2>
                <ActionButton
                  @click="cancelEdit"
                  class="flex items-center justify-center w-7 h-7 rounded-[10px] text-text-muted hover:text-text-secondary bg-bg hover:bg-surface-hover transition-all duration-150"
                >
                  <X class="w-3.5 h-3.5" />
                </ActionButton>
              </div>

              <!-- Form -->
              <div class="space-y-4">
                <!-- Vendor selector -->
                <div class="relative">
                  <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">Vendor</label>
                  <ActionButton
                    @click="vendorOpen = !vendorOpen"
                    class="w-full flex items-center justify-between px-4 py-3 rounded-xl bg-bg hover:bg-surface-hover transition-all duration-150"
                  >
                    <div class="text-left">
                      <span class="block text-sm font-medium text-text-primary">{{ providerTypeLabels[editing!.type] }}</span>
                      <span class="block text-xs text-text-muted mt-0.5">{{ providerTypes.find(p => p.id === editing!.type)?.description }}</span>
                    </div>
                    <ChevronDown
                      class="w-4 h-4 shrink-0 text-text-muted transition-transform duration-150"
                      :class="vendorOpen ? 'rotate-180' : ''"
                    />
                  </ActionButton>

                  <Transition
                    enter-active-class="duration-150 ease-out"
                    enter-from-class="opacity-0 -translate-y-1"
                    enter-to-class="opacity-100 translate-y-0"
                    leave-active-class="duration-100 ease-in"
                    leave-from-class="opacity-100 translate-y-0"
                    leave-to-class="opacity-0 -translate-y-1"
                  >
                    <div v-if="vendorOpen" class="absolute z-10 left-0 right-0 mt-1.5 rounded-xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden">
                      <ActionButton
                        v-for="pt in providerTypes"
                        :key="pt.id"
                        @click="selectVendor(pt.id)"
                        class="w-full flex items-center gap-3 px-4 py-3 text-left transition-colors duration-100"
                        :class="[
                          editing!.type === pt.id
                            ? 'bg-bg'
                            : 'hover:bg-bg/50'
                        ]"
                      >
                        <div class="flex-1 min-w-0">
                          <span class="block text-sm font-medium text-text-primary">{{ pt.label }}</span>
                          <span class="block text-xs text-text-muted mt-0.5">{{ pt.description }}</span>
                        </div>
                        <Check
                          v-if="editing!.type === pt.id"
                          class="w-4 h-4 shrink-0 text-ronna-500"
                        />
                      </ActionButton>
                    </div>
                  </Transition>
                </div>

                <div>
                  <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">Name</label>
                  <input
                    v-model="editing.name"
                    type="text"
                    placeholder="e.g. Anthropic Production"
                    class="w-full px-3.5 py-2.5 rounded-xl text-sm bg-bg text-text-primary placeholder-text-muted outline-none focus:ring-2 focus:ring-ronna-500/30 transition-shadow duration-150"
                  />
                </div>

                <div>
                  <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">API Key</label>
                  <input
                    v-model="editing.api_key"
                    type="password"
                    placeholder="sk-..."
                    class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-text-primary placeholder-text-muted outline-none focus:ring-2 focus:ring-ronna-500/30 transition-shadow duration-150"
                  />
                </div>

                <div>
                  <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">
                    Base URL
                    <span class="normal-case tracking-normal text-border ml-1">optional</span>
                  </label>
                  <input
                    v-model="editing.base_url"
                    type="text"
                    placeholder="https://api.anthropic.com"
                    class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-text-primary placeholder-text-muted outline-none focus:ring-2 focus:ring-ronna-500/30 transition-shadow duration-150"
                  />
                </div>
              </div>

              <!-- Actions -->
              <div class="flex items-center justify-end gap-2 pt-1">
                <ActionButton
                  @click="cancelEdit"
                  class="px-4 py-2 rounded-xl text-sm font-medium text-text-muted hover:text-text-secondary transition-colors duration-150"
                >
                  Cancel
                </ActionButton>
                <ActionButton
                  @click="saveEdit"
                  :disabled="!canSave"
                  class="px-5 py-2 rounded-xl text-sm font-medium bg-ronna-600 text-white hover:bg-ronna-700 disabled:opacity-30 transition-all duration-150"
                >
                  {{ isNew ? 'Add' : 'Save' }}
                </ActionButton>
              </div>
            </div>
          </Transition>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>
