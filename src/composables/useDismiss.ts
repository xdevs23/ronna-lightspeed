import { onMounted, onBeforeUnmount, type Ref } from 'vue'

type TargetRef = Ref<HTMLElement | undefined>

export function useDismiss(
  target: TargetRef | TargetRef[],
  onClose: () => void,
  options?: { escape?: boolean },
) {
  const targets = Array.isArray(target) ? target : [target]
  const handleEscape = options?.escape !== false

  function onClickOutside(e: MouseEvent) {
    if (!targets.some((t) => t.value)) return
    const inside = targets.some((t) => t.value?.contains(e.target as Node))
    if (!inside) onClose()
  }

  function onEscape(e: KeyboardEvent) {
    if (e.key === 'Escape') onClose()
  }

  onMounted(() => {
    document.addEventListener('mousedown', onClickOutside)
    if (handleEscape) document.addEventListener('keydown', onEscape)
  })

  onBeforeUnmount(() => {
    document.removeEventListener('mousedown', onClickOutside)
    if (handleEscape) document.removeEventListener('keydown', onEscape)
  })
}
