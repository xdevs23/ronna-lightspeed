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
  <div class="flex h-full">
    <!-- Empty state -->
    <div v-if="!sessions.activeSession" class="flex-1 flex items-center justify-center">
      <div class="text-center max-w-sm">
        <div class="flex justify-center mb-8">
          <div class="relative">
            <div class="h-20 w-20 rounded-3xl bg-bg flex items-center justify-center">
              <div class="h-3.5 w-3.5 rounded-full bg-ronna-500 animate-pulse" />
            </div>
            <div class="absolute -top-1 -right-1 h-3.5 w-3.5 rounded-full bg-ronna-400/20 animate-ping" />
          </div>
        </div>
        <h2 class="text-xl font-semibold text-text-primary tracking-tight">Ronna Lightspeed</h2>
        <p class="mt-3 text-sm text-text-muted leading-relaxed">
          Multi-agent coding orchestration.<br />
          Create a session to get started.
        </p>
      </div>
    </div>

    <!-- Active session -->
    <template v-else>
      <div class="w-56 shrink-0 overflow-y-auto border-r border-border-subtle">
        <p class="px-4 py-3 text-[11px] font-medium text-text-muted uppercase tracking-wider">Agents</p>
        <div v-if="sessionAgents.length === 0" class="px-4 py-6 text-sm text-text-muted">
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
  </div>
</template>
