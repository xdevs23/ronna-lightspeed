<script setup lang="ts">
import { ref, computed } from 'vue'
import { ChevronRight, Check, AlertCircle, RotateCcw, Terminal } from 'lucide-vue-next'

const props = defineProps<{
  content: string
  error?: string
  toolCallId?: string
  toolName?: string
  following?: boolean
}>()

const emit = defineEmits<{
  (e: 'retry'): void
}>()

const expanded = ref(false)

function toggle() {
  expanded.value = !expanded.value
}

function handleRetry(e: Event) {
  e.stopPropagation()
  emit('retry')
}

const parsedContent = computed(() => {
  if (props.error) return props.error
  try {
    const parsed = JSON.parse(props.content)
    if (typeof parsed === 'string') return parsed
    return JSON.stringify(parsed, null, 2)
  } catch {
    return props.content
  }
})

const displayName = computed(() => {
  if (props.toolName) return props.toolName.replace(/_/g, ' ')
  return 'output'
})
</script>

<template>
  <div
    class="tool-result-block ring-1 overflow-hidden"
    :class="[
      error ? 'ring-error-subtle bg-error-subtle/30' : 'ring-border-subtle',
      following ? 'rounded-t-none rounded-b-xl' : 'rounded-xl'
    ]"
  >
    <button
      @click="toggle"
      class="flex items-center gap-2 w-full px-3 py-2 cursor-pointer select-none group/header"
    >
      <ChevronRight
        class="w-3 h-3 text-on-bg-muted transition-transform duration-200 shrink-0"
        :class="{ 'rotate-90': expanded }"
      />

      <component
        :is="error ? AlertCircle : Check"
        class="w-3.5 h-3.5 shrink-0"
        :class="error ? 'text-error' : 'text-success'"
      />

      <span class="text-[11px] font-medium tracking-wide uppercase text-on-bg-muted group-hover/header:text-on-bg-secondary transition-colors duration-150">
        {{ displayName }}
      </span>

      <button
        v-if="error && toolCallId"
        @click="handleRetry"
        class="ml-auto flex items-center gap-1 px-2 py-0.5 rounded text-[10px] font-medium text-error hover:bg-error/10 transition-colors duration-150"
      >
        <RotateCcw class="w-3 h-3" />
        Retry
      </button>
    </button>

    <div
      class="grid transition-[grid-template-rows] duration-200 ease-out"
      :class="expanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div class="overflow-hidden">
        <div class="px-3 pb-3">
          <pre class="text-[12px] leading-relaxed font-mono text-on-bg-secondary bg-surface rounded-lg px-3 py-2.5 overflow-x-auto whitespace-pre-wrap break-words">{{ parsedContent }}</pre>
        </div>
      </div>
    </div>
  </div>
</template>
