<script setup lang="ts">
defineProps<{
  text: string
}>()
</script>

<template>
  <div class="flex rounded-lg bg-ronna-500/5 overflow-hidden">
    <div class="w-0.5 shrink-0 bg-ronna-500" />
    <p class="flex-1 px-3 py-2 text-sm italic text-text-secondary leading-relaxed line-clamp-4 select-text">
      {{ text }}
    </p>
  </div>
</template>
