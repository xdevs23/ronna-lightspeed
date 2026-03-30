<script setup lang="ts">
import { onMounted, computed } from 'vue'
import { useRoute } from 'vue-router'
import Sidebar from '@/components/layout/Sidebar.vue'
import TopBar from '@/components/layout/TopBar.vue'
import StatusBar from '@/components/layout/StatusBar.vue'
import { useProjectsStore } from '@/stores/projects'
import { useSessionsStore } from '@/stores/sessions'
import { useChatStore } from '@/stores/chat'
import * as tauri from '@/lib/tauri'

const route = useRoute()
const projectsStore = useProjectsStore()
const sessions = useSessionsStore()
const chat = useChatStore()

const isSettings = computed(() => route.path === '/settings')

onMounted(async () => {
  await Promise.all([
    tauri.subscribeEventBus((event) => chat.handleBusEvent(event)),
    projectsStore.load(),
    sessions.loadSessions(),
  ])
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
