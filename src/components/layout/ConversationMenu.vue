<script setup lang="ts">
import { MoreHorizontal, Trash2, Link2Off } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ContextMenu from '@/components/shared/ContextMenu.vue'
import type { Conversation } from '@/lib/types'

defineProps<{
  conversation: Conversation
  open: boolean
}>()

defineEmits<{
  toggle: []
  close: []
  delete: []
  unlink: []
}>()
</script>

<template>
  <ContextMenu :open="open" @close="$emit('close')">
    <template #trigger>
      <ActionButton
        @click.stop="$emit('toggle')"
        class="shrink-0 flex items-center justify-center w-5 h-5 rounded-md opacity-0 group-hover/conv:opacity-100 text-on-bg-muted hover:text-on-bg-secondary transition-all duration-150 mr-1"
        title="More options"
      >
        <MoreHorizontal class="w-3 h-3" />
      </ActionButton>
    </template>
    <div class="w-44 space-y-0.5">
      <ActionButton
        v-if="conversation.parent_id !== null"
        @click="$emit('unlink')"
        class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-on-surface-raised-secondary hover:bg-hover-on-surface transition-colors duration-150"
      >
        <Link2Off class="w-3.5 h-3.5 text-on-surface-raised-muted" />
        Unlink from parent
      </ActionButton>
      <ActionButton
        @click="$emit('delete')"
        class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-error hover:bg-error-subtle transition-colors duration-150"
      >
        <Trash2 class="w-3 h-3" />
        Delete
      </ActionButton>
    </div>
  </ContextMenu>
</template>
