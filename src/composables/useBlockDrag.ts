import { ref, readonly, onUnmounted, type Ref } from 'vue'
import type { ComposerBlock } from '@/lib/composerBlocks'

export function useBlockDrag(
  blocks: Ref<ComposerBlock[]>,
  getBlockRects: () => DOMRect[],
) {
  const dragging = ref<string | null>(null)
  const dropIndex = ref(-1)

  function onMove(event: PointerEvent) {
    if (!dragging.value) return
    const rects = getBlockRects()
    if (!rects.length) return

    const y = event.clientY
    let best = 0
    let bestDist = Infinity

    for (let i = 0; i <= rects.length; i++) {
      const edge = i < rects.length ? rects[i]!.top : rects[rects.length - 1]!.bottom
      const dist = Math.abs(y - edge)
      if (dist < bestDist) {
        bestDist = dist
        best = i
      }
    }

    dropIndex.value = best
  }

  function commit() {
    document.removeEventListener('pointermove', onMove)
    document.removeEventListener('pointerup', commit)

    const from = blocks.value.findIndex(b => b.id === dragging.value)
    const to = dropIndex.value

    if (from >= 0 && to >= 0 && to !== from && to !== from + 1) {
      const moved = blocks.value[from]!
      const next = blocks.value.filter(b => b.id !== moved.id)
      const insertAt = to > from ? to - 1 : to
      next.splice(insertAt, 0, moved)
      blocks.value = next
    }

    dragging.value = null
    dropIndex.value = -1
  }

  function start(blockId: string, event: PointerEvent) {
    event.preventDefault()
    dragging.value = blockId
    document.addEventListener('pointermove', onMove)
    document.addEventListener('pointerup', commit, { once: true })
  }

  function cancel() {
    document.removeEventListener('pointermove', onMove)
    document.removeEventListener('pointerup', commit)
    dragging.value = null
    dropIndex.value = -1
  }

  onUnmounted(cancel)

  return {
    dragging: readonly(dragging),
    dropIndex: readonly(dropIndex),
    start,
    cancel,
  }
}
