<script setup lang="ts">
import { ref, computed, watch, onMounted } from 'vue'
import { useChatStore } from '@/stores/chat'
import { useSettingsStore } from '@/stores/settings'
import { useModelCatalog } from '@/stores/models'
import { renderMarkdown } from '@/lib/markdown'
import type { ModelEntry } from '@/lib/types'
import { textContent } from '@/lib/types'
import { fromDraftBlocks } from '@/lib/composerBlocks'
import * as tauri from '@/lib/tauri'
import { useFollowScroll } from '@/composables/useFollowScroll'
import { useTextSelection } from '@/composables/useTextSelection'
import { AlertCircle, Sparkles, GitBranch, ArrowDown } from 'lucide-vue-next'
import MessageActions from './MessageActions.vue'
import InlineEdit from './InlineEdit.vue'
import ForkMenu from './ForkMenu.vue'
import ChatComposer from './ChatComposer.vue'
import SelectionPopover from './SelectionPopover.vue'
import ThinkingBlock from './ThinkingBlock.vue'
import ToolCallBlock from './ToolCallBlock.vue'

const chat = useChatStore()
const settings = useSettingsStore()
const catalog = useModelCatalog()

const scrollEl = ref<HTMLDivElement>()
const composerRef = ref<InstanceType<typeof ChatComposer>>()
const { following, isAtBottom, onScroll, scrollToBottom, resume, activate, toggle } = useFollowScroll(scrollEl)
const { selection, clear: clearSelection } = useTextSelection(scrollEl)
const editingMessageId = ref<number | null>(null)
const forkMenuMessageId = ref<number | null>(null)

const activeModel = computed((): ModelEntry | null =>
  chat.activeConversation?.model ?? settings.chatModelEntry,
)

const hasModel = computed(() => activeModel.value !== null)

const phaseLabels: Record<string, string> = {
  sending: 'Sending…',
  waiting: 'Waiting for response…',
}
const phaseLabel = computed(() => phaseLabels[chat.activePhase ?? ''] ?? '')

const activeError = computed(() =>
  chat.activeConversationId
    ? chat.streamErrors.get(chat.activeConversationId) ?? ''
    : '',
)

const modelReady = computed(() => catalog.modelPhase(activeModel.value) === 'ready')

const canSend = computed(() => !chat.isStreaming && hasModel.value && modelReady.value)

const activeBranchPoints = computed(() => {
  if (!chat.activeConversationId) return new Map<number, number>()
  const points = chat.branchPoints.get(chat.activeConversationId) ?? []
  return new Map(points.map((bp) => [bp.message_id, bp.branch_count]))
})

onMounted(async () => {
  catalog.load()
  await chat.ensureLoaded()
  if (chat.activeConversationId) {
    await chat.selectConversation(chat.activeConversationId)
  }
  if (!settings.chatModelEntry && chat.activeConversation) {
    settings.setChatModel(chat.activeConversation.model)
  }
})

watch(() => chat.activeConversationId, async (id) => {
  if (id) {
    chat.loadBranchPoints(id)
    try {
      const draft = await tauri.loadDraft(id)
      if (draft.length > 0) {
        composerRef.value?.setBlocks(fromDraftBlocks(draft))
      }
    } catch (e) {
      console.warn('[chat] failed to load draft', e)
    }
  }
  editingMessageId.value = null
  forkMenuMessageId.value = null
  activate()
})

watch(() => chat.activeStreamBlocks, scrollToBottom, { deep: true })
watch(() => chat.activeMessages.length, scrollToBottom)

function onModelSelect(entry: ModelEntry) {
  settings.setChatModel(entry)
  const current = chat.activeConversation?.model
  if (current && (current.external_id !== entry.external_id || current.provider_id !== entry.provider_id)) {
    chat.activeConversationId = null
  }
}

async function onSubmit() {
  activate()
  if (!chat.activeConversation) {
    await chat.create(activeModel.value!)
  }
  await composerRef.value?.saveNow()
  await chat.submitDraft(chat.activeConversationId!)
  composerRef.value?.reset()
}

async function onStop() {
  if (!chat.activeConversationId) return
  await tauri.interruptConversation(chat.activeConversationId)
}

function onQuote() {
  if (!selection.value) return
  const msg = chat.activeMessages.find(m => m.id === selection.value!.messageId)
  if (!msg) return

  const rawText = textContent(msg)
  const idx = rawText.indexOf(selection.value.text)

  composerRef.value?.insertQuote({
    text: selection.value.text,
    messageId: selection.value.messageId,
    substringStart: idx >= 0 ? idx : 0,
    substringEnd: idx >= 0 ? idx + selection.value.text.length : rawText.length,
  })
  clearSelection()
}

function startEdit(messageId: number) {
  editingMessageId.value = messageId
  forkMenuMessageId.value = null
}

function cancelEdit() {
  editingMessageId.value = null
}

function onEditSubmit(messageId: number, newContent: string, background: boolean) {
  editingMessageId.value = null
  chat.editAndFork(messageId, newContent, { background })
}

function toggleForkMenu(messageId: number) {
  forkMenuMessageId.value = forkMenuMessageId.value === messageId ? null : messageId
  editingMessageId.value = null
}

function onForkDuplicate(messageId: number, opts: { background?: boolean }) {
  chat.forkDuplicate(messageId, opts)
}

function onForkSwitchModel(messageId: number, entry: ModelEntry, opts: { background?: boolean }) {
  chat.forkSwitchModel(messageId, entry, opts)
}

function onForkNewThread(messageId: number, opts: { background?: boolean }) {
  chat.forkNewThread(messageId, opts)
}
</script>

<template>
  <div class="flex flex-col h-full">
    <!-- Messages -->
    <div class="relative flex-1 min-h-0">
    <div ref="scrollEl" @scroll="onScroll" class="h-full overflow-y-auto select-text">
      <!-- Empty state -->
      <div
        v-if="chat.activeMessages.length === 0 && !chat.isStreaming"
        class="flex flex-col items-center justify-center h-full px-6"
      >
        <div class="w-14 h-14 rounded-2xl bg-bg flex items-center justify-center mb-5">
          <Sparkles class="w-7 h-7 text-ronna-500" />
        </div>
        <h2 class="text-lg font-semibold text-text-primary tracking-tight mb-2">
          New conversation
        </h2>
        <p class="text-sm text-text-muted text-center max-w-xs leading-relaxed">
          Type a message below to start chatting.
        </p>
      </div>

      <!-- Message list -->
      <div v-else class="max-w-3xl mx-auto px-6 py-6 space-y-6">
        <div
          v-for="msg in chat.activeMessages"
          :key="msg.id"
          class="group/msg"
        >
          <!-- Tool result messages are invisible plumbing — skip rendering -->
          <template v-if="msg.role === 'user' && msg.blocks.every(b => b.type === 'tool_result')" />

          <!-- User message -->
          <div v-else-if="msg.role === 'user'" class="flex flex-col items-end gap-1" :data-message-id="msg.id">
            <!-- Inline edit mode -->
            <InlineEdit
              v-if="editingMessageId === msg.id"
              :content="textContent(msg)"
              @submit="(text, bg) => onEditSubmit(msg.id, text, bg)"
              @cancel="cancelEdit"
            />

            <!-- Normal message bubble -->
            <div
              v-else
              class="max-w-[80%] px-4 py-3 rounded-2xl rounded-br-md bg-ronna-600 text-white text-sm leading-relaxed whitespace-pre-wrap"
              :class="{ 'message-sending': msg.status === 'sending' }"
            >
              {{ textContent(msg) }}
            </div>

            <!-- Actions row: message actions + branch indicator -->
            <div v-if="editingMessageId !== msg.id" class="flex items-center gap-2">
              <!-- Branch indicator -->
              <div
                v-if="activeBranchPoints.has(msg.id)"
                class="flex items-center gap-1 text-text-muted"
              >
                <GitBranch class="w-3 h-3" />
                <span class="text-[10px] tabular-nums">{{ activeBranchPoints.get(msg.id) }}</span>
              </div>

              <!-- Fork menu (positioned relative to actions) -->
              <div class="relative">
                <MessageActions
                  @edit="startEdit(msg.id)"
                  @fork="toggleForkMenu(msg.id)"
                />
                <ForkMenu
                  :open="forkMenuMessageId === msg.id"
                  :current-model="chat.activeConversation?.model"
                  @close="forkMenuMessageId = null"
                  @duplicate="(opts) => onForkDuplicate(msg.id, opts)"
                  @switch-model="(entry, opts) => onForkSwitchModel(msg.id, entry, opts)"
                  @new-thread="(opts) => onForkNewThread(msg.id, opts)"
                />
              </div>
            </div>
          </div>

          <!-- Assistant message -->
          <div v-else class="flex flex-col items-start gap-1" data-role="assistant" :data-message-id="msg.id">
            <div class="max-w-[85%] space-y-1">
              <template v-for="block in msg.blocks" :key="block.id">
                <ThinkingBlock
                  v-if="block.type === 'thinking'"
                  :content="block.content"
                  :title="block.title"
                  :done="true"
                />
                <ToolCallBlock
                  v-else-if="block.type === 'tool_call'"
                  :name="block.name"
                  :input="block.input"
                  :result="chat.toolResults.get(block.tool_call_id)"
                  :collapsed="chat.collapsedToolCalls.has(block.tool_call_id)"
                />
                <div
                  v-else-if="block.type === 'text'"
                  class="prose text-sm"
                  v-html="renderMarkdown(block.content)"
                />
              </template>
            </div>

            <!-- Branch indicator for assistant messages -->
            <div
              v-if="activeBranchPoints.has(msg.id)"
              class="flex items-center gap-1 text-text-muted"
            >
              <GitBranch class="w-3 h-3" />
              <span class="text-[10px] tabular-nums">{{ activeBranchPoints.get(msg.id) }}</span>
            </div>
          </div>
        </div>

        <!-- Streaming response -->
        <div v-if="chat.activePhase === 'responding'" class="flex justify-start" data-role="assistant">
          <div class="max-w-[85%] space-y-1">
            <template v-for="(block, i) in chat.activeStreamBlocks" :key="i">
              <ThinkingBlock
                v-if="block.type === 'thinking'"
                :content="block.text"
                :done="block.done"
              />
              <div
                v-else-if="block.type === 'text'"
                class="prose text-sm"
                v-html="renderMarkdown(block.text)"
              />
            </template>
          </div>
        </div>

        <!-- Waiting indicator -->
        <div v-else-if="chat.activePhase" class="flex items-center gap-3 py-1">
          <div class="flex gap-1 items-center">
            <span
              v-for="i in 3"
              :key="i"
              class="thinking-dot w-1.5 h-1.5 rounded-full bg-ronna-400"
              :style="{ animationDelay: `${(i - 1) * 200}ms` }"
            />
          </div>
          <span class="text-xs text-text-muted">{{ phaseLabel }}</span>
        </div>
      </div>
    </div>

    <!-- Scroll to bottom -->
    <Transition
      enter-active-class="transition duration-150 ease-out"
      enter-from-class="opacity-0 scale-75"
      enter-to-class="opacity-100 scale-100"
      leave-active-class="transition duration-100 ease-in"
      leave-from-class="opacity-100 scale-100"
      leave-to-class="opacity-0 scale-75"
    >
      <button
        v-if="!isAtBottom"
        @click="resume"
        class="absolute bottom-3 left-1/2 -translate-x-1/2 z-10 w-8 h-8 rounded-full bg-surface-raised ring-1 ring-border shadow-lg flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-surface-hover transition-colors duration-150 cursor-pointer"
      >
        <ArrowDown class="w-4 h-4" />
      </button>
    </Transition>
    </div>

    <!-- Error -->
    <div v-if="activeError" class="mx-6 mb-2 flex items-center gap-2 px-3 py-2 rounded-xl bg-danger-subtle text-danger text-xs">
      <AlertCircle class="w-3.5 h-3.5 shrink-0" />
      <span class="truncate">{{ activeError }}</span>
    </div>

    <!-- Selection popover -->
    <SelectionPopover
      :selection="selection"
      @quote="onQuote"
    />

    <!-- Composer -->
    <ChatComposer
      ref="composerRef"
      :active-model="activeModel"
      :can-send="canSend"
      :is-streaming="chat.isStreaming"
      :following="following"
      :conversation-id="chat.activeConversationId"
      @submit="onSubmit"
      @stop="onStop"
      @model-select="onModelSelect"
      @toggle-follow="toggle"
    />
  </div>
</template>
