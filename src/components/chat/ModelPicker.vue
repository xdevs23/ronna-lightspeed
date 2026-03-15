<script setup lang="ts">
import { ref, computed, onMounted, nextTick } from 'vue'
import type { ModelEntry } from '@/lib/types'
import { recentModels, frequentModels } from '@/lib/tauri'
import { useModelCatalog } from '@/stores/models'
import { useDismiss } from '@/composables/useDismiss'
import { ChevronDown, Search, Loader2, Clock, TrendingUp, Layers, AlertTriangle, Lock } from 'lucide-vue-next'
import type { ModelPhase } from '@/stores/models'
import ModelRow from './ModelRow.vue'
import VirtualList from '@/components/shared/VirtualList.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'

const props = defineProps<{
  selected?: ModelEntry | null
  inline?: boolean
  locked?: boolean
}>()

const emit = defineEmits<{
  select: [entry: ModelEntry]
}>()

const open = ref(false)
const triggerEl = ref<HTMLElement>()
const popoverEl = ref<HTMLElement>()
const searchEl = ref<HTMLInputElement>()
const search = ref('')

const catalog = useModelCatalog()
const allModels = computed(() => catalog.models)

const recents = ref<ModelEntry[]>([])
const frequents = ref<ModelEntry[]>([])
const loadedOnce = ref(false)

const phase = computed((): ModelPhase => catalog.modelPhase(props.selected ?? null))

const triggerLabel = computed(() => {
  if (phase.value === 'provider_missing') {
    return { vendor: '', name: 'No model selected', provider: '' }
  }
  const entry = props.selected
  if (!entry) {
    return { vendor: '', name: 'Select model', provider: '' }
  }
  return {
    vendor: entry.vendor,
    name: entry.display_name,
    provider: entry.provider_name,
  }
})

const isSelected = (m: ModelEntry) =>
  m.external_id === props.selected?.external_id && m.provider_id === props.selected?.provider_id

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

async function loadData() {
  recents.value = await recentModels(5)
  catalog.load()

  if (!loadedOnce.value) {
    const recentIds = recents.value
      .filter((m) => m.id != null)
      .map((m) => m.id!)
    frequents.value = await frequentModels(5, recentIds)
    loadedOnce.value = true
  }
}

function toggle() {
  if (props.locked) return
  open.value = !open.value
  if (open.value) {
    search.value = ''
    loadData()
    nextTick(() => searchEl.value?.focus())
  }
}

useDismiss([triggerEl, popoverEl], () => {
  if (!props.inline) open.value = false
})

function select(entry: ModelEntry) {
  emit('select', entry)
  if (!props.inline) open.value = false
}

onMounted(() => {
  if (props.inline) {
    open.value = true
    loadData()
    nextTick(() => searchEl.value?.focus())
  }
})
</script>

<template>
  <div :class="!inline && 'relative'">
    <!-- Trigger (dropdown mode only) -->
    <button
      v-if="!inline"
      ref="triggerEl"
      @click="toggle"
      class="flex items-center gap-1.5 px-3 py-1.5 rounded-xl transition-all duration-150 group max-w-full"
      :class="[
        locked
          ? 'cursor-default'
          : open
            ? 'bg-hover-on-surface ring-1 ring-border cursor-pointer'
            : 'hover:bg-hover-on-surface cursor-pointer',
        phase === 'model_missing' && 'opacity-50',
      ]"
    >
      <!-- Phase: loading — spinner only, no label -->
      <Loader2
        v-if="phase === 'loading'"
        class="w-3 h-3 text-on-surface-raised-muted animate-spin"
      />

      <!-- All other phases: show label + trailing icon -->
      <template v-else>
        <span
          v-if="triggerLabel.vendor"
          class="shrink-0 inline-flex items-center px-1.5 py-0.5 rounded-md text-[9px] font-semibold tracking-tight leading-none uppercase"
          :class="locked ? 'bg-on-surface-raised-muted/10 text-on-surface-raised-muted' : 'bg-accent/10 text-accent'"
        >{{ triggerLabel.vendor }}</span>

        <span class="text-[12px] font-medium text-on-surface-raised truncate">
          {{ triggerLabel.name }}
        </span>

        <span
          v-if="triggerLabel.provider"
          class="text-[10px] text-on-surface-raised-muted truncate hidden sm:inline"
        >{{ triggerLabel.provider }}</span>

        <AlertTriangle
          v-if="phase === 'error'"
          class="w-3 h-3 text-error ml-0.5 shrink-0"
        />
        <Loader2
          v-else-if="phase === 'pending'"
          class="w-3 h-3 text-on-surface-raised-muted animate-spin ml-0.5 shrink-0"
        />
        <Lock v-else-if="locked && !open" class="w-2.5 h-2.5 text-on-surface-raised-muted/50 ml-0.5 shrink-0" />
        <ChevronDown
          v-else
          class="w-3 h-3 text-on-surface-raised-muted transition-transform duration-200 ml-0.5 shrink-0"
          :class="open && 'rotate-180'"
        />
      </template>
    </button>

    <!-- Model list content -->
    <PopoverTransition :disabled="inline">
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
            <Search class="absolute left-3 top-1/2 -translate-y-1/2 w-3.5 h-3.5 text-on-surface-raised-muted pointer-events-none" />
            <input
              ref="searchEl"
              v-model="search"
              type="text"
              placeholder="Search models..."
              class="w-full pl-8 pr-3 py-2 rounded-xl text-[12px] bg-transparent text-on-surface-raised placeholder-on-surface-raised-muted outline-none transition-shadow duration-150"
              :class="!inline && 'bg-bg ring-1 ring-border-subtle focus:ring-accent/40'"
            />
          </div>
        </div>

        <!-- Scrollable body -->
        <div class="flex-1 overflow-y-auto min-h-0">

          <!-- Search view: top picks + filtered results -->
          <template v-if="hasSearch">
            <!-- Top Picks -->
            <div v-if="topPicks.length > 0" class="px-2 pt-1">
              <p class="sticky top-0 z-10 px-2 py-1 text-[10px] font-medium text-on-surface-raised-muted uppercase tracking-widest" :class="inline ? 'bg-surface-raised' : 'bg-surface-raised'">
                <TrendingUp class="w-3 h-3 inline-block mr-1 -mt-px" />Top Picks
              </p>
              <div class="space-y-0.5">
                <ModelRow
                  v-for="m in topPicks"
                  :key="`pick-${m.provider_id}-${m.external_id}`"
                  :model="m"
                  :selected="isSelected(m)"
                  :badge="m.badge"
                  @select="select(m)"
                />
              </div>
            </div>

            <!-- Results divider -->
            <div v-if="topPicks.length > 0" class="mx-3 my-1 border-t border-border-subtle" />

            <!-- Filtered results -->
            <div class="px-2 pb-2">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-on-surface-raised-muted uppercase tracking-widest">
                <Layers class="w-3 h-3 inline-block mr-1 -mt-px" />Results
              </p>
              <VirtualList v-if="filtered.length > 0" :items="filtered" :item-height="30">
                <template #default="{ item: m }: { item: ModelEntry }">
                  <ModelRow :model="m" :selected="isSelected(m)" @select="select(m)" />
                </template>
              </VirtualList>

              <div v-if="filtered.length === 0" class="py-4 text-center">
                <p class="text-[11px] text-on-surface-raised-muted">No models match "{{ search }}"</p>
              </div>
            </div>
          </template>

          <!-- Default view: recents + all models -->
          <template v-else>
            <!-- Recents -->
            <div v-if="recents.length > 0" class="px-2 pt-1">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-on-surface-raised-muted uppercase tracking-widest">
                <Clock class="w-3 h-3 inline-block mr-1 -mt-px" />Recents
              </p>
              <div class="space-y-0.5">
                <ModelRow
                  v-for="m in recents"
                  :key="`rec-${m.provider_id}-${m.external_id}`"
                  :model="m"
                  :selected="isSelected(m)"
                  @select="select(m)"
                />
              </div>
            </div>

            <!-- Divider -->
            <div v-if="recents.length > 0" class="mx-3 my-1 border-t border-border-subtle" />

            <!-- All Models -->
            <div class="px-2 pb-2">
              <p class="sticky top-0 z-10 bg-surface-raised px-2 py-1 text-[10px] font-medium text-on-surface-raised-muted uppercase tracking-widest">
                <Layers class="w-3 h-3 inline-block mr-1 -mt-px" />All Models
              </p>

              <!-- Loading badge -->
              <div v-if="catalog.loadingCount > 0" class="flex items-center gap-1.5 px-2 py-1.5">
                <Loader2 class="w-3 h-3 animate-spin text-on-surface-raised-muted" />
                <span class="text-[10px] text-on-surface-raised-muted">
                  Loading {{ catalog.loadingCount }} provider{{ catalog.loadingCount > 1 ? 's' : '' }}…
                </span>
              </div>

              <!-- Model list (virtualized) -->
              <VirtualList v-if="allModels.length > 0" :items="allModels" :item-height="30">
                <template #default="{ item: m }: { item: ModelEntry }">
                  <ModelRow :model="m" :selected="isSelected(m)" @select="select(m)" />
                </template>
              </VirtualList>

              <div v-else-if="catalog.loadingCount === 0" class="py-6 text-center">
                <p class="text-[11px] text-on-surface-raised-muted">No providers configured</p>
                <p class="text-[10px] text-on-surface-raised-muted mt-0.5">Add one in Settings</p>
              </div>
            </div>
          </template>
        </div>
      </div>
    </PopoverTransition>
  </div>
</template>
