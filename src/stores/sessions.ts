import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { SessionInfo, SessionState } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const VALID_STATES: Set<string> = new Set<SessionState>(['draft', 'running', 'shutting_down', 'stopped'])

export const useSessionsStore = defineStore('sessions', () => {
  const sessions = ref<Map<string, SessionInfo>>(new Map())
  const activeSessionId = ref<string | null>(null)

  const sessionList = computed(() =>
    Array.from(sessions.value.values()).sort((a, b) => a.project_path.localeCompare(b.project_path))
  )

  const activeSession = computed(() =>
    activeSessionId.value ? sessions.value.get(activeSessionId.value) ?? null : null
  )

  let loaded = false

  async function loadSessions() {
    const list = await tauri.listSessions()
    sessions.value = new Map(list.map((s) => [s.id, s]))
    loaded = true
  }

  async function ensureLoaded() {
    if (!loaded) await loadSessions()
  }

  async function create(projectPath: string) {
    const id = await tauri.createSession(projectPath)
    await loadSessions()
    activeSessionId.value = id
    return id
  }

  async function start(sessionId: string, profileId: string, branch?: string) {
    await tauri.startSession(sessionId, profileId, branch)
    await loadSessions()
  }

  async function destroy(sessionId: string) {
    await tauri.destroySession(sessionId)
    sessions.value.delete(sessionId)
    if (activeSessionId.value === sessionId) {
      activeSessionId.value = sessionList.value[0]?.id ?? null
    }
  }

  function setActive(sessionId: string) {
    activeSessionId.value = sessionId
  }

  function handleStateChange(data: { session_id: string; state: string }) {
    const session = sessions.value.get(data.session_id)
    if (session && VALID_STATES.has(data.state)) {
      session.state = data.state as SessionState
    }
  }

  function forProject(projectPath: string) {
    return sessionList.value.filter((s) => s.project_path === projectPath)
  }

  return {
    sessions,
    sessionList,
    activeSessionId,
    activeSession,
    loadSessions,
    ensureLoaded,
    create,
    start,
    destroy,
    setActive,
    handleStateChange,
    forProject,
  }
})
