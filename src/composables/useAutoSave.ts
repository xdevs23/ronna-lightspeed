import { ref, watch, onBeforeUnmount, type Ref } from 'vue'
import type { ComposerBlock } from '@/lib/composerBlocks'
import { toInputBlocks } from '@/lib/composerBlocks'
import * as tauri from '@/lib/tauri'

const IDLE_DELAY = 10_000
const MAX_INTERVAL = 30_000

/**
 * Auto-saves composer blocks to the backend draft tables.
 *
 * Saves after 10s of inactivity or every 30s unconditionally during
 * active editing. Only fires when a conversation exists. Never blocks
 * the UI — all saves are fire-and-forget async.
 *
 * Exposes a reactive `dirty` flag for the UI to show an unsaved indicator.
 */
export function useAutoSave(
  conversationId: Ref<number | null>,
  blocks: Ref<ComposerBlock[]>,
) {
  const dirty = ref(false)
  let idleTimer: ReturnType<typeof setTimeout> | null = null
  let maxTimer: ReturnType<typeof setInterval> | null = null

  async function save() {
    const convId = conversationId.value
    if (!convId || !dirty.value) return

    try {
      await tauri.saveDraft(convId, toInputBlocks(blocks.value))
      dirty.value = false
    } catch (e) {
      console.warn('[autosave] failed', e)
    }
  }

  function markDirty() {
    const convId = conversationId.value
    if (!convId) return

    dirty.value = true

    if (idleTimer) clearTimeout(idleTimer)
    idleTimer = setTimeout(save, IDLE_DELAY)
  }

  function startMaxTimer() {
    stopMaxTimer()
    maxTimer = setInterval(() => {
      if (dirty.value) save()
    }, MAX_INTERVAL)
  }

  function stopMaxTimer() {
    if (maxTimer) {
      clearInterval(maxTimer)
      maxTimer = null
    }
  }

  function stopIdleTimer() {
    if (idleTimer) {
      clearTimeout(idleTimer)
      idleTimer = null
    }
  }

  watch(blocks, markDirty, { deep: true })

  watch(conversationId, (id) => {
    stopIdleTimer()
    dirty.value = false
    if (id) startMaxTimer()
    else stopMaxTimer()
  }, { immediate: true })

  /** Flush immediately — awaitable so the submit path can save before promoting. */
  async function saveNow() {
    stopIdleTimer()
    dirty.value = true
    await save()
  }

  onBeforeUnmount(() => {
    stopIdleTimer()
    stopMaxTimer()
    if (dirty.value) save()
  })

  return { dirty, saveNow }
}
