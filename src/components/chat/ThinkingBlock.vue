<script setup lang="ts">
import { ref, watch } from 'vue'
import { ChevronRight } from 'lucide-vue-next'
import { renderMarkdown } from '@/lib/markdown'

const props = defineProps<{
  content: string
  title?: string | null
  done: boolean
}>()

const expanded = ref(!props.done)
const hovered = ref(false)
// Track whether the user manually toggled — if so, auto-collapse is suppressed.
const userToggled = ref(props.done)

function toggle() {
  expanded.value = !expanded.value
  userToggled.value = true
}

watch(() => props.done, (isDone) => {
  if (isDone && !userToggled.value && !hovered.value) {
    expanded.value = false
  }
})

watch(hovered, (isHovered) => {
  if (!isHovered && props.done && !userToggled.value) {
    expanded.value = false
  }
})
</script>

<template>
  <div
    class="thinking-block"
    @mouseenter="hovered = true"
    @mouseleave="hovered = false"
  >
    <button
      @click="toggle"
      class="flex items-center gap-1.5 py-1 cursor-pointer select-none group/toggle"
    >
      <ChevronRight
        class="w-3 h-3 text-ronna-400 transition-transform duration-200"
        :class="{ 'rotate-90': expanded }"
      />
      <span class="text-[11px] font-medium tracking-wide uppercase text-ronna-400 group-hover/toggle:text-ronna-500 transition-colors duration-150">
        {{ title ?? 'Thinking' }}
      </span>
      <span
        v-if="!done"
        class="thinking-pulse w-1.5 h-1.5 rounded-full bg-ronna-400"
      />
    </button>

    <div
      class="thinking-content grid transition-[grid-template-rows] duration-200 ease-out"
      :class="expanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div class="overflow-hidden">
        <div
          class="pl-[18px] border-l-2 border-ronna-400/20 ml-[5px] mt-0.5 mb-1"
        >
          <div
            class="prose text-[13px] leading-relaxed text-text-secondary opacity-75"
            v-html="renderMarkdown(content)"
          />
        </div>
      </div>
    </div>
  </div>
</template>

<style>
.thinking-pulse {
  animation: thinking-pulse 1.8s ease-in-out infinite;
}

@keyframes thinking-pulse {
  0%, 100% { opacity: 0.3; transform: scale(0.8); }
  50% { opacity: 1; transform: scale(1); }
}
</style>
