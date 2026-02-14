import type { Ref } from 'vue'

export function useAutoResize(el: Ref<HTMLTextAreaElement | undefined>, maxHeight: number) {
  function autoResize() {
    const textarea = el.value
    if (!textarea) return
    textarea.style.height = 'auto'
    textarea.style.height = Math.min(textarea.scrollHeight, maxHeight) + 'px'
  }

  return autoResize
}
