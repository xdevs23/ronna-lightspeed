<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { useSessionsStore } from '@/stores/sessions'
import type { RoleDefinition } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const sessions = useSessionsStore()
const roles = ref<RoleDefinition[]>([])
const loading = ref(false)
const error = ref('')

onMounted(async () => {
  const projectPath = sessions.activeSession?.project_path
  if (!projectPath) return
  loading.value = true
  try {
    roles.value = await tauri.loadRoles(projectPath)
  } catch (e) {
    error.value = e instanceof Error ? e.message : 'Failed to load roles'
  } finally {
    loading.value = false
  }
})
</script>

<template>
  <div class="max-w-lg space-y-4">
    <p class="text-xs text-on-surface-secondary">
      Roles are loaded from <span class="font-mono text-on-surface">.ronna/roles/</span> in your project.
    </p>

    <div v-if="loading" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">Loading roles...</p>
    </div>

    <div v-else-if="error" class="py-8 text-center">
      <p class="text-xs text-error">{{ error }}</p>
    </div>

    <div v-else-if="!sessions.activeSession" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">Start a session to view project roles</p>
    </div>

    <div v-else-if="roles.length === 0" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">No roles defined. Run <span class="font-mono text-on-surface">ronna init</span> in your project.</p>
    </div>

    <div
      v-for="(role, i) in roles"
      :key="i"
      class="p-3 rounded-lg border border-border bg-bg/50 space-y-2"
    >
      <div class="flex items-center justify-between">
        <span class="text-xs font-semibold text-on-surface">{{ role.name }}</span>
        <span class="text-[10px] font-mono text-on-surface-muted">authority {{ role.authority }}</span>
      </div>
      <div class="flex items-center gap-4 text-[10px] text-on-surface-secondary">
        <span>Count: <span class="font-mono text-on-surface">{{ role.count }}</span></span>
        <span v-if="role.model">Model: <span class="font-mono text-on-surface">{{ role.model }}</span></span>
        <span v-if="role.skills.length > 0">Skills: <span class="font-mono text-on-surface">{{ role.skills.join(', ') }}</span></span>
      </div>
    </div>
  </div>
</template>
