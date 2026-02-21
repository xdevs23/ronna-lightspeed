<script setup lang="ts">
import { onMounted, onUnmounted, computed } from 'vue'
import { useRoute } from 'vue-router'
import Sidebar from '@/components/layout/Sidebar.vue'
import TopBar from '@/components/layout/TopBar.vue'
import StatusBar from '@/components/layout/StatusBar.vue'
import { useProjectsStore } from '@/stores/projects'
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useChatStore } from '@/stores/chat'
import * as tauri from '@/lib/tauri'
import type { UnlistenFn } from '@tauri-apps/api/event'

const route = useRoute()
const projectsStore = useProjectsStore()
const sessions = useSessionsStore()
const agents = useAgentsStore()
const chat = useChatStore()

const isSettings = computed(() => route.path === '/settings')

const unlisteners: UnlistenFn[] = []

onMounted(async () => {
  const [listeners] = await Promise.all([
    Promise.all([
      tauri.onAgentMessage((msg) => agents.addMessage(msg)),
      tauri.onAgentAction((action) => agents.addAction(action)),
      tauri.onStreamChunk((chunk) => agents.handleStreamChunk(chunk)),
      tauri.onSessionState((data) => sessions.handleStateChange(data)),
      tauri.onAgentStatus((data) => agents.handleAgentStatus(data)),
    ]),
    tauri.subscribeEventBus((event) => chat.handleBusEvent(event)),
    projectsStore.load(),
    sessions.loadSessions(),
  ])
  unlisteners.push(...listeners)
})

onUnmounted(() => {
  unlisteners.forEach((fn) => fn())
})
</script>

<template>
  <div v-if="isSettings" class="h-screen w-screen overflow-hidden bg-bg select-none">
    <RouterView />
  </div>
  <div v-else class="h-screen w-screen flex overflow-hidden bg-bg select-none">
    <Sidebar class="shrink-0" />
    <div class="flex-1 flex flex-col m-2 ml-0 rounded-2xl bg-surface shadow-lg ring-1 ring-border overflow-hidden">
      <TopBar />
      <main class="flex-1 overflow-hidden">
        <RouterView />
      </main>
      <StatusBar />
    </div>
  </div>
</template>
