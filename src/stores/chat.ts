import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, ChatMessage, ChatDelta, ChatStreamPhase } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const FLUSH_INTERVAL = 60

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<number | null>(null)
  const messageCache = shallowReactive(new Map<number, ChatMessage[]>())
  const streamBuffer = shallowReactive(new Map<number, string>())
  const streamPhases = shallowReactive(new Map<number, ChatStreamPhase>())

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

  async function send(content: string) {
    const convId = activeConversationId.value
    if (!convId) return

    const userMsg: ChatMessage = {
      id: -Date.now(),
      role: 'user',
      content,
      created_at: new Date().toISOString(),
    }

    const cached = messageCache.get(convId) ?? []
    messageCache.set(convId, [...cached, userMsg])

    pending.set(convId, '')
    streamBuffer.set(convId, '')
    streamPhases.set(convId, 'sending')

    try {
      await tauri.sendChatMessage(convId, content, handleDelta)
    } finally {
      clearStream(convId)
    }

    // Reload from DB — source of truth, avoids race with event delivery
    const [msgs] = await Promise.all([
      tauri.listMessages(convId),
      tauri.listConversations().then((c) => (conversations.value = c)),
    ])
    messageCache.set(convId, msgs)
  }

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
    ensureLoaded,
    selectConversation,
    create,
    remove,
    fork,
    send,
    handleDelta,
  }
})
