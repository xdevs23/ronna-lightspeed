<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { useSessionsStore } from '@/stores/sessions'
import type { SkillDefinition } from '@/lib/types'
import * as tauri from '@/lib/tauri'
import { ChevronDown } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const sessions = useSessionsStore()
const skills = ref<SkillDefinition[]>([])
const loading = ref(false)
const error = ref('')
const expanded = ref<string | null>(null)

function toggle(name: string) {
  expanded.value = expanded.value === name ? null : name
}

onMounted(async () => {
  const projectPath = sessions.activeSession?.project_path
  if (!projectPath) return
  loading.value = true
  try {
    skills.value = await tauri.loadSkills(projectPath)
  } catch (e) {
    error.value = e instanceof Error ? e.message : 'Failed to load skills'
  } finally {
    loading.value = false
  }
})
</script>

<template>
  <div class="max-w-lg space-y-4">
    <p class="text-xs text-on-surface-secondary">
      Skills are loaded from <span class="font-mono text-on-surface">.ronna/skills/</span> in your project.
    </p>

    <div v-if="loading" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">Loading skills...</p>
    </div>

    <div v-else-if="error" class="py-8 text-center">
      <p class="text-xs text-error">{{ error }}</p>
    </div>

    <div v-else-if="!sessions.activeSession" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">Start a session to view project skills</p>
    </div>

    <div v-else-if="skills.length === 0" class="py-8 text-center">
      <p class="text-xs text-on-surface-muted">No skills defined. Add <span class="font-mono text-on-surface">.toml</span> files to your skills directory.</p>
    </div>

    <div
      v-for="skill in skills"
      :key="skill.name"
      class="rounded-xl border border-border bg-bg/50 overflow-hidden"
    >
      <ActionButton
        @click="toggle(skill.name)"
        class="w-full flex items-center justify-between px-3 py-2.5 text-left hover:bg-hover-on-surface transition-colors duration-150"
      >
        <div class="flex items-center gap-2.5">
          <div class="h-1.5 w-1.5 rounded-full bg-accent/60" />
          <span class="text-sm font-medium text-on-surface">{{ skill.name }}</span>
        </div>
        <ChevronDown
          class="w-3.5 h-3.5 text-on-surface-muted transition-transform duration-150"
          :class="expanded === skill.name ? 'rotate-180' : ''"
        />
      </ActionButton>

      <div v-if="expanded === skill.name" class="px-3 pb-3 space-y-2 border-t border-border">
        <p class="pt-2 text-xs text-on-surface-secondary">{{ skill.description }}</p>
        <div v-if="skill.script" class="flex items-center gap-1.5">
          <span class="text-[10px] font-mono text-on-surface-muted">script:</span>
          <span class="text-[10px] font-mono text-on-surface">{{ skill.script }}</span>
        </div>
        <div class="mt-1">
          <p class="text-[10px] font-semibold uppercase tracking-widest text-on-surface-muted mb-1">Instructions</p>
          <pre class="text-[11px] font-mono text-on-surface-secondary whitespace-pre-wrap leading-relaxed bg-bg rounded-lg px-2.5 py-2 max-h-48 overflow-y-auto select-text">{{ skill.instructions }}</pre>
        </div>
      </div>
    </div>
  </div>
</template>
