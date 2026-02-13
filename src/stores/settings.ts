import { defineStore } from 'pinia'
import { ref } from 'vue'
import type { Theme } from '@/lib/types'

export type AppMode = 'code' | 'chat'

const STORAGE_THEME = 'ronna-theme'
const STORAGE_SIDEBAR = 'ronna-sidebar-collapsed'
const STORAGE_MODE = 'ronna-mode'
const STORAGE_PROVIDER = 'ronna-chat-provider'
const STORAGE_MODEL = 'ronna-chat-model'

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<Theme>(
    (localStorage.getItem(STORAGE_THEME) as Theme) ?? 'system'
  )

  function resolvedTheme(): 'light' | 'dark' {
    if (theme.value === 'system') {
      return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
    }
    return theme.value
  }

  function applyTheme() {
    const resolved = resolvedTheme()
    document.documentElement.classList.toggle('dark', resolved === 'dark')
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
      const prefersDark = window.matchMedia('(prefers-color-scheme: dark)').matches
      setTheme(prefersDark ? 'light' : 'dark')
    }
  }

  if (typeof window !== 'undefined') {
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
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

  const chatProviderId = ref(localStorage.getItem(STORAGE_PROVIDER) ?? '')
  const chatModel = ref(localStorage.getItem(STORAGE_MODEL) ?? '')

  function setChatProvider(id: string) {
    chatProviderId.value = id
    localStorage.setItem(STORAGE_PROVIDER, id)
  }

  function setChatModel(model: string) {
    chatModel.value = model
    localStorage.setItem(STORAGE_MODEL, model)
  }

  return {
    theme, resolvedTheme, setTheme, cycleTheme, applyTheme,
    sidebarCollapsed, toggleSidebar,
    mode, setMode,
    chatProviderId, chatModel, setChatProvider, setChatModel,
  }
})
