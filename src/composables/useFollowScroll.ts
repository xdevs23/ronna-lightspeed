import { ref, readonly, nextTick, type Ref } from 'vue'

export function useFollowScroll(scrollEl: Ref<HTMLElement | undefined>) {
  const following = ref(true)
  const isAtBottom = ref(true)

  // Suppress the onScroll disengage check while we're programmatically scrolling.
  let programmatic = false

  function scrollToBottom() {
    if (!following.value) return
    nextTick(() => {
      if (!scrollEl.value) return
      programmatic = true
      scrollEl.value.scrollTop = scrollEl.value.scrollHeight
      requestAnimationFrame(() => { programmatic = false })
    })
  }

  function onScroll() {
    const el = scrollEl.value
    if (!el) return
    isAtBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 40
    if (!isAtBottom.value && !programmatic) following.value = false
  }

  function resume() {
    following.value = true
    nextTick(() => {
      if (!scrollEl.value) return
      programmatic = true
      scrollEl.value.scrollTop = scrollEl.value.scrollHeight
      requestAnimationFrame(() => { programmatic = false })
    })
  }

  function activate() {
    following.value = true
  }

  function toggle() {
    following.value = !following.value
    if (following.value) {
      nextTick(() => {
        if (!scrollEl.value) return
        programmatic = true
        scrollEl.value.scrollTop = scrollEl.value.scrollHeight
        requestAnimationFrame(() => { programmatic = false })
      })
    }
  }

  return {
    following: readonly(following),
    isAtBottom: readonly(isAtBottom),
    onScroll, scrollToBottom, resume, activate, toggle,
  }
}
