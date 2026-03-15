<script setup lang="ts">
import { ref, nextTick, onMounted } from 'vue'

const props = defineProps<{
  modelValue: string
  placeholder?: string
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
  focus: []
  backspaceEmpty: []
  mergeBack: []
  navigateUp: []
  navigateDown: []
  submit: []
}>()

const el = ref<HTMLTextAreaElement>()

function onInput(event: Event) {
  emit('update:modelValue', (event.target as HTMLTextAreaElement).value)
}

function onKeydown(event: KeyboardEvent) {
  const ta = el.value
  if (!ta) return

  if (event.key === 'Enter' && !event.shiftKey) {
    event.preventDefault()
    emit('submit')
    return
  }

  const atStart = ta.selectionStart === 0 && ta.selectionEnd === 0

  if (event.key === 'Backspace' && atStart) {
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault()
      emit('mergeBack')
    } else if (!props.modelValue) {
      event.preventDefault()
      emit('backspaceEmpty')
    }
    return
  }

  if (event.key === 'ArrowUp' && atStart) {
    emit('navigateUp')
  }

  if (event.key === 'ArrowDown' && ta.selectionEnd === ta.value.length) {
    emit('navigateDown')
  }
}

function focus(position: 'start' | 'end' = 'end') {
  nextTick(() => {
    if (!el.value) return
    el.value.focus()
    const pos = position === 'end' ? el.value.value.length : 0
    el.value.setSelectionRange(pos, pos)
  })
}

function focusAt(offset: number) {
  nextTick(() => {
    if (!el.value) return
    el.value.focus()
    el.value.setSelectionRange(offset, offset)
  })
}

function cursorPosition(): number {
  return el.value?.selectionStart ?? 0
}

defineExpose({ focus, focusAt, cursorPosition })
</script>

<template>
  <div class="relative">
    <div class="whitespace-pre-wrap break-words invisible text-sm leading-relaxed max-h-[200px]" aria-hidden="true">{{ modelValue }}&nbsp;</div>
    <textarea
      ref="el"
      :value="modelValue"
      @input="onInput"
      @keydown="onKeydown"
      @focus="emit('focus')"
      :placeholder="placeholder"
      class="absolute inset-0 w-full h-full resize-none overflow-y-auto bg-transparent p-0 text-sm text-on-surface caret-current placeholder-on-surface-muted outline-none leading-relaxed cursor-text"
    />
  </div>
</template>
