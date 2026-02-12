<script setup lang="ts">
import type { AgentInfo } from '@/stores/agents'
import { STATE_COLORS, STATE_LABELS } from '@/lib/agentState'

const props = defineProps<{
  agent: AgentInfo
  streamText: string
}>()
</script>

<template>
  <div class="mx-3 mb-2 px-3 py-3 rounded-xl hover:bg-bg/50 transition-colors duration-150">
    <div class="flex items-center gap-2.5">
      <div class="h-2 w-2 rounded-full shrink-0" :class="STATE_COLORS[agent.state] ?? 'bg-text-muted'" />
      <span class="text-sm font-medium text-text-primary truncate">{{ agent.id }}</span>
    </div>
    <div class="mt-1.5 flex items-center gap-2 pl-[18px]">
      <span class="text-xs text-text-muted">{{ agent.role }}</span>
      <span class="text-xs text-border">&middot;</span>
      <span class="text-xs font-mono" :class="agent.state === 'idle' ? 'text-text-muted' : 'text-ronna-500'">
        {{ STATE_LABELS[agent.state] ?? agent.state }}
      </span>
    </div>
    <div v-if="streamText" class="mt-2 ml-[18px] text-[11px] text-text-secondary font-mono leading-relaxed line-clamp-2 break-all select-text">
      {{ streamText.slice(-80) }}
    </div>
  </div>
</template>
