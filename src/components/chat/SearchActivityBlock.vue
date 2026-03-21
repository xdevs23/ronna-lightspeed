<script setup lang="ts">
import { computed } from 'vue'
import { Search, ExternalLink } from 'lucide-vue-next'
import { useChatStore } from '@/stores/chat'
import type { Block } from '@/lib/types'

const props = defineProps<{
  activityBlockId: number
  query: string
}>()

const chat = useChatStore()

const resultBlocks = computed(() =>
  chat.activeBlocks.filter(
    (b): b is Block & { type: 'search_result' } =>
      b.type === 'search_result' && b.activity_block_id === props.activityBlockId,
  ),
)

const done = computed(() =>
  chat.activeBlocks.some(
    b => b.type === 'search_complete' && b.activity_block_id === props.activityBlockId,
  ),
)
</script>

<template>
  <div class="rounded-xl ring-1 ring-border-subtle overflow-hidden">
    <div class="flex items-center gap-2 px-3 py-2">
      <Search class="w-3 h-3 text-accent shrink-0" />
      <span class="text-[11px] font-medium tracking-wide uppercase text-on-bg-muted">Search</span>
      <span class="text-[11px] text-on-bg-secondary truncate">&ldquo;{{ query }}&rdquo;</span>
      <span v-if="resultBlocks.length > 0" class="ml-auto text-[10px] tabular-nums text-on-bg-muted">
        {{ resultBlocks.length }}
      </span>
      <span
        v-if="!done"
        class="search-pulse w-1.5 h-1.5 rounded-full bg-accent shrink-0"
      />
    </div>

    <div v-if="resultBlocks.length > 0" class="border-t border-border-subtle">
      <a
        v-for="(result, i) in resultBlocks"
        :key="result.id"
        :href="result.url"
        target="_blank"
        rel="noopener"
        class="search-result-row flex items-center gap-2 px-3 py-1.5 transition-colors duration-100 hover:bg-hover-on-bg group/result"
        :class="i < resultBlocks.length - 1 && 'border-b border-border-subtle/50'"
      >
        <span class="text-[11px] text-on-bg truncate">{{ result.title }}</span>
        <ExternalLink class="w-2.5 h-2.5 text-on-bg-muted opacity-0 group-hover/result:opacity-100 transition-opacity shrink-0" />
      </a>
    </div>
  </div>
</template>

<style>
.search-pulse {
  animation: search-pulse 1.8s ease-in-out infinite;
}

@keyframes search-pulse {
  0%, 100% { opacity: 0.3; transform: scale(0.8); }
  50% { opacity: 1; transform: scale(1); }
}

.search-result-row {
  animation: result-in 150ms ease-out both;
}

@keyframes result-in {
  from { opacity: 0; transform: translateY(-2px); }
}
</style>
