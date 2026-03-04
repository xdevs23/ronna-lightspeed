<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import { ChevronRight, Play, Terminal } from 'lucide-vue-next'

const props = defineProps<{
  name: string
  input: string
  running?: boolean
  collapsed: boolean
  hasResult?: boolean
}>()

const userExpanded = ref(!props.collapsed)

watch(() => props.collapsed, (val) => {
  if (val) userExpanded.value = false
})

function toggleBlock() {
  userExpanded.value = !userExpanded.value
}

const displayName = computed(() =>
  props.name.replace(/_/g, ' '),
)

const codeInput = computed(() => {
  try {
    const parsed = JSON.parse(props.input)
    return parsed.code ?? null
  } catch {
    return null
  }
})

const rawInput = computed(() => {
  if (codeInput.value) return null
  try {
    return JSON.stringify(JSON.parse(props.input), null, 2)
  } catch {
    return props.input
  }
})
</script>

<template>
  <div 
    class="tool-call-block ring-1 overflow-hidden"
    :class="[
      running ? 'ring-ronna-200 bg-ronna-50/50' : 'ring-border-subtle',
      hasResult ? 'rounded-t-xl rounded-b-none' : 'rounded-xl'
    ]"
  >
    <button
      @click="toggleBlock"
      class="flex items-center gap-2 w-full px-3 py-2 cursor-pointer select-none group/header"
    >
      <ChevronRight
        class="w-3 h-3 text-text-muted transition-transform duration-200 shrink-0"
        :class="{ 'rotate-90': userExpanded }"
      />

      <component
        :is="running ? Play : Terminal"
        class="w-3.5 h-3.5 shrink-0"
        :class="running ? 'text-ronna-400' : 'text-text-muted'"
      />

      <span class="text-[11px] font-medium tracking-wide uppercase text-text-muted group-hover/header:text-text-secondary transition-colors duration-150">
        {{ displayName }}
      </span>

      <span
        v-if="running"
        class="tool-pulse w-1.5 h-1.5 rounded-full bg-ronna-400 shrink-0"
      />
    </button>

    <div
      class="grid transition-[grid-template-rows] duration-200 ease-out"
      :class="userExpanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div class="overflow-hidden">
        <div class="px-3 pb-3">
          <pre v-if="codeInput || rawInput" class="text-[12px] leading-relaxed font-mono text-text-secondary bg-bg rounded-lg px-3 py-2.5 overflow-x-auto whitespace-pre-wrap break-words">{{ codeInput ?? rawInput }}</pre>
        </div>
      </div>
    </div>
  </div>
</template>

<style>
.tool-pulse {
  animation: tool-pulse 1.8s ease-in-out infinite;
}

@keyframes tool-pulse {
  0%, 100% { opacity: 0.3; transform: scale(0.8); }
  50% { opacity: 1; transform: scale(1); }
}
</style>
