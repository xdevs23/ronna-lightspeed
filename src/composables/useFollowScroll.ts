import { ref, readonly, nextTick, type Ref } from 'vue'

const SETTLE_MS = 300

export function useFollowScroll(scrollEl: Ref<HTMLElement | undefined>) {
  const following = ref(true)
  const isAtBottom = ref(true)

  // While settling, scroll events are treated as layout-induced (not user).
  // Covers CSS transitions, DOM mutations, and programmatic scrolls.
  let settling = false
  let settleTimer: ReturnType<typeof setTimeout> | undefined

  function beginSettle() {
    settling = true
    clearTimeout(settleTimer)
    settleTimer = setTimeout(() => { settling = false }, SETTLE_MS)
  }

  function scrollToBottom() {
    if (!following.value) return
    nextTick(() => {
      const el = scrollEl.value
      if (!el) return
      beginSettle()
      el.scrollTop = el.scrollHeight
    })
  }

  function onScroll() {
    const el = scrollEl.value
    if (!el) return
    isAtBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 40

    if (settling) {
      // Extend settle window while layout is still shifting
      beginSettle()
      return
    }

    if (!isAtBottom.value) following.value = false
  }

  function resume() {
    following.value = true
    scrollToBottom()
  }

  function activate() {
    following.value = true
  }

  function toggle() {
    following.value = !following.value
    if (following.value) scrollToBottom()
  }

  return {
    following: readonly(following),
    isAtBottom: readonly(isAtBottom),
    onScroll, scrollToBottom, resume, activate, toggle,
  }
}
