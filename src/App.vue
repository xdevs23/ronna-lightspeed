<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'
import Sidebar from '@/components/layout/Sidebar.vue'
import TopBar from '@/components/layout/TopBar.vue'
import StatusBar from '@/components/layout/StatusBar.vue'
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useSettingsStore } from '@/stores/settings'
import * as tauri from '@/lib/tauri'
import type { UnlistenFn } from '@tauri-apps/api/event'

const sessions = useSessionsStore()
const agents = useAgentsStore()
const _settings = useSettingsStore()

const unlisteners: UnlistenFn[] = []

onMounted(async () => {
  unlisteners.push(await tauri.onAgentMessage((msg) => agents.addMessage(msg)))
  unlisteners.push(await tauri.onAgentAction((action) => agents.addAction(action)))
  unlisteners.push(await tauri.onStreamChunk((chunk) => agents.handleStreamChunk(chunk)))
  unlisteners.push(await tauri.onSessionState((data) => sessions.handleStateChange(data)))
  unlisteners.push(await tauri.onAgentStatus((data) => agents.handleAgentStatus(data)))
})

onUnmounted(() => {
  unlisteners.forEach((fn) => fn())
})
</script>

<template>
  <div class="grid grid-cols-[14rem_1fr] grid-rows-[3rem_1fr_1.5rem] h-screen w-screen overflow-hidden bg-zinc-50 dark:bg-zinc-950">
    <TopBar class="col-span-2" />
    <Sidebar />
    <main class="overflow-hidden border-l border-zinc-200 dark:border-zinc-800">
      <RouterView />
    </main>
    <StatusBar class="col-span-2" />
  </div>
</template>
