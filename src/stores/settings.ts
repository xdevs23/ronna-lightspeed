import { defineStore } from 'pinia'
import { ref } from 'vue'
import type { Theme } from '@/lib/types'

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<Theme>(
    (localStorage.getItem('ronna-theme') as Theme) ?? 'system'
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
    localStorage.setItem('ronna-theme', t)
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

  const sidebarCollapsed = ref(localStorage.getItem('ronna-sidebar-collapsed') === 'true')

  function toggleSidebar() {
    sidebarCollapsed.value = !sidebarCollapsed.value
    localStorage.setItem('ronna-sidebar-collapsed', String(sidebarCollapsed.value))
  }

  return { theme, resolvedTheme, setTheme, cycleTheme, applyTheme, sidebarCollapsed, toggleSidebar }
})
