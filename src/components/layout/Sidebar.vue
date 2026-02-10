<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useRouter } from 'vue-router'

const sessions = useSessionsStore()
const router = useRouter()

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}
</script>

<template>
  <aside class="flex flex-col overflow-hidden bg-zinc-100/50 dark:bg-zinc-900/50">
    <nav class="flex-1 overflow-y-auto px-2 py-3">
      <p class="px-2 mb-2 text-[10px] font-semibold uppercase tracking-widest text-zinc-400 dark:text-zinc-600">Sessions</p>

      <div v-if="sessions.sessionList.length === 0" class="px-2 py-8 text-center">
        <p class="text-xs text-zinc-400 dark:text-zinc-600">No active sessions</p>
      </div>

      <button
        v-for="session in sessions.sessionList"
        :key="session.id"
        @click="selectSession(session.id)"
        class="w-full flex flex-col gap-0.5 px-2.5 py-2 rounded-lg text-left transition-colors"
        :class="[
          session.id === sessions.activeSessionId
            ? 'bg-ronna-500/10 dark:bg-ronna-500/10 text-ronna-700 dark:text-ronna-300'
            : 'text-zinc-600 dark:text-zinc-400 hover:bg-zinc-200/60 dark:hover:bg-zinc-800/60'
        ]"
      >
        <span class="text-xs font-medium truncate">{{ session.branch }}</span>
        <span class="text-[10px] text-zinc-400 dark:text-zinc-600 font-mono truncate">{{ session.project_path.split('/').pop() }}</span>
      </button>
    </nav>

    <div class="px-2 py-2 border-t border-zinc-200 dark:border-zinc-800">
      <button
        @click="router.push('/settings')"
        class="w-full flex items-center gap-2 px-2.5 py-2 rounded-lg text-xs text-zinc-500 dark:text-zinc-400 hover:bg-zinc-200/60 dark:hover:bg-zinc-800/60 transition-colors"
      >
        <svg class="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
          <path stroke-linecap="round" stroke-linejoin="round" d="M10.325 4.317c.426-1.756 2.924-1.756 3.35 0a1.724 1.724 0 002.573 1.066c1.543-.94 3.31.826 2.37 2.37a1.724 1.724 0 001.066 2.573c1.756.426 1.756 2.924 0 3.35a1.724 1.724 0 00-1.066 2.573c.94 1.543-.826 3.31-2.37 2.37a1.724 1.724 0 00-2.573 1.066c-.426 1.756-2.924 1.756-3.35 0a1.724 1.724 0 00-2.573-1.066c-1.543.94-3.31-.826-2.37-2.37a1.724 1.724 0 00-1.066-2.573c-1.756-.426-1.756-2.924 0-3.35a1.724 1.724 0 001.066-2.573c-.94-1.543.826-3.31 2.37-2.37.996.608 2.296.07 2.572-1.065z" />
          <path stroke-linecap="round" stroke-linejoin="round" d="M15 12a3 3 0 11-6 0 3 3 0 016 0z" />
        </svg>
        Settings
      </button>
    </div>
  </aside>
</template>
