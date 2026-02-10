<script setup lang="ts">
import { ref, nextTick, watch } from 'vue'
import type { ActivityEntry } from '@/stores/agents'
import type { AgentMessage, AgentAction } from '@/lib/types'

const props = defineProps<{
  activity: ActivityEntry[]
}>()

const scrollContainer = ref<HTMLElement>()

watch(() => props.activity.length, async () => {
  await nextTick()
  if (scrollContainer.value) {
    scrollContainer.value.scrollTop = scrollContainer.value.scrollHeight
  }
})

function isMessage(entry: ActivityEntry): entry is ActivityEntry & { data: AgentMessage } {
  return entry.type === 'message'
}

function isAction(entry: ActivityEntry): entry is ActivityEntry & { data: AgentAction } {
  return entry.type === 'action'
}

function formatTime(timestamp: string): string {
  try {
    return new Date(timestamp).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })
  } catch {
    return ''
  }
}
</script>

<template>
  <div ref="scrollContainer" class="flex-1 overflow-y-auto">
    <!-- Empty state -->
    <div v-if="activity.length === 0" class="h-full flex items-center justify-center">
      <p class="text-xs text-zinc-400 dark:text-zinc-600">Activity will appear here as agents work</p>
    </div>

    <!-- Activity feed -->
    <div v-else class="px-4 py-3 space-y-1">
      <div
        v-for="entry in activity"
        :key="entry.id"
        class="flex gap-3 py-1.5"
      >
        <span class="text-[10px] font-mono text-zinc-300 dark:text-zinc-700 shrink-0 w-16 pt-0.5 text-right">
          {{ formatTime(entry.timestamp) }}
        </span>

        <!-- Message -->
        <div v-if="isMessage(entry)" class="min-w-0">
          <div class="flex items-center gap-1.5 mb-0.5">
            <span class="text-[10px] font-semibold text-ronna-600 dark:text-ronna-400">{{ (entry.data as AgentMessage).from }}</span>
            <svg class="w-2.5 h-2.5 text-zinc-300 dark:text-zinc-700" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
              <path stroke-linecap="round" stroke-linejoin="round" d="M14 5l7 7m0 0l-7 7m7-7H3" />
            </svg>
            <span class="text-[10px] text-zinc-400 dark:text-zinc-500">{{ (entry.data as AgentMessage).to }}</span>
          </div>
          <p class="text-xs text-zinc-700 dark:text-zinc-300 leading-relaxed whitespace-pre-wrap break-words">{{ (entry.data as AgentMessage).content }}</p>
        </div>

        <!-- Action -->
        <div v-else-if="isAction(entry)" class="min-w-0">
          <div class="flex items-center gap-1.5">
            <span class="text-[10px] font-mono font-medium text-emerald-600 dark:text-emerald-400">{{ (entry.data as AgentAction).agent_id }}</span>
            <span class="px-1.5 py-0.5 rounded text-[9px] font-mono font-medium bg-zinc-200 dark:bg-zinc-800 text-zinc-600 dark:text-zinc-400">
              {{ (entry.data as AgentAction).action }}
            </span>
          </div>
        </div>

        <!-- Stream completion -->
        <div v-else class="min-w-0">
          <div class="flex items-center gap-1.5">
            <span class="text-[10px] font-mono text-zinc-400 dark:text-zinc-600">{{ entry.agentId }}</span>
            <span class="text-[10px] text-zinc-300 dark:text-zinc-700">completed response</span>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
