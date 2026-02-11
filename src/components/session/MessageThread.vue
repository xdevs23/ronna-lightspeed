<script setup lang="ts">
import { ref, nextTick, watch } from 'vue'
import type { ActivityEntry } from '@/stores/agents'
import type { AgentMessage, AgentAction } from '@/lib/types'
import { ArrowRight } from 'lucide-vue-next'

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
    <div v-if="activity.length === 0" class="h-full flex items-center justify-center">
      <p class="text-sm text-text-muted">Activity will appear here as agents work</p>
    </div>

    <div v-else class="px-5 py-4 space-y-1">
      <div
        v-for="entry in activity"
        :key="entry.id"
        class="flex gap-4 py-2"
      >
        <span class="text-[11px] font-mono text-border shrink-0 w-16 pt-0.5 text-right">
          {{ formatTime(entry.timestamp) }}
        </span>

        <div v-if="isMessage(entry)" class="min-w-0">
          <div class="flex items-center gap-2 mb-1">
            <span class="text-xs font-semibold text-ronna-600">{{ (entry.data as AgentMessage).from }}</span>
            <ArrowRight class="w-3 h-3 text-border" />
            <span class="text-xs text-text-muted">{{ (entry.data as AgentMessage).to }}</span>
          </div>
          <p class="text-sm text-text-secondary leading-relaxed whitespace-pre-wrap break-words select-text">{{ (entry.data as AgentMessage).content }}</p>
        </div>

        <div v-else-if="isAction(entry)" class="min-w-0">
          <div class="flex items-center gap-2">
            <span class="text-xs font-mono font-medium text-emerald-600">{{ (entry.data as AgentAction).agent_id }}</span>
            <span class="px-2 py-0.5 rounded-lg text-[10px] font-mono font-medium bg-bg text-text-secondary">
              {{ (entry.data as AgentAction).action }}
            </span>
          </div>
        </div>

        <div v-else class="min-w-0">
          <div class="flex items-center gap-2">
            <span class="text-xs font-mono text-text-muted">{{ entry.agentId }}</span>
            <span class="text-xs text-border">completed response</span>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
