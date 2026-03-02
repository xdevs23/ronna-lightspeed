import { ref, readonly, onMounted, onUnmounted, type Ref } from 'vue'

export interface SelectionRect {
  text: string
  blockId: number
  x: number
  y: number
}

export function useTextSelection(scope: Ref<HTMLElement | undefined>) {
  const selection = ref<SelectionRect | null>(null)

  function check() {
    const sel = window.getSelection()
    if (!sel || sel.isCollapsed || !scope.value) {
      selection.value = null
      return
    }

    const range = sel.getRangeAt(0)
    const node = range.commonAncestorContainer
    const el = node instanceof Element ? node : node.parentElement
    if (!el || !scope.value.contains(el)) {
      selection.value = null
      return
    }

    const blockEl = el.closest('[data-block-id]')
    if (!blockEl) {
      selection.value = null
      return
    }

    const blockId = Number(blockEl.getAttribute('data-block-id'))
    if (!blockId) {
      selection.value = null
      return
    }

    const text = sel.toString().trim()
    if (!text) {
      selection.value = null
      return
    }

    const rect = range.getBoundingClientRect()
    selection.value = {
      text,
      blockId,
      x: rect.left + rect.width / 2,
      y: rect.top,
    }
  }

  function clear() {
    selection.value = null
    window.getSelection()?.removeAllRanges()
  }

  function onMouseUp() {
    requestAnimationFrame(check)
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.key === 'Escape') selection.value = null
  }

  onMounted(() => {
    document.addEventListener('mouseup', onMouseUp)
    document.addEventListener('keydown', onKeyDown)
  })

  onUnmounted(() => {
    document.removeEventListener('mouseup', onMouseUp)
    document.removeEventListener('keydown', onKeyDown)
  })

  return { selection: readonly(selection), clear }
}
