<script setup lang="ts">
const props = defineProps<{
  modelValue: string
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()

const models = [
  { id: 'claude-opus-4-6', label: 'Claude Opus 4.6', provider: 'anthropic' },
  { id: 'claude-sonnet-4-5-20250929', label: 'Claude Sonnet 4.5', provider: 'anthropic' },
  { id: 'claude-haiku-4-5-20251001', label: 'Claude Haiku 4.5', provider: 'anthropic' },
  { id: 'gpt-4o', label: 'GPT-4o', provider: 'openai' },
  { id: 'gpt-4o-mini', label: 'GPT-4o Mini', provider: 'openai' },
  { id: 'o3', label: 'o3', provider: 'openai' },
]
</script>

<template>
  <div class="flex flex-col gap-1.5">
    <select
      :value="props.modelValue"
      @change="emit('update:modelValue', ($event.target as HTMLSelectElement).value)"
      class="appearance-none px-2.5 py-1.5 rounded-md border border-zinc-200 dark:border-zinc-800 bg-zinc-50 dark:bg-zinc-900 text-xs font-mono font-medium text-zinc-700 dark:text-zinc-300 hover:border-zinc-300 dark:hover:border-zinc-700 focus:outline-none focus:ring-1 focus:ring-ronna-500/40 transition-colors"
    >
      <option value="" disabled class="text-zinc-400">Select model</option>
      <optgroup label="Anthropic">
        <option
          v-for="m in models.filter(m => m.provider === 'anthropic')"
          :key="m.id"
          :value="m.id"
        >
          {{ m.label }}
        </option>
      </optgroup>
      <optgroup label="OpenAI">
        <option
          v-for="m in models.filter(m => m.provider === 'openai')"
          :key="m.id"
          :value="m.id"
        >
          {{ m.label }}
        </option>
      </optgroup>
    </select>
  </div>
</template>
