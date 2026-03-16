import { defineStore } from 'pinia'
import { ref, computed, shallowReactive } from 'vue'
import type { Conversation, Block, BlockGroup, StreamStatus, BranchPoint, ForkOpts, ModelEntry, BusEvent, InputBlock } from '@/lib/types'
import { textContent, groupBlocks } from '@/lib/types'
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

  interface ConversationState { latched: boolean; workDue: boolean; workRunning: boolean }
  const conversationStates = shallowReactive(new Map<number, ConversationState>())

  /** Bumped on each SearchProvidersChanged event. Components watch this to reload. */
  const searchProvidersVersion = ref(0)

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

  /** Blocks grouped by contiguous role — the visual "messages" in the chat. */
  const activeGroups = computed((): BlockGroup[] =>
    groupBlocks(activeBlocks.value),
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
    return (state.workDue || state.workRunning) && !state.latched
  })
  const streamingConversations = computed(() => {
    const set = new Set<number>()
    for (const [id, state] of conversationStates) {
      if ((state.workDue || state.workRunning) && !state.latched) set.add(id)
    }
    return set
  })


  const { ensureLoaded } = useLazyLoad(async () => {
    conversations.value = await tauri.listConversations()
  })

  async function selectConversation(id: number) {
    activeConversationId.value = id
    if (!blockCache.has(id)) {
      blockCache.set(id, await tauri.listBlocks(id))
    }
    loadBranchPoints(id)
  }

  async function create(entry: ModelEntry) {
    const conv = await tauri.createConversation(entry)
    conversations.value = [conv, ...conversations.value]
    activeConversationId.value = conv.id
    blockCache.set(conv.id, [])
    return conv
  }

  async function remove(conversationId: number) {
    await tauri.deleteConversation(conversationId)
    conversations.value = conversations.value.filter((c) => c.id !== conversationId)
    blockCache.delete(conversationId)
    streamStatuses.delete(conversationId)
    if (activeConversationId.value === conversationId) {
      activeConversationId.value = conversations.value[0]?.id ?? null
    }
  }

  async function fork(blockId: number) {
    const convId = activeConversationId.value
    if (!convId) return null

    const forked = await tauri.forkConversation(convId, blockId)
    conversations.value = [forked, ...conversations.value]
    activeConversationId.value = forked.id

    blockCache.set(forked.id, await tauri.listBlocks(forked.id))
    return forked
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

  async function forkAndSend({
    blockId,
    content,
    model,
    newThread,
    opts = {},
  }: {
    blockId: number
    content?: string
    model?: ModelEntry
    newThread?: boolean
    opts?: ForkOpts
  }) {
    const convId = activeConversationId.value
    if (!convId) return

    const blocks = blockCache.get(convId) ?? []
    const idx = blocks.findIndex((b) => b.id === blockId)
    if (idx < 0) return

    // Find the last block before this one to fork from
    const parentBlock = !newThread && idx > 0 ? blocks[idx - 1] : null

    const sourceSearchKey = activeConversation.value?.search_provider_key ?? null

    const forked = parentBlock
      ? await tauri.forkConversation(convId, parentBlock.id, model)
      : await tauri.createConversation(model ?? { ...activeConversation.value!.model })

    // forkConversation copies search_provider_key in the DB; createConversation does not
    if (!parentBlock && sourceSearchKey) {
      await tauri.setConversationSearchProvider(forked.id, sourceSearchKey)
      forked.search_provider_key = sourceSearchKey
    }

    conversations.value = [forked, ...conversations.value]

    if (!opts.background) {
      activeConversationId.value = forked.id
      blockCache.set(forked.id, await tauri.listBlocks(forked.id))
    }

    // Extract text from the target block's group
    const group = activeGroups.value.find(g => g.blocks.some(b => b.id === blockId))
    const sourceText = content ?? textContent(group?.blocks ?? [blocks[idx]!])
    send([{ type: 'text', content: sourceText }], forked.id)
  }

  async function editAndFork(blockId: number, newContent: string, opts: ForkOpts = {}) {
    return forkAndSend({ blockId, content: newContent, opts })
  }

  async function forkDuplicate(blockId: number, opts: ForkOpts = {}) {
    return forkAndSend({ blockId, opts })
  }

  async function forkSwitchModel(blockId: number, entry: ModelEntry, opts: ForkOpts = {}) {
    return forkAndSend({ blockId, model: entry, opts })
  }

  async function forkSwitchSearchProvider(searchProviderKey: string | null) {
    const convId = activeConversationId.value
    if (!convId) return

    const blocks = blockCache.get(convId) ?? []
    const lastBlock = blocks[blocks.length - 1]
    if (!lastBlock) return

    const forked = await tauri.forkConversation(convId, lastBlock.id, undefined, searchProviderKey)
    conversations.value = [forked, ...conversations.value]
    activeConversationId.value = forked.id
    blockCache.set(forked.id, await tauri.listBlocks(forked.id))
  }

  async function forkNewThread(blockId: number, opts: ForkOpts = {}) {
    return forkAndSend({ blockId, newThread: true, opts })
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
      blockCache.set(convId, await tauri.listBlocks(convId))
    } catch (e) {
      console.warn('[chat] refreshBlocks failed for conversation', convId, e)
    }
  }

  // --- Event handling ---

  function handleBusEvent(event: BusEvent) {
    switch (event.type) {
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
          workRunning: event.work_running,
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
    fork,
    submitDraft,
    send,
    loadBranchPoints,
    editAndFork,
    forkDuplicate,
    forkSwitchModel,
    forkSwitchSearchProvider,
    forkNewThread,
    unlinkFromParent,
    updateConversation,
    searchProvidersVersion,
    handleBusEvent,
  }
})
