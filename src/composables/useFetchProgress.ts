import { ref, onMounted, onUnmounted, type Ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'

interface FetchProgress {
  downloaded: number
  total: number | null
}

const POLL_INTERVAL = 150

export function useFetchProgress(activityBlockId: number, active: Ref<boolean>) {
  const downloaded = ref(0)
  const total = ref<number | null>(null)

  let timer: ReturnType<typeof setTimeout> | undefined

  async function poll() {
    if (!active.value) return
    try {
      const p = await invoke<FetchProgress | null>('get_fetch_progress', {
        activityBlockId,
      })
      if (p) {
        downloaded.value = p.downloaded
        total.value = p.total
      }
    } catch {
      // command not available or activity already cleaned up
    }
    if (active.value) timer = setTimeout(poll, POLL_INTERVAL)
  }

  onMounted(poll)
  onUnmounted(() => clearTimeout(timer))

  return { downloaded, total }
}
