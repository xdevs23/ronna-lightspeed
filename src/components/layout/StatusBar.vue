<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useSettingsStore } from '@/stores/settings'
import { useChatStore } from '@/stores/chat'
import { computed } from 'vue'

const sessions = useSessionsStore()
const agents = useAgentsStore()
const settings = useSettingsStore()
const chat = useChatStore()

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
  <footer class="flex items-center justify-between h-7 px-4 border-t border-border-subtle shrink-0">
    <div class="flex items-center gap-1.5">
      <div class="h-1.5 w-1.5 rounded-full" :class="sessions.activeSession ? 'bg-success' : 'bg-on-surface-muted'" />
      <span class="text-[10px] font-mono text-on-surface-muted">
        {{ sessions.activeSession ? sessions.activeSession.state : 'disconnected' }}
      </span>
    </div>
    <div class="flex items-center gap-3 text-[10px] font-mono text-on-surface-muted">
      <span v-if="settings.mode === 'chat'">conv:{{ chat.activeConversationId ?? '–' }} parent:{{ chat.activeConversation?.parent_id ?? '–' }} ({{ chat.conversations.length }})</span>
      <span v-if="agentCount > 0">{{ activeCount }}/{{ agentCount }} agents active</span>
      <span>{{ sessions.sessionList.length }} session{{ sessions.sessionList.length === 1 ? '' : 's' }}</span>
    </div>
  </footer>
</template>
