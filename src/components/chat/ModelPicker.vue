<script setup lang="ts">
import { ref, computed, onMounted, onBeforeUnmount, nextTick } from 'vue'
import type { ModelEntry } from '@/lib/types'
import { listAllModels, recentModels, frequentModels } from '@/lib/tauri'
import { ChevronDown, Search, Loader2, Clock, TrendingUp, Layers } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import VirtualList from '@/components/shared/VirtualList.vue'

const props = defineProps<{
  selectedProviderId?: string
  selectedExternalId?: string
  inline?: boolean
}>()

const emit = defineEmits<{
  select: [entry: ModelEntry]
}>()

const open = ref(false)
const triggerEl = ref<HTMLElement>()
const popoverEl = ref<HTMLElement>()
const searchEl = ref<HTMLInputElement>()
const search = ref('')

const recents = ref<ModelEntry[]>([])
const allModels = ref<ModelEntry[]>([])
const frequents = ref<ModelEntry[]>([])
const loadingAll = ref(false)
const loadedOnce = ref(false)

const selectedEntry = computed(() =>
  allModels.value.find(
    (m) => m.external_id === props.selectedExternalId && m.provider_id === props.selectedProviderId,
  ) ?? recents.value.find(
    (m) => m.external_id === props.selectedExternalId && m.provider_id === props.selectedProviderId,
  ),
)

const triggerLabel = computed(() => {
  const entry = selectedEntry.value
  if (!entry) {
    return { vendor: '', name: props.selectedExternalId || 'Select model', provider: '' }
  }
  return {
    vendor: entry.vendor,
    name: entry.display_name,
    provider: entry.provider_name,
  }
})

const isSelected = (m: ModelEntry) =>
  m.external_id === props.selectedExternalId && m.provider_id === props.selectedProviderId

const hasSearch = computed(() => search.value.trim().length > 0)

const filtered = computed(() => {
  const q = search.value.toLowerCase().trim()
  if (!q) return allModels.value
  return allModels.value.filter(
    (m) =>
      m.display_name.toLowerCase().includes(q) ||
      m.external_id.toLowerCase().includes(q) ||
      m.vendor.toLowerCase().includes(q) ||
      m.provider_name.toLowerCase().includes(q),
  )
})

const topPicks = computed(() => {
  if (!hasSearch.value) return []
  const q = search.value.toLowerCase().trim()

  const matchingRecents = recents.value
    .filter((m) =>
      m.display_name.toLowerCase().includes(q) ||
      m.external_id.toLowerCase().includes(q) ||
      m.vendor.toLowerCase().includes(q),
    )
    .slice(0, 2)

  const recentKeys = new Set(matchingRecents.map((m) => `${m.provider_id}:${m.external_id}`))

  const matchingFrequent = frequents.value
    .filter((m) =>
      !recentKeys.has(`${m.provider_id}:${m.external_id}`) &&
      (m.display_name.toLowerCase().includes(q) ||
       m.external_id.toLowerCase().includes(q) ||
       m.vendor.toLowerCase().includes(q)),
    )
    .slice(0, 2)

  return [
    ...matchingRecents.map((m) => ({ ...m, badge: 'Recent' as const })),
    ...matchingFrequent.map((m) => ({ ...m, badge: 'Frequent' as const })),
  ]
})

let cachedModels: ModelEntry[] | null = null

async function loadData() {
  recents.value = await recentModels(5)

  if (cachedModels) {
    allModels.value = cachedModels
  } else {
    loadingAll.value = true
    try {
      const models = await listAllModels()
      allModels.value = models
      cachedModels = models
    } finally {
      loadingAll.value = false
    }
  }

  if (!loadedOnce.value) {
    const recentIds = recents.value
      .filter((m) => m.id != null)
      .map((m) => m.id!)
    frequents.value = await frequentModels(5, recentIds)
    loadedOnce.value = true
  }
}

function toggle() {
  open.value = !open.value
  if (open.value) {
    search.value = ''
    loadData()
    nextTick(() => searchEl.value?.focus())
  }
}

function select(entry: ModelEntry) {
  emit('select', entry)
  if (!props.inline) open.value = false
}

function onClickOutside(e: MouseEvent) {
  if (props.inline) return
  const target = e.target as Node
  if (triggerEl.value?.contains(target) || popoverEl.value?.contains(target)) return
  open.value = false
}

function onKeydown(e: KeyboardEvent) {
  if (props.inline) return
  if (e.key === 'Escape' && open.value) {
    open.value = false
  }
}

onMounted(() => {
  if (props.inline) {
    open.value = true
    loadData()
    nextTick(() => searchEl.value?.focus())
  }
  document.addEventListener('mousedown', onClickOutside)
  document.addEventListener('keydown', onKeydown)
})

onBeforeUnmount(() => {
  document.removeEventListener('mousedown', onClickOutside)
  document.removeEventListener('keydown', onKeydown)
})
</script>

<template>
  <div :class="!inline && 'relative'">
    <!-- Trigger (dropdown mode only) -->
    <button
      v-if="!inline"
      ref="triggerEl"
      @click="toggle"
      class="flex items-center gap-1.5 px-3 py-1.5 rounded-xl cursor-pointer transition-all duration-150 group max-w-full"
      :class="[
        open
          ? 'bg-surface-hover ring-1 ring-border'
          : 'hover:bg-surface-hover'
      ]"
    >
      <span
        v-if="triggerLabel.vendor"
        class="shrink-0 inline-flex items-center px-1.5 py-0.5 rounded-md text-[9px] font-semibold tracking-tight leading-none bg-ronna-500/10 text-ronna-600 uppercase"
      >{{ triggerLabel.vendor }}</span>

      <span class="text-[12px] font-medium text-text-primary truncate">
        {{ triggerLabel.name }}
      </span>

      <span
        v-if="triggerLabel.provider"
        class="text-[10px] text-text-muted truncate hidden sm:inline"
      >{{ triggerLabel.provider }}</span>

      <ChevronDown
        class="w-3 h-3 text-text-muted transition-transform duration-200 ml-0.5 shrink-0"
        :class="open && 'rotate-180'"
      />
    </button>

    <!-- Model list content -->
    <Transition
      :enter-active-class="inline ? '' : 'transition duration-150 ease-out'"
      :enter-from-class="inline ? '' : 'opacity-0 translate-y-1 scale-[0.98]'"
      :enter-to-class="inline ? '' : 'opacity-100 translate-y-0 scale-100'"
      :leave-active-class="inline ? '' : 'transition duration-100 ease-in'"
      :leave-from-class="inline ? '' : 'opacity-100 translate-y-0 scale-100'"
      :leave-to-class="inline ? '' : 'opacity-0 translate-y-1 scale-[0.98]'"
    >
      <div
        v-if="open"
        ref="popoverEl"
        class="flex flex-col overflow-hidden select-none"
        :class="[
          inline
            ? 'rounded-xl'
            : 'absolute bottom-full left-0 mb-2 w-96 max-w-[calc(100vw-3rem)] rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border z-50'
        ]"
        :style="{ maxHeight: inline ? 'min(20rem, 50vh)' : 'min(28rem, 60vh)' }"
      >
        <!-- Search -->
        <div class="shrink-0" :class="inline ? 'pb-1 border-b border-border-subtle' : 'p-2 pb-1'">
          <div class="relative">
            <Search class="absolute left-3 top-1/2 -translate-y-1/2 w-3.5 h-3.5 text-text-muted pointer-events-none" />
            <input
              ref="searchEl"
              v-model="search"
              type="text"
              placeholder="Search models..."
              class="w-full pl-8 pr-3 py-2 rounded-xl text-[12px] bg-transparent text-text-primary placeholder-text-muted outline-none transition-shadow duration-150"
              :class="!inline && 'bg-bg ring-1 ring-border-subtle focus:ring-ronna-500/40'"
            />
          </div>
        </div>

        <!-- Scrollable body -->
        <div class="flex-1 overflow-y-auto min-h-0">

          <!-- Search view: top picks + filtered results -->
          <template v-if="hasSearch">
            <!-- Top Picks -->
            <div v-if="topPicks.length > 0" class="px-2 pt-1">
              <p class="sticky top-0 z-10 px-2 py-1 text-[10px] font-medium text-text-muted uppercase tracking-widest" :class="inline ? 'bg-surface-raised' : 'bg-surface-raised'">
                <TrendingUp class="w-3 h-3 inline-block mr-1 -mt-px" />Top Picks
              </p>
              <div class="space-y-0.5">
                <ActionButton
                  v-for="m in topPicks"
                  :key="`pick-${m.provider_id}-${m.external_id}`"
                  @click="select(m)"
                  class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-xl text-left transition-all duration-100"
                  :class="[
                    isSelected(m)
                      ? 'text-text-muted'
                      : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
                  ]"
                >
                  <div class="flex-1 min-w-0 flex items-center gap-2">
                    <span class="text-[10px] font-semibold text-text-muted uppercase tracking-tight shrink-0">{{ m.vendor }}</span>
                    <span class="text-[12px] font-medium truncate">{{ m.display_name }}</span>
                    <span
                      class="shrink-0 px-1.5 py-0.5 rounded-md text-[9px] font-medium leading-none"
                      :class="m.badge === 'Recent' ? 'bg-sky-500/10 text-sky-600' : 'bg-amber-500/10 text-amber-600'"
                    >{{ m.badge }}</span>
                  </div>
                  <span class="text-[10px] text-text-muted truncate max-w-24 shrink-0 text-right">{{ m.provider_name }}</span>
                </ActionButton>
              </div>
            </div>

            <!-- Results divider -->
            <div v-if="topPicks.length > 0" class="mx-3 my-1 border-t border-border-subtle" />

            <!-- Filtered results -->
            <div class="px-2 pb-2">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-text-muted uppercase tracking-widest">
                <Layers class="w-3 h-3 inline-block mr-1 -mt-px" />Results
              </p>
              <VirtualList v-if="filtered.length > 0" :items="filtered" :item-height="30">
                <template #default="{ item: m }: { item: ModelEntry }">
                  <ActionButton
                    @click="select(m)"
                    class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-xl text-left transition-all duration-100"
                    :class="[
                      isSelected(m)
                        ? 'text-text-muted'
                        : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
                    ]"
                  >
                    <div class="flex-1 min-w-0 flex items-center gap-2">
                      <span class="text-[10px] font-semibold text-text-muted uppercase tracking-tight shrink-0">{{ m.vendor }}</span>
                      <span class="text-[12px] font-medium truncate">{{ m.display_name }}</span>
                    </div>
                    <span class="text-[10px] text-text-muted truncate max-w-24 shrink-0 text-right">{{ m.provider_name }}</span>
                  </ActionButton>
                </template>
              </VirtualList>

              <div v-if="filtered.length === 0" class="py-4 text-center">
                <p class="text-[11px] text-text-muted">No models match "{{ search }}"</p>
              </div>
            </div>
          </template>

          <!-- Default view: recents + all models -->
          <template v-else>
            <!-- Recents -->
            <div v-if="recents.length > 0" class="px-2 pt-1">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-text-muted uppercase tracking-widest">
                <Clock class="w-3 h-3 inline-block mr-1 -mt-px" />Recents
              </p>
              <div class="space-y-0.5">
                <ActionButton
                  v-for="m in recents"
                  :key="`rec-${m.provider_id}-${m.external_id}`"
                  @click="select(m)"
                  class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-xl text-left transition-all duration-100"
                  :class="[
                    isSelected(m)
                      ? 'text-text-muted'
                      : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
                  ]"
                >
                  <div class="flex-1 min-w-0 flex items-center gap-2">
                    <span class="text-[10px] font-semibold text-text-muted uppercase tracking-tight shrink-0">{{ m.vendor }}</span>
                    <span class="text-[12px] font-medium truncate">{{ m.display_name }}</span>
                  </div>
                  <span class="text-[10px] text-text-muted truncate max-w-24 shrink-0 text-right">{{ m.provider_name }}</span>
                </ActionButton>
              </div>
            </div>

            <!-- Divider -->
            <div v-if="recents.length > 0" class="mx-3 my-1 border-t border-border-subtle" />

            <!-- All Models -->
            <div class="px-2 pb-2">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-text-muted uppercase tracking-widest">
                <Layers class="w-3 h-3 inline-block mr-1 -mt-px" />All Models
              </p>

              <!-- Loading -->
              <div v-if="loadingAll" class="flex items-center justify-center gap-2 py-6">
                <Loader2 class="w-3.5 h-3.5 animate-spin text-text-muted" />
                <span class="text-[11px] text-text-muted">Loading models...</span>
              </div>

              <!-- Model list (virtualized) -->
              <VirtualList v-if="allModels.length > 0" :items="allModels" :item-height="30">
                <template #default="{ item: m }: { item: ModelEntry }">
                  <ActionButton
                    @click="select(m)"
                    class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-xl text-left transition-all duration-100"
                    :class="[
                      isSelected(m)
                        ? 'text-text-muted'
                        : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
                    ]"
                  >
                    <div class="flex-1 min-w-0 flex items-center gap-2">
                      <span class="text-[10px] font-semibold text-text-muted uppercase tracking-tight shrink-0">{{ m.vendor }}</span>
                      <span class="text-[12px] font-medium truncate">{{ m.display_name }}</span>
                    </div>
                    <span class="text-[10px] text-text-muted truncate max-w-24 shrink-0 text-right">{{ m.provider_name }}</span>
                  </ActionButton>
                </template>
              </VirtualList>

              <div v-else-if="!loadingAll" class="py-6 text-center">
                <p class="text-[11px] text-text-muted">No providers configured</p>
                <p class="text-[10px] text-text-muted mt-0.5">Add one in Settings</p>
              </div>
            </div>
          </template>
        </div>
      </div>
    </Transition>
  </div>
</template>
