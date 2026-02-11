<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useSettingsStore } from '@/stores/settings'
import { computed } from 'vue'
import { Zap, Sun, Moon, Monitor } from 'lucide-vue-next'
import WindowControls from './WindowControls.vue'

const sessions = useSessionsStore()
const agents = useAgentsStore()
const settings = useSettingsStore()

const activeAgents = computed(() => {
  if (!sessions.activeSessionId) return []
  return agents.agentsForSession(sessions.activeSessionId)
})

const themeIcon = computed(() => {
  if (settings.theme === 'dark') return 'moon'
  if (settings.theme === 'light') return 'sun'
  return 'system'
})
</script>

<template>
  <header data-tauri-drag-region class="flex items-center justify-between h-13 px-5 border-b border-border-subtle shrink-0">
    <div class="flex items-center gap-3">
      <template v-if="sessions.activeSession">
        <div class="flex items-center gap-2 px-3 py-1.5 rounded-lg bg-bg/50">
          <Zap class="w-3 h-3 text-text-muted" />
          <span class="text-xs font-mono font-medium text-text-secondary">{{ sessions.activeSession.branch }}</span>
        </div>
        <div class="flex items-center gap-1.5">
          <div
            v-for="agent in activeAgents"
            :key="agent.id"
            class="h-2 w-2 rounded-full"
            :class="[
              agent.state === 'idle' ? 'bg-text-muted' :
              agent.state === 'waiting_for_llm' ? 'bg-amber-400 animate-pulse' :
              agent.state === 'executing_action' ? 'bg-emerald-400 animate-pulse' :
              'bg-ronna-500 animate-pulse'
            ]"
            :title="`${agent.id}: ${agent.state}`"
          />
        </div>
      </template>
      <span v-else class="text-sm text-text-muted pointer-events-none">No active session</span>
    </div>

    <div class="flex items-center gap-2">
      <button
        @click="settings.cycleTheme()"
        class="flex items-center justify-center w-8 h-8 rounded-lg text-text-muted hover:text-text-secondary hover:bg-bg/50 transition-colors duration-150"
        :title="`Theme: ${settings.theme}`"
      >
        <Sun v-if="themeIcon === 'sun'" class="w-4 h-4" :stroke-width="1.5" />
        <Moon v-else-if="themeIcon === 'moon'" class="w-4 h-4" :stroke-width="1.5" />
        <Monitor v-else class="w-4 h-4" :stroke-width="1.5" />
      </button>
      <div class="w-px h-4 bg-border-subtle" />
      <WindowControls />
    </div>
  </header>
</template>
