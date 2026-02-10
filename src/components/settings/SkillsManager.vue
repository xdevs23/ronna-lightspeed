<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { useSessionsStore } from '@/stores/sessions'
import type { SkillDefinition } from '@/lib/types'
import * as tauri from '@/lib/tauri'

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
    <p class="text-xs text-zinc-500 dark:text-zinc-500">
      Skills are loaded from <span class="font-mono text-zinc-600 dark:text-zinc-400">.ronna/skills/</span> in your project.
    </p>

    <div v-if="loading" class="py-8 text-center">
      <p class="text-xs text-zinc-400 dark:text-zinc-600">Loading skills...</p>
    </div>

    <div v-else-if="error" class="py-8 text-center">
      <p class="text-xs text-red-500">{{ error }}</p>
    </div>

    <div v-else-if="!sessions.activeSession" class="py-8 text-center">
      <p class="text-xs text-zinc-400 dark:text-zinc-600">Start a session to view project skills</p>
    </div>

    <div v-else-if="skills.length === 0" class="py-8 text-center">
      <p class="text-xs text-zinc-400 dark:text-zinc-600">No skills defined. Add <span class="font-mono text-zinc-600 dark:text-zinc-400">.toml</span> files to your skills directory.</p>
    </div>

    <div
      v-for="skill in skills"
      :key="skill.name"
      class="rounded-lg border border-zinc-200 dark:border-zinc-800 bg-zinc-100/50 dark:bg-zinc-900/50 overflow-hidden"
    >
      <button
        @click="toggle(skill.name)"
        class="w-full flex items-center justify-between px-3 py-2.5 text-left hover:bg-zinc-200/40 dark:hover:bg-zinc-800/40 transition-colors"
      >
        <div class="flex items-center gap-2.5">
          <div class="h-1.5 w-1.5 rounded-full bg-ronna-500/60" />
          <span class="text-sm font-medium text-zinc-800 dark:text-zinc-200">{{ skill.name }}</span>
        </div>
        <svg
          class="w-3.5 h-3.5 text-zinc-400 transition-transform"
          :class="expanded === skill.name ? 'rotate-180' : ''"
          fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2"
        >
          <path stroke-linecap="round" stroke-linejoin="round" d="M19 9l-7 7-7-7" />
        </svg>
      </button>

      <div v-if="expanded === skill.name" class="px-3 pb-3 space-y-2 border-t border-zinc-200 dark:border-zinc-800">
        <p class="pt-2 text-xs text-zinc-500 dark:text-zinc-400">{{ skill.description }}</p>
        <div v-if="skill.script" class="flex items-center gap-1.5">
          <span class="text-[10px] font-mono text-zinc-400 dark:text-zinc-600">script:</span>
          <span class="text-[10px] font-mono text-zinc-600 dark:text-zinc-400">{{ skill.script }}</span>
        </div>
        <div class="mt-1">
          <p class="text-[10px] font-semibold uppercase tracking-widest text-zinc-400 dark:text-zinc-600 mb-1">Instructions</p>
          <pre class="text-[11px] font-mono text-zinc-600 dark:text-zinc-400 whitespace-pre-wrap leading-relaxed bg-zinc-200/40 dark:bg-zinc-800/40 rounded-md px-2.5 py-2 max-h-48 overflow-y-auto">{{ skill.instructions }}</pre>
        </div>
      </div>
    </div>
  </div>
</template>
