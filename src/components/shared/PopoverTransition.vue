<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(defineProps<{
  origin?: 'top' | 'bottom'
  disabled?: boolean
}>(), {
  origin: 'top',
})

const from = computed(() =>
  props.origin === 'top'
    ? 'opacity-0 translate-y-1 scale-[0.98]'
    : 'opacity-0 -translate-y-1 scale-[0.98]',
)
</script>

<template>
  <Transition
    :enter-active-class="disabled ? '' : 'transition duration-150 ease-out'"
    :enter-from-class="disabled ? '' : from"
    :enter-to-class="disabled ? '' : 'opacity-100 translate-y-0 scale-100'"
    :leave-active-class="disabled ? '' : 'transition duration-100 ease-in'"
    :leave-from-class="disabled ? '' : 'opacity-100 translate-y-0 scale-100'"
    :leave-to-class="disabled ? '' : from"
  >
    <slot />
  </Transition>
</template>
