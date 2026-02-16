<script setup lang="ts">
import { computed } from 'vue'
import type { SelectionRect } from '@/composables/useTextSelection'
import { Quote } from 'lucide-vue-next'

const props = defineProps<{
  selection: SelectionRect | null
}>()

const emit = defineEmits<{
  quote: [text: string]
}>()

const style = computed(() => {
  if (!props.selection) return {}
  return {
    left: `${props.selection.x}px`,
    top: `${props.selection.y - 8}px`,
    transform: 'translate(-50%, -100%)',
  }
})

function onTrigger(event: MouseEvent) {
  event.preventDefault()
  if (props.selection) emit('quote', props.selection.text)
}
</script>

<template>
  <Teleport to="body">
    <Transition
      enter-active-class="transition duration-100 ease-out"
      enter-from-class="opacity-0 scale-90"
      enter-to-class="opacity-100 scale-100"
      leave-active-class="transition duration-75 ease-in"
      leave-from-class="opacity-100 scale-100"
      leave-to-class="opacity-0 scale-90"
    >
      <button
        v-if="selection"
        :style="style"
        data-selection-popover
        @mousedown="onTrigger"
        class="fixed z-50 flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-surface-raised ring-1 ring-border shadow-lg text-text-secondary hover:text-text-primary transition-colors duration-100 cursor-pointer"
      >
        <Quote class="w-3.5 h-3.5" />
        <span class="text-xs font-medium">Quote</span>
      </button>
    </Transition>
  </Teleport>
</template>
