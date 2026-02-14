<script setup lang="ts">
import { onMounted, computed } from 'vue'
import { useProjectsStore } from '@/stores/projects'
import { useSessionsStore } from '@/stores/sessions'
import { useSettingsStore } from '@/stores/settings'
import { useChatStore } from '@/stores/chat'
import { useRouter, useRoute } from 'vue-router'
import {
  Settings, PanelLeftClose, PanelLeftOpen,
  MessageSquare, Code2,
} from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ChatNav from '@/components/layout/ChatNav.vue'
import CodeNav from '@/components/layout/CodeNav.vue'

const settings = useSettingsStore()
const router = useRouter()
const route = useRoute()

const isChat = computed(() => settings.mode === 'chat')

onMounted(() => {
  useProjectsStore().ensureLoaded()
  useSessionsStore().ensureLoaded()
  useChatStore().ensureLoaded()
})

function switchMode(mode: 'chat' | 'code') {
  settings.setMode(mode)
  router.push(mode === 'chat' ? '/chat' : '/session')
}

function toggleSettings() {
  const back = isChat.value ? '/chat' : '/session'
  router.push(route.path === '/settings' ? back : '/settings')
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
      <span v-if="!settings.sidebarCollapsed" class="text-sm font-semibold tracking-wide text-text-muted pointer-events-none">ronna</span>
    </div>

    <!-- Mode switcher: expanded -->
    <div v-if="!settings.sidebarCollapsed" class="px-3 mb-3">
      <div class="flex p-0.5 rounded-xl bg-bg">
        <ActionButton
          @click="switchMode('chat')"
          class="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-[10px] text-[12px] font-medium transition-all duration-150"
          :class="[
            isChat
              ? 'bg-surface text-text-primary shadow-sm'
              : 'text-text-muted hover:text-text-secondary'
          ]"
        >
          <MessageSquare class="w-3.5 h-3.5" />
          Chat
        </ActionButton>
        <ActionButton
          @click="switchMode('code')"
          class="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-[10px] text-[12px] font-medium transition-all duration-150"
          :class="[
            !isChat
              ? 'bg-surface text-text-primary shadow-sm'
              : 'text-text-muted hover:text-text-secondary'
          ]"
        >
          <Code2 class="w-3.5 h-3.5" />
          Code
        </ActionButton>
      </div>
    </div>

    <!-- Mode switcher: collapsed -->
    <div v-if="settings.sidebarCollapsed" class="flex flex-col items-center gap-1 px-2 mb-3">
      <ActionButton
        @click="switchMode('chat')"
        class="w-9 h-9 flex items-center justify-center rounded-xl transition-colors duration-150"
        :class="isChat ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
        title="Chat"
      >
        <MessageSquare class="w-4 h-4" />
      </ActionButton>
      <ActionButton
        @click="switchMode('code')"
        class="w-9 h-9 flex items-center justify-center rounded-xl transition-colors duration-150"
        :class="!isChat ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
        title="Code"
      >
        <Code2 class="w-4 h-4" />
      </ActionButton>
    </div>

    <!-- Navigation -->
    <ChatNav v-if="isChat" />
    <CodeNav v-else />

    <!-- Bottom controls -->
    <div class="border-t border-border-subtle space-y-0.5" :class="settings.sidebarCollapsed ? 'px-2 py-2' : 'px-3 py-3'">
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
</template>
