<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import type { KimiConfig } from '@/lib/types'
import { startProviderAuth, pollProviderAuth, getProviderConfig, saveProviderConfig } from '@/lib/tauri'
import { open } from '@tauri-apps/plugin-shell'
import { ExternalLink, Loader2, Check, AlertCircle, X } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModalTransition from '@/components/shared/ModalTransition.vue'

const props = defineProps<{
  providerId: string
  open: boolean
}>()

const emit = defineEmits<{
  close: []
  success: []
}>()

const config = ref<KimiConfig>({ base_url: null, access_token: null, refresh_token: null, expires_at: null })
const loading = ref(false)
const status = ref<'idle' | 'starting' | 'polling' | 'done' | 'error'>('idle')
const error = ref('')
const authData = ref<Record<string, unknown> | null>(null)

const isAuthenticated = computed(() => !!config.value.access_token)

async function loadConfig() {
  loading.value = true
  try {
    const result = await getProviderConfig(props.providerId)
    config.value = result as KimiConfig
  } catch (e) {
    console.error('Failed to load config:', e)
  } finally {
    loading.value = false
  }
}

async function startAuth() {
  status.value = 'starting'
  error.value = ''
  try {
    const result = await startProviderAuth('kimi-for-coding', config.value)
    authData.value = result
    status.value = 'polling'

    // Open approval page automatically
    const uri = result.verification_uri_complete
      ? String(result.verification_uri_complete)
      : result.verification_uri
        ? String(result.verification_uri)
        : ''
    if (uri) {
      await open(uri)
    }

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

    const result = await pollProviderAuth('kimi-for-coding', config.value, pollData)

    config.value = {
      ...config.value,
      access_token: (result.access_token as string) ?? null,
      refresh_token: (result.refresh_token as string) ?? null,
      expires_at: (result.expires_at as number) ?? null,
    }

    await saveProviderConfig(props.providerId, config.value)

    status.value = 'done'
    emit('success')
    setTimeout(() => emit('close'), 800)
  } catch (e) {
    error.value = String(e)
    status.value = 'error'
  }
}

const verificationUri = computed(() =>
  authData.value?.verification_uri_complete
    ? String(authData.value.verification_uri_complete)
    : authData.value?.verification_uri
      ? String(authData.value.verification_uri)
      : '',
)

// Load config when dialog opens, then auto-start auth if not authenticated
watch(() => props.open, async (isOpen) => {
  if (isOpen) {
    await loadConfig()
    if (!isAuthenticated.value) {
      startAuth()
    }
  }
})
</script>

<template>
  <ModalTransition :open="open" @close="emit('close')">
    <div class="w-[28rem] max-w-[calc(100vw-2rem)] bg-surface-raised rounded-2xl shadow-xl ring-1 ring-border p-6">
      <!-- Header -->
      <div class="flex items-center justify-between mb-6">
        <div class="flex items-center gap-2">
          <span class="text-sm font-semibold text-on-surface">Kimi Sign In</span>
        </div>
        <ActionButton
          @click="emit('close')"
          class="flex items-center justify-center w-7 h-7 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-all duration-150"
        >
          <X class="w-4 h-4" />
        </ActionButton>
      </div>

      <!-- Already authenticated -->
      <div
        v-if="isAuthenticated"
        class="flex items-center gap-3 px-4 py-3 rounded-xl bg-success/10 text-success text-sm"
      >
        <Check class="w-4 h-4 shrink-0" />
        <span>Already authenticated</span>
      </div>

      <!-- Auth flow -->
      <div v-else class="space-y-4">
        <p class="text-sm text-on-surface-raised-muted">
          Connect your Kimi account to use Kimi models.
        </p>

        <ActionButton
          @click="startAuth"
          :disabled="status === 'starting' || status === 'polling' || loading"
          class="w-full flex items-center justify-center gap-2 px-4 py-2.5 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover disabled:opacity-50 transition-all duration-150"
        >
          <Loader2 v-if="status === 'starting' || status === 'polling' || loading" class="w-3.5 h-3.5 animate-spin" />
          <span v-if="loading">Loading...</span>
          <span v-else-if="status === 'starting'">Starting...</span>
          <span v-else-if="status === 'polling'">Waiting for approval...</span>
          <span v-else>Connect with Kimi</span>
        </ActionButton>

        <!-- Polling state -->
        <div v-if="status === 'polling' && authData" class="space-y-3 p-4 rounded-xl bg-bg">
          <div class="flex items-center gap-2">
            <span class="text-sm text-on-surface-raised-muted">Your code:</span>
            <span class="font-mono text-sm font-semibold bg-surface px-3 py-1 rounded-lg">{{ authData.user_code }}</span>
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

        <!-- Done -->
        <div v-if="status === 'done'" class="flex items-center gap-2 text-success text-sm">
          <Check class="w-4 h-4 shrink-0" />
          <span>Successfully connected!</span>
        </div>

        <!-- Error -->
        <div v-if="status === 'error'" class="flex items-center gap-2 text-error text-sm">
          <AlertCircle class="w-4 h-4 shrink-0" />
          <span>{{ error }}</span>
        </div>
      </div>
    </div>
  </ModalTransition>
</template>
