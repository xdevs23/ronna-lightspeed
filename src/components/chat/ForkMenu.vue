<script setup lang="ts">
import { ref, onMounted, onBeforeUnmount } from 'vue'
import { Copy, RefreshCw, Plus, ChevronLeft } from 'lucide-vue-next'
import type { ForkOpts, ModelEntry } from '@/lib/types'
import { useShiftKey } from '@/composables/useShiftKey'
import { useDismiss } from '@/composables/useDismiss'
import ModelPicker from './ModelPicker.vue'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'

const props = defineProps<{
  open: boolean
  currentModel?: ModelEntry | null
}>()

const emit = defineEmits<{
  close: []
  duplicate: [opts: ForkOpts]
  switchModel: [entry: ModelEntry, opts: ForkOpts]
  newThread: [opts: ForkOpts]
}>()

const showModelPicker = ref(false)
const menuEl = ref<HTMLElement>()
const shiftHeld = useShiftKey()

useDismiss(menuEl, () => { showModelPicker.value = false; emit('close') }, { escape: false })

function forkOpts(): ForkOpts {
  return { background: shiftHeld.value }
}

function onDuplicate() {
  emit('duplicate', forkOpts())
  emit('close')
}

function onNewThread() {
  emit('newThread', forkOpts())
  emit('close')
}

function onSelectModel() {
  showModelPicker.value = true
}

function onModelSelect(entry: ModelEntry) {
  emit('switchModel', entry, forkOpts())
  showModelPicker.value = false
  emit('close')
}

function onEscape(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    if (showModelPicker.value) {
      showModelPicker.value = false
    } else {
      emit('close')
    }
  }
}

onMounted(() => {
  document.addEventListener('keydown', onEscape)
})

onBeforeUnmount(() => {
  document.removeEventListener('keydown', onEscape)
})
</script>

<template>
  <PopoverTransition>
    <div
      v-if="open"
      ref="menuEl"
      class="absolute right-0 top-full mt-1 z-50 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden select-none"
      :class="showModelPicker ? 'w-96' : 'w-64'"
    >
      <!-- Main menu -->
      <div v-if="!showModelPicker" class="p-1.5 space-y-0.5">
        <ActionButton
          @click="onDuplicate"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-hover-on-surface transition-colors duration-150"
        >
          <Copy class="w-4 h-4 shrink-0 text-on-surface-raised-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-on-surface-raised">Duplicate thread</span>
            <span class="block text-[10px] text-on-surface-raised-muted">Continue from this point</span>
          </div>
        </ActionButton>

        <ActionButton
          @click="onSelectModel"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-hover-on-surface transition-colors duration-150"
        >
          <RefreshCw class="w-4 h-4 shrink-0 text-on-surface-raised-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-on-surface-raised">Switch model</span>
            <span class="block text-[10px] text-on-surface-raised-muted">Try a different model</span>
          </div>
        </ActionButton>

        <ActionButton
          @click="onNewThread"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-hover-on-surface transition-colors duration-150"
        >
          <Plus class="w-4 h-4 shrink-0 text-on-surface-raised-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-on-surface-raised">New thread</span>
            <span class="block text-[10px] text-on-surface-raised-muted">Start fresh with this message</span>
          </div>
        </ActionButton>

        <div v-if="shiftHeld" class="px-3 pt-1">
          <span class="text-[10px] text-accent font-medium">Shift held — fork in background</span>
        </div>
      </div>

      <!-- Model picker sub-view -->
      <div v-else class="flex flex-col">
        <div class="flex items-center gap-2 px-2 pt-2 pb-1">
          <ActionButton
            @click="showModelPicker = false"
            class="w-6 h-6 rounded-lg flex items-center justify-center text-on-surface-raised-muted hover:text-on-surface-raised-secondary hover:bg-hover-on-surface transition-all duration-150"
          >
            <ChevronLeft class="w-3.5 h-3.5" />
          </ActionButton>
          <span class="text-[12px] font-medium text-on-surface-raised-secondary">Switch model</span>
        </div>

        <div class="px-2 pb-1">
          <ModelPicker
            inline
            :selected="currentModel"
            @select="onModelSelect"
          />
        </div>
      </div>
    </div>
  </PopoverTransition>
</template>
