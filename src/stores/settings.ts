import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { Theme, ModelEntry } from '@/lib/types'

export type AppMode = 'code' | 'chat'

const STORAGE_THEME = 'ronna-theme'
const STORAGE_SIDEBAR = 'ronna-sidebar-collapsed'
const STORAGE_MODE = 'ronna-mode'
const STORAGE_CHAT_MODEL = 'ronna-chat-model-entry'

function loadModelEntry(): ModelEntry | null {
  const raw = localStorage.getItem(STORAGE_CHAT_MODEL)
  if (!raw) return null
  try {
    return JSON.parse(raw)
  } catch {
    return null
  }
}

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<Theme>(
    (localStorage.getItem(STORAGE_THEME) as Theme) ?? 'system'
  )

  const prefersDark = ref(
    typeof window !== 'undefined'
      && window.matchMedia('(prefers-color-scheme: dark)').matches,
  )

  const resolvedTheme = computed<'light' | 'dark'>(() => {
    if (theme.value === 'system') return prefersDark.value ? 'dark' : 'light'
    return theme.value
  })

  function applyTheme() {
    document.documentElement.classList.toggle('dark', resolvedTheme.value === 'dark')
  }

  function setTheme(t: Theme) {
    theme.value = t
    localStorage.setItem(STORAGE_THEME, t)
    applyTheme()
  }

  function cycleTheme() {
    if (theme.value !== 'system') {
      setTheme('system')
    } else {
      setTheme(prefersDark.value ? 'light' : 'dark')
    }
  }

  if (typeof window !== 'undefined') {
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', (e) => {
      prefersDark.value = e.matches
      if (theme.value === 'system') applyTheme()
    })
  }

  applyTheme()

  const sidebarCollapsed = ref(localStorage.getItem(STORAGE_SIDEBAR) === 'true')

  function toggleSidebar() {
    sidebarCollapsed.value = !sidebarCollapsed.value
    localStorage.setItem(STORAGE_SIDEBAR, String(sidebarCollapsed.value))
  }

  const mode = ref<AppMode>(
    (localStorage.getItem(STORAGE_MODE) as AppMode) ?? 'chat',
  )

  function setMode(m: AppMode) {
    mode.value = m
    localStorage.setItem(STORAGE_MODE, m)
  }

  const chatModelEntry = ref<ModelEntry | null>(loadModelEntry())

  function setChatModel(entry: ModelEntry) {
    chatModelEntry.value = entry
    localStorage.setItem(STORAGE_CHAT_MODEL, JSON.stringify(entry))
  }

  return {
    theme, resolvedTheme, setTheme, cycleTheme, applyTheme,
    sidebarCollapsed, toggleSidebar,
    mode, setMode,
    chatModelEntry, setChatModel,
  }
})
