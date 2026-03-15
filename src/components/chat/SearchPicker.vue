<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import type { SearchProviderEntry } from '@/lib/types'
import { listSearchProviders } from '@/lib/tauri'
import { useDismiss } from '@/composables/useDismiss'
import { Globe, ChevronDown, Check, Lock } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'

const props = defineProps<{
  selected?: string | null
  locked?: boolean
}>()

const emit = defineEmits<{
  select: [key: string | null]
}>()

const open = ref(false)
const triggerEl = ref<HTMLElement>()
const popoverEl = ref<HTMLElement>()

const providers = ref<SearchProviderEntry[]>([])

const selectedProvider = computed(() =>
  providers.value.find((p) => p.key === props.selected) ?? null,
)

const triggerLabel = computed(() => {
  if (!selectedProvider.value) return 'No search'
  return selectedProvider.value.display_name
})

async function load() {
  providers.value = await listSearchProviders()
}

function toggle() {
  if (props.locked) return
  open.value = !open.value
  if (open.value) load()
}

function select(key: string | null) {
  emit('select', key)
  open.value = false
}

useDismiss([triggerEl, popoverEl], () => {
  open.value = false
})

onMounted(load)
</script>

<template>
  <div class="relative">
    <button
      ref="triggerEl"
      @click="toggle"
      class="flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl transition-all duration-150 group"
      :class="[
        locked
          ? 'cursor-default'
          : open
            ? 'bg-surface-hover ring-1 ring-border cursor-pointer'
            : 'hover:bg-surface-hover cursor-pointer',
      ]"
    >
      <Globe
        class="w-3 h-3 shrink-0 transition-colors duration-150"
        :class="selectedProvider && !locked ? 'text-ronna-600' : 'text-text-muted'"
      />
      <span class="text-[12px] font-medium text-text-primary truncate max-w-[10rem]">
        {{ triggerLabel }}
      </span>
      <Lock v-if="locked && !open" class="w-2.5 h-2.5 text-text-muted/50 shrink-0" />
      <ChevronDown
        v-else
        class="w-3 h-3 text-text-muted transition-transform duration-200 shrink-0"
        :class="open && 'rotate-180'"
      />
    </button>

    <PopoverTransition>
      <div
        v-if="open"
        ref="popoverEl"
        class="absolute bottom-full left-0 mb-2 w-64 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border z-50 overflow-hidden"
      >
        <div class="p-1.5 space-y-0.5">
          <!-- None option -->
          <ActionButton
            @click="select(null)"
            class="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-left transition-all duration-100"
            :class="!selected
              ? 'bg-ronna-500/8 text-text-primary'
              : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'"
          >
            <Globe class="w-3.5 h-3.5 text-text-muted shrink-0" />
            <span class="text-[12px] font-medium flex-1">No search</span>
            <Check
              v-if="!selected"
              class="w-3 h-3 text-ronna-600 shrink-0"
            />
          </ActionButton>

          <!-- Divider -->
          <div v-if="providers.length > 0" class="mx-2 my-1 border-t border-border-subtle" />

          <!-- Provider list -->
          <ActionButton
            v-for="p in providers"
            :key="p.key"
            @click="select(p.key)"
            class="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-left transition-all duration-100"
            :class="selected === p.key
              ? 'bg-ronna-500/8 text-text-primary'
              : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'"
          >
            <Globe
              class="w-3.5 h-3.5 shrink-0"
              :class="selected === p.key ? 'text-ronna-600' : 'text-text-muted'"
            />
            <div class="flex-1 min-w-0">
              <p class="text-[12px] font-medium truncate">{{ p.display_name }}</p>
              <p class="text-[10px] text-text-muted truncate">{{ p.provider_type }}</p>
            </div>
            <Check
              v-if="selected === p.key"
              class="w-3 h-3 text-ronna-600 shrink-0"
            />
          </ActionButton>

          <!-- Empty state -->
          <div v-if="providers.length === 0" class="py-3 text-center">
            <p class="text-[11px] text-text-muted">No providers configured</p>
            <p class="text-[10px] text-text-muted mt-0.5">Add one in Settings → Search</p>
          </div>
        </div>
      </div>
    </PopoverTransition>
  </div>
</template>
