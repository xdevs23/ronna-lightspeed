<script setup lang="ts">
import type { ModelEntry } from '@/lib/types'
import ActionButton from '@/components/shared/ActionButton.vue'

defineProps<{
  model: ModelEntry
  selected?: boolean
  badge?: 'Recent' | 'Frequent'
}>()

defineEmits<{
  select: []
}>()

const badgeClass: Record<string, string> = {
  Recent: 'bg-sky-500/10 text-sky-600',
  Frequent: 'bg-amber-500/10 text-amber-600',
}
</script>

<template>
  <ActionButton
    @click="$emit('select')"
    class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-xl text-left transition-all duration-100"
    :class="[
      selected
        ? 'text-text-muted'
        : 'text-text-secondary hover:bg-surface-hover hover:text-text-primary'
    ]"
  >
    <div class="flex-1 min-w-0 flex items-center gap-2">
      <span v-if="model.vendor" class="text-[10px] font-semibold text-text-muted uppercase tracking-tight shrink-0">{{ model.vendor }}</span>
      <span class="text-[12px] font-medium truncate">{{ model.display_name }}</span>
      <span
        v-if="badge"
        class="shrink-0 px-1.5 py-0.5 rounded-md text-[9px] font-medium leading-none"
        :class="badgeClass[badge]"
      >{{ badge }}</span>
    </div>
    <span class="text-[10px] text-text-muted truncate max-w-24 shrink-0 text-right">{{ model.provider_name }}</span>
  </ActionButton>
</template>
