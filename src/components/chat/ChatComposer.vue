<script setup lang="ts">
import { ref, computed, nextTick } from 'vue'
import type { ModelEntry } from '@/lib/types'
import type { ComposerBlock, TextBlock } from '@/lib/composerBlocks'
import { textBlock, quoteBlock, serialize } from '@/lib/composerBlocks'
import { useBlockDrag } from '@/composables/useBlockDrag'
import { SendHorizontal, Loader2, ChevronsDown, Equal, GripVertical, X } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModelPicker from './ModelPicker.vue'
import ComposerTextBlock from './ComposerTextBlock.vue'
import ComposerQuoteBlock from './ComposerQuoteBlock.vue'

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

const blocks = ref<ComposerBlock[]>([textBlock()])
const focusedId = ref(blocks.value[0]!.id)

const rowRefs = new Map<string, HTMLElement>()
const textRefs = new Map<string, InstanceType<typeof ComposerTextBlock>>()

function setRowRef(id: string, el: HTMLElement | null) {
  if (el) rowRefs.set(id, el)
  else rowRefs.delete(id)
}

function setTextRef(id: string, comp: InstanceType<typeof ComposerTextBlock> | null) {
  if (comp) textRefs.set(id, comp)
  else textRefs.delete(id)
}

function getBlockRects(): DOMRect[] {
  return blocks.value.map(b => rowRefs.get(b.id)?.getBoundingClientRect() ?? new DOMRect())
}

const drag = useBlockDrag(blocks, getBlockRects)

const showGutters = computed(() => blocks.value.length > 1)

const canSubmit = computed(() => {
  if (!props.canSend) return false
  return blocks.value.some(b => {
    if (b.type === 'quote') return true
    if (b.type === 'text') return b.content.trim().length > 0
    return false
  })
})

function updateContent(id: string, value: string) {
  const block = blocks.value.find(b => b.id === id)
  if (block && block.type === 'text') block.content = value
}

function send() {
  if (!canSubmit.value) return
  const text = serialize(blocks.value)
  const initial = textBlock()
  blocks.value = [initial]
  focusedId.value = initial.id
  emit('send', text)
  nextTick(() => textRefs.get(initial.id)?.focus())
}

function insertQuote(quotedText: string) {
  const idx = blocks.value.findIndex(b => b.id === focusedId.value)
  const targetIdx = idx >= 0 && blocks.value[idx]!.type === 'text'
    ? idx
    : blocks.value.length - 1

  const target = blocks.value[targetIdx]
  if (!target) return

  if (target.type === 'text') {
    const cursor = textRefs.get(target.id)?.cursorPosition() ?? target.content.length
    const before = target.content.slice(0, cursor).replace(/\n+$/, '')
    const after = target.content.slice(cursor).replace(/^\n+/, '')

    const quote = quoteBlock(quotedText)
    const afterBlock = textBlock(after)

    blocks.value.splice(targetIdx, 1, textBlock(before), quote, afterBlock)
    focusedId.value = afterBlock.id
    nextTick(() => textRefs.get(afterBlock.id)?.focus('start'))
  } else {
    const quote = quoteBlock(quotedText)
    blocks.value.splice(blocks.value.length - 1, 0, quote)
    ensureTrailingText()
    const last = blocks.value[blocks.value.length - 1]
    if (last && last.type === 'text') {
      nextTick(() => textRefs.get(last.id)?.focus('start'))
    }
  }
}

function removeBlock(index: number) {
  const block = blocks.value[index]
  if (!block) return
  if (block.type === 'text' && blocks.value.filter(b => b.type === 'text').length <= 1) return

  blocks.value.splice(index, 1)
  mergeAdjacentText()
  ensureTrailingText()
}

function mergeAdjacentText() {
  for (let i = 0; i < blocks.value.length - 1; i++) {
    const a = blocks.value[i]!
    const b = blocks.value[i + 1]!
    if (a.type === 'text' && b.type === 'text') {
      const merged = textBlock(a.content + '\n' + b.content)
      blocks.value.splice(i, 2, merged)
      nextTick(() => textRefs.get(merged.id)?.focus('end'))
      break
    }
  }
}

function ensureTrailingText() {
  const last = blocks.value[blocks.value.length - 1]
  if (!blocks.value.length || !last || last.type !== 'text') {
    blocks.value.push(textBlock())
  }
}

function onBackspaceEmpty(index: number) {
  const textCount = blocks.value.filter(b => b.type === 'text').length
  if (textCount <= 1) return

  blocks.value.splice(index, 1)

  const target = findTextBlock(index, 'up') ?? findTextBlock(index, 'down')
  if (target) nextTick(() => textRefs.get(target.id)?.focus('end'))
}

function onMergeBack(index: number) {
  const current = blocks.value[index]
  if (index <= 0 || !current || current.type !== 'text') return

  let prevIdx = -1
  for (let i = index - 1; i >= 0; i--) {
    if (blocks.value[i]!.type === 'text') { prevIdx = i; break }
  }
  if (prevIdx < 0) return

  const prev = blocks.value[prevIdx] as TextBlock
  const joinPos = prev.content.length

  const merged = textBlock(prev.content + '\n' + current.content)
  blocks.value.splice(prevIdx, index - prevIdx + 1, merged)

  nextTick(() => textRefs.get(merged.id)?.focusAt(joinPos + 1))
}

function onNavigateUp(index: number) {
  const target = findTextBlock(index, 'up')
  if (target) textRefs.get(target.id)?.focus('end')
}

function onNavigateDown(index: number) {
  const target = findTextBlock(index, 'down')
  if (target) textRefs.get(target.id)?.focus('start')
}

function findTextBlock(fromIndex: number, direction: 'up' | 'down'): ComposerBlock | null {
  const step = direction === 'up' ? -1 : 1
  for (let i = fromIndex + step; i >= 0 && i < blocks.value.length; i += step) {
    if (blocks.value[i]!.type === 'text') return blocks.value[i]!
  }
  return null
}

defineExpose({ insertQuote })
</script>

<template>
  <div class="shrink-0 px-6 pb-5 pt-2">
    <!-- Model picker + follow toggle -->
    <div class="mb-2 flex items-center justify-between">
      <ModelPicker
        :selected="activeModel"
        @select="emit('model-select', $event)"
      />
      <div class="flex items-center gap-1">
        <ActionButton
          @click="send"
          :disabled="!canSubmit"
          class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg transition-all duration-150"
          :class="[
            canSubmit
              ? 'bg-ronna-600 text-white hover:bg-ronna-700'
              : 'text-text-muted opacity-30'
          ]"
        >
          <Loader2 v-if="isStreaming" class="w-3.5 h-3.5 animate-spin" />
          <SendHorizontal v-else class="w-3.5 h-3.5" />
        </ActionButton>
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
    </div>

    <!-- Composer -->
    <div class="relative flex rounded-2xl bg-bg ring-1 ring-border-subtle focus-within:ring-border transition-shadow duration-150">
      <!-- Block area -->
      <div class="flex-1 min-w-0 pl-4">
        <div class="h-3" aria-hidden="true" />
        <div
          v-for="(block, index) in blocks"
          :key="block.id"
          :ref="(el: any) => setRowRef(block.id, el?.$el ?? el)"
          class="group/block relative"
          :class="{ 'opacity-30 pointer-events-none': drag.dragging.value === block.id }"
        >
          <!-- Drop indicator -->
          <div
            v-if="drag.dragging.value && drag.dropIndex.value === index"
            class="absolute -top-px left-4 right-4 h-0.5 bg-ronna-500 rounded-full z-10"
          />

          <ComposerQuoteBlock v-if="block.type === 'quote'" :text="block.text" />
          <ComposerTextBlock
            v-else
            :ref="(el: any) => setTextRef(block.id, el)"
            :model-value="block.content"
            @update:model-value="updateContent(block.id, $event)"
            @focus="focusedId = block.id"
            @backspace-empty="onBackspaceEmpty(index)"
            @merge-back="onMergeBack(index)"
            @navigate-up="onNavigateUp(index)"
            @navigate-down="onNavigateDown(index)"
            @submit="send"
            :placeholder="blocks.length === 1 ? 'Send a message...' : ''"
          />

          <!-- Left gutter: drag handle (outside ring) -->
          <div
            v-if="showGutters"
            class="absolute -left-[34px] inset-y-0 w-4 flex items-center justify-center opacity-0 group-hover/block:opacity-100 transition-opacity duration-100"
          >
            <button
              @pointerdown="drag.start(block.id, $event)"
              class="cursor-grab text-text-muted hover:text-text-secondary"
            >
              <GripVertical class="w-3.5 h-3.5" />
            </button>
          </div>

          <!-- Right gutter: dismiss (outside ring) -->
          <div
            v-if="showGutters"
            class="absolute -right-[20px] inset-y-0 w-4 flex items-center justify-center opacity-0 group-hover/block:opacity-100 transition-opacity duration-100"
          >
            <button
              @click="removeBlock(index)"
              class="text-text-muted hover:text-danger transition-colors cursor-pointer"
            >
              <X class="w-3 h-3" />
            </button>
          </div>
        </div>

        <!-- Trailing drop indicator -->
        <div
          v-if="drag.dragging.value && drag.dropIndex.value === blocks.length"
          class="h-0.5 mx-4 bg-ronna-500 rounded-full"
        />
        <div class="h-3" aria-hidden="true" />
      </div>

    </div>
  </div>
</template>
