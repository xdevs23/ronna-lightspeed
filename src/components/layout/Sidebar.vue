<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useRouter, useRoute } from 'vue-router'

const sessions = useSessionsStore()
const router = useRouter()
const route = useRoute()

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}

function toggleSettings() {
  router.push(route.path === '/settings' ? '/session' : '/settings')
}
</script>

<template>
  <aside class="flex flex-col overflow-hidden">
    <!-- Branding -->
    <div class="flex items-center gap-2.5 px-5 h-13 shrink-0">
      <div class="h-2 w-2 rounded-full bg-ronna-500 animate-pulse" />
      <span class="text-sm font-semibold tracking-wide uppercase text-text-muted">Ronna</span>
    </div>

    <!-- Sessions -->
    <nav class="flex-1 overflow-y-auto px-3">
      <p class="px-3 mb-3 text-[11px] font-medium text-text-muted uppercase tracking-wider">Sessions</p>

      <div v-if="sessions.sessionList.length === 0" class="px-3 py-10 text-center">
        <p class="text-sm text-text-muted">No active sessions</p>
      </div>

      <button
        v-for="session in sessions.sessionList"
        :key="session.id"
        @click="selectSession(session.id)"
        class="w-full flex flex-col gap-1 px-3 py-2.5 rounded-xl text-left transition-colors duration-150"
        :class="[
          session.id === sessions.activeSessionId
            ? 'bg-surface-hover text-text-primary'
            : 'text-text-secondary hover:bg-surface-hover'
        ]"
      >
        <span class="text-sm font-medium truncate">{{ session.branch }}</span>
        <span class="text-xs text-text-muted font-mono truncate">{{ session.project_path.split('/').pop() }}</span>
      </button>
    </nav>

    <!-- Settings toggle -->
    <div class="px-3 py-3">
      <button
        @click="toggleSettings()"
        class="w-full flex items-center gap-2.5 px-3 py-2.5 rounded-xl text-sm transition-colors duration-150"
        :class="[
          route.path === '/settings'
            ? 'bg-surface-hover text-text-primary'
            : 'text-text-secondary hover:bg-surface-hover'
        ]"
      >
        <svg class="w-4 h-4" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.5">
          <path stroke-linecap="round" stroke-linejoin="round" d="M10.325 4.317c.426-1.756 2.924-1.756 3.35 0a1.724 1.724 0 002.573 1.066c1.543-.94 3.31.826 2.37 2.37a1.724 1.724 0 001.066 2.573c1.756.426 1.756 2.924 0 3.35a1.724 1.724 0 00-1.066 2.573c.94 1.543-.826 3.31-2.37 2.37a1.724 1.724 0 00-2.573 1.066c-.426 1.756-2.924 1.756-3.35 0a1.724 1.724 0 00-2.573-1.066c-1.543.94-3.31-.826-2.37-2.37a1.724 1.724 0 00-1.066-2.573c-1.756-.426-1.756-2.924 0-3.35a1.724 1.724 0 001.066-2.573c-.94-1.543.826-3.31 2.37-2.37.996.608 2.296.07 2.572-1.065z" />
          <path stroke-linecap="round" stroke-linejoin="round" d="M15 12a3 3 0 11-6 0 3 3 0 016 0z" />
        </svg>
        Settings
      </button>
    </div>
  </aside>
</template>
