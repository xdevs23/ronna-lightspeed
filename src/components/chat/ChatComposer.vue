<script setup lang="ts">
import { ref, computed } from 'vue'
import type { ModelEntry } from '@/lib/types'
import { useAutoResize } from '@/composables/useAutoResize'
import { SendHorizontal, Loader2, ChevronsDown, Equal } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModelPicker from './ModelPicker.vue'

const props = defineProps<{
  activeModel: ModelEntry | null
  canSend: boolean
  isStreaming: boolean
  following: boolean
}>()

const emit = defineEmits<{
  send: [text: string]
  'model-select': [entry: ModelEntry]
  'toggle-follow': []
}>()

const input = ref('')
const inputEl = ref<HTMLTextAreaElement>()
const autoResize = useAutoResize(inputEl, 200)
const canSubmit = computed(() => props.canSend && input.value.trim().length > 0)

function send() {
  if (!canSubmit.value) return
  const text = input.value.trim()
  input.value = ''
  autoResize()
  emit('send', text)
  inputEl.value?.focus()
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    send()
  }
}
</script>

<template>
  <div class="shrink-0 px-6 pb-5 pt-2">
    <!-- Model picker + follow toggle -->
    <div class="mb-2 flex items-center justify-between">
      <ModelPicker
        :selected="activeModel"
        @select="emit('model-select', $event)"
      />
      <button
        @click="emit('toggle-follow')"
        class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg transition-all duration-150 cursor-pointer"
        :class="following
          ? 'text-ronna-600 bg-ronna-500/10 hover:bg-ronna-500/15'
          : 'text-text-muted hover:text-text-secondary hover:bg-surface-hover'"
      >
        <ChevronsDown v-if="following" class="w-3.5 h-3.5" />
        <Equal v-else class="w-3.5 h-3.5" />
      </button>
    </div>

    <!-- Composer -->
    <div class="relative flex items-end rounded-2xl bg-bg ring-1 ring-border-subtle focus-within:ring-border transition-shadow duration-150">
      <textarea
        ref="inputEl"
        v-model="input"
        @keydown="onKeydown"
        @input="autoResize"
        rows="1"
        placeholder="Send a message..."
        class="flex-1 resize-none bg-transparent px-4 py-3 text-sm text-text-primary placeholder-text-muted outline-none max-h-[200px] leading-relaxed"
      />
      <ActionButton
        @click="send"
        :disabled="!canSubmit"
        class="shrink-0 flex items-center justify-center w-9 h-9 m-1.5 rounded-xl transition-all duration-150"
        :class="[
          canSubmit
            ? 'bg-ronna-600 text-white hover:bg-ronna-700'
            : 'text-text-muted opacity-30'
        ]"
      >
        <Loader2 v-if="isStreaming" class="w-4 h-4 animate-spin" />
        <SendHorizontal v-else class="w-4 h-4" />
      </ActionButton>
    </div>
  </div>
</template>
