<script setup lang="ts">
import ActionButton from '@/components/shared/ActionButton.vue'
import ModalTransition from '@/components/shared/ModalTransition.vue'

withDefaults(defineProps<{
  open: boolean
  title: string
  message: string
  confirmLabel?: string
  variant?: 'default' | 'danger'
}>(), {
  confirmLabel: 'Confirm',
  variant: 'default',
})

const emit = defineEmits<{
  confirm: []
  cancel: []
}>()
</script>

<template>
  <ModalTransition :open="open" @close="emit('cancel')">
    <div class="relative w-full max-w-sm rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-4">
      <h2 class="text-base font-semibold text-on-surface-raised">{{ title }}</h2>
      <p class="text-sm text-on-surface-raised-secondary leading-relaxed">{{ message }}</p>

      <div class="flex items-center justify-end gap-2 pt-1">
        <ActionButton
          @click="emit('cancel')"
          class="px-4 py-2 rounded-xl text-sm font-medium text-on-surface-raised-muted hover:text-on-surface-raised-secondary transition-colors duration-150"
        >
          Cancel
        </ActionButton>
        <ActionButton
          @click="emit('confirm')"
          class="px-5 py-2 rounded-xl text-sm font-medium transition-all duration-150"
          :class="variant === 'danger'
            ? 'bg-error text-on-accent hover:bg-error-hover'
            : 'bg-accent text-on-accent hover:bg-accent-hover'"
        >
          {{ confirmLabel }}
        </ActionButton>
      </div>
    </div>
  </ModalTransition>
</template>
