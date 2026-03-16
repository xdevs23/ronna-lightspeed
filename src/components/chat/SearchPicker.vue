<script setup lang="ts">
import { ref, computed, onMounted, watch } from 'vue'
import type { SearchProviderEntry } from '@/lib/types'
import { listSearchProviders } from '@/lib/tauri'
import { useChatStore } from '@/stores/chat'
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

const chat = useChatStore()
watch(() => chat.searchProvidersVersion, load)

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
            ? 'bg-hover-on-surface ring-1 ring-border cursor-pointer'
            : 'hover:bg-hover-on-surface cursor-pointer',
      ]"
    >
      <Globe
        class="w-3 h-3 shrink-0 transition-colors duration-150"
        :class="selectedProvider && !locked ? 'text-accent' : 'text-on-surface-raised-muted'"
      />
      <span class="text-[12px] font-medium text-on-surface-raised truncate max-w-[10rem]">
        {{ triggerLabel }}
      </span>
      <Lock v-if="locked && !open" class="w-2.5 h-2.5 text-on-surface-raised-muted/50 shrink-0" />
      <ChevronDown
        v-else
        class="w-3 h-3 text-on-surface-raised-muted transition-transform duration-200 shrink-0"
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
              ? 'bg-accent/8 text-on-surface-raised'
              : 'text-on-surface-raised-secondary hover:bg-hover-on-surface hover:text-on-surface-raised'"
          >
            <Globe class="w-3.5 h-3.5 text-on-surface-raised-muted shrink-0" />
            <span class="text-[12px] font-medium flex-1">No search</span>
            <Check
              v-if="!selected"
              class="w-3 h-3 text-accent shrink-0"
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
              ? 'bg-accent/8 text-on-surface-raised'
              : 'text-on-surface-raised-secondary hover:bg-hover-on-surface hover:text-on-surface-raised'"
          >
            <Globe
              class="w-3.5 h-3.5 shrink-0"
              :class="selected === p.key ? 'text-accent' : 'text-on-surface-raised-muted'"
            />
            <div class="flex-1 min-w-0">
              <p class="text-[12px] font-medium truncate">{{ p.display_name }}</p>
              <p class="text-[10px] text-on-surface-raised-muted truncate">{{ p.provider_type }}</p>
            </div>
            <Check
              v-if="selected === p.key"
              class="w-3 h-3 text-accent shrink-0"
            />
          </ActionButton>

          <!-- Empty state -->
          <div v-if="providers.length === 0" class="py-3 text-center">
            <p class="text-[11px] text-on-surface-raised-muted">No providers configured</p>
            <p class="text-[10px] text-on-surface-raised-muted mt-0.5">Add one in Settings → Search</p>
          </div>
        </div>
      </div>
    </PopoverTransition>
  </div>
</template>
