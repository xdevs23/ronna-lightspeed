<script setup lang="ts">
import { ref } from 'vue'
import { GitBranch, ChevronDown } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'
import { useDismiss } from '@/composables/useDismiss'

const props = defineProps<{
  modelValue: string
  branches: string[]
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()

const open = ref(false)
const pickerEl = ref<HTMLElement>()

useDismiss(pickerEl, () => { open.value = false })

function select(branch: string) {
  emit('update:modelValue', branch)
  open.value = false
}
</script>

<template>
  <div ref="pickerEl" class="relative">
    <ActionButton
      @click="open = !open"
      class="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-border bg-bg text-xs font-mono font-medium text-text-secondary hover:border-border transition-colors duration-150"
    >
      <GitBranch class="w-3 h-3 text-text-muted" />
      {{ props.modelValue || 'Select branch' }}
      <ChevronDown class="w-3 h-3 text-text-muted ml-1" />
    </ActionButton>

    <PopoverTransition origin="bottom">
      <div
        v-if="open"
        class="absolute top-full left-0 mt-1 w-48 max-h-48 overflow-y-auto rounded-xl ring-1 ring-border bg-surface-raised shadow-lg z-10"
      >
        <ActionButton
          v-for="branch in props.branches"
          :key="branch"
          @click="select(branch)"
          class="w-full px-3 py-1.5 text-left text-xs font-mono transition-colors duration-100"
          :class="[
            branch === props.modelValue
              ? 'bg-ronna-500/10 text-ronna-600'
              : 'text-text-secondary hover:bg-bg'
          ]"
        >
          {{ branch }}
        </ActionButton>
        <div v-if="props.branches.length === 0" class="px-3 py-3 text-xs text-text-muted text-center">
          No branches found
        </div>
      </div>
    </PopoverTransition>
  </div>
</template>
