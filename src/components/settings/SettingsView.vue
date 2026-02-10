<script setup lang="ts">
import { ref } from 'vue'
import KeysConfig from './KeysConfig.vue'
import RolesEditor from './RolesEditor.vue'
import SkillsManager from './SkillsManager.vue'

const activeTab = ref<'keys' | 'roles' | 'skills'>('keys')
const tabs = [
  { id: 'keys' as const, label: 'API Keys' },
  { id: 'roles' as const, label: 'Roles' },
  { id: 'skills' as const, label: 'Skills' },
]
</script>

<template>
  <div class="h-full flex flex-col">
    <div class="flex items-center gap-1 px-4 pt-4 pb-3">
      <button
        v-for="tab in tabs"
        :key="tab.id"
        @click="activeTab = tab.id"
        class="px-3 py-1.5 rounded-md text-xs font-medium transition-colors"
        :class="[
          activeTab === tab.id
            ? 'bg-zinc-200 dark:bg-zinc-800 text-zinc-800 dark:text-zinc-200'
            : 'text-zinc-500 dark:text-zinc-500 hover:text-zinc-700 dark:hover:text-zinc-300'
        ]"
      >
        {{ tab.label }}
      </button>
    </div>

    <div class="flex-1 overflow-y-auto px-4 pb-6">
      <KeysConfig v-if="activeTab === 'keys'" />
      <RolesEditor v-else-if="activeTab === 'roles'" />
      <SkillsManager v-else />
    </div>
  </div>
</template>
