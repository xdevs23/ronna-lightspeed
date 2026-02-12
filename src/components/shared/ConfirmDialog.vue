<script setup lang="ts">
import ActionButton from '@/components/shared/ActionButton.vue'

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
  <Teleport to="body">
    <Transition
      enter-active-class="duration-200"
      enter-from-class="opacity-0"
      enter-to-class="opacity-100"
      leave-active-class="duration-150"
      leave-from-class="opacity-100"
      leave-to-class="opacity-0"
    >
      <div v-if="open" class="fixed inset-0 z-50 flex items-center justify-center">
        <div class="absolute inset-0 bg-black/40 backdrop-blur-sm" @click="emit('cancel')" />

        <Transition
          enter-active-class="duration-200 ease-out"
          enter-from-class="opacity-0 scale-95"
          enter-to-class="opacity-100 scale-100"
          leave-active-class="duration-150 ease-in"
          leave-from-class="opacity-100 scale-100"
          leave-to-class="opacity-0 scale-95"
        >
          <div v-if="open" class="relative w-full max-w-sm rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-4">
            <h2 class="text-base font-semibold text-text-primary">{{ title }}</h2>
            <p class="text-sm text-text-secondary leading-relaxed">{{ message }}</p>

            <div class="flex items-center justify-end gap-2 pt-1">
              <ActionButton
                @click="emit('cancel')"
                class="px-4 py-2 rounded-xl text-sm font-medium text-text-muted hover:text-text-secondary transition-colors duration-150"
              >
                Cancel
              </ActionButton>
              <ActionButton
                @click="emit('confirm')"
                class="px-5 py-2 rounded-xl text-sm font-medium transition-all duration-150"
                :class="variant === 'danger'
                  ? 'bg-red-600 text-white hover:bg-red-700'
                  : 'bg-ronna-600 text-white hover:bg-ronna-700'"
              >
                {{ confirmLabel }}
              </ActionButton>
            </div>
          </div>
        </Transition>
      </div>
    </Transition>
  </Teleport>
</template>
