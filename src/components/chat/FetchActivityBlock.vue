<script setup lang="ts">
import { computed } from 'vue'
import { Globe, FileDown } from 'lucide-vue-next'
import { useChatStore } from '@/stores/chat'
import { useFetchProgress } from '@/composables/useFetchProgress'
import type { Block } from '@/lib/types'

const props = defineProps<{
  activityBlockId: number
  url: string
}>()

const chat = useChatStore()

const completion = computed(() => {
  const b = chat.activeBlocks.find(
    (b): b is Block & { type: 'fetch_complete' } =>
      b.type === 'fetch_complete' && b.activity_block_id === props.activityBlockId,
  )
  return b ?? null
})

const done = computed(() => completion.value !== null)
const active = computed(() => !done.value)

const { downloaded, total } = useFetchProgress(props.activityBlockId, active)

const progressPercent = computed(() => {
  if (!total.value || total.value === 0) return null
  return Math.min(100, (downloaded.value / total.value) * 100)
})

const hostname = computed(() => {
  try { return new URL(props.url).hostname } catch { return props.url }
})

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}
</script>

<template>
  <div class="rounded-xl ring-1 ring-border-subtle overflow-hidden">
    <div class="flex items-center gap-2 px-3 py-2">
      <Globe class="w-3 h-3 text-accent shrink-0" />
      <span class="text-[11px] font-medium tracking-wide uppercase text-on-bg-muted">Fetch</span>
      <span class="text-[11px] text-on-bg-secondary truncate">{{ hostname }}</span>

      <template v-if="!done">
        <span v-if="downloaded > 0" class="ml-auto text-[10px] tabular-nums text-on-bg-muted">
          {{ formatBytes(downloaded) }}<template v-if="total"> / {{ formatBytes(total) }}</template>
        </span>
        <span class="animate-activity-pulse w-1.5 h-1.5 rounded-full bg-accent shrink-0" />
      </template>
    </div>

    <!-- Progress bar -->
    <div v-if="!done && downloaded > 0" class="h-0.5 bg-border-subtle">
      <div
        class="h-full bg-accent transition-[width] duration-150 ease-out"
        :style="progressPercent ? { width: `${progressPercent}%` } : undefined"
        :class="!progressPercent && 'animate-indeterminate'"
      />
    </div>

    <!-- Completion row -->
    <div v-if="completion" class="border-t border-border-subtle px-3 py-1.5 flex items-center gap-2">
      <FileDown class="w-3 h-3 text-on-bg-muted shrink-0" />
      <span class="text-[11px] text-on-bg truncate">{{ completion.filename }}</span>
      <span class="text-[10px] tabular-nums text-on-bg-muted">{{ completion.mime }}</span>
      <span class="ml-auto text-[10px] tabular-nums text-on-bg-muted">{{ formatBytes(completion.total_bytes) }}</span>
    </div>
  </div>
</template>
