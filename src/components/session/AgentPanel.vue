<script setup lang="ts">
import type { AgentInfo } from '@/stores/agents'

const props = defineProps<{
  agent: AgentInfo
  streamText: string
}>()

const stateColors: Record<string, string> = {
  idle: 'bg-text-muted',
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
  <div class="mx-3 mb-2 px-3 py-3 rounded-xl hover:bg-bg/50 transition-colors duration-150">
    <div class="flex items-center gap-2.5">
      <div class="h-2 w-2 rounded-full shrink-0" :class="stateColors[agent.state] ?? 'bg-text-muted'" />
      <span class="text-sm font-medium text-text-primary truncate">{{ agent.id }}</span>
    </div>
    <div class="mt-1.5 flex items-center gap-2 pl-[18px]">
      <span class="text-xs text-text-muted">{{ agent.role }}</span>
      <span class="text-xs text-border">&middot;</span>
      <span class="text-xs font-mono" :class="agent.state === 'idle' ? 'text-text-muted' : 'text-ronna-500'">
        {{ stateLabels[agent.state] ?? agent.state }}
      </span>
    </div>
    <div v-if="streamText" class="mt-2 ml-[18px] text-[11px] text-text-secondary font-mono leading-relaxed line-clamp-2 break-all select-text">
      {{ streamText.slice(-80) }}
    </div>
  </div>
</template>
