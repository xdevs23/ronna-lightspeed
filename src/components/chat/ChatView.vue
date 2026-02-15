<script setup lang="ts">
import { ref, computed, watch, onMounted } from 'vue'
import { useChatStore } from '@/stores/chat'
import { useSettingsStore } from '@/stores/settings'
import { renderMarkdown } from '@/lib/markdown'
import type { ModelEntry } from '@/lib/types'
import { useAutoResize } from '@/composables/useAutoResize'
import { useFollowScroll } from '@/composables/useFollowScroll'
import { SendHorizontal, Loader2, AlertCircle, Sparkles, GitBranch, ArrowDown, ChevronsDown, Equal } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModelPicker from './ModelPicker.vue'
import MessageActions from './MessageActions.vue'
import InlineEdit from './InlineEdit.vue'
import ForkMenu from './ForkMenu.vue'

const chat = useChatStore()
const settings = useSettingsStore()

const input = ref('')
const inputEl = ref<HTMLTextAreaElement>()
const autoResize = useAutoResize(inputEl, 200)
const scrollEl = ref<HTMLDivElement>()
const { following, isAtBottom, onScroll, scrollToBottom, resume, activate, toggle } = useFollowScroll(scrollEl)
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

const canSend = computed(() =>
  input.value.trim().length > 0 && !chat.isStreaming && hasModel.value,
)

const activeBranchPoints = computed(() => {
  if (!chat.activeConversationId) return new Map<number, number>()
  const points = chat.branchPoints.get(chat.activeConversationId) ?? []
  return new Map(points.map((bp) => [bp.message_id, bp.branch_count]))
})

onMounted(async () => {
  await chat.ensureLoaded()
  if (chat.activeConversationId) {
    await chat.selectConversation(chat.activeConversationId)
  }
  if (!settings.chatModelEntry && chat.activeConversation) {
    settings.setChatModel(chat.activeConversation.model)
  }
})

watch(() => chat.activeConversationId, (id) => {
  if (id) chat.loadBranchPoints(id)
  editingMessageId.value = null
  forkMenuMessageId.value = null
  activate()
})

watch(() => chat.activeStreamText, scrollToBottom)
watch(() => chat.activeMessages.length, scrollToBottom)

function onModelSelect(entry: ModelEntry) {
  settings.setChatModel(entry)
  const current = chat.activeConversation?.model
  if (current && (current.external_id !== entry.external_id || current.provider_id !== entry.provider_id)) {
    chat.activeConversationId = null
  }
}

async function send() {
  if (!canSend.value) return

  activate()

  const text = input.value.trim()
  input.value = ''
  autoResize()

  if (!chat.activeConversation) {
    await chat.create(activeModel.value!)
  }

  chat.send(text)
  inputEl.value?.focus()
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    send()
  }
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
          <!-- User message -->
          <div v-if="msg.role === 'user'" class="flex flex-col items-end gap-1">
            <!-- Inline edit mode -->
            <InlineEdit
              v-if="editingMessageId === msg.id"
              :content="msg.content"
              @submit="(text, bg) => onEditSubmit(msg.id, text, bg)"
              @cancel="cancelEdit"
            />

            <!-- Normal message bubble -->
            <div
              v-else
              class="max-w-[80%] px-4 py-3 rounded-2xl rounded-br-md bg-ronna-600 text-white text-sm leading-relaxed whitespace-pre-wrap"
            >
              {{ msg.content }}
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
          <div v-else class="flex flex-col items-start gap-1">
            <div
              class="max-w-[85%] prose text-sm"
              v-html="renderMarkdown(msg.content)"
            />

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
        <div v-if="chat.activePhase === 'responding'" class="flex justify-start">
          <div class="max-w-[85%] prose text-sm" v-html="renderMarkdown(chat.activeStreamText)" />
        </div>
        <div v-else-if="chat.activePhase" class="flex items-center gap-2 text-text-muted">
          <Loader2 class="w-4 h-4 animate-spin" />
          <span class="text-xs">{{ phaseLabel }}</span>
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
    <div v-if="activeError" class="mx-6 mb-2 flex items-center gap-2 px-3 py-2 rounded-xl bg-red-500/10 text-red-500 text-xs">
      <AlertCircle class="w-3.5 h-3.5 shrink-0" />
      <span class="truncate">{{ activeError }}</span>
    </div>

    <!-- Input area -->
    <div class="shrink-0 px-6 pb-5 pt-2">
      <!-- Model picker + follow toggle -->
      <div class="mb-2 flex items-center justify-between">
        <ModelPicker
          :selected="activeModel"
          @select="onModelSelect"
        />
        <button
          @click="toggle"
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
          :disabled="!canSend"
          class="shrink-0 flex items-center justify-center w-9 h-9 m-1.5 rounded-xl transition-all duration-150"
          :class="[
            canSend
              ? 'bg-ronna-600 text-white hover:bg-ronna-700'
              : 'text-text-muted opacity-30'
          ]"
        >
          <Loader2 v-if="chat.isStreaming" class="w-4 h-4 animate-spin" />
          <SendHorizontal v-else class="w-4 h-4" />
        </ActionButton>
      </div>
    </div>
  </div>
</template>
