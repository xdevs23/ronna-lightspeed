<script setup lang="ts">
import { ref } from 'vue'
import { useSessionsStore } from '@/stores/sessions'
import { useSettingsStore } from '@/stores/settings'
import { useRouter, useRoute } from 'vue-router'
import { Settings, Plus, PanelLeftClose, PanelLeftOpen } from 'lucide-vue-next'
import NewSessionModal from '@/components/session/NewSessionModal.vue'
import ActionButton from '@/components/shared/ActionButton.vue'

const sessions = useSessionsStore()
const settings = useSettingsStore()
const router = useRouter()
const route = useRoute()

const showNewSession = ref(false)

const collapsed = settings.sidebarCollapsed

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}

function toggleSettings() {
  router.push(route.path === '/settings' ? '/session' : '/settings')
}
</script>

<template>
  <aside
    class="flex flex-col overflow-hidden pt-2 transition-[width] duration-200 ease-out"
    :class="settings.sidebarCollapsed ? 'w-16' : 'w-72'"
  >
    <!-- Branding (drag region) -->
    <div
      data-tauri-drag-region
      class="flex items-center h-13 shrink-0"
      :class="settings.sidebarCollapsed ? 'justify-center' : 'gap-2.5 px-5'"
    >
      <div class="h-2 w-2 rounded-full bg-ronna-500 animate-pulse pointer-events-none" />
      <span v-if="!settings.sidebarCollapsed" class="text-sm font-semibold tracking-wide uppercase text-text-muted pointer-events-none">Ronna</span>
    </div>

    <!-- Sessions -->
    <nav class="flex-1 overflow-y-auto pt-4" :class="settings.sidebarCollapsed ? 'px-2' : 'px-3'">
      <!-- Header: expanded -->
      <div v-if="!settings.sidebarCollapsed" class="flex items-center justify-between px-2 mb-2">
        <p class="text-[11px] font-medium text-text-muted uppercase tracking-wider">Sessions</p>
        <ActionButton
          @click="showNewSession = true"
          class="flex items-center justify-center w-5 h-5 rounded-md text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
        >
          <Plus class="w-3.5 h-3.5" />
        </ActionButton>
      </div>

      <!-- Header: collapsed — just the + button -->
      <ActionButton
        v-if="settings.sidebarCollapsed"
        @click="showNewSession = true"
        class="w-full flex items-center justify-center py-2 mb-2 rounded-xl text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
      >
        <Plus class="w-4 h-4" />
      </ActionButton>

      <!-- Empty state: expanded -->
      <div v-if="sessions.sessionList.length === 0 && !settings.sidebarCollapsed" class="px-2 py-8 text-center">
        <p class="text-[13px] text-text-muted">No active sessions</p>
      </div>

      <!-- Session items: expanded -->
      <template v-if="!settings.sidebarCollapsed">
        <ActionButton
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
        </ActionButton>
      </template>

      <!-- Session items: collapsed (letter avatars) -->
      <template v-if="settings.sidebarCollapsed">
        <ActionButton
          v-for="session in sessions.sessionList"
          :key="session.id"
          @click="selectSession(session.id)"
          class="w-full flex items-center justify-center py-1"
          :title="`${session.branch} — ${session.project_path.split('/').pop()}`"
        >
          <div
            class="w-9 h-9 rounded-xl flex items-center justify-center text-xs font-mono font-medium transition-colors duration-150"
            :class="[
              session.id === sessions.activeSessionId
                ? 'bg-surface-hover text-text-primary'
                : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'
            ]"
          >
            {{ session.branch.charAt(0).toUpperCase() }}
          </div>
        </ActionButton>
      </template>
    </nav>

    <!-- Bottom controls -->
    <div class="border-t border-border-subtle space-y-0.5" :class="settings.sidebarCollapsed ? 'px-2 py-2' : 'px-3 py-3'">
      <!-- Settings -->
      <ActionButton
        @click="toggleSettings()"
        class="w-full flex items-center rounded-xl text-sm transition-colors duration-150"
        :class="[
          settings.sidebarCollapsed ? 'justify-center py-2.5' : 'gap-2.5 px-3 py-2.5',
          route.path === '/settings'
            ? 'bg-surface-hover text-text-primary'
            : 'text-text-secondary hover:bg-surface-hover'
        ]"
        :title="settings.sidebarCollapsed ? 'Settings' : undefined"
      >
        <Settings class="w-4 h-4" />
        <span v-if="!settings.sidebarCollapsed">Settings</span>
      </ActionButton>

      <!-- Collapse toggle -->
      <ActionButton
        @click="settings.toggleSidebar()"
        class="w-full flex items-center rounded-xl text-sm text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-colors duration-150"
        :class="settings.sidebarCollapsed ? 'justify-center py-2.5' : 'gap-2.5 px-3 py-2.5'"
        :title="settings.sidebarCollapsed ? 'Expand sidebar' : 'Collapse sidebar'"
      >
        <PanelLeftOpen v-if="settings.sidebarCollapsed" class="w-4 h-4" />
        <PanelLeftClose v-else class="w-4 h-4" />
        <span v-if="!settings.sidebarCollapsed">Collapse</span>
      </ActionButton>
    </div>
  </aside>

  <NewSessionModal v-if="showNewSession" @close="showNewSession = false" />
</template>
