import { ref, readonly, nextTick, type Ref } from 'vue'

export function useFollowScroll(scrollEl: Ref<HTMLElement | undefined>) {
  const following = ref(true)
  const isAtBottom = ref(true)

  function scrollToBottom() {
    if (!following.value) return
    nextTick(() => {
      if (scrollEl.value) scrollEl.value.scrollTop = scrollEl.value.scrollHeight
    })
  }

  function onScroll() {
    const el = scrollEl.value
    if (!el) return
    isAtBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 40
    if (!isAtBottom.value) following.value = false
  }

  function resume() {
    following.value = true
    nextTick(() => {
      if (scrollEl.value) scrollEl.value.scrollTop = scrollEl.value.scrollHeight
    })
  }

  function activate() {
    following.value = true
  }

  function toggle() {
    following.value = !following.value
    if (following.value) {
      nextTick(() => {
        if (scrollEl.value) scrollEl.value.scrollTop = scrollEl.value.scrollHeight
      })
    }
  }

  return {
    following: readonly(following),
    isAtBottom: readonly(isAtBottom),
    onScroll, scrollToBottom, resume, activate, toggle,
  }
}
