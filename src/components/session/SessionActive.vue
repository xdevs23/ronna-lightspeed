<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { computed } from 'vue'
import AgentPanel from './AgentPanel.vue'
import MessageThread from './MessageThread.vue'

const sessions = useSessionsStore()
const agents = useAgentsStore()

const sessionAgents = computed(() => {
  if (!sessions.activeSessionId) return []
  return agents.agentsForSession(sessions.activeSessionId)
})

const sessionActivity = computed(() => {
  if (!sessions.activeSessionId) return []
  return agents.activityForSession(sessions.activeSessionId)
})
</script>

<template>
  <div class="w-56 shrink-0 overflow-y-auto border-r border-border-subtle">
    <p class="px-4 py-3 text-[11px] font-medium text-on-bg-muted uppercase tracking-wider">Agents</p>
    <div v-if="sessionAgents.length === 0" class="px-4 py-6 text-sm text-on-bg-muted">
      Waiting for agents...
    </div>
    <AgentPanel
      v-for="agent in sessionAgents"
      :key="agent.id"
      :agent="agent"
      :stream-text="agents.currentStreamText(agent.id)"
    />
  </div>

  <div class="flex-1 flex flex-col min-w-0">
    <MessageThread :activity="sessionActivity" />
  </div>
</template>
