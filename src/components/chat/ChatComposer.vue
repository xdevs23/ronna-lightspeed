<script setup lang="ts">
import { ref, computed, nextTick, toRef } from 'vue'
import type { ModelEntry } from '@/lib/types'
import type { ComposerBlock, QuoteSource } from '@/lib/composerBlocks'
import { textBlock, quoteBlock } from '@/lib/composerBlocks'
import { useBlockDrag } from '@/composables/useBlockDrag'
import { useAutoSave } from '@/composables/useAutoSave'
import { useModelCatalog } from '@/stores/models'
import { SendHorizontal, Square, ChevronsDown, Equal, GripVertical, X } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModelPicker from './ModelPicker.vue'
import ReasoningPicker from './ReasoningPicker.vue'
import SearchPicker from './SearchPicker.vue'
import ComposerTextBlock from './ComposerTextBlock.vue'
import ComposerQuoteBlock from './ComposerQuoteBlock.vue'

const props = defineProps<{
  activeModel: ModelEntry | null
  activeSearchProvider: string | null
  activeReasoning: string | null
  canSend: boolean
  isStreaming: boolean
  following: boolean
  conversationId: number | null
}>()

const emit = defineEmits<{
  submit: []
  stop: []
  'model-select': [entry: ModelEntry]
  'search-select': [key: string | null]
  'reasoning-select': [key: string | null]
  'toggle-follow': []
}>()

const blocks = ref<ComposerBlock[]>([textBlock()])
const focusedId = ref(blocks.value[0]!.id)

// Reasoning levels come live from the active model's provider-reported
// capability (resolved from the catalog). Empty levels = no control to show.
const catalog = useModelCatalog()
const reasoningLevels = computed(
  () => catalog.reasoningFor(props.activeModel)?.levels ?? [],
)

const { dirty, saveNow } = useAutoSave(toRef(props, 'conversationId'), blocks)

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

function submit() {
  if (!canSubmit.value) return
  emit('submit')
}

function reset() {
  const initial = textBlock()
  blocks.value = [initial]
  focusedId.value = initial.id
  nextTick(() => textRefs.get(initial.id)?.focus())
}

/** Replace all blocks (used when loading a draft from the backend). */
function setBlocks(newBlocks: ComposerBlock[]) {
  blocks.value = newBlocks.length > 0 ? newBlocks : [textBlock()]
  focusedId.value = blocks.value[0]!.id
  const lastText = [...blocks.value].reverse().find(b => b.type === 'text')
  if (lastText) {
    nextTick(() => textRefs.get(lastText.id)?.focus('end'))
  }
}

function insertQuote(source: QuoteSource) {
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

    const quote = quoteBlock(source)
    const afterBlock = textBlock(after)
    const replacement: ComposerBlock[] = []
    if (before) replacement.push(textBlock(before))
    replacement.push(quote, afterBlock)

    blocks.value.splice(targetIdx, 1, ...replacement)
    focusedId.value = afterBlock.id
    nextTick(() => textRefs.get(afterBlock.id)?.focus('start'))
  } else {
    const quote = quoteBlock(source)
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
      const merged = textBlock([a.content, b.content].filter(Boolean).join('\n'))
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

function onBackspaceEmpty(_index: number) {
  // No-op: plain backspace on empty text block does nothing.
  // Ctrl+Backspace (mergeBack) is required to merge/remove blocks.
}

function onMergeBack(index: number) {
  const current = blocks.value[index]
  if (!current || current.type !== 'text') return
  if (blocks.value.filter(b => b.type === 'text').length <= 1) return

  blocks.value.splice(index, 1)
  mergeAdjacentText()

  const target = findTextBlock(index, 'up') ?? findTextBlock(0, 'down')
  if (target) nextTick(() => textRefs.get(target.id)?.focus('end'))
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

defineExpose({ insertQuote, setBlocks, saveNow, reset })
</script>

<template>
  <div class="shrink-0 px-6 pb-5 pt-2">
    <!-- Composer: input blocks + in-box control toolbar share one ring -->
    <div
      class="relative flex flex-col rounded-2xl bg-bg transition-shadow duration-300"
      :class="dirty ? 'ring-2 ring-white/10' : 'ring-1 ring-border-subtle focus-within:ring-border'"
    >
      <!-- Block area -->
      <div class="relative min-w-0 pl-4">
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
            class="absolute -top-px left-4 right-4 h-0.5 bg-accent rounded-full z-10"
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
            @submit="submit"
            :placeholder="blocks.length === 1 ? 'Send a message...' : ''"
          />

          <!-- Left gutter: drag handle (outside ring) -->
          <div
            v-if="showGutters"
            class="absolute -left-[34px] inset-y-0 w-4 flex items-center justify-center opacity-0 group-hover/block:opacity-100 transition-opacity duration-100"
          >
            <button
              @pointerdown="drag.start(block.id, $event)"
              class="cursor-grab text-on-surface-muted hover:text-on-surface-secondary"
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
              class="text-on-surface-muted hover:text-error transition-colors cursor-pointer"
            >
              <X class="w-3 h-3" />
            </button>
          </div>
        </div>

        <!-- Trailing drop indicator -->
        <div
          v-if="drag.dragging.value && drag.dropIndex.value === blocks.length"
          class="h-0.5 mx-4 bg-accent rounded-full"
        />
        <div class="h-2" aria-hidden="true" />
      </div>

      <!-- In-box control toolbar: model · reasoning · search | actions -->
      <div class="flex items-center justify-between gap-2 px-2 pb-2 pt-1">
        <div class="flex items-center min-w-0">
          <ModelPicker
            :selected="activeModel"
            :locked="!!conversationId"
            @select="emit('model-select', $event)"
          />
          <template v-if="reasoningLevels.length > 0">
            <div class="self-center h-4 w-px bg-border-subtle mx-0.5 shrink-0" aria-hidden="true" />
            <ReasoningPicker
              :levels="reasoningLevels"
              :selected="activeReasoning"
              :locked="!!conversationId"
              @select="emit('reasoning-select', $event)"
            />
          </template>
          <div class="self-center h-4 w-px bg-border-subtle mx-0.5 shrink-0" aria-hidden="true" />
          <SearchPicker
            :selected="activeSearchProvider"
            :locked="!!conversationId"
            @select="emit('search-select', $event)"
          />
        </div>

        <div class="flex items-center gap-1 shrink-0">
          <ActionButton
            v-if="isStreaming"
            @click="emit('stop')"
            class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg transition-all duration-150 bg-on-surface-muted/15 text-on-surface-secondary hover:bg-error/20 hover:text-error"
          >
            <Square class="w-3 h-3 fill-current" />
          </ActionButton>
          <ActionButton
            v-else
            @click="submit"
            :disabled="!canSubmit"
            class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg transition-all duration-150"
            :class="[
              canSubmit
                ? 'bg-accent text-on-accent hover:bg-accent-hover'
                : 'text-on-surface-muted opacity-30'
            ]"
          >
            <SendHorizontal class="w-3.5 h-3.5" />
          </ActionButton>
          <button
            @click="emit('toggle-follow')"
            class="shrink-0 flex items-center justify-center w-7 h-7 rounded-lg transition-all duration-150 cursor-pointer"
            :class="following
              ? 'text-accent bg-accent/10 hover:bg-accent/15'
              : 'text-on-surface-muted hover:text-on-surface-secondary hover:bg-hover-on-surface'"
          >
            <ChevronsDown v-if="following" class="w-3.5 h-3.5" />
            <Equal v-else class="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
