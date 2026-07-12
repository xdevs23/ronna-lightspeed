import { defineStore } from 'pinia'
import { ref, computed, shallowReactive, watch } from 'vue'
import type { Conversation, Block, BlockGroup, StreamStatus, BranchPoint, ModelEntry, BusEvent, InputBlock } from '@/lib/types'
import { groupBlocks } from '@/lib/types'
import * as tauri from '@/lib/tauri'
import { useLazyLoad } from '@/composables/useLazyLoad'
import { useModelCatalog } from '@/stores/models'

export const useChatStore = defineStore('chat', () => {
  const conversations = ref<Conversation[]>([])
  const activeConversationId = ref<number | null>(null)
  const blockCache = shallowReactive(new Map<number, Block[]>())
  const streamStatuses = shallowReactive(new Map<number, StreamStatus>())
  const streamErrors = shallowReactive(new Map<number, string>())
  const branchPoints = shallowReactive(new Map<number, BranchPoint[]>())

  interface ConversationState { latched: boolean; workDue: boolean }
  const conversationStates = shallowReactive(new Map<number, ConversationState>())

  /** Bumped on each SearchProvidersChanged event. Components watch this to reload. */
  const searchProvidersVersion = ref(0)

  // Provider dialog request from backend
  const showProviderDialog = ref<{ providerId: string; providerType: string; dialog: string } | null>(null)

  const activeConversation = computed(() =>
    activeConversationId.value
      ? conversations.value.find((c) => c.id === activeConversationId.value) ?? null
      : null,
  )

  const activeBlocks = computed(() =>
    activeConversationId.value
      ? blockCache.get(activeConversationId.value) ?? []
      : [],
  )

  /** Blocks grouped by contiguous role — the visual "messages" in the chat.
   *  date_marker blocks are model-facing records, not chat content: message
   *  timestamps already convey dates, and an unrendered group would leave a
   *  phantom gap in the message flow. */
  const activeGroups = computed((): BlockGroup[] =>
    groupBlocks(activeBlocks.value.filter((b) => b.type !== 'date_marker')),
  )

  /** Map tool_call_id → tool_result content for the active conversation. */
  const toolResults = computed(() => {
    const map = new Map<string, string>()
    for (const block of activeBlocks.value) {
      if (block.type === 'tool_result') {
        map.set(block.tool_call_id, block.content)
      }
    }
    return map
  })

  /** Map tool_call_id → tool_error message for the active conversation. */
  const toolErrors = computed(() => {
    const map = new Map<string, string>()
    for (const block of activeBlocks.value) {
      if (block.type === 'tool_error') {
        map.set(block.tool_call_id, block.error)
      }
    }
    return map
  })

  /** Set of tool_call_ids that have a subsequent non-tool block after them. */
  const collapsedToolCalls = computed(() => {
    const set = new Set<string>()
    const blocks = activeBlocks.value
    const openToolCallIds: string[] = []

    for (const block of blocks) {
      if (block.type === 'tool_call') {
        openToolCallIds.push(block.tool_call_id)
      } else if (block.type !== 'tool_result' && block.type !== 'tool_error') {
        for (const id of openToolCallIds) set.add(id)
        openToolCallIds.length = 0
      }
    }
    return set
  })

  const activeStatus = computed((): StreamStatus | null =>
    activeConversationId.value
      ? streamStatuses.get(activeConversationId.value) ?? null
      : null,
  )

  const isStreaming = computed(() => {
    if (!activeConversationId.value) return false
    const state = conversationStates.get(activeConversationId.value)
    if (!state) return false
    return state.workDue && !state.latched
  })
  const streamingConversations = computed(() => {
    const set = new Set<number>()
    for (const [id, state] of conversationStates) {
      if (state.workDue && !state.latched) set.add(id)
    }
    return set
  })


  const { ensureLoaded } = useLazyLoad(async () => {
    conversations.value = await tauri.listConversations()
  })

  // React to active-conversation changes: lazy-load blocks + branch points.
  // Triggers regardless of how the id was set (user click, fork event, etc.).
  watch(activeConversationId, async (id) => {
    console.log('[chat] activeConversationId changed', id)
    if (!id) return
    if (!blockCache.has(id)) {
      try {
        const blocks = await tauri.listBlocks(id)
        console.log('[chat] initial listBlocks', id, 'count', blocks.length)
        blockCache.set(id, blocks)
      } catch (e) {
        console.warn('[chat] initial listBlocks failed', id, e)
      }
    }
    loadBranchPoints(id)
  })

  // When conversations are deleted (from any source), clean up orphaned
  // caches and fall back the active selection so the UI never points at
  // a conversation that no longer exists.
  watch(conversations, (list) => {
    const ids = new Set(list.map((c) => c.id))
    for (const id of blockCache.keys()) {
      if (!ids.has(id)) blockCache.delete(id)
    }
    for (const id of streamStatuses.keys()) {
      if (!ids.has(id)) streamStatuses.delete(id)
    }
    for (const id of streamErrors.keys()) {
      if (!ids.has(id)) streamErrors.delete(id)
    }
    for (const id of conversationStates.keys()) {
      if (!ids.has(id)) conversationStates.delete(id)
    }
    for (const id of branchPoints.keys()) {
      if (!ids.has(id)) branchPoints.delete(id)
    }
    if (activeConversationId.value && !ids.has(activeConversationId.value)) {
      activeConversationId.value = list[0]?.id ?? null
    }
  })

  function selectConversation(id: number) {
    activeConversationId.value = id
  }

  async function create(entry: ModelEntry): Promise<number> {
    return await tauri.createConversation(entry)
  }

  async function remove(conversationId: number) {
    await tauri.deleteConversation(conversationId)
    // ConversationsChanged drives the list refetch reactively.
    // Cache cleanup and active-conversation fallback are handled by the
    // conversations watcher below.
  }

  // Promotes an already-saved draft to user blocks and starts the turn loop.
  // The draft was persisted via auto-save — submit is a state transition, not
  // a data transfer. The backend drives all phase transitions via bus events.
  async function submitDraft(convId: number) {
    try {
      await tauri.promoteDraft(convId)
    } catch (e) {
      streamErrors.set(convId, String(e))
      streamStatuses.delete(convId)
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
      streamStatuses.delete(targetId)
    }
  }

  async function loadBranchPoints(convId: number) {
    const points = await tauri.listBranchPoints(convId)
    branchPoints.set(convId, points)
  }

  // --- Fork operations ---

  function editAndFork(blockId: number, edit: InputBlock[]) {
    const convId = activeConversationId.value
    if (!convId) return
    tauri.forkAndSend({ conversationId: convId, blockId, edit })
  }

  function forkDuplicate(blockId: number) {
    const convId = activeConversationId.value
    if (!convId) return
    tauri.forkAndSend({ conversationId: convId, blockId })
  }

  function forkSwitchModel(blockId: number, entry: ModelEntry) {
    const convId = activeConversationId.value
    if (!convId) return
    tauri.forkAndSend({ conversationId: convId, blockId, entry })
  }

  function forkSwitchSearchProvider(searchProviderKey: string | null) {
    const convId = activeConversationId.value
    if (!convId) return
    const blocks = blockCache.get(convId) ?? []
    const lastBlock = blocks[blocks.length - 1]
    if (!lastBlock) return
    tauri.forkConversation(convId, lastBlock.id, undefined, searchProviderKey)
  }

  function forkSwitchReasoning(reasoning: string | null) {
    const convId = activeConversationId.value
    if (!convId) return
    const blocks = blockCache.get(convId) ?? []
    const lastBlock = blocks[blocks.length - 1]
    if (!lastBlock) return
    tauri.forkConversation(convId, lastBlock.id, undefined, undefined, reasoning)
  }

  function forkNewThread(blockId: number) {
    const convId = activeConversationId.value
    if (!convId) return
    tauri.forkAndSend({ conversationId: convId, blockId, newThread: true })
  }

  async function unlinkFromParent(convId: number) {
    await tauri.unlinkConversation(convId)
    conversations.value = conversations.value.map((c) =>
      c.id === convId ? { ...c, parent_id: null } : c,
    )
  }

  function updateConversation(convId: number, patch: Partial<Conversation>) {
    conversations.value = conversations.value.map((c) =>
      c.id === convId ? { ...c, ...patch } : c,
    )
  }

  // --- DB refresh ---

  async function refreshBlocks(convId: number) {
    try {
      const blocks = await tauri.listBlocks(convId)
      console.log('[chat] refreshBlocks', convId, 'count', blocks.length)
      blockCache.set(convId, blocks)
    } catch (e) {
      console.warn('[chat] refreshBlocks failed for conversation', convId, e)
    }
  }

  // --- Event handling ---

  function handleBusEvent(event: BusEvent) {
    console.log('[chat] bus event', event.type, 'conv', (event as any).conversation_id ?? '-')
    switch (event.type) {
      case 'conversation_created': {
        activeConversationId.value = event.conversation_id
        break
      }

      case 'conversations_changed': {
        tauri.listConversations().then((list) => {
          conversations.value = list
        })
        break
      }

      case 'title_updated': {
        conversations.value = conversations.value.map((c) =>
          c.id === event.conversation_id ? { ...c, title: event.title } : c,
        )
        break
      }

      case 'stream_status': {
        streamStatuses.set(event.conversation_id, {
          label: event.label,
          subtitle: event.subtitle,
        })
        break
      }

      case 'blocks_changed': {
        refreshBlocks(event.conversation_id)
        break
      }

      case 'stream_error': {
        streamErrors.set(event.conversation_id, event.error)
        streamStatuses.delete(event.conversation_id)
        break
      }

      case 'stream_done': {
        streamStatuses.delete(event.conversation_id)
        refreshBlocks(event.conversation_id)
        break
      }

      case 'conversation_state': {
        conversationStates.set(event.conversation_id, {
          latched: event.latched,
          workDue: event.work_due,
        })
        if (event.latched) {
          streamStatuses.delete(event.conversation_id)
        }
        break
      }

      case 'providers_changed': {
        const catalog = useModelCatalog()
        catalog.invalidate()
        catalog.load()
        break
      }

      case 'search_providers_changed': {
        searchProvidersVersion.value++
        break
      }

      case 'show_provider_dialog': {
        showProviderDialog.value = {
          providerId: event.provider_id,
          providerType: event.provider_type,
          dialog: event.dialog,
        }
        break
      }

    }
  }

  return {
    conversations,
    activeConversationId,
    activeConversation,
    activeBlocks,
    activeGroups,
    activeStatus,
    isStreaming,
    streamingConversations,
    streamErrors,
    branchPoints,
    toolResults,
    toolErrors,
    collapsedToolCalls,
    ensureLoaded,
    selectConversation,
    create,
    remove,
    submitDraft,
    send,
    loadBranchPoints,
    editAndFork,
    forkDuplicate,
    forkSwitchModel,
    forkSwitchSearchProvider,
    forkSwitchReasoning,
    forkNewThread,
    unlinkFromParent,
    updateConversation,
    searchProvidersVersion,
    showProviderDialog,
    handleBusEvent,
  }
})
