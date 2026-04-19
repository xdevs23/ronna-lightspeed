<script setup lang="ts">
import { ref, onMounted, nextTick } from 'vue'
import { Check, X } from 'lucide-vue-next'
import { useShiftKey } from '@/composables/useShiftKey'
import { useAutoResize } from '@/composables/useAutoResize'
import ActionButton from '@/components/shared/ActionButton.vue'
import type { InputBlock } from '@/lib/types'

const props = defineProps<{
  content: string
}>()

const emit = defineEmits<{
  submit: [blocks: InputBlock[]]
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
  emit('submit', [{ type: 'text', content: trimmed }])
}

onMounted(() => {
  nextTick(() => {
    textareaEl.value?.focus()
    autoResize()
  })
})
</script>

<template>
  <div class="max-w-[80%] rounded-2xl ring-1 ring-accent/40 bg-bg overflow-hidden">
    <textarea
      ref="textareaEl"
      v-model="text"
      @keydown="onKeydown"
      @input="autoResize"
      rows="1"
      class="w-full resize-none bg-transparent px-4 py-3 text-sm text-on-bg outline-none leading-relaxed"
    />
    <div class="flex items-center justify-end gap-1 px-2 pb-2">
      <span v-if="shiftHeld" class="text-[10px] text-accent font-medium mr-1">
        background
      </span>
      <ActionButton
        @click="emit('cancel')"
        class="w-7 h-7 rounded-lg flex items-center justify-center text-on-bg-muted hover:text-on-bg-secondary hover:bg-hover-on-bg transition-all duration-150"
        title="Cancel"
      >
        <X class="w-3.5 h-3.5" />
      </ActionButton>
      <ActionButton
        @click="submit"
        class="w-7 h-7 rounded-lg flex items-center justify-center text-accent hover:text-accent-hover hover:bg-accent/10 transition-all duration-150"
        title="Submit edit"
      >
        <Check class="w-3.5 h-3.5" />
      </ActionButton>
    </div>
  </div>
</template>
