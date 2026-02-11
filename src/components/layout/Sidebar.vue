<script setup lang="ts">
import { ref } from 'vue'
import { useSessionsStore } from '@/stores/sessions'
import { useRouter, useRoute } from 'vue-router'
import { Settings, Plus } from 'lucide-vue-next'
import NewSessionModal from '@/components/session/NewSessionModal.vue'

const sessions = useSessionsStore()
const router = useRouter()
const route = useRoute()

const showNewSession = ref(false)

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}

function toggleSettings() {
  router.push(route.path === '/settings' ? '/session' : '/settings')
}
</script>

<template>
  <aside class="flex flex-col overflow-hidden pt-2">
    <!-- Branding (drag region) -->
    <div data-tauri-drag-region class="flex items-center gap-2.5 px-5 h-13 shrink-0">
      <div class="h-2 w-2 rounded-full bg-ronna-500 animate-pulse pointer-events-none" />
      <span class="text-sm font-semibold tracking-wide uppercase text-text-muted pointer-events-none">Ronna</span>
    </div>

    <!-- Sessions -->
    <nav class="flex-1 overflow-y-auto px-3 pt-4">
      <div class="flex items-center justify-between px-2 mb-2">
        <p class="text-[11px] font-medium text-text-muted uppercase tracking-wider">Sessions</p>
        <button
          @click="showNewSession = true"
          class="flex items-center justify-center w-5 h-5 rounded-md text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
        >
          <Plus class="w-3.5 h-3.5" />
        </button>
      </div>

      <div v-if="sessions.sessionList.length === 0" class="px-2 py-8 text-center">
        <p class="text-[13px] text-text-muted">No active sessions</p>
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
    <div class="px-3 py-3 border-t border-border-subtle">
      <button
        @click="toggleSettings()"
        class="w-full flex items-center gap-2.5 px-3 py-2.5 rounded-xl text-sm transition-colors duration-150"
        :class="[
          route.path === '/settings'
            ? 'bg-surface-hover text-text-primary'
            : 'text-text-secondary hover:bg-surface-hover'
        ]"
      >
        <Settings class="w-4 h-4" />
        Settings
      </button>
    </div>
  </aside>

  <NewSessionModal v-if="showNewSession" @close="showNewSession = false" />
</template>
