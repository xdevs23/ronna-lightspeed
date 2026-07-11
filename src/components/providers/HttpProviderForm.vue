<script setup lang="ts">
import { computed } from 'vue'
import type { HttpProviderConfig } from '@/lib/types'

const props = defineProps<{
  modelValue: HttpProviderConfig
  vendor: 'anthropic' | 'openai' | 'openrouter' | 'mistral'
}>()

const emit = defineEmits<{
  'update:modelValue': [value: HttpProviderConfig]
}>()

function update(patch: Partial<HttpProviderConfig>) {
  emit('update:modelValue', { ...props.modelValue, ...patch })
}

const VENDOR_HINTS = {
  anthropic: { key: 'sk-ant-api03-...', url: 'https://api.anthropic.com' },
  openai: { key: 'sk-...', url: 'https://api.openai.com/v1' },
  openrouter: { key: 'sk-or-v1-...', url: 'https://openrouter.ai/api/v1' },
  mistral: { key: '0a1b2c3d...', url: 'https://api.mistral.ai/v1' },
  'kimi-for-coding': { key: 'sk-kimi-...', url: 'https://api.kimi.com/coding/v1' },
} as const

const hints = computed(() => VENDOR_HINTS[props.vendor])
</script>

<template>
  <div class="space-y-4">
    <div>
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">API Key</label>
      <input
        :value="modelValue.api_key"
        @input="update({ api_key: ($event.target as HTMLInputElement).value })"
        type="password"
        :placeholder="hints.key"
        class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
      />
    </div>

    <div>
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">
        Base URL
        <span class="normal-case tracking-normal text-border ml-1">optional</span>
      </label>
      <input
        :value="modelValue.base_url ?? ''"
        @input="update({ base_url: ($event.target as HTMLInputElement).value || null })"
        type="text"
        :placeholder="hints.url"
        class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
      />
    </div>
  </div>
</template>
