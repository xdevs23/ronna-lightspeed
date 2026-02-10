<script setup lang="ts">
import { ref, onMounted } from 'vue'
import type { KeysConfig } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const keys = ref<KeysConfig>({ openai: undefined, anthropic: undefined })
const anthropicKey = ref('')
const anthropicUrl = ref('')
const openaiKey = ref('')
const openaiUrl = ref('')
const saving = ref(false)
const status = ref<'idle' | 'saved' | 'error'>('idle')

onMounted(async () => {
  try {
    const loaded = await tauri.loadKeys()
    keys.value = loaded
    anthropicKey.value = loaded.anthropic?.api_key ?? ''
    anthropicUrl.value = loaded.anthropic?.base_url ?? ''
    openaiKey.value = loaded.openai?.api_key ?? ''
    openaiUrl.value = loaded.openai?.base_url ?? ''
  } catch {
    // Keys file doesn't exist yet
  }
})

async function save() {
  saving.value = true
  status.value = 'idle'
  try {
    await tauri.saveKeys({
      anthropic: anthropicKey.value ? { api_key: anthropicKey.value, base_url: anthropicUrl.value || undefined } : undefined,
      openai: openaiKey.value ? { api_key: openaiKey.value, base_url: openaiUrl.value || undefined } : undefined,
    })
    status.value = 'saved'
    setTimeout(() => { status.value = 'idle' }, 2000)
  } catch {
    status.value = 'error'
  } finally {
    saving.value = false
  }
}

function mask(key: string): string {
  if (!key || key.length < 12) return key
  return key.slice(0, 7) + '...' + key.slice(-4)
}
</script>

<template>
  <div class="max-w-lg space-y-6">
    <div>
      <h3 class="text-sm font-semibold text-zinc-800 dark:text-zinc-200 mb-3">Anthropic</h3>
      <div class="space-y-2">
        <input
          v-model="anthropicKey"
          type="password"
          placeholder="sk-ant-..."
          class="w-full px-3 py-2 rounded-lg text-xs font-mono bg-zinc-100 dark:bg-zinc-900 border border-zinc-200 dark:border-zinc-800 text-zinc-800 dark:text-zinc-200 placeholder-zinc-400 dark:placeholder-zinc-600 outline-none focus:border-ronna-500 focus:ring-1 focus:ring-ronna-500/20 transition-colors"
        />
        <input
          v-model="anthropicUrl"
          type="text"
          placeholder="Base URL (optional)"
          class="w-full px-3 py-2 rounded-lg text-xs font-mono bg-zinc-100 dark:bg-zinc-900 border border-zinc-200 dark:border-zinc-800 text-zinc-800 dark:text-zinc-200 placeholder-zinc-400 dark:placeholder-zinc-600 outline-none focus:border-ronna-500 focus:ring-1 focus:ring-ronna-500/20 transition-colors"
        />
      </div>
    </div>

    <div>
      <h3 class="text-sm font-semibold text-zinc-800 dark:text-zinc-200 mb-3">OpenAI</h3>
      <div class="space-y-2">
        <input
          v-model="openaiKey"
          type="password"
          placeholder="sk-..."
          class="w-full px-3 py-2 rounded-lg text-xs font-mono bg-zinc-100 dark:bg-zinc-900 border border-zinc-200 dark:border-zinc-800 text-zinc-800 dark:text-zinc-200 placeholder-zinc-400 dark:placeholder-zinc-600 outline-none focus:border-ronna-500 focus:ring-1 focus:ring-ronna-500/20 transition-colors"
        />
        <input
          v-model="openaiUrl"
          type="text"
          placeholder="Base URL (optional)"
          class="w-full px-3 py-2 rounded-lg text-xs font-mono bg-zinc-100 dark:bg-zinc-900 border border-zinc-200 dark:border-zinc-800 text-zinc-800 dark:text-zinc-200 placeholder-zinc-400 dark:placeholder-zinc-600 outline-none focus:border-ronna-500 focus:ring-1 focus:ring-ronna-500/20 transition-colors"
        />
      </div>
    </div>

    <div class="flex items-center gap-3">
      <button
        @click="save"
        :disabled="saving"
        class="px-4 py-2 rounded-lg text-xs font-medium bg-ronna-600 text-white hover:bg-ronna-700 disabled:opacity-50 transition-colors"
      >
        {{ saving ? 'Saving...' : 'Save' }}
      </button>
      <span v-if="status === 'saved'" class="text-xs text-emerald-500">Saved</span>
      <span v-else-if="status === 'error'" class="text-xs text-red-500">Failed to save</span>
    </div>
  </div>
</template>
