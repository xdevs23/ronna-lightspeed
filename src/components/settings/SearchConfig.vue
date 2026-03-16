<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import type { SearchProviderRow, SearchProviderType } from '@/lib/types'
import {
  listSearchProviderConfigs,
  listSearchProviders,
  saveSearchProvider,
  deleteSearchProvider,
} from '@/lib/tauri'
import { X, Plus, Trash2, Globe, Check, ChevronDown } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import PopoverTransition from '@/components/shared/PopoverTransition.vue'
import ModalTransition from '@/components/shared/ModalTransition.vue'

interface VirtualEntry {
  key: string
  display_name: string
}

const configs = ref<SearchProviderRow[]>([])
const virtualProviders = ref<VirtualEntry[]>([])

interface EditingState {
  id: string
  provider_type: SearchProviderType
  name: string
  api_key: string
}

const editing = ref<EditingState | null>(null)
const isNew = ref(false)
const vendorOpen = ref(false)
const saving = ref(false)

const SEARCH_VENDORS: { id: SearchProviderType; label: string; description: string }[] = [
  { id: 'serper', label: 'Serper', description: 'Google search results via Serper API' },
  { id: 'langsearch', label: 'LangSearch', description: 'Free hybrid web search API' },
]

const vendorLabel = (type: SearchProviderType) =>
  SEARCH_VENDORS.find((v) => v.id === type)?.label ?? type

onMounted(async () => {
  await refresh()
})

async function refresh() {
  configs.value = await listSearchProviderConfigs()

  const all = await listSearchProviders()
  virtualProviders.value = all
    .filter((p) => !p.requires_config)
    .map((p) => ({ key: p.key, display_name: p.display_name }))
}

const canSave = computed(() => {
  if (!editing.value || !editing.value.name.trim() || saving.value) return false
  return !!editing.value.api_key.trim()
})

function selectVendor(id: SearchProviderType) {
  if (!editing.value) return
  editing.value.provider_type = id
  vendorOpen.value = false
}

function addProvider() {
  editing.value = {
    id: crypto.randomUUID(),
    provider_type: 'serper',
    name: '',
    api_key: '',
  }
  isNew.value = true
}

function editProvider(row: SearchProviderRow) {
  editing.value = {
    id: row.id,
    provider_type: row.provider_type,
    name: row.name,
    api_key: row.api_key ?? '',
  }
  isNew.value = false
}

function closeModal() {
  editing.value = null
  isNew.value = false
  vendorOpen.value = false
}

async function saveEdit() {
  if (!editing.value || !canSave.value || saving.value) return
  const { id, provider_type, name, api_key } = editing.value

  saving.value = true
  try {
    await saveSearchProvider(id, provider_type, name, api_key || null)
  } catch {
    saving.value = false
    return
  }
  saving.value = false
  await refresh()
  closeModal()
}

async function removeProvider(id: string) {
  await deleteSearchProvider(id)
  configs.value = configs.value.filter((p) => p.id !== id)
  if (editing.value?.id === id) closeModal()
}

</script>

<template>
  <div class="space-y-6">
    <!-- Virtual providers (from model providers) -->
    <div v-if="virtualProviders.length > 0">
      <h3 class="text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-2.5">
        From model providers
      </h3>
      <div class="space-y-2">
        <div
          v-for="vp in virtualProviders"
          :key="vp.key"
          class="flex items-center gap-4 px-4 py-3.5 rounded-2xl bg-bg"
        >
          <div
            class="flex items-center justify-center w-8 h-8 rounded-xl bg-accent/10 shrink-0"
          >
            <Globe class="w-4 h-4 text-accent" />
          </div>
          <div class="flex-1 min-w-0">
            <span class="text-sm font-medium text-on-surface-raised">{{ vp.display_name }}</span>
            <p class="text-xs text-on-surface-raised-muted mt-0.5 font-mono truncate">{{ vp.key }}</p>
          </div>
          <span
            class="px-2 py-0.5 rounded-lg text-[11px] font-medium text-success bg-success/10"
          >
            Active
          </span>
        </div>
      </div>
    </div>

    <!-- Dedicated providers -->
    <div>
      <h3 class="text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-2.5">
        Search APIs
      </h3>

      <div v-if="configs.length > 0" class="space-y-2">
        <div
          v-for="row in configs"
          :key="row.id"
          @click="editProvider(row)"
          class="group flex items-center gap-4 px-4 py-3.5 rounded-2xl cursor-pointer transition-all duration-150 bg-bg hover:bg-hover-on-surface"
        >
          <div class="flex-1 min-w-0">
            <div class="flex items-center gap-2.5">
              <span class="text-sm font-medium text-on-surface-raised">{{ row.name }}</span>
              <span
                class="px-2 py-0.5 rounded-lg text-[11px] font-medium text-on-surface-raised-muted bg-border-subtle"
              >
                {{ vendorLabel(row.provider_type) }}
              </span>
            </div>
            <p class="text-xs text-on-surface-raised-muted mt-0.5 font-mono truncate">
              {{ row.api_key ? '\u2022'.repeat(8) + row.api_key.slice(-4) : 'No key' }}
            </p>
          </div>

          <ActionButton
            @click.stop="removeProvider(row.id)"
            class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg opacity-0 group-hover:opacity-100 text-on-surface-raised-muted hover:text-error transition-all duration-150"
          >
            <Trash2 class="w-4 h-4" />
          </ActionButton>
        </div>
      </div>

      <!-- Empty state -->
      <div
        v-if="configs.length === 0 && virtualProviders.length === 0 && !editing"
        class="flex flex-col items-center py-16"
      >
        <div class="w-12 h-12 rounded-2xl bg-bg flex items-center justify-center mb-4">
          <Globe class="w-6 h-6 text-on-surface-raised-muted" />
        </div>
        <p class="text-sm font-medium text-on-surface-raised-secondary mb-1">No search providers</p>
        <p class="text-xs text-on-surface-raised-muted mb-6">
          Add a search API or configure a model provider with search
        </p>
        <ActionButton
          @click="addProvider"
          class="flex items-center gap-2 px-4 py-2 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover transition-colors duration-150"
        >
          <Plus class="w-4 h-4" />
          Add search provider
        </ActionButton>
      </div>

      <!-- Add button -->
      <ActionButton
        v-if="configs.length > 0 || virtualProviders.length > 0"
        @click="addProvider"
        class="flex items-center gap-2 px-4 py-2.5 rounded-xl text-sm font-medium text-on-surface-raised-muted hover:text-on-surface-raised-secondary hover:bg-bg transition-all duration-150 mt-2"
      >
        <Plus class="w-4 h-4" />
        Add search provider
      </ActionButton>
    </div>

    <!-- Modal -->
    <ModalTransition :open="!!editing" @close="closeModal">
      <div
        v-if="editing"
        class="relative w-full max-w-md rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-5"
      >
        <!-- Header -->
        <div class="flex items-center justify-between">
          <h2 class="text-lg font-semibold text-on-surface-raised">
            {{ isNew ? 'New Search Provider' : 'Edit Search Provider' }}
          </h2>
          <ActionButton
            @click="closeModal"
            class="flex items-center justify-center w-7 h-7 rounded-[10px] text-on-surface-raised-muted hover:text-on-surface-raised-secondary bg-bg hover:bg-hover-on-surface transition-all duration-150"
          >
            <X class="w-3.5 h-3.5" />
          </ActionButton>
        </div>

        <div class="space-y-4">
          <!-- Vendor selector (new mode) -->
          <div v-if="isNew" class="relative">
            <label
              class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5"
              >Service</label
            >
            <ActionButton
              @click="vendorOpen = !vendorOpen"
              class="w-full flex items-center justify-between px-4 py-3 rounded-xl bg-bg hover:bg-hover-on-surface transition-all duration-150"
            >
              <div class="text-left">
                <span class="block text-sm font-medium text-on-surface-raised">{{
                  vendorLabel(editing.provider_type)
                }}</span>
                <span class="block text-xs text-on-surface-raised-muted mt-0.5">
                  {{
                    SEARCH_VENDORS.find((p) => p.id === editing?.provider_type)?.description
                  }}
                </span>
              </div>
              <ChevronDown
                class="w-4 h-4 shrink-0 text-on-surface-raised-muted transition-transform duration-150"
                :class="vendorOpen ? 'rotate-180' : ''"
              />
            </ActionButton>

            <PopoverTransition origin="bottom">
              <div
                v-if="vendorOpen"
                class="absolute z-10 left-0 right-0 mt-1.5 rounded-xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden"
              >
                <ActionButton
                  v-for="sv in SEARCH_VENDORS"
                  :key="sv.id"
                  @click="selectVendor(sv.id)"
                  class="w-full flex items-center gap-3 px-4 py-3 text-left transition-colors duration-100"
                  :class="
                    editing.provider_type === sv.id ? 'bg-bg' : 'hover:bg-bg/50'
                  "
                >
                  <div class="flex-1 min-w-0">
                    <span class="block text-sm font-medium text-on-surface-raised">{{
                      sv.label
                    }}</span>
                    <span class="block text-xs text-on-surface-raised-muted mt-0.5">{{
                      sv.description
                    }}</span>
                  </div>
                  <Check
                    v-if="editing.provider_type === sv.id"
                    class="w-4 h-4 shrink-0 text-accent"
                  />
                </ActionButton>
              </div>
            </PopoverTransition>
          </div>

          <!-- Vendor badge (edit mode) -->
          <div v-else>
            <label
              class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5"
              >Service</label
            >
            <div class="px-4 py-3 rounded-xl bg-bg">
              <span class="text-sm font-medium text-on-surface-raised">{{
                vendorLabel(editing.provider_type)
              }}</span>
            </div>
          </div>

          <!-- Name -->
          <div>
            <label
              class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5"
              >Name</label
            >
            <input
              v-model="editing.name"
              type="text"
              :placeholder="vendorLabel(editing.provider_type) + ' Search'"
              class="w-full px-3.5 py-2.5 rounded-xl text-sm bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
            />
          </div>

          <!-- API Key -->
          <div>
            <label
              class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5"
              >API Key</label
            >
            <input
              v-model="editing.api_key"
              type="password"
              placeholder="Enter API key"
              class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
            />
          </div>
        </div>

        <!-- Actions -->
        <div class="flex items-center justify-end gap-2 pt-1">
          <ActionButton
            @click="closeModal"
            class="px-4 py-2 rounded-xl text-sm font-medium text-on-surface-raised-muted hover:text-on-surface-raised-secondary transition-colors duration-150"
          >
            Cancel
          </ActionButton>
          <ActionButton
            @click="saveEdit"
            :disabled="!canSave"
            class="flex items-center gap-2 px-5 py-2 rounded-xl text-sm font-medium bg-accent text-on-accent hover:bg-accent-hover disabled:opacity-30 transition-all duration-150"
          >
            <div
              v-if="saving"
              class="w-3.5 h-3.5 border-2 border-on-accent border-t-transparent rounded-full animate-spin"
            />
            {{ saving ? 'Saving...' : isNew ? 'Add' : 'Save' }}
          </ActionButton>
        </div>
      </div>
    </ModalTransition>
  </div>
</template>
