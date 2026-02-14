import { ref, readonly, onMounted, onBeforeUnmount } from 'vue'
import type { Ref } from 'vue'

export function useShiftKey(): Readonly<Ref<boolean>> {
  const held = ref(false)

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Shift') held.value = true
  }

  function onKeyup(e: KeyboardEvent) {
    if (e.key === 'Shift') held.value = false
  }

  onMounted(() => {
    window.addEventListener('keydown', onKeydown)
    window.addEventListener('keyup', onKeyup)
  })

  onBeforeUnmount(() => {
    window.removeEventListener('keydown', onKeydown)
    window.removeEventListener('keyup', onKeyup)
  })

  return readonly(held)
}
