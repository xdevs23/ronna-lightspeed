import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, ChatMessage, ChatDelta, ChatStreamPhase, BranchPoint, ForkOpts, ModelEntry } from '@/lib/types'
import * as tauri from '@/lib/tauri'
import { useLazyLoad } from '@/composables/useLazyLoad'

const FLUSH_INTERVAL = 60

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<number | null>(null)
  const messageCache = shallowReactive(new Map<number, ChatMessage[]>())
  const streamBuffer = shallowReactive(new Map<number, string>())
  const streamPhases = shallowReactive(new Map<number, ChatStreamPhase>())
  const streamErrors = shallowReactive(new Map<number, string>())
  const branchPoints = shallowReactive(new Map<number, BranchPoint[]>())

  const pending = new Map<number, string>()
  const flushTimers = new Map<number, ReturnType<typeof setTimeout>>()

  const activeConversation = computed(() =>
    activeConversationId.value
      ? conversations.value.find((c) => c.id === activeConversationId.value) ?? null
      : null,
  )

  const activeMessages = computed(() =>
    activeConversationId.value
      ? messageCache.get(activeConversationId.value) ?? []
      : [],
  )

  const activeStreamText = computed(() =>
    activeConversationId.value
      ? streamBuffer.get(activeConversationId.value) ?? ''
      : '',
  )

  const activePhase = computed((): ChatStreamPhase | null =>
    activeConversationId.value
      ? streamPhases.get(activeConversationId.value) ?? null
      : null,
  )

  const isStreaming = computed(() => activePhase.value !== null)
  const streamingConversations = computed(() => new Set(streamPhases.keys()))

  // Global delta listener — receives all chat-delta events from the backend.
  // Set up once at store creation, never torn down. The backend pushes
  // persisted messages, title updates, stream text, errors, and completion
  // signals through this single channel. The frontend never polls the DB
  // during active chat — it only renders what the backend pushes.
  tauri.onChatDelta(handleDelta)

  const { ensureLoaded } = useLazyLoad(async () => {
    conversations.value = await tauri.listConversations()
  })

  async function selectConversation(id: number) {
    activeConversationId.value = id
    if (!messageCache.has(id)) {
      const msgs = await tauri.listMessages(id)
      messageCache.set(id, msgs)
    }
    loadBranchPoints(id)
  }

  async function create(entry: ModelEntry) {
    const conv = await tauri.createConversation(entry)
    conversations.value = [conv, ...conversations.value]
    activeConversationId.value = conv.id
    messageCache.set(conv.id, [])
    return conv
  }

  async function remove(conversationId: number) {
    await tauri.deleteConversation(conversationId)
    conversations.value = conversations.value.filter((c) => c.id !== conversationId)
    messageCache.delete(conversationId)
    clearStream(conversationId)
    if (activeConversationId.value === conversationId) {
      activeConversationId.value = conversations.value[0]?.id ?? null
    }
  }

  async function fork(messageId: number) {
    const convId = activeConversationId.value
    if (!convId) return null

    const forked = await tauri.forkConversation(convId, messageId)
    conversations.value = [forked, ...conversations.value]
    activeConversationId.value = forked.id

    const msgs = await tauri.listMessages(forked.id)
    messageCache.set(forked.id, msgs)
    return forked
  }

  // Pure intent — fires off the send command and returns. The backend
  // persists the user message and pushes it back via chat-delta event.
  // No DB polling, no optimistic rendering. The handleDelta listener
  // appends the message when the backend confirms it.
  function send(content: string, convId?: number) {
    const targetId = convId ?? activeConversationId.value
    if (!targetId) return

    tauri.logFrontend('chat-send', `conv=${targetId} content.len=${content.length} activeConv=${activeConversationId.value} cacheHas=${messageCache.has(targetId)}`)

    pending.set(targetId, '')
    streamBuffer.set(targetId, '')
    streamPhases.set(targetId, 'sending')

    tauri.sendChatMessage(targetId, content)
      .then((msgId) => {
        tauri.logFrontend('chat-send', `conv=${targetId} sendChatMessage resolved, user_msg_id=${msgId}`)
      })
      .catch((e) => {
        tauri.logFrontend('chat-send', `conv=${targetId} sendChatMessage REJECTED: ${e}`)
        streamErrors.set(targetId, String(e))
        clearStream(targetId)
      })
  }

  async function loadBranchPoints(convId: number) {
    const points = await tauri.listBranchPoints(convId)
    branchPoints.set(convId, points)
  }

  // --- Fork operations ---

  async function forkAndSend({
    messageId,
    content,
    model,
    newThread,
    opts = {},
  }: {
    messageId: number
    content?: string
    model?: ModelEntry
    newThread?: boolean
    opts?: ForkOpts
  }) {
    const convId = activeConversationId.value
    if (!convId) return

    const msgs = messageCache.get(convId) ?? []
    const idx = msgs.findIndex((m) => m.id === messageId)
    if (idx < 0) return

    const parentMsg = !newThread && idx > 0 ? msgs[idx - 1] : null

    const forked = parentMsg
      ? await tauri.forkConversation(convId, parentMsg.id, model)
      : await tauri.createConversation(model ?? { ...activeConversation.value!.model })

    conversations.value = [forked, ...conversations.value]

    if (!opts.background) {
      activeConversationId.value = forked.id
      messageCache.set(forked.id, await tauri.listMessages(forked.id))
    }

    send(content ?? msgs[idx]!.content, forked.id)
  }

  async function editAndFork(messageId: number, newContent: string, opts: ForkOpts = {}) {
    return forkAndSend({ messageId, content: newContent, opts })
  }

  async function forkDuplicate(messageId: number, opts: ForkOpts = {}) {
    return forkAndSend({ messageId, opts })
  }

  async function forkSwitchModel(messageId: number, entry: ModelEntry, opts: ForkOpts = {}) {
    return forkAndSend({ messageId, model: entry, opts })
  }

  async function forkNewThread(messageId: number, opts: ForkOpts = {}) {
    return forkAndSend({ messageId, newThread: true, opts })
  }

  async function unlinkFromParent(convId: number) {
    await tauri.unlinkConversation(convId)
    conversations.value = conversations.value.map((c) =>
      c.id === convId ? { ...c, parent_id: null } : c,
    )
  }

  // --- Stream internals ---

  function clearStream(convId: number) {
    const timer = flushTimers.get(convId)
    if (timer) clearTimeout(timer)
    flushTimers.delete(convId)
    pending.delete(convId)
    streamPhases.delete(convId)
    streamBuffer.delete(convId)
  }

  function flush(convId: number) {
    flushTimers.delete(convId)
    const text = pending.get(convId)
    if (text !== undefined) {
      streamBuffer.set(convId, text)
    }
  }

  function scheduleFlush(convId: number) {
    if (!flushTimers.has(convId)) {
      flushTimers.set(convId, setTimeout(() => flush(convId), FLUSH_INTERVAL))
    }
  }

  function handleDelta(delta: ChatDelta) {
    const id = delta.conversation_id

    // Log every delta for debugging (visible in backend logs via log_frontend)
    const fields = Object.keys(delta).filter((k) => k !== 'conversation_id' && delta[k as keyof ChatDelta] != null)
    tauri.logFrontend('chat-delta', `conv=${id} fields=[${fields.join(',')}]${delta.message ? ` msg.id=${delta.message.id} msg.role=${delta.message.role}` : ''}${delta.text ? ` text.len=${delta.text.length}` : ''}${delta.error ? ` error=${delta.error}` : ''}`)

    // Backend-persisted message (user or assistant) — append to cache
    if (delta.message) {
      const msgs = messageCache.get(id) ?? []
      messageCache.set(id, [...msgs, delta.message])
      tauri.logFrontend('chat-delta', `conv=${id} appended ${delta.message.role} message, cache now has ${msgs.length + 1} messages`)
    }

    // Conversation title updated by the backend
    if (delta.title) {
      conversations.value = conversations.value.map((c) =>
        c.id === id ? { ...c, title: delta.title! } : c,
      )
    }

    if (delta.status) {
      streamPhases.set(id, delta.status)
    }

    if (delta.text) {
      const prev = pending.get(id) ?? ''
      pending.set(id, prev + delta.text)
      streamPhases.set(id, 'responding')
      scheduleFlush(id)
    }

    if (delta.error) {
      flush(id)
      streamErrors.set(id, delta.error)
      clearStream(id)
    }

    if (delta.done) {
      flush(id)
      clearStream(id)
    }
  }

  return {
    conversations,
    activeConversationId,
    activeConversation,
    activeMessages,
    activeStreamText,
    activePhase,
    isStreaming,
    streamingConversations,
    streamErrors,
    branchPoints,
    ensureLoaded,
    selectConversation,
    create,
    remove,
    fork,
    send,
    loadBranchPoints,
    editAndFork,
    forkDuplicate,
    forkSwitchModel,
    forkNewThread,
    unlinkFromParent,
  }
})
