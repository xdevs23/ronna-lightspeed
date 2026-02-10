<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useSettingsStore } from '@/stores/settings'
import { computed } from 'vue'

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
  <header class="flex items-center border-b border-zinc-200 dark:border-zinc-800 bg-zinc-100/50 dark:bg-zinc-900/50 backdrop-blur-sm">
    <!-- Left section — Ronna branding, aligned with sidebar width -->
    <div class="flex items-center gap-2 w-56 shrink-0 px-4">
      <div class="h-2 w-2 rounded-full bg-ronna-500 animate-pulse" />
      <span class="text-sm font-semibold tracking-wide uppercase text-zinc-500 dark:text-zinc-400">Ronna</span>
    </div>

    <!-- Right section — session info + controls -->
    <div class="flex-1 flex items-center justify-between px-4 min-w-0 border-l border-zinc-200 dark:border-zinc-800">
      <div class="flex items-center gap-3">
        <template v-if="sessions.activeSession">
          <div class="flex items-center gap-1.5 px-2 py-1 rounded-md bg-zinc-200/50 dark:bg-zinc-800/50">
            <svg class="w-3 h-3 text-zinc-400" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
              <path stroke-linecap="round" stroke-linejoin="round" d="M13 10V3L4 14h7v7l9-11h-7z" />
            </svg>
            <span class="text-xs font-mono font-medium text-zinc-600 dark:text-zinc-300">{{ sessions.activeSession.branch }}</span>
          </div>
          <div class="flex items-center gap-1">
            <div
              v-for="agent in activeAgents"
              :key="agent.id"
              class="h-1.5 w-1.5 rounded-full"
              :class="[
                agent.state === 'idle' ? 'bg-zinc-400 dark:bg-zinc-600' :
                agent.state === 'waiting_for_llm' ? 'bg-amber-400 animate-pulse' :
                agent.state === 'executing_action' ? 'bg-emerald-400 animate-pulse' :
                'bg-ronna-500 animate-pulse'
              ]"
              :title="`${agent.id}: ${agent.state}`"
            />
          </div>
        </template>
        <span v-else class="text-xs text-zinc-400 dark:text-zinc-600">No active session</span>
      </div>

      <div class="flex items-center gap-1">
        <button
          @click="settings.cycleTheme()"
          class="flex items-center justify-center w-7 h-7 rounded-md text-zinc-400 dark:text-zinc-500 hover:text-zinc-600 dark:hover:text-zinc-300 hover:bg-zinc-200/60 dark:hover:bg-zinc-800/60 transition-colors"
          :title="`Theme: ${settings.theme}`"
        >
          <!-- Sun -->
          <svg v-if="themeIcon === 'sun'" class="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
            <path stroke-linecap="round" stroke-linejoin="round" d="M12 3v1m0 16v1m9-9h-1M4 12H3m15.364 6.364l-.707-.707M6.343 6.343l-.707-.707m12.728 0l-.707.707M6.343 17.657l-.707.707M16 12a4 4 0 11-8 0 4 4 0 018 0z" />
          </svg>
          <!-- Moon -->
          <svg v-else-if="themeIcon === 'moon'" class="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
            <path stroke-linecap="round" stroke-linejoin="round" d="M20.354 15.354A9 9 0 018.646 3.646 9.003 9.003 0 0012 21a9.003 9.003 0 008.354-5.646z" />
          </svg>
          <!-- System -->
          <svg v-else class="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
            <path stroke-linecap="round" stroke-linejoin="round" d="M9.75 17L9 20l-1 1h8l-1-1-.75-3M3 13h18M5 17h14a2 2 0 002-2V5a2 2 0 00-2-2H5a2 2 0 00-2 2v10a2 2 0 002 2z" />
          </svg>
        </button>
      </div>
    </div>
  </header>
</template>
