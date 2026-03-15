<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { useAgentsStore } from '@/stores/agents'
import { useSettingsStore } from '@/stores/settings'
import { useChatStore } from '@/stores/chat'
import { STATE_COLORS } from '@/lib/agentState'
import { computed, ref } from 'vue'
import { Zap, Sun, Moon, MessageSquare, Copy, Check, FileJson } from 'lucide-vue-next'
import * as tauri from '@/lib/tauri'
import WindowControls from './WindowControls.vue'
import ActionButton from '@/components/shared/ActionButton.vue'

const sessions = useSessionsStore()
const agents = useAgentsStore()
const settings = useSettingsStore()
const chat = useChatStore()

const activeAgents = computed(() => {
  if (!sessions.activeSessionId) return []
  return agents.agentsForSession(sessions.activeSessionId)
})

const themeIcon = computed(() => {
  return settings.resolvedTheme === 'dark' ? 'moon' : 'sun'
})

const isAuto = computed(() => settings.theme === 'system')

const copied = ref(false)
const copiedJson = ref(false)

async function copyConversation() {
  if (!chat.activeConversationId || copied.value) return
  const text = await tauri.renderConversation(chat.activeConversationId)
  const { writeText } = await import('@tauri-apps/plugin-clipboard-manager')
  await writeText(text)
  copied.value = true
  setTimeout(() => { copied.value = false }, 1500)
}

async function copyBlocksAsJson() {
  if (!chat.activeConversationId || copiedJson.value) return
  const blocks = chat.activeBlocks
  const json = JSON.stringify(blocks, null, 2)
  const { writeText } = await import('@tauri-apps/plugin-clipboard-manager')
  await writeText(json)
  copiedJson.value = true
  setTimeout(() => { copiedJson.value = false }, 1500)
}
</script>

<template>
  <header data-tauri-drag-region class="flex items-center justify-between h-13 px-5 border-b border-border-subtle shrink-0">
    <div class="flex items-center gap-3">
      <!-- Chat mode -->
      <template v-if="settings.mode === 'chat'">
        <div v-if="chat.activeConversation" class="flex items-center gap-2 px-3 py-1.5 rounded-lg bg-bg/50">
          <MessageSquare class="w-3 h-3 text-on-surface-muted" />
          <span class="text-xs font-medium text-on-surface-secondary truncate max-w-60">{{ chat.activeConversation.title ?? 'New conversation' }}</span>
        </div>
        <span v-else class="text-sm text-on-surface-muted pointer-events-none">New conversation</span>
      </template>

      <!-- Code mode -->
      <template v-else-if="sessions.activeSession">
        <div v-if="sessions.activeSession.branch" class="flex items-center gap-2 px-3 py-1.5 rounded-lg bg-bg/50">
          <Zap class="w-3 h-3 text-on-surface-muted" />
          <span class="text-xs font-mono font-medium text-on-surface-secondary">{{ sessions.activeSession.branch }}</span>
        </div>
        <span v-else class="text-xs text-on-surface-muted italic">Unnamed session</span>
        <div v-if="activeAgents.length" class="flex items-center gap-1.5">
          <div
            v-for="agent in activeAgents"
            :key="agent.id"
            class="h-2 w-2 rounded-full"
            :class="STATE_COLORS[agent.state] ?? 'bg-on-surface-muted'"
            :title="`${agent.id}: ${agent.state}`"
          />
        </div>
      </template>
      <span v-else class="text-sm text-on-surface-muted pointer-events-none">No active session</span>
    </div>

    <div class="flex items-center gap-2">
      <ActionButton
        v-if="chat.activeConversation && chat.activeBlocks.length > 0"
        @click="copyConversation"
        class="flex items-center justify-center w-8 h-8 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-colors duration-150"
        title="Copy conversation"
      >
        <Check v-if="copied" class="w-4 h-4 text-success" />
        <Copy v-else class="w-4 h-4" />
      </ActionButton>
      <ActionButton
        v-if="chat.activeConversation && chat.activeBlocks.length > 0"
        @click="copyBlocksAsJson"
        class="flex items-center justify-center w-8 h-8 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-colors duration-150"
        title="Copy blocks as JSON"
      >
        <Check v-if="copiedJson" class="w-4 h-4 text-success" />
        <FileJson v-else class="w-4 h-4" />
      </ActionButton>
      <ActionButton
        @click="settings.cycleTheme()"
        class="flex items-center justify-center w-8 h-8 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-colors duration-150"
        :class="!isAuto && 'ring-1 ring-border'"
        :title="isAuto ? 'Theme: auto' : `Theme: forced ${settings.theme}`"
      >
        <Sun v-if="themeIcon === 'sun'" class="w-4 h-4" />
        <Moon v-else class="w-4 h-4" />
      </ActionButton>
      <WindowControls />
    </div>
  </header>
</template>
