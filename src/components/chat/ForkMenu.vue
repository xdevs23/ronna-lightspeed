<script setup lang="ts">
import { ref, onMounted, onBeforeUnmount } from 'vue'
import { Copy, RefreshCw, Plus, ChevronLeft } from 'lucide-vue-next'
import type { ModelProvider, ForkOpts } from '@/lib/types'
import ModelPicker from './ModelPicker.vue'
import ActionButton from '@/components/shared/ActionButton.vue'

const props = defineProps<{
  open: boolean
  providers: ModelProvider[]
  currentProviderId: string
  currentModel: string
}>()

const emit = defineEmits<{
  close: []
  duplicate: [opts: ForkOpts]
  switchModel: [providerId: string, model: string, opts: ForkOpts]
  newThread: [opts: ForkOpts]
}>()

const showModelPicker = ref(false)
const pickerProviderId = ref(props.currentProviderId)
const pickerModel = ref(props.currentModel)
const menuEl = ref<HTMLElement>()
const shiftHeld = ref(false)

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

function onModelConfirm() {
  emit('switchModel', pickerProviderId.value, pickerModel.value, forkOpts())
  showModelPicker.value = false
  emit('close')
}

function onClickOutside(e: MouseEvent) {
  if (menuEl.value && !menuEl.value.contains(e.target as Node)) {
    showModelPicker.value = false
    emit('close')
  }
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

function trackShift(e: KeyboardEvent) {
  if (e.key === 'Shift') shiftHeld.value = true
}

function releaseShift(e: KeyboardEvent) {
  if (e.key === 'Shift') shiftHeld.value = false
}

onMounted(() => {
  document.addEventListener('mousedown', onClickOutside)
  document.addEventListener('keydown', onEscape)
  window.addEventListener('keydown', trackShift)
  window.addEventListener('keyup', releaseShift)
})

onBeforeUnmount(() => {
  document.removeEventListener('mousedown', onClickOutside)
  document.removeEventListener('keydown', onEscape)
  window.removeEventListener('keydown', trackShift)
  window.removeEventListener('keyup', releaseShift)
})
</script>

<template>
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
      ref="menuEl"
      class="absolute right-0 top-full mt-1 z-50 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden"
      :class="showModelPicker ? 'w-80' : 'w-64'"
    >
      <!-- Main menu -->
      <div v-if="!showModelPicker" class="p-1.5 space-y-0.5">
        <ActionButton
          @click="onDuplicate"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-surface-hover transition-colors duration-150"
        >
          <Copy class="w-4 h-4 shrink-0 text-text-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-text-primary">Duplicate thread</span>
            <span class="block text-[10px] text-text-muted">Continue from this point</span>
          </div>
        </ActionButton>

        <ActionButton
          @click="onSelectModel"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-surface-hover transition-colors duration-150"
        >
          <RefreshCw class="w-4 h-4 shrink-0 text-text-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-text-primary">Switch model</span>
            <span class="block text-[10px] text-text-muted">Try a different model</span>
          </div>
        </ActionButton>

        <ActionButton
          @click="onNewThread"
          class="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left hover:bg-surface-hover transition-colors duration-150"
        >
          <Plus class="w-4 h-4 shrink-0 text-text-muted" />
          <div class="min-w-0">
            <span class="block text-[13px] font-medium text-text-primary">New thread</span>
            <span class="block text-[10px] text-text-muted">Start fresh with this message</span>
          </div>
        </ActionButton>

        <div v-if="shiftHeld" class="px-3 pt-1">
          <span class="text-[10px] text-ronna-500 font-medium">Shift held — fork in background</span>
        </div>
      </div>

      <!-- Model picker sub-view -->
      <div v-else class="p-2">
        <div class="flex items-center gap-2 mb-2">
          <ActionButton
            @click="showModelPicker = false"
            class="w-6 h-6 rounded-lg flex items-center justify-center text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
          >
            <ChevronLeft class="w-3.5 h-3.5" />
          </ActionButton>
          <span class="text-[12px] font-medium text-text-secondary">Pick model</span>
        </div>

        <ModelPicker
          :providers="providers"
          :provider-id="pickerProviderId"
          :model="pickerModel"
          @update:provider-id="pickerProviderId = $event"
          @update:model="(m) => { pickerModel = m; onModelConfirm() }"
        />
      </div>
    </div>
  </Transition>
</template>
