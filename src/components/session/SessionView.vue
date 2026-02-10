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
        <div class="flex justify-center mb-6">
          <div class="relative">
            <div class="h-16 w-16 rounded-2xl bg-ronna-500/10 dark:bg-ronna-500/10 flex items-center justify-center">
              <div class="h-3 w-3 rounded-full bg-ronna-500 animate-pulse" />
            </div>
            <div class="absolute -top-1 -right-1 h-3 w-3 rounded-full bg-ronna-400/30 animate-ping" />
          </div>
        </div>
        <h2 class="text-lg font-semibold text-zinc-800 dark:text-zinc-200 tracking-tight">Ronna Lightspeed</h2>
        <p class="mt-2 text-sm text-zinc-500 dark:text-zinc-500 leading-relaxed">
          Multi-agent coding orchestration.<br />
          Create a session to get started.
        </p>
      </div>
    </div>

    <!-- Active session -->
    <template v-else>
      <!-- Agent sidebar -->
      <div class="w-52 shrink-0 border-r border-zinc-200 dark:border-zinc-800 overflow-y-auto">
        <p class="px-3 py-2.5 text-[10px] font-semibold uppercase tracking-widest text-zinc-400 dark:text-zinc-600 border-b border-zinc-200 dark:border-zinc-800">
          Agents
        </p>
        <div v-if="sessionAgents.length === 0" class="p-3 text-xs text-zinc-400 dark:text-zinc-600">
          Waiting for agents...
        </div>
        <AgentPanel
          v-for="agent in sessionAgents"
          :key="agent.id"
          :agent="agent"
          :stream-text="agents.currentStreamText(agent.id)"
        />
      </div>

      <!-- Main content area -->
      <div class="flex-1 flex flex-col min-w-0">
        <MessageThread :activity="sessionActivity" />
      </div>
    </template>
  </div>
</template>
