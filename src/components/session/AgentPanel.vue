<script setup lang="ts">
import type { AgentInfo } from '@/stores/agents'

const props = defineProps<{
  agent: AgentInfo
  streamText: string
}>()

const stateColors: Record<string, string> = {
  idle: 'bg-zinc-400 dark:bg-zinc-600',
  processing: 'bg-ronna-500 animate-pulse',
  waiting_for_llm: 'bg-amber-400 animate-pulse',
  executing_action: 'bg-emerald-400 animate-pulse',
  shutting_down: 'bg-red-400',
}

const stateLabels: Record<string, string> = {
  idle: 'Idle',
  processing: 'Thinking',
  waiting_for_llm: 'Calling LLM',
  executing_action: 'Running tool',
  shutting_down: 'Stopping',
}
</script>

<template>
  <div class="px-3 py-2.5 border-b border-zinc-100 dark:border-zinc-800/50">
    <div class="flex items-center gap-2">
      <div class="h-1.5 w-1.5 rounded-full shrink-0" :class="stateColors[agent.state] ?? 'bg-zinc-400'" />
      <span class="text-xs font-medium text-zinc-700 dark:text-zinc-300 truncate">{{ agent.id }}</span>
    </div>
    <div class="mt-1 flex items-center gap-1.5">
      <span class="text-[10px] text-zinc-400 dark:text-zinc-600">{{ agent.role }}</span>
      <span class="text-[10px] text-zinc-300 dark:text-zinc-700">&middot;</span>
      <span class="text-[10px] font-mono" :class="agent.state === 'idle' ? 'text-zinc-400 dark:text-zinc-600' : 'text-ronna-500'">
        {{ stateLabels[agent.state] ?? agent.state }}
      </span>
    </div>
    <div v-if="streamText" class="mt-1.5 text-[10px] text-zinc-500 dark:text-zinc-400 font-mono leading-tight line-clamp-2 break-all">
      {{ streamText.slice(-80) }}
    </div>
  </div>
</template>
