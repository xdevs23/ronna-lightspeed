<script setup lang="ts">
import { ref, computed, watch, onMounted, onBeforeUnmount, nextTick } from 'vue'
import type { ModelProvider, ModelInfo } from '@/lib/types'
import { listModels } from '@/lib/tauri'
import { ChevronDown, Check, Server, Search, Loader2 } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const props = defineProps<{
  providers: ModelProvider[]
  providerId: string
  model: string
}>()

const emit = defineEmits<{
  'update:providerId': [value: string]
  'update:model': [value: string]
}>()

const open = ref(false)
const triggerEl = ref<HTMLElement>()
const popoverEl = ref<HTMLElement>()
const searchEl = ref<HTMLInputElement>()
const search = ref('')
const models = ref<ModelInfo[]>([])
const loadingModels = ref(false)
const modelsError = ref('')

const selectedProvider = computed(() =>
  props.providers.find((p) => p.id === props.providerId),
)

const selectedModelInfo = computed(() =>
  models.value.find((m) => m.id === props.model),
)

const displayLabel = computed(() => {
  const provider = selectedProvider.value?.name ?? 'No provider'
  const model = selectedModelInfo.value?.name ?? (props.model || 'select model')
  return { provider, model }
})

const filteredModels = computed(() => {
  const q = search.value.toLowerCase().trim()
  if (!q) return models.value
  return models.value.filter(
    (m) => m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q),
  )
})

const PROVIDER_BADGES: Record<string, string> = {
  openrouter: 'OR',
  anthropic: 'A',
  openai: 'AI',
}

async function fetchModels(providerId: string) {
  if (!providerId) return
  loadingModels.value = true
  modelsError.value = ''
  try {
    models.value = await listModels(providerId)
  } catch (e) {
    modelsError.value = String(e)
    models.value = []
  } finally {
    loadingModels.value = false
  }
}

watch(() => props.providerId, fetchModels)

onMounted(() => {
  if (props.providerId) fetchModels(props.providerId)
  document.addEventListener('mousedown', onClickOutside)
  document.addEventListener('keydown', onEscape)
})

onBeforeUnmount(() => {
  document.removeEventListener('mousedown', onClickOutside)
  document.removeEventListener('keydown', onEscape)
})

function toggle() {
  open.value = !open.value
  if (open.value) {
    search.value = ''
    nextTick(() => searchEl.value?.focus())
  }
}

function selectProvider(id: string) {
  emit('update:providerId', id)
}

function selectModel(id: string) {
  emit('update:model', id)
  open.value = false
}

function onClickOutside(e: MouseEvent) {
  const target = e.target as Node
  if (
    triggerEl.value?.contains(target) ||
    popoverEl.value?.contains(target)
  ) return
  open.value = false
}

function onEscape(e: KeyboardEvent) {
  if (e.key === 'Escape' && open.value) {
    open.value = false
  }
}
</script>

<template>
  <div class="relative">
    <!-- Trigger -->
    <button
      ref="triggerEl"
      @click="toggle"
      class="flex items-center gap-2 px-3 py-1.5 rounded-xl cursor-pointer transition-all duration-150 group"
      :class="[
        open
          ? 'bg-surface-hover ring-1 ring-border'
          : 'hover:bg-surface-hover'
      ]"
    >
      <span
        v-if="selectedProvider"
        class="inline-flex items-center justify-center w-5 h-5 rounded-md text-[9px] font-bold tracking-tight leading-none bg-ronna-500/10 text-ronna-600"
      >
        {{ PROVIDER_BADGES[selectedProvider.type] ?? '?' }}
      </span>
      <span v-else class="inline-flex items-center justify-center w-5 h-5 rounded-md text-[9px] bg-surface-hover text-text-muted">?</span>

      <span class="text-[12px] font-medium text-text-secondary">
        {{ displayLabel.provider }}
      </span>
      <span class="text-text-muted text-[10px]">/</span>
      <span class="text-[11px] font-mono text-text-muted truncate max-w-52">
        {{ displayLabel.model }}
      </span>

      <ChevronDown
        class="w-3 h-3 text-text-muted transition-transform duration-200 ml-0.5"
        :class="open && 'rotate-180'"
      />
    </button>

    <!-- Popover -->
    <Transition
      enter-active-class="transition duration-150 ease-out"
      enter-from-class="opacity-0 translate-y-1 scale-[0.98]"
      enter-to-class="opacity-100 translate-y-0 scale-100"
      leave-active-class="transition duration-100 ease-in"
      leave-from-class="opacity-100 translate-y-0 scale-100"
      leave-to-class="opacity-0 translate-y-1 scale-[0.98]"
    >
      <div
        v-if="open"
        ref="popoverEl"
        class="absolute bottom-full left-0 mb-2 w-80 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden z-50"
      >
        <!-- Provider section -->
        <div class="p-2">
          <p class="px-2 pt-1 pb-2 text-[10px] font-medium text-text-muted uppercase tracking-widest">Provider</p>
          <div class="space-y-0.5">
            <ActionButton
              v-for="p in providers"
              :key="p.id"
              @click="selectProvider(p.id)"
              class="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-left transition-all duration-100"
              :class="[
                p.id === providerId
                  ? 'bg-ronna-500/8 text-text-primary'
                  : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
              ]"
            >
              <span
                class="inline-flex items-center justify-center w-7 h-7 rounded-lg text-[10px] font-bold tracking-tight leading-none shrink-0"
                :class="[
                  p.id === providerId
                    ? 'bg-ronna-500/15 text-ronna-600'
                    : 'bg-bg text-text-muted'
                ]"
              >
                {{ PROVIDER_BADGES[p.type] ?? '?' }}
              </span>
              <div class="flex-1 min-w-0">
                <span class="block text-[13px] font-medium truncate">{{ p.name }}</span>
                <span class="block text-[10px] text-text-muted capitalize">{{ p.type }}</span>
              </div>
              <Check
                v-if="p.id === providerId"
                class="w-3.5 h-3.5 shrink-0 text-ronna-500"
              />
            </ActionButton>
          </div>

          <div v-if="providers.length === 0" class="flex flex-col items-center py-6">
            <Server class="w-5 h-5 text-text-muted mb-2" />
            <p class="text-[11px] text-text-muted">No providers configured</p>
            <p class="text-[10px] text-text-muted mt-0.5">Add one in Settings</p>
          </div>
        </div>

        <!-- Divider -->
        <div class="mx-3 border-t border-border-subtle" />

        <!-- Model section -->
        <div class="p-2">
          <p class="px-2 pt-1 pb-1.5 text-[10px] font-medium text-text-muted uppercase tracking-widest">Model</p>

          <!-- Loading -->
          <div v-if="loadingModels" class="flex items-center justify-center gap-2 py-4">
            <Loader2 class="w-3.5 h-3.5 animate-spin text-text-muted" />
            <span class="text-[11px] text-text-muted">Loading models...</span>
          </div>

          <!-- Searchable list (when provider returns models) -->
          <template v-else-if="models.length > 0">
            <div class="relative px-0.5 mb-1.5">
              <Search class="absolute left-3 top-1/2 -translate-y-1/2 w-3.5 h-3.5 text-text-muted pointer-events-none" />
              <input
                ref="searchEl"
                v-model="search"
                type="text"
                placeholder="Search models..."
                class="w-full pl-8 pr-3 py-2 rounded-xl text-[12px] bg-bg text-text-primary placeholder-text-muted outline-none ring-1 ring-border-subtle focus:ring-ronna-500/40 transition-shadow duration-150"
              />
            </div>

            <div class="max-h-56 overflow-y-auto space-y-0.5 px-0.5">
              <ActionButton
                v-for="m in filteredModels"
                :key="m.id"
                @click="selectModel(m.id)"
                class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-left transition-all duration-100"
                :class="[
                  m.id === model
                    ? 'bg-ronna-500/8 text-text-primary'
                    : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
                ]"
              >
                <div class="flex-1 min-w-0">
                  <span class="block text-[12px] font-medium truncate">{{ m.name }}</span>
                  <span v-if="m.name !== m.id" class="block text-[10px] font-mono text-text-muted truncate">{{ m.id }}</span>
                </div>
                <Check
                  v-if="m.id === model"
                  class="w-3 h-3 shrink-0 text-ronna-500"
                />
              </ActionButton>

              <div v-if="filteredModels.length === 0 && search" class="py-3 text-center">
                <p class="text-[11px] text-text-muted">No models match "{{ search }}"</p>
              </div>
            </div>
          </template>

          <!-- Manual input (when provider has no model listing) -->
          <div v-else class="px-0.5">
            <input
              ref="searchEl"
              :value="model"
              @input="emit('update:model', ($event.target as HTMLInputElement).value)"
              type="text"
              placeholder="e.g. anthropic/claude-sonnet-4-5"
              class="w-full px-3 py-2 rounded-xl text-[12px] font-mono bg-bg text-text-primary placeholder-text-muted outline-none ring-1 ring-border-subtle focus:ring-ronna-500/40 transition-shadow duration-150"
            />
            <p v-if="modelsError" class="px-1 pt-1.5 text-[10px] text-text-muted">Could not fetch model list — enter model ID manually</p>
          </div>
        </div>
      </div>
    </Transition>
  </div>
</template>
