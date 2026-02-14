<script setup lang="ts">
import { ref, onMounted, nextTick } from 'vue'
import { Check, X } from 'lucide-vue-next'
import { useShiftKey } from '@/composables/useShiftKey'
import { useAutoResize } from '@/composables/useAutoResize'
import ActionButton from '@/components/shared/ActionButton.vue'

const props = defineProps<{
  content: string
}>()

const emit = defineEmits<{
  submit: [newContent: string, background: boolean]
  cancel: []
}>()

const text = ref(props.content)
const textareaEl = ref<HTMLTextAreaElement>()
const shiftHeld = useShiftKey()
const autoResize = useAutoResize(textareaEl, 300)

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    submit()
  }
  if (e.key === 'Escape') {
    emit('cancel')
  }
}

function submit() {
  const trimmed = text.value.trim()
  if (!trimmed) return
  emit('submit', trimmed, shiftHeld.value)
}

onMounted(() => {
  nextTick(() => {
    textareaEl.value?.focus()
    autoResize()
  })
})
</script>

<template>
  <div class="max-w-[80%] rounded-2xl ring-1 ring-ronna-500/40 bg-bg overflow-hidden">
    <textarea
      ref="textareaEl"
      v-model="text"
      @keydown="onKeydown"
      @input="autoResize"
      rows="1"
      class="w-full resize-none bg-transparent px-4 py-3 text-sm text-text-primary outline-none leading-relaxed"
    />
    <div class="flex items-center justify-end gap-1 px-2 pb-2">
      <span v-if="shiftHeld" class="text-[10px] text-ronna-500 font-medium mr-1">
        background
      </span>
      <ActionButton
        @click="emit('cancel')"
        class="w-7 h-7 rounded-lg flex items-center justify-center text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
        title="Cancel"
      >
        <X class="w-3.5 h-3.5" />
      </ActionButton>
      <ActionButton
        @click="submit"
        class="w-7 h-7 rounded-lg flex items-center justify-center text-ronna-500 hover:text-ronna-400 hover:bg-ronna-500/10 transition-all duration-150"
        title="Submit edit"
      >
        <Check class="w-3.5 h-3.5" />
      </ActionButton>
    </div>
  </div>
</template>
