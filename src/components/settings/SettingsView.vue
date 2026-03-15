<script setup lang="ts">
import { ref } from 'vue'
import { useRouter } from 'vue-router'
import { X } from 'lucide-vue-next'
import WindowControls from '@/components/layout/WindowControls.vue'
import ProvidersConfig from './ProvidersConfig.vue'
import SearchConfig from './SearchConfig.vue'
import RolesEditor from './RolesEditor.vue'
import SkillsManager from './SkillsManager.vue'
import ActionButton from '@/components/shared/ActionButton.vue'

const router = useRouter()

const activeTab = ref<'providers' | 'search' | 'roles' | 'skills'>('providers')
const tabs = [
  { id: 'providers' as const, label: 'Providers' },
  { id: 'search' as const, label: 'Search' },
  { id: 'roles' as const, label: 'Roles' },
  { id: 'skills' as const, label: 'Skills' },
]
</script>

<template>
  <div class="h-full flex flex-col items-center bg-surface">
    <!-- Drag region + window controls -->
    <div data-tauri-drag-region class="w-full flex items-center justify-end h-10 shrink-0 px-3">
      <WindowControls />
    </div>

    <!-- Header -->
    <header class="w-full max-w-2xl flex items-center justify-between px-6 pt-2 pb-6">
      <h1 class="text-2xl font-semibold text-on-surface tracking-tight">Settings</h1>
      <ActionButton
        @click="router.push('/session')"
        class="flex items-center justify-center w-8 h-8 rounded-[10px] text-on-surface-muted hover:text-on-surface-secondary bg-bg hover:bg-hover-on-surface transition-all duration-150"
      >
        <X class="w-4 h-4" />
      </ActionButton>
    </header>

    <!-- Segmented tab control -->
    <div class="w-full max-w-2xl px-6 pb-8">
      <div class="inline-flex p-1 rounded-xl bg-bg">
        <ActionButton
          v-for="tab in tabs"
          :key="tab.id"
          @click="activeTab = tab.id"
          class="px-4 py-1.5 rounded-[10px] text-[13px] font-medium transition-all duration-150"
          :class="[
            activeTab === tab.id
              ? 'bg-surface text-on-surface shadow-sm'
              : 'text-on-surface-muted hover:text-on-surface-secondary'
          ]"
        >
          {{ tab.label }}
        </ActionButton>
      </div>
    </div>

    <!-- Content -->
    <div class="w-full max-w-2xl flex-1 overflow-y-auto px-6 pb-10">
      <ProvidersConfig v-if="activeTab === 'providers'" />
      <SearchConfig v-else-if="activeTab === 'search'" />
      <RolesEditor v-else-if="activeTab === 'roles'" />
      <SkillsManager v-else />
    </div>
  </div>
</template>
