<script setup lang="ts">
defineOptions({ inheritAttrs: false })
</script>

<template>
  <button class="cursor-pointer" v-bind="$attrs">
    <slot />
  </button>
</template>
