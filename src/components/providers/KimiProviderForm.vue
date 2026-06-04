<script setup lang="ts">
import { ref, computed } from 'vue'
import type { KimiConfig } from '@/lib/types'
import { startProviderAuth, pollProviderAuth } from '@/lib/tauri'
import { open } from '@tauri-apps/plugin-shell'
import { ExternalLink, Loader2, Check, AlertCircle } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const props = defineProps<{
  modelValue: KimiConfig
}>()

const emit = defineEmits<{
  'update:modelValue': [value: KimiConfig]
}>()

function update(patch: Partial<KimiConfig>) {
  emit('update:modelValue', { ...props.modelValue, ...patch })
}

const status = ref<'idle' | 'starting' | 'polling' | 'done' | 'error'>('idle')
const error = ref('')
const authData = ref<Record<string, unknown> | null>(null)

const isAuthenticated = computed(() => !!props.modelValue.access_token)

async function startAuth() {
  status.value = 'starting'
  error.value = ''
  try {
    const result = await startProviderAuth('kimi-for-coding', props.modelValue)
    authData.value = result
    status.value = 'polling'
    await doPoll()
  } catch (e) {
    error.value = String(e)
    status.value = 'error'
  }
}

async function doPoll() {
  if (!authData.value) return
  try {
    const pollData = {
      device_code: authData.value.device_code,
      user_code: authData.value.user_code,
      verification_uri: authData.value.verification_uri,
      verification_uri_complete: authData.value.verification_uri_complete ?? null,
      expires_in: authData.value.expires_in,
      interval: authData.value.interval,
    }

    const config = await pollProviderAuth('kimi-for-coding', props.modelValue, pollData)

    update({
      access_token: (config.access_token as string) ?? null,
      refresh_token: (config.refresh_token as string) ?? null,
      expires_at: (config.expires_at as number) ?? null,
    })

    status.value = 'done'
  } catch (e) {
    error.value = String(e)
    status.value = 'error'
  }
}

function disconnect() {
  update({
    access_token: null,
    refresh_token: null,
    expires_at: null,
  })
  status.value = 'idle'
  error.value = ''
  authData.value = null
}

const verificationUri = computed(() =>
  authData.value?.verification_uri_complete
    ? String(authData.value.verification_uri_complete)
    : authData.value?.verification_uri
      ? String(authData.value.verification_uri)
      : '',
)
</script>

<template>
  <div class="space-y-4">
    <!-- Auth status -->
    <div
      v-if="isAuthenticated"
      class="flex items-center gap-3 px-4 py-3 rounded-xl bg-success/10 text-success text-sm"
    >
      <Check class="w-4 h-4 shrink-0" />
      <span>Authenticated with Kimi</span>
      <button
        @click="disconnect"
        class="ml-auto text-xs underline hover:no-underline cursor-pointer"
      >
        Disconnect
      </button>
    </div>

    <!-- Auth flow -->
    <div v-else class="space-y-3">
      <ActionButton
        @click="startAuth"
        :disabled="status === 'starting' || status === 'polling'"
        class="w-full flex items-center justify-center gap-2 px-4 py-2.5 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover disabled:opacity-50 transition-all duration-150"
      >
        <Loader2 v-if="status === 'starting' || status === 'polling'" class="w-3.5 h-3.5 animate-spin" />
        <span v-if="status === 'starting'">Starting login...</span>
        <span v-else-if="status === 'polling'">Waiting for approval...</span>
        <span v-else>Connect with Kimi</span>
      </ActionButton>

      <!-- Instructions during polling -->
      <div v-if="status === 'polling' && authData" class="space-y-2">
        <div class="flex items-center gap-2 text-sm text-on-surface-raised">
          <span class="font-mono text-xs bg-bg px-2 py-1 rounded-lg">{{ authData.user_code }}</span>
          <span class="text-on-surface-raised-muted">← your code</span>
        </div>
        <button
          v-if="verificationUri"
          @click="open(verificationUri)"
          class="flex items-center gap-1.5 text-sm text-accent hover:underline cursor-pointer"
        >
          <ExternalLink class="w-3.5 h-3.5" />
          Open approval page
        </button>
      </div>

      <!-- Error -->
      <div v-if="status === 'error'" class="flex items-center gap-2 text-error text-sm">
        <AlertCircle class="w-4 h-4 shrink-0" />
        <span>{{ error }}</span>
      </div>
    </div>

    <!-- Base URL (optional) -->
    <div>
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">
        Base URL
        <span class="normal-case tracking-normal text-border ml-1">optional</span>
      </label>
      <input
        :value="modelValue.base_url ?? ''"
        @input="update({ base_url: ($event.target as HTMLInputElement).value || null })"
        type="text"
        placeholder="https://api.kimi.com/coding/v1"
        class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
      />
    </div>
  </div>
</template>
