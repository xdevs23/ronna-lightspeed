import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, ChatMessage, ChatDelta, ChatStreamPhase } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const FLUSH_INTERVAL = 60

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<string | null>(null)
  const messageCache = shallowReactive(new Map<string, ChatMessage[]>())
  const streamBuffer = shallowReactive(new Map<string, string>())
  const streamPhases = shallowReactive(new Map<string, ChatStreamPhase>())

  // Non-reactive accumulator — deltas land here without triggering renders
  const pending = new Map<string, string>()
  const flushTimers = new Map<string, ReturnType<typeof setTimeout>>()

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

  async function selectConversation(id: string) {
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

  async function remove(conversationId: string) {
    await tauri.deleteConversation(conversationId)
    conversations.value = conversations.value.filter((c) => c.id !== conversationId)
    messageCache.delete(conversationId)
    const timer = flushTimers.get(conversationId)
    if (timer) clearTimeout(timer)
    flushTimers.delete(conversationId)
    pending.delete(conversationId)
    streamBuffer.delete(conversationId)
    streamPhases.delete(conversationId)
    if (activeConversationId.value === conversationId) {
      activeConversationId.value = conversations.value[0]?.id ?? null
    }
  }

  async function send(content: string) {
    const convId = activeConversationId.value
    if (!convId) return

    const userMsg: ChatMessage = {
      id: crypto.randomUUID(),
      conversation_id: convId,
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
      const timer = flushTimers.get(convId)
      if (timer) clearTimeout(timer)
      flushTimers.delete(convId)
      pending.delete(convId)
      streamPhases.delete(convId)
      streamBuffer.delete(convId)
    }

    // Reload from DB — source of truth, avoids race with event delivery
    const [msgs] = await Promise.all([
      tauri.listMessages(convId),
      tauri.listConversations().then((c) => (conversations.value = c)),
    ])
    messageCache.set(convId, msgs)
  }

  function flush(convId: string) {
    flushTimers.delete(convId)
    const text = pending.get(convId)
    if (text !== undefined) {
      streamBuffer.set(convId, text)
    }
  }

  function scheduleFlush(convId: string) {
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
    send,
    handleDelta,
  }
})
