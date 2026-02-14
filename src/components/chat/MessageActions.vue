<script setup lang="ts">
import { Pencil, GitFork } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

defineEmits<{
  edit: []
  fork: []
}>()
</script>

<template>
  <div class="flex items-center gap-1 opacity-0 group-hover/msg:opacity-100 transition-opacity duration-150">
    <ActionButton
      @click="$emit('edit')"
      class="w-7 h-7 rounded-lg flex items-center justify-center text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
      title="Edit message"
    >
      <Pencil class="w-3.5 h-3.5" />
    </ActionButton>
    <ActionButton
      @click="$emit('fork')"
      class="w-7 h-7 rounded-lg flex items-center justify-center text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
      title="Fork conversation"
    >
      <GitFork class="w-3.5 h-3.5" />
    </ActionButton>
  </div>
</template>
