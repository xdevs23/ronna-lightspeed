<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { computed } from 'vue'

const sessions = useSessionsStore()
const agents = useAgentsStore()

const agentCount = computed(() => {
  if (!sessions.activeSessionId) return 0
  return agents.agentsForSession(sessions.activeSessionId).length
})

const activeCount = computed(() => {
  if (!sessions.activeSessionId) return 0
  return agents.agentsForSession(sessions.activeSessionId).filter(a => a.state !== 'idle').length
})
</script>

<template>
  <footer class="flex items-center justify-between h-6 px-3 border-t border-zinc-200 dark:border-zinc-800 bg-zinc-100/50 dark:bg-zinc-900/50">
    <div class="flex items-center gap-3">
      <div class="flex items-center gap-1.5">
        <div class="h-1.5 w-1.5 rounded-full" :class="sessions.activeSession ? 'bg-emerald-500' : 'bg-zinc-400 dark:bg-zinc-600'" />
        <span class="text-[10px] font-mono text-zinc-500 dark:text-zinc-500">
          {{ sessions.activeSession ? sessions.activeSession.state : 'disconnected' }}
        </span>
      </div>
    </div>
    <div class="flex items-center gap-3 text-[10px] font-mono text-zinc-400 dark:text-zinc-600">
      <span v-if="agentCount > 0">{{ activeCount }}/{{ agentCount }} agents active</span>
      <span>{{ sessions.sessionList.length }} session{{ sessions.sessionList.length === 1 ? '' : 's' }}</span>
    </div>
  </footer>
</template>
