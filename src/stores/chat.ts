import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, ChatMessage, ChatStreamPhase, MessageStatus, BranchPoint, ForkOpts, ModelEntry, BusEvent, InputBlock, Block } from '@/lib/types'
import { textContent } from '@/lib/types'
import * as tauri from '@/lib/tauri'
import { useLazyLoad } from '@/composables/useLazyLoad'

const FLUSH_INTERVAL = 60

export interface StreamBlock {
  type: 'thinking' | 'text'
  text: string
  done: boolean
}

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<number | null>(null)
  const messageCache = shallowReactive(new Map<number, ChatMessage[]>())
  const streamBlocks = shallowReactive(new Map<number, StreamBlock[]>())
  const streamPhases = shallowReactive(new Map<number, ChatStreamPhase>())
  const streamErrors = shallowReactive(new Map<number, string>())
  const branchPoints = shallowReactive(new Map<number, BranchPoint[]>())

  const pendingBlocks = new Map<number, StreamBlock[]>()
  const flushTimers = new Map<number, ReturnType<typeof setTimeout>>()

  const activeConversation = computed(() =>
    activeConversationId.value
      ? conversations.value.find((c) => c.id === activeConversationId.value) ?? null
      : null,
  )

  /** Map tool_call_id → tool_result content for the active conversation. */
  const toolResults = computed(() => {
    const map = new Map<string, string>()
    for (const msg of activeMessages.value) {
      for (const block of msg.blocks) {
        if (block.type === 'tool_result') {
          map.set(block.tool_call_id, block.content)
        }
      }
    }
    return map
  })

  /** Set of tool_call_ids that have a subsequent non-tool message after them. */
  const collapsedToolCalls = computed(() => {
    const set = new Set<string>()
    const msgs = activeMessages.value
    const openToolCallIds: string[] = []

    for (const msg of msgs) {
      let hasNonToolContent = false
      for (const block of msg.blocks) {
        if (block.type === 'tool_call') {
          openToolCallIds.push(block.tool_call_id)
        } else if (block.type !== 'tool_result') {
          hasNonToolContent = true
        }
      }
      if (hasNonToolContent && openToolCallIds.length > 0) {
        for (const id of openToolCallIds) set.add(id)
        openToolCallIds.length = 0
      }
    }
    return set
  })

  const activeMessages = computed(() =>
    activeConversationId.value
      ? messageCache.get(activeConversationId.value) ?? []
      : [],
  )

  const activeStreamBlocks = computed((): StreamBlock[] =>
    activeConversationId.value
      ? streamBlocks.get(activeConversationId.value) ?? []
      : [],
  )

  const activePhase = computed((): ChatStreamPhase | null =>
    activeConversationId.value
      ? streamPhases.get(activeConversationId.value) ?? null
      : null,
  )

  const isStreaming = computed(() => activePhase.value !== null)
  const streamingConversations = computed(() => new Set(streamPhases.keys()))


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

  // Promotes an already-saved draft to a user message and starts the turn loop.
  // The draft was persisted via auto-save — submit is a state transition, not
  // a data transfer. The backend drives all phase transitions via bus events.
  async function submitDraft(convId: number) {
    try {
      await tauri.promoteDraft(convId)
    } catch (e) {
      streamErrors.set(convId, String(e))
      clearStream(convId)
    }
  }

  // Direct append for programmatic operations (forks, tool results).
  // Bypasses the draft pipeline — content is sent inline.
  async function send(blocks: InputBlock[], convId?: number) {
    const targetId = convId ?? activeConversationId.value
    if (!targetId) return

    try {
      await tauri.appendUserMessage(targetId, blocks)
    } catch (e) {
      streamErrors.set(targetId, String(e))
      clearStream(targetId)
    }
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

    send([{ type: 'text', content: content ?? textContent(msgs[idx]!) }], forked.id)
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

  // --- DB refresh ---

  async function fetchAndAppendMessage(convId: number, messageId: number) {
    try {
      const msg = await tauri.findMessage(messageId)
      if (!msg) return
      const msgs = messageCache.get(convId) ?? []
      messageCache.set(convId, [...msgs, msg])
    } catch (e) {
      console.warn('[chat] fetchAndAppendMessage failed', convId, messageId, e)
    }
  }

  async function refreshMessages(convId: number) {
    try {
      const msgs = await tauri.listMessages(convId)
      messageCache.set(convId, msgs)
    } catch (e) {
      console.warn('[chat] refreshMessages failed for conversation', convId, e)
    }
  }

  // --- Stream internals ---

  function clearStream(convId: number) {
    const timer = flushTimers.get(convId)
    if (timer) clearTimeout(timer)
    flushTimers.delete(convId)
    pendingBlocks.delete(convId)
    streamPhases.delete(convId)
    streamBlocks.delete(convId)
  }

  function ensurePendingBlocks(convId: number): StreamBlock[] {
    let blocks = pendingBlocks.get(convId)
    if (!blocks) {
      blocks = []
      pendingBlocks.set(convId, blocks)
    }
    return blocks
  }

  function lastBlockOfType(blocks: StreamBlock[], type: 'thinking' | 'text'): StreamBlock | undefined {
    for (let i = blocks.length - 1; i >= 0; i--) {
      if (blocks[i]!.type === type) return blocks[i]!
    }
  }

  function flush(convId: number) {
    flushTimers.delete(convId)
    const blocks = pendingBlocks.get(convId)
    if (blocks) {
      streamBlocks.set(convId, blocks.map(b => ({ ...b })))
    }
  }

  function scheduleFlush(convId: number) {
    if (!flushTimers.has(convId)) {
      flushTimers.set(convId, setTimeout(() => flush(convId), FLUSH_INTERVAL))
    }
  }

  function handleBusEvent(event: BusEvent) {
    switch (event.type) {
      case 'message_created': {
        fetchAndAppendMessage(event.conversation_id, event.message_id)
        break
      }

      case 'title_updated': {
        conversations.value = conversations.value.map((c) =>
          c.id === event.conversation_id ? { ...c, title: event.title } : c,
        )
        break
      }

      case 'message_status': {
        const { conversation_id, message_id, status } = event

        const cached = messageCache.get(conversation_id)
        if (cached) {
          const idx = cached.findIndex((m) => m.id === message_id)
          if (idx >= 0) {
            const updated = [...cached]
            updated[idx] = { ...cached[idx]!, status }
            messageCache.set(conversation_id, updated)
          }
        }

        const phaseMap: Partial<Record<MessageStatus, ChatStreamPhase>> = {
          sending: 'sending',
          sent: 'waiting',
          created: 'waiting',
          waiting_for_response: 'waiting',
          receiving_response: 'responding',
        }
        const phase = phaseMap[status]
        if (phase) {
          streamPhases.set(conversation_id, phase)
        }
        break
      }

      case 'text_block_start': {
        const blocks = ensurePendingBlocks(event.conversation_id)
        blocks.push({ type: 'text', text: '', done: false })
        scheduleFlush(event.conversation_id)
        break
      }

      case 'text_delta': {
        const blocks = ensurePendingBlocks(event.conversation_id)
        const block = lastBlockOfType(blocks, 'text')
        if (block) block.text += event.text
        scheduleFlush(event.conversation_id)
        break
      }

      case 'thinking_block_start': {
        const blocks = ensurePendingBlocks(event.conversation_id)
        blocks.push({ type: 'thinking', text: '', done: false })
        scheduleFlush(event.conversation_id)
        break
      }

      case 'thinking_delta': {
        const blocks = ensurePendingBlocks(event.conversation_id)
        const block = lastBlockOfType(blocks, 'thinking')
        if (block) block.text += event.text
        scheduleFlush(event.conversation_id)
        break
      }

      case 'thinking_block_done': {
        const blocks = ensurePendingBlocks(event.conversation_id)
        // Mark the last undone thinking block as done
        for (let i = blocks.length - 1; i >= 0; i--) {
          if (blocks[i]!.type === 'thinking' && !blocks[i]!.done) {
            blocks[i]!.done = true
            break
          }
        }
        scheduleFlush(event.conversation_id)
        break
      }

      case 'blocks_changed': {
        const cached = messageCache.get(event.conversation_id)
        if (!cached) break
        const idx = cached.findIndex((m) => m.id === event.message_id)
        if (idx < 0) break
        tauri.findMessage(event.message_id).then((msg) => {
          if (!msg) return
          const current = messageCache.get(event.conversation_id)
          if (!current) return
          const i = current.findIndex((m) => m.id === event.message_id)
          if (i < 0) return
          const updated = [...current]
          updated[i] = { ...current[i]!, blocks: msg.blocks }
          messageCache.set(event.conversation_id, updated)
        })
        break
      }

      case 'stream_error': {
        flush(event.conversation_id)
        streamErrors.set(event.conversation_id, event.error)
        clearStream(event.conversation_id)
        break
      }

      case 'stream_done': {
        flush(event.conversation_id)

        // Merge stream blocks into cached message to prevent flash
        const blocks = streamBlocks.get(event.conversation_id) ?? []
        if (blocks.length > 0) {
          const msgs = messageCache.get(event.conversation_id)
          if (msgs) {
            const idx = msgs.findIndex((m) => m.id === event.message_id)
            if (idx >= 0) {
              const msg = msgs[idx]!
              const merged: Block[] = blocks.map((b, i) =>
                b.type === 'thinking'
                  ? { type: 'thinking' as const, id: -(i + 1), title: null, content: b.text }
                  : { type: 'text' as const, id: -(i + 1), content: b.text },
              )
              const updated = [...msgs]
              updated[idx] = { ...msg, blocks: merged, status: 'complete' as const }
              messageCache.set(event.conversation_id, updated)
            }
          }
        }

        clearStream(event.conversation_id)
        refreshMessages(event.conversation_id)
        break
      }

    }
  }

  return {
    conversations,
    activeConversationId,
    activeConversation,
    activeMessages,
    activeStreamBlocks,
    activePhase,
    isStreaming,
    streamingConversations,
    streamErrors,
    branchPoints,
    toolResults,
    collapsedToolCalls,
    ensureLoaded,
    selectConversation,
    create,
    remove,
    fork,
    submitDraft,
    send,
    loadBranchPoints,
    editAndFork,
    forkDuplicate,
    forkSwitchModel,
    forkNewThread,
    unlinkFromParent,
    handleBusEvent,
  }
})
