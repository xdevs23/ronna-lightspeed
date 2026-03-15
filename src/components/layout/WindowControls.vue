<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { Minus, Square, X, Maximize2 } from 'lucide-vue-next'
import { showWindowControls } from '@/lib/tauri'
import ActionButton from '@/components/shared/ActionButton.vue'

const visible = ref(false)
const maximized = ref(false)
const appWindow = getCurrentWindow()

async function syncMaximized() {
  maximized.value = await appWindow.isMaximized()
}

onMounted(async () => {
  visible.value = await showWindowControls()
  if (!visible.value) return

  await syncMaximized()
  const unlisten = appWindow.onResized(() => syncMaximized())
  onUnmounted(async () => (await unlisten)())
})
</script>

<template>
  <div v-if="visible" class="flex items-center gap-1.5 pl-2 ml-2 border-l border-border-subtle">
    <ActionButton
      @click="appWindow.minimize()"
      class="flex items-center justify-center w-7 h-7 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-colors duration-150"
    >
      <Minus class="w-3.5 h-3.5" />
    </ActionButton>
    <ActionButton
      @click="appWindow.toggleMaximize()"
      class="flex items-center justify-center w-7 h-7 rounded-lg text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface transition-colors duration-150"
    >
      <Maximize2 v-if="!maximized" class="w-3 h-3" />
      <Square v-else class="w-3 h-3" />
    </ActionButton>
    <ActionButton
      @click="appWindow.close()"
      class="flex items-center justify-center w-7 h-7 rounded-lg text-on-surface-muted hover:text-error hover:bg-error-subtle transition-colors duration-150"
    >
      <X class="w-3.5 h-3.5" />
    </ActionButton>
  </div>
</template>
