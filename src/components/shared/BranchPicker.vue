<script setup lang="ts">
import { ref } from 'vue'

const props = defineProps<{
  modelValue: string
  branches: string[]
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()

const open = ref(false)

function select(branch: string) {
  emit('update:modelValue', branch)
  open.value = false
}
</script>

<template>
  <div class="relative">
    <button
      @click="open = !open"
      class="flex items-center gap-1.5 px-2.5 py-1.5 rounded-md border border-zinc-200 dark:border-zinc-800 bg-zinc-50 dark:bg-zinc-900 text-xs font-mono font-medium text-zinc-700 dark:text-zinc-300 hover:border-zinc-300 dark:hover:border-zinc-700 transition-colors"
    >
      <svg class="w-3 h-3 text-zinc-400" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
        <path stroke-linecap="round" stroke-linejoin="round" d="M13 10V3L4 14h7v7l9-11h-7z" />
      </svg>
      {{ props.modelValue || 'Select branch' }}
      <svg class="w-3 h-3 text-zinc-400 ml-1" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
        <path stroke-linecap="round" stroke-linejoin="round" d="M19 9l-7 7-7-7" />
      </svg>
    </button>

    <div
      v-if="open"
      class="absolute top-full left-0 mt-1 w-48 max-h-48 overflow-y-auto rounded-lg border border-zinc-200 dark:border-zinc-800 bg-zinc-50 dark:bg-zinc-900 shadow-lg z-10"
    >
      <button
        v-for="branch in props.branches"
        :key="branch"
        @click="select(branch)"
        class="w-full px-3 py-1.5 text-left text-xs font-mono transition-colors"
        :class="[
          branch === props.modelValue
            ? 'bg-ronna-500/10 text-ronna-600 dark:text-ronna-400'
            : 'text-zinc-600 dark:text-zinc-400 hover:bg-zinc-200/60 dark:hover:bg-zinc-800/60'
        ]"
      >
        {{ branch }}
      </button>
      <div v-if="props.branches.length === 0" class="px-3 py-3 text-xs text-zinc-400 dark:text-zinc-600 text-center">
        No branches found
      </div>
    </div>
  </div>
</template>
