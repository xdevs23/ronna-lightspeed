<script setup lang="ts">
import { ref, computed } from 'vue'
import { useDismiss } from '@/composables/useDismiss'
import { Brain, ChevronDown, Check, Lock } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'

/** One selectable reasoning effort level, as reported by a provider module. */
export interface ReasoningLevel {
  /** Stable key persisted on the conversation (e.g. "off", "low", "max"). */
  key: string
  /** Human label shown in the trigger and menu (e.g. "High", "Auto"). */
  label: string
  /** Optional one-line hint shown under the label in the menu. */
  hint?: string
}

const props = defineProps<{
  /** Levels this model/provider supports. Empty = model has no reasoning control. */
  levels: ReasoningLevel[]
  /** Currently selected level key, or null to defer to the provider default. */
  selected?: string | null
  locked?: boolean
}>()

const emit = defineEmits<{
  select: [key: string | null]
}>()

const open = ref(false)
const triggerEl = ref<HTMLElement>()
const popoverEl = ref<HTMLElement>()

const selectedLevel = computed(() =>
  props.levels.find((l) => l.key === props.selected) ?? null,
)

const triggerLabel = computed(() => selectedLevel.value?.label ?? 'Default')

function toggle() {
  if (props.locked) return
  open.value = !open.value
}

function select(key: string | null) {
  emit('select', key)
  open.value = false
}

useDismiss([triggerEl, popoverEl], () => {
  open.value = false
})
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
      <Brain
        class="w-3 h-3 shrink-0 transition-colors duration-150"
        :class="selectedLevel && !locked ? 'text-accent' : 'text-on-surface-raised-muted'"
      />
      <span class="text-[12px] font-medium text-on-surface-raised truncate max-w-[8rem]">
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
        class="absolute bottom-full left-0 mb-2 w-56 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border z-50 overflow-hidden"
      >
        <div class="p-1.5 space-y-0.5">
          <!-- Default: defer to the provider's own reasoning behavior -->
          <ActionButton
            @click="select(null)"
            class="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-left transition-all duration-100"
            :class="!selected
              ? 'bg-accent/8 text-on-surface-raised'
              : 'text-on-surface-raised-secondary hover:bg-hover-on-surface hover:text-on-surface-raised'"
          >
            <Brain class="w-3.5 h-3.5 text-on-surface-raised-muted shrink-0" />
            <div class="flex-1 min-w-0">
              <p class="text-[12px] font-medium">Default</p>
              <p class="text-[10px] text-on-surface-raised-muted truncate">Provider's own setting</p>
            </div>
            <Check v-if="!selected" class="w-3 h-3 text-accent shrink-0" />
          </ActionButton>

          <div v-if="levels.length > 0" class="mx-2 my-1 border-t border-border-subtle" />

          <!-- Model/provider-reported levels -->
          <ActionButton
            v-for="level in levels"
            :key="level.key"
            @click="select(level.key)"
            class="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-left transition-all duration-100"
            :class="selected === level.key
              ? 'bg-accent/8 text-on-surface-raised'
              : 'text-on-surface-raised-secondary hover:bg-hover-on-surface hover:text-on-surface-raised'"
          >
            <Brain
              class="w-3.5 h-3.5 shrink-0"
              :class="selected === level.key ? 'text-accent' : 'text-on-surface-raised-muted'"
            />
            <div class="flex-1 min-w-0">
              <p class="text-[12px] font-medium truncate">{{ level.label }}</p>
              <p v-if="level.hint" class="text-[10px] text-on-surface-raised-muted truncate">{{ level.hint }}</p>
            </div>
            <Check v-if="selected === level.key" class="w-3 h-3 text-accent shrink-0" />
          </ActionButton>

          <!-- This model exposes no reasoning control -->
          <div v-if="levels.length === 0" class="py-3 text-center">
            <p class="text-[11px] text-on-surface-raised-muted">No reasoning options</p>
            <p class="text-[10px] text-on-surface-raised-muted mt-0.5">This model has none to configure</p>
          </div>
        </div>
      </div>
    </PopoverTransition>
  </div>
</template>
