<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import { ChevronRight, Check, Terminal, Play, AlertCircle, RotateCcw } from 'lucide-vue-next'

const props = defineProps<{
  name: string
  input: string
  result?: string
  error?: string
  collapsed: boolean
}>()

const emit = defineEmits<{
  (e: 'retry'): void
}>()

const running = computed(() => !props.result && !props.error)
const failed = computed(() => !!props.error)
const userExpanded = ref(!props.collapsed)
const inputExpanded = ref(true)

// Auto-collapse input when result arrives
watch(() => props.result, (val) => {
  if (val) inputExpanded.value = false
})

// Auto-collapse the whole block when collapsed prop goes true
watch(() => props.collapsed, (val) => {
  if (val) userExpanded.value = false
})

function toggleBlock() {
  userExpanded.value = !userExpanded.value
}

function toggleInput(e: Event) {
  e.stopPropagation()
  inputExpanded.value = !inputExpanded.value
}

function handleRetry(e: Event) {
  e.stopPropagation()
  emit('retry')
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
    class="tool-call-block rounded-xl ring-1 overflow-hidden"
    :class="failed ? 'ring-danger-subtle bg-danger-subtle/30' : 'ring-border-subtle'"
  >
    <!-- Header -->
    <button
      @click="toggleBlock"
      class="flex items-center gap-2 w-full px-3 py-2 cursor-pointer select-none group/header"
    >
      <ChevronRight
        class="w-3 h-3 text-text-muted transition-transform duration-200 shrink-0"
        :class="{ 'rotate-90': userExpanded }"
      />

      <component
        :is="failed ? AlertCircle : (running ? Play : Terminal)"
        class="w-3.5 h-3.5 shrink-0"
        :class="failed ? 'text-danger' : (running ? 'text-ronna-400' : 'text-text-muted')"
      />

      <span class="text-[11px] font-medium tracking-wide uppercase text-text-muted group-hover/header:text-text-secondary transition-colors duration-150">
        {{ displayName }}
      </span>

      <span
        v-if="running"
        class="tool-pulse w-1.5 h-1.5 rounded-full bg-ronna-400 shrink-0"
      />
      <Check
        v-else-if="!failed"
        class="w-3 h-3 text-success shrink-0"
      />

      <!-- Retry button for failed tool calls -->
      <button
        v-if="failed"
        @click="handleRetry"
        class="ml-auto flex items-center gap-1 px-2 py-0.5 rounded text-[10px] font-medium text-danger hover:bg-danger/10 transition-colors duration-150"
      >
        <RotateCcw class="w-3 h-3" />
        Retry
      </button>
    </button>

    <!-- Body -->
    <div
      class="grid transition-[grid-template-rows] duration-200 ease-out"
      :class="userExpanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div class="overflow-hidden">
        <div class="px-3 pb-3 space-y-2">
          <!-- Input section -->
          <div v-if="codeInput || rawInput">
            <!-- Collapsible input header (only when result/error exists) -->
            <button
              v-if="result || error"
              @click="toggleInput"
              class="flex items-center gap-1.5 mb-1 cursor-pointer select-none group/input"
            >
              <ChevronRight
                class="w-2.5 h-2.5 text-text-muted transition-transform duration-200"
                :class="{ 'rotate-90': inputExpanded }"
              />
              <span class="text-[10px] font-medium tracking-wide uppercase text-text-muted group-hover/input:text-text-secondary transition-colors duration-150">
                Input
              </span>
            </button>

            <div
              class="grid transition-[grid-template-rows] duration-200 ease-out"
              :class="inputExpanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
            >
              <div class="overflow-hidden">
                <pre class="text-[12px] leading-relaxed font-mono text-text-secondary bg-bg rounded-lg px-3 py-2.5 overflow-x-auto whitespace-pre-wrap break-words">{{ codeInput ?? rawInput }}</pre>
              </div>
            </div>
          </div>

          <!-- Error section -->
          <div v-if="error">
            <span class="text-[10px] font-medium tracking-wide uppercase text-danger mb-1 block">
              Error
            </span>
            <pre class="text-[12px] leading-relaxed font-mono text-danger bg-danger/10 rounded-lg px-3 py-2.5 overflow-x-auto whitespace-pre-wrap break-words">{{ error }}</pre>
          </div>

          <!-- Result section -->
          <div v-if="result">
            <span class="text-[10px] font-medium tracking-wide uppercase text-text-muted mb-1 block">
              Result
            </span>
            <pre class="text-[12px] leading-relaxed font-mono text-text-secondary bg-bg rounded-lg px-3 py-2.5 overflow-x-auto whitespace-pre-wrap break-words">{{ result }}</pre>
          </div>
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
