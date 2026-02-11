<script setup lang="ts">
import { ref } from 'vue'
import { useRouter } from 'vue-router'
import ProvidersConfig from './ProvidersConfig.vue'
import RolesEditor from './RolesEditor.vue'
import SkillsManager from './SkillsManager.vue'

const router = useRouter()

const activeTab = ref<'providers' | 'roles' | 'skills'>('providers')
const tabs = [
  { id: 'providers' as const, label: 'Providers' },
  { id: 'roles' as const, label: 'Roles' },
  { id: 'skills' as const, label: 'Skills' },
]
</script>

<template>
  <div class="h-full flex flex-col items-center bg-surface">
    <!-- Header -->
    <header class="w-full max-w-2xl flex items-center justify-between px-6 pt-10 pb-6">
      <h1 class="text-2xl font-semibold text-text-primary tracking-tight">Settings</h1>
      <button
        @click="router.push('/session')"
        class="flex items-center justify-center w-8 h-8 rounded-[10px] text-text-muted hover:text-text-secondary bg-bg hover:bg-surface-hover transition-all duration-150"
      >
        <svg class="w-4 h-4" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2">
          <path stroke-linecap="round" stroke-linejoin="round" d="M6 18L18 6M6 6l12 12" />
        </svg>
      </button>
    </header>

    <!-- Segmented tab control -->
    <div class="w-full max-w-2xl px-6 pb-8">
      <div class="inline-flex p-1 rounded-xl bg-bg">
        <button
          v-for="tab in tabs"
          :key="tab.id"
          @click="activeTab = tab.id"
          class="px-4 py-1.5 rounded-[10px] text-[13px] font-medium transition-all duration-150"
          :class="[
            activeTab === tab.id
              ? 'bg-surface text-text-primary shadow-sm'
              : 'text-text-muted hover:text-text-secondary'
          ]"
        >
          {{ tab.label }}
        </button>
      </div>
    </div>

    <!-- Content -->
    <div class="w-full max-w-2xl flex-1 overflow-y-auto px-6 pb-10">
      <ProvidersConfig v-if="activeTab === 'providers'" />
      <RolesEditor v-else-if="activeTab === 'roles'" />
      <SkillsManager v-else />
    </div>
  </div>
</template>
