import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { TrackedProject } from '@/lib/types'
import * as tauri from '@/lib/tauri'

export const useProjectsStore = defineStore('projects', () => {
  const projects = ref<TrackedProject[]>([])
  const expandedIds = ref<Set<string>>(new Set())

  const sorted = computed(() =>
    [...projects.value].sort((a, b) => a.name.localeCompare(b.name)),
  )

  function isExpanded(id: string) {
    return expandedIds.value.has(id)
  }

  function toggleExpanded(id: string) {
    const next = new Set(expandedIds.value)
    if (next.has(id)) {
      next.delete(id)
    } else {
      next.add(id)
    }
    expandedIds.value = next
  }

  let loaded = false

  async function load() {
    projects.value = await tauri.listProjects()
    loaded = true
  }

  async function ensureLoaded() {
    if (!loaded) await load()
  }

  async function add(path: string) {
    const name = path.split('/').pop() ?? path
    const project: TrackedProject = {
      id: crypto.randomUUID(),
      name,
      path,
    }
    await tauri.addProject(project)
    projects.value = [...projects.value, project]
    expandedIds.value = new Set([...expandedIds.value, project.id])
  }

  async function untrack(id: string) {
    await tauri.untrackProject(id)
    projects.value = projects.value.filter((p) => p.id !== id)
    const next = new Set(expandedIds.value)
    next.delete(id)
    expandedIds.value = next
  }

  function byPath(path: string) {
    return projects.value.find((p) => p.path === path)
  }

  return { projects, sorted, isExpanded, toggleExpanded, load, ensureLoaded, add, untrack, byPath }
})
