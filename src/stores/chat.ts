import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, ChatMessage, ChatDelta, ChatStreamPhase, BranchPoint, ForkOpts } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const FLUSH_INTERVAL = 60

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<number | null>(null)
  const messageCache = shallowReactive(new Map<number, ChatMessage[]>())
  const streamBuffer = shallowReactive(new Map<number, string>())
  const streamPhases = shallowReactive(new Map<number, ChatStreamPhase>())
  const streamErrors = shallowReactive(new Map<number, string>())
  const branchPoints = shallowReactive(new Map<number, BranchPoint[]>())

  // Non-reactive accumulator — deltas land here without triggering renders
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

  let loaded = false

  async function ensureLoaded() {
    if (!loaded) {
      conversations.value = await tauri.listConversations()
      loaded = true
    }
  }

  async function selectConversation(id: number) {
    activeConversationId.value = id
    if (!messageCache.has(id)) {
      const msgs = await tauri.listMessages(id)
      messageCache.set(id, msgs)
    }
    loadBranchPoints(id)
  }

  async function create(providerId: string, model: string) {
    const conv = await tauri.createConversation(providerId, model)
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

  function send(content: string, convId?: number) {
    const targetId = convId ?? activeConversationId.value
    if (!targetId) return

    const userMsg: ChatMessage = {
      id: -Date.now(),
      role: 'user',
      content,
      created_at: new Date().toISOString(),
    }

    const cached = messageCache.get(targetId) ?? []
    messageCache.set(targetId, [...cached, userMsg])

    pending.set(targetId, '')
    streamBuffer.set(targetId, '')
    streamPhases.set(targetId, 'sending')

    // Fire and forget — multiple conversations can stream concurrently
    tauri.sendChatMessage(targetId, content, handleDelta)
      .then(() => reload(targetId))
      .catch((e) => streamErrors.set(targetId, String(e)))
      .finally(() => clearStream(targetId))
  }

  async function reload(convId: number) {
    const [msgs, convs] = await Promise.all([
      tauri.listMessages(convId),
      tauri.listConversations(),
    ])
    messageCache.set(convId, msgs)
    conversations.value = convs
  }

  async function loadBranchPoints(convId: number) {
    const points = await tauri.listBranchPoints(convId)
    branchPoints.set(convId, points)
  }

  // --- Fork operations ---

  async function editAndFork(messageId: number, newContent: string, opts: ForkOpts = {}) {
    const convId = activeConversationId.value
    if (!convId) return

    const msgs = messageCache.get(convId) ?? []
    const idx = msgs.findIndex((m) => m.id === messageId)
    const parentMsg = idx > 0 ? msgs[idx - 1] : null

    let forkId: number
    if (parentMsg) {
      const forked = await tauri.forkConversation(convId, parentMsg.id)
      forkId = forked.id
      conversations.value = [forked, ...conversations.value]
    } else {
      const conv = activeConversation.value!
      const forked = await tauri.createConversation(conv.provider_id, conv.model)
      forkId = forked.id
      conversations.value = [forked, ...conversations.value]
    }

    if (!opts.background) {
      activeConversationId.value = forkId
      messageCache.set(forkId, await tauri.listMessages(forkId))
    }

    send(newContent, forkId)
  }

  async function forkDuplicate(messageId: number, opts: ForkOpts = {}) {
    const convId = activeConversationId.value
    if (!convId) return
    const msgs = messageCache.get(convId) ?? []
    const msg = msgs.find((m) => m.id === messageId)
    if (!msg) return
    await editAndFork(messageId, msg.content, opts)
  }

  async function forkSwitchModel(
    messageId: number,
    providerId: string,
    model: string,
    opts: ForkOpts = {},
  ) {
    const convId = activeConversationId.value
    if (!convId) return

    const msgs = messageCache.get(convId) ?? []
    const idx = msgs.findIndex((m) => m.id === messageId)
    if (idx < 0) return
    const parentMsg = idx > 0 ? msgs[idx - 1] : null

    let forkId: number
    if (parentMsg) {
      const forked = await tauri.forkConversation(convId, parentMsg.id, providerId, model)
      forkId = forked.id
      conversations.value = [forked, ...conversations.value]
    } else {
      const forked = await tauri.createConversation(providerId, model)
      forkId = forked.id
      conversations.value = [forked, ...conversations.value]
    }

    if (!opts.background) {
      activeConversationId.value = forkId
      messageCache.set(forkId, await tauri.listMessages(forkId))
    }

    send(msgs[idx]!.content, forkId)
  }

  async function forkNewThread(messageId: number, opts: ForkOpts = {}) {
    const convId = activeConversationId.value
    if (!convId) return
    const msgs = messageCache.get(convId) ?? []
    const msg = msgs.find((m) => m.id === messageId)
    if (!msg) return

    const conv = activeConversation.value!
    const newConv = await tauri.createConversation(conv.provider_id, conv.model)
    conversations.value = [newConv, ...conversations.value]

    if (!opts.background) {
      activeConversationId.value = newConv.id
      messageCache.set(newConv.id, [])
    }

    send(msg.content, newConv.id)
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

    if (delta.status) {
      streamPhases.set(id, delta.status)
    }

    if (delta.text) {
      const prev = pending.get(id) ?? ''
      pending.set(id, prev + delta.text)
      streamPhases.set(id, 'responding')
      scheduleFlush(id)
    }

    if (delta.done || delta.error) {
      // Final frame — flush immediately, cancel pending timer
      const timer = flushTimers.get(id)
      if (timer) clearTimeout(timer)
      flushTimers.delete(id)
      flush(id)
      streamPhases.delete(id)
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
    reload,
    loadBranchPoints,
    editAndFork,
    forkDuplicate,
    forkSwitchModel,
    forkNewThread,
    unlinkFromParent,
    handleDelta,
  }
})
