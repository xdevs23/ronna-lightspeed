<script setup lang="ts">
defineProps<{
  text: string
}>()
</script>

<template>
  <div class="flex rounded-lg bg-accent/5 overflow-hidden">
    <div class="w-0.5 shrink-0 bg-accent" />
    <p class="flex-1 px-3 py-2 text-sm italic text-on-surface-secondary leading-relaxed select-text">
      {{ text }}
    </p>
  </div>
</template>
