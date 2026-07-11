<script setup lang="ts">
import { ref, computed, onMounted, watch, nextTick } from 'vue'
import type { ProviderInstance, ProviderType, HttpProviderConfig, ClaudeCodeConfig, KimiConfig } from '@/lib/types'
import {
  listProviderInstances,
  saveProviderInstance,
  deleteProviderInstance,
  getProviderConfig,
  providerPreflight,
} from '@/lib/tauri'
import { useModelCatalog } from '@/stores/models'
import { X, Plus, Trash2, Server, ChevronDown, Check } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'
import ModalTransition from '@/components/shared/ModalTransition.vue'
import HttpProviderForm from '@/components/providers/HttpProviderForm.vue'
import KimiProviderForm from '@/components/providers/KimiProviderForm.vue'
import ClaudeCodeForm from '@/components/providers/ClaudeCodeForm.vue'

const catalog = useModelCatalog()
const instances = ref<ProviderInstance[]>([])

interface EditingState {
  id: string
  type: ProviderType
  name: string
  config: unknown
}

const editing = ref<EditingState | null>(null)
const isNew = ref(false)
const vendorOpen = ref(false)
const saving = ref(false)
const preflightRunning = ref(false)
const preflightLog = ref<string[]>([])
const preflightDone = ref<'success' | 'error' | null>(null)
const logContainer = ref<HTMLElement | null>(null)

watch(preflightLog, () => {
  nextTick(() => {
    if (logContainer.value) {
      logContainer.value.scrollTop = logContainer.value.scrollHeight
    }
  })
})

onMounted(async () => {
  instances.value = await listProviderInstances()
})

const PROVIDER_VENDORS: { id: ProviderType; label: string; description: string }[] = [
  { id: 'anthropic', label: 'Anthropic', description: 'Claude models via Messages API' },
  { id: 'openai', label: 'OpenAI', description: 'GPT, o-series, or any compatible API' },
  { id: 'openrouter', label: 'OpenRouter', description: 'Unified access to hundreds of models' },
  { id: 'mistral', label: 'Mistral', description: 'Mistral models via La Plateforme' },
  { id: 'kimi-for-coding', label: 'Kimi for Coding', description: 'Kimi K2 models via OAuth device flow' },
  { id: 'claude_code', label: 'Claude Code', description: 'Claude CLI with tool use and agentic coding' },
]

const vendorLabel = (type: ProviderType) =>
  PROVIDER_VENDORS.find((v) => v.id === type)?.label ?? type

function defaultConfig(type: ProviderType): HttpProviderConfig | ClaudeCodeConfig | KimiConfig {
  if (type === 'claude_code') {
    return {
      source: 'auto_detect',
      flake_url: null,
      binary_path: null,
      use_subscription: true,
      api_key: null,
    }
  }
  if (type === 'kimi-for-coding') {
    return { base_url: null, access_token: null, refresh_token: null, expires_at: null }
  }
  return { api_key: '', base_url: null }
}

const canSave = computed(() => {
  if (!editing.value || !editing.value.name.trim() || saving.value || preflightRunning.value || preflightDone.value) return false
  const { type, config } = editing.value

  if (type === 'claude_code') {
    const cc = config as ClaudeCodeConfig
    if (cc.source === 'nix_flake' && !cc.flake_url?.trim()) return false
    if (cc.source === 'absolute_path' && !cc.binary_path?.trim()) return false
    if (!cc.use_subscription && !cc.api_key?.trim()) return false
    return true
  }

  if (type === 'kimi-for-coding') {
    const kc = config as KimiConfig
    return !!kc.access_token?.trim()
  }

  const http = config as HttpProviderConfig
  return !!http.api_key?.trim()
})

function selectVendor(id: ProviderType) {
  if (!editing.value) return
  editing.value.type = id
  editing.value.config = defaultConfig(id)
  vendorOpen.value = false
}

function addProvider() {
  editing.value = {
    id: crypto.randomUUID(),
    type: 'anthropic',
    name: '',
    config: defaultConfig('anthropic'),
  }
  isNew.value = true
}

async function editProvider(instance: ProviderInstance) {
  const config = await getProviderConfig(instance.id)
  editing.value = {
    id: instance.id,
    type: instance.type,
    name: instance.name,
    config,
  }
  isNew.value = false
}

function closeModal() {
  editing.value = null
  isNew.value = false
  vendorOpen.value = false
  preflightLog.value = []
  preflightDone.value = null
}

function cancelEdit() {
  if (preflightRunning.value) return
  closeModal()
}

async function saveEdit() {
  if (!editing.value || !canSave.value || saving.value) return
  const { id, type, name, config } = editing.value

  saving.value = true
  try {
    await saveProviderInstance(id, type, name, config)
  } catch (err) {
    saving.value = false
    return
  }
  saving.value = false

  if (type === 'claude_code') {
    preflightRunning.value = true
    preflightLog.value = ['Initializing...']
    try {
      await providerPreflight(id, (msg) => {
        preflightLog.value = [...preflightLog.value, msg]
      })
      preflightDone.value = 'success'
      preflightLog.value = [...preflightLog.value, 'Done.']
    } catch (err) {
      preflightDone.value = 'error'
      preflightLog.value = [...preflightLog.value, `Error: ${err}`]
    }
    preflightRunning.value = false
    instances.value = await listProviderInstances()
    catalog.invalidate()
    return
  }

  instances.value = await listProviderInstances()
  catalog.invalidate()
  closeModal()
}

async function removeProvider(id: string) {
  await deleteProviderInstance(id)
  instances.value = instances.value.filter((p) => p.id !== id)
  catalog.invalidate()
  if (editing.value?.id === id) closeModal()
}
</script>

<template>
  <div class="space-y-4">
    <!-- Provider list -->
    <div v-if="instances.length > 0" class="space-y-2">
      <div
        v-for="instance in instances"
        :key="instance.id"
        @click="editProvider(instance)"
        class="group flex items-center gap-4 px-4 py-3.5 rounded-2xl cursor-pointer transition-all duration-150 bg-bg hover:bg-hover-on-surface"
      >
        <div class="flex-1 min-w-0">
          <div class="flex items-center gap-2.5">
            <span class="text-sm font-medium text-on-surface-raised">{{ instance.name }}</span>
            <span class="px-2 py-0.5 rounded-lg text-[11px] font-medium text-on-surface-raised-muted bg-border-subtle">
              {{ vendorLabel(instance.type) }}
            </span>
          </div>
          <p v-if="instance.subtitle" class="text-xs text-on-surface-raised-muted mt-0.5 truncate font-mono">
            {{ instance.subtitle }}
          </p>
        </div>
        <ActionButton
          @click.stop="removeProvider(instance.id)"
          class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg opacity-0 group-hover:opacity-100 text-on-surface-raised-muted hover:text-error transition-all duration-150"
        >
          <Trash2 class="w-4 h-4" />
        </ActionButton>
      </div>
    </div>

    <!-- Empty state -->
    <div v-if="instances.length === 0 && !editing" class="flex flex-col items-center py-16">
      <div class="w-12 h-12 rounded-2xl bg-bg flex items-center justify-center mb-4">
        <Server class="w-6 h-6 text-on-surface-raised-muted" />
      </div>
      <p class="text-sm font-medium text-on-surface-raised-secondary mb-1">No providers configured</p>
      <p class="text-xs text-on-surface-raised-muted mb-6">Add an API provider to start using models</p>
      <ActionButton
        @click="addProvider"
        class="flex items-center gap-2 px-4 py-2 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover transition-colors duration-150"
      >
        <Plus class="w-4 h-4" />
        Add provider
      </ActionButton>
    </div>

    <!-- Add button (when providers exist) -->
    <ActionButton
      v-if="instances.length > 0 && !editing"
      @click="addProvider"
      class="flex items-center gap-2 px-4 py-2.5 rounded-xl text-sm font-medium text-on-surface-raised-muted hover:text-on-surface-raised-secondary hover:bg-bg transition-all duration-150"
    >
      <Plus class="w-4 h-4" />
      Add provider
    </ActionButton>

    <!-- Modal -->
    <ModalTransition :open="!!editing" @close="cancelEdit">
      <div v-if="editing" class="relative w-full max-w-md rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-5">
        <!-- Header -->
        <div class="flex items-center justify-between">
          <h2 class="text-lg font-semibold text-on-surface-raised">
            {{ isNew ? 'New Provider' : 'Edit Provider' }}
          </h2>
          <ActionButton
            @click="cancelEdit"
            class="flex items-center justify-center w-7 h-7 rounded-[10px] text-on-surface-raised-muted hover:text-on-surface-raised-secondary bg-bg hover:bg-hover-on-surface transition-all duration-150"
          >
            <X class="w-3.5 h-3.5" />
          </ActionButton>
        </div>

        <div class="space-y-4">
          <!-- Vendor selector (new mode) -->
          <div v-if="isNew" class="relative">
            <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">Vendor</label>
            <ActionButton
              @click="vendorOpen = !vendorOpen"
              class="w-full flex items-center justify-between px-4 py-3 rounded-xl bg-bg hover:bg-hover-on-surface transition-all duration-150"
            >
              <div class="text-left">
                <span class="block text-sm font-medium text-on-surface-raised">{{ vendorLabel(editing.type) }}</span>
                <span class="block text-xs text-on-surface-raised-muted mt-0.5">
                  {{ PROVIDER_VENDORS.find(p => p.id === editing?.type)?.description }}
                </span>
              </div>
              <ChevronDown
                class="w-4 h-4 shrink-0 text-on-surface-raised-muted transition-transform duration-150"
                :class="vendorOpen ? 'rotate-180' : ''"
              />
            </ActionButton>

            <PopoverTransition origin="bottom">
              <div v-if="vendorOpen" class="absolute z-10 left-0 right-0 mt-1.5 rounded-xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden">
                <ActionButton
                  v-for="pt in PROVIDER_VENDORS"
                  :key="pt.id"
                  @click="selectVendor(pt.id)"
                  class="w-full flex items-center gap-3 px-4 py-3 text-left transition-colors duration-100"
                  :class="editing.type === pt.id ? 'bg-bg' : 'hover:bg-bg/50'"
                >
                  <div class="flex-1 min-w-0">
                    <span class="block text-sm font-medium text-on-surface-raised">{{ pt.label }}</span>
                    <span class="block text-xs text-on-surface-raised-muted mt-0.5">{{ pt.description }}</span>
                  </div>
                  <Check v-if="editing.type === pt.id" class="w-4 h-4 shrink-0 text-accent" />
                </ActionButton>
              </div>
            </PopoverTransition>
          </div>

          <!-- Vendor badge (edit mode — type is fixed) -->
          <div v-else>
            <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">Vendor</label>
            <div class="px-4 py-3 rounded-xl bg-bg">
              <span class="text-sm font-medium text-on-surface-raised">{{ vendorLabel(editing.type) }}</span>
            </div>
          </div>

          <!-- Name -->
          <div>
            <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">Name</label>
            <input
              v-model="editing.name"
              type="text"
              :placeholder="vendorLabel(editing.type) + ' Production'"
              class="w-full px-3.5 py-2.5 rounded-xl text-sm bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
            />
          </div>

          <!-- Dynamic config form -->
          <KimiProviderForm
            v-if="editing.type === 'kimi-for-coding'"
            :model-value="(editing.config as KimiConfig)"
            @update:model-value="editing.config = $event"
          />
          <HttpProviderForm
            v-else-if="editing.type !== 'claude_code'"
            :model-value="(editing.config as HttpProviderConfig)"
            @update:model-value="editing.config = $event"
            :vendor="(editing.type as 'anthropic' | 'openai' | 'openrouter' | 'mistral')"
          />
          <ClaudeCodeForm
            v-else
            :model-value="(editing.config as ClaudeCodeConfig)"
            @update:model-value="editing.config = $event"
          />

          <!-- Preflight log -->
          <div v-if="preflightLog.length > 0" class="space-y-2">
            <div class="flex items-center gap-2">
              <div
                v-if="preflightRunning"
                class="w-3.5 h-3.5 border-2 border-accent border-t-transparent rounded-full animate-spin shrink-0"
              />
              <span
                v-if="preflightDone === 'success'"
                class="w-2 h-2 rounded-full bg-success shrink-0"
              />
              <span
                v-if="preflightDone === 'error'"
                class="w-2 h-2 rounded-full bg-error shrink-0"
              />
              <span class="text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider">
                {{ preflightRunning ? 'Building' : preflightDone === 'success' ? 'Complete' : 'Failed' }}
              </span>
            </div>
            <div
              ref="logContainer"
              class="max-h-40 overflow-y-auto rounded-xl bg-bg px-4 py-3 font-mono text-[11px] leading-relaxed text-on-surface-raised-secondary"
            >
              <div v-for="(line, i) in preflightLog" :key="i">{{ line }}</div>
            </div>
          </div>
        </div>

        <!-- Actions -->
        <div class="flex items-center justify-end gap-2 pt-1">
          <template v-if="preflightDone">
            <ActionButton
              @click="closeModal"
              class="px-5 py-2 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover transition-all duration-150"
            >
              {{ preflightDone === 'success' ? 'Done' : 'Close' }}
            </ActionButton>
          </template>
          <template v-else>
            <ActionButton
              @click="cancelEdit"
              :disabled="preflightRunning"
              class="px-4 py-2 rounded-xl text-sm font-medium text-on-surface-raised-muted hover:text-on-surface-raised-secondary disabled:opacity-30 transition-colors duration-150"
            >
              Cancel
            </ActionButton>
            <ActionButton
              @click="saveEdit"
              :disabled="!canSave"
              class="flex items-center gap-2 px-5 py-2 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover disabled:opacity-30 transition-all duration-150"
            >
              <div v-if="saving" class="w-3.5 h-3.5 border-2 border-on-accent border-t-transparent rounded-full animate-spin" />
              {{ saving ? 'Saving...' : preflightRunning ? 'Building...' : isNew ? 'Add' : 'Save' }}
            </ActionButton>
          </template>
        </div>
      </div>
    </ModalTransition>
  </div>
</template>
