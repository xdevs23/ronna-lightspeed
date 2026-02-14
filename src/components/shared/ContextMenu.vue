<script setup lang="ts">
import { ref } from 'vue'
import { useDismiss } from '@/composables/useDismiss'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'

defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
}>()

const menuEl = ref<HTMLElement>()

useDismiss(menuEl, () => emit('close'))
</script>

<template>
  <div ref="menuEl" class="relative">
    <slot name="trigger" />

    <PopoverTransition>
      <div
        v-if="open"
        class="absolute z-50 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border p-1.5"
      >
        <slot />
      </div>
    </PopoverTransition>
  </div>
</template>
