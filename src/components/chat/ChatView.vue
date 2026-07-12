<script setup lang="ts">
import { ref, computed, watch, onMounted } from 'vue'
import { useChatStore } from '@/stores/chat'
import { useSettingsStore } from '@/stores/settings'
import { useModelCatalog } from '@/stores/models'
import { renderMarkdown } from '@/lib/markdown'
import type { Block, ModelEntry, InputBlock } from '@/lib/types'
import { textContent } from '@/lib/types'
import { fromDraftBlocks } from '@/lib/composerBlocks'
import * as tauri from '@/lib/tauri'
import { useFollowScroll } from '@/composables/useFollowScroll'
import { useTextSelection } from '@/composables/useTextSelection'
import { AlertCircle, Sparkles, GitBranch, ArrowDown, OctagonX, Copy, Check } from 'lucide-vue-next'
import MessageActions from './MessageActions.vue'
import InlineEdit from './InlineEdit.vue'
import ForkMenu from './ForkMenu.vue'
import ChatComposer from './ChatComposer.vue'
import SelectionPopover from './SelectionPopover.vue'
import ThinkingBlock from './ThinkingBlock.vue'
import ToolCallBlock from './ToolCallBlock.vue'
import ToolResultBlock from './ToolResultBlock.vue'
import SearchActivityBlock from './SearchActivityBlock.vue'
import { getProviderDialog } from '@/composables/useProviderDialogs'

const chat = useChatStore()
const settings = useSettingsStore()
const catalog = useModelCatalog()

const scrollEl = ref<HTMLDivElement>()
const composerRef = ref<InstanceType<typeof ChatComposer>>()
const { following, isAtBottom, onScroll, scrollToBottom, resume, activate, toggle } = useFollowScroll(scrollEl)
const { selection, clear: clearSelection } = useTextSelection(scrollEl)
const editingBlockId = ref<number | null>(null)
const forkMenuBlockId = ref<number | null>(null)
const renderedToolResults = ref(new Set<string>())

// Provider dialog from backend event
const activeDialog = computed(() => {
  const req = chat.showProviderDialog
  if (!req) return null
  const component = getProviderDialog(req.providerType, req.dialog)
  return component ? { component, providerId: req.providerId } : null
})

function closeProviderDialog() {
  chat.showProviderDialog = null
}

function onDialogSuccess() {
  catalog.load()
  closeProviderDialog()
}

const activeModel = computed((): ModelEntry | null =>
  chat.activeConversation?.model ?? settings.chatModelEntry,
)

const hasModel = computed(() => activeModel.value !== null)

const statusLabel = computed(() => chat.activeStatus?.label ?? '')
const statusSubtitle = computed(() => chat.activeStatus?.subtitle ?? '')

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
  return new Map(points.map((bp) => [bp.block_id, bp.branch_count]))
})

/** Extract user-visible text from a block group for edit/fork operations. */
function groupText(blocks: Block[]): string {
  return textContent(blocks)
}

/** The last block ID in a group — used as the anchor for fork/branch operations. */
function groupAnchor(blocks: Block[]): number {
  return blocks[blocks.length - 1]!.id
}

/** Parent-computed display inputs for thinking blocks (the component does no
 *  store lookups): responseStarted = any later visible block exists after the
 *  thinking block (kept flat so a finished orphaned block still collapses
 *  rather than auto-opening forever); durationMs = the gap to the next block
 *  IN THE SAME TURN (null while streaming/unmeasurable); active = the live
 *  streaming tail of a processing conversation, which drives the header
 *  shimmer. */
interface ThinkingInputs {
  responseStarted: boolean
  durationMs: number | null
  active: boolean
}

const thinkingInputs = computed(() => {
  const inputs = new Map<number, ThinkingInputs>()
  const blocks = chat.activeBlocks.filter((b) => b.type !== 'date_marker')
  blocks.forEach((block, i) => {
    if (block.type !== 'thinking' && block.type !== 'streaming_thinking') return
    const next = blocks[i + 1]
    const responseStarted = next !== undefined
    // The duration is measured only to a block that shares this reasoning's
    // role — its own contiguous assistant group. A role change is a turn
    // boundary (the next `user` message); the gap across it is idle time until
    // the user replied, not thinking time, so it stays unmeasurable rather than
    // reporting a nonsensical "Thought for 3600s" on a truncated/interrupted turn.
    let durationMs: number | null = null
    if (block.type === 'thinking' && next && next.role === block.role) {
      const gap = Date.parse(next.created_at) - Date.parse(block.created_at)
      durationMs = Number.isFinite(gap) && gap > 0 ? gap : null
    }
    inputs.set(block.id, {
      responseStarted,
      durationMs,
      active: block.type === 'streaming_thinking' && !responseStarted && chat.isStreaming,
    })
  })
  return inputs
})

function thinkingInputsFor(blockId: number): ThinkingInputs {
  return thinkingInputs.value.get(blockId) ?? { responseStarted: true, durationMs: null, active: false }
}

const copiedGroup = ref<number | null>(null)
function copyGroup(gi: number, blocks: Block[]) {
  const parts: string[] = []
  for (const b of blocks) {
    if (b.type === 'thinking' && b.content)
      parts.push(`<thinking>\n${b.content}\n</thinking>`)
    else if ((b.type === 'text' || b.type === 'code') && b.content)
      parts.push(b.content)
  }
  navigator.clipboard.writeText(parts.join('\n\n'))
  copiedGroup.value = gi
  setTimeout(() => { if (copiedGroup.value === gi) copiedGroup.value = null }, 1500)
}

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
  editingBlockId.value = null
  forkMenuBlockId.value = null
  activate()
})

watch(() => chat.activeBlocks, scrollToBottom)

function onModelSelect(entry: ModelEntry) {
  settings.setChatModel(entry)
  const current = chat.activeConversation?.model
  if (current && (current.external_id !== entry.external_id || current.provider_id !== entry.provider_id)) {
    chat.activeConversationId = null
  }
}

const SEARCH_PROVIDER_STORAGE_KEY = 'ronna:lastSearchProvider'

const pendingSearchProvider = ref<string | null>(
  localStorage.getItem(SEARCH_PROVIDER_STORAGE_KEY),
)

const activeSearchProvider = computed(() =>
  chat.activeConversation?.search_provider_key ?? pendingSearchProvider.value,
)

async function onSearchSelect(key: string | null) {
  if (key) localStorage.setItem(SEARCH_PROVIDER_STORAGE_KEY, key)
  else localStorage.removeItem(SEARCH_PROVIDER_STORAGE_KEY)

  if (!chat.activeConversationId) {
    pendingSearchProvider.value = key
    return
  }

  // Search provider is frozen once a conversation exists — fork to change it.
  const current = chat.activeConversation?.search_provider_key ?? null
  if (key !== current) {
    await chat.forkSwitchSearchProvider(key)
  }
}

// Reasoning level: staged before the conversation exists, frozen after —
// changing it on a live conversation forks, exactly like model/search.
const pendingReasoning = ref<string | null>(null)

const activeReasoning = computed(() =>
  chat.activeConversation?.reasoning ?? pendingReasoning.value,
)

async function onReasoningSelect(key: string | null) {
  if (!chat.activeConversationId) {
    pendingReasoning.value = key
    return
  }

  const current = chat.activeConversation?.reasoning ?? null
  if (key !== current) {
    await chat.forkSwitchReasoning(key)
  }
}

async function onSubmit() {
  activate()
  let convId = chat.activeConversationId
  // Use the raw ID as the gate, not the computed conversation object.
  // The list can be transiently stale after create_conversation emits
  // ConversationCreated but before ConversationsChanged refreshes it.
  // Using activeConversation would spuriously create duplicate conversations.
  if (!convId) {
    convId = await chat.create(activeModel.value!)
    if (pendingSearchProvider.value) {
      await tauri.setConversationSearchProvider(convId, pendingSearchProvider.value)
      pendingSearchProvider.value = null
    }
    if (pendingReasoning.value) {
      await tauri.setConversationReasoning(convId, pendingReasoning.value)
      pendingReasoning.value = null
    }
  }
  await composerRef.value?.saveNow()
  await chat.submitDraft(convId!)
  composerRef.value?.reset()
}

async function onStop() {
  if (!chat.activeConversationId) return
  await tauri.interruptConversation(chat.activeConversationId)
}

function onQuote() {
  if (!selection.value) return
  const block = chat.activeBlocks.find(b => b.id === selection.value!.blockId)
  if (!block) return

  // For simple single-block selection, start and end are the same block
  const blockText = block.type === 'text' || block.type === 'code' || block.type === 'thinking'
    ? block.content
    : ''
  const idx = blockText.indexOf(selection.value.text)

  composerRef.value?.insertQuote({
    text: selection.value.text,
    startBlockId: block.id,
    startPos: idx >= 0 ? idx : 0,
    endBlockId: block.id,
    endPos: idx >= 0 ? idx + selection.value.text.length : blockText.length,
  })
  clearSelection()
}

function startEdit(blockId: number) {
  editingBlockId.value = blockId
  forkMenuBlockId.value = null
}

function cancelEdit() {
  editingBlockId.value = null
}

function onEditSubmit(blockId: number, blocks: InputBlock[]) {
  editingBlockId.value = null
  chat.editAndFork(blockId, blocks)
}

function toggleForkMenu(blockId: number) {
  forkMenuBlockId.value = forkMenuBlockId.value === blockId ? null : blockId
  editingBlockId.value = null
}

function onForkDuplicate(blockId: number) {
  chat.forkDuplicate(blockId)
}

function onForkSwitchModel(blockId: number, entry: ModelEntry) {
  chat.forkSwitchModel(blockId, entry)
}

function onForkNewThread(blockId: number) {
  chat.forkNewThread(blockId)
}

function findToolCall(toolCallId: string) {
  const b = chat.activeBlocks.find(b => 
    (b.type === 'tool_call' || b.type === 'streaming_tool_call') && b.tool_call_id === toolCallId
  )
  if (!b) return undefined
  if (b.type === 'tool_call' || b.type === 'streaming_tool_call') return b
  return undefined
}

function getToolName(toolCallId: string): string | undefined {
  const toolCall = findToolCall(toolCallId)
  if (toolCall && (toolCall.type === 'tool_call' || toolCall.type === 'streaming_tool_call')) {
    return toolCall.name
  }
  return undefined
}

function getActivities(toolCallBlockId: number) {
  return chat.activeBlocks.filter(b =>
    b.type === 'tool_activity' && b.tool_call_block_id === toolCallBlockId
  )
}

function getToolResult(toolCallId: string) {
  const b = chat.activeBlocks.find(b => 
    b.type === 'tool_result' && b.tool_call_id === toolCallId
  )
  return (b?.type === 'tool_result') ? b : undefined
}

function getToolError(toolCallId: string) {
  const b = chat.activeBlocks.find(b => 
    b.type === 'tool_error' && b.tool_call_id === toolCallId
  )
  return (b?.type === 'tool_error') ? b : undefined
}

function hasToolCall(toolCallId: string): boolean {
  return chat.activeBlocks.some(b => 
    (b.type === 'tool_call' || b.type === 'streaming_tool_call') && b.tool_call_id === toolCallId
  )
}

</script>

<template>
  <div class="flex flex-col h-full">
    <!-- Messages -->
    <div class="relative flex-1 min-h-0">
    <div ref="scrollEl" @scroll="onScroll" class="h-full overflow-y-auto select-text">
      <!-- Empty state -->
      <div
        v-if="chat.activeBlocks.length === 0 && !chat.isStreaming"
        class="flex flex-col items-center justify-center h-full px-6"
      >
        <div class="w-14 h-14 rounded-2xl bg-bg flex items-center justify-center mb-5">
          <Sparkles class="w-7 h-7 text-accent" />
        </div>
        <h2 class="text-lg font-semibold text-on-bg tracking-tight mb-2">
          New conversation
        </h2>
        <p class="text-sm text-on-bg-muted text-center max-w-xs leading-relaxed">
          Type a message below to start chatting.
        </p>
      </div>

      <!-- Block groups (visual "messages") -->
      <div v-else class="max-w-6xl mx-auto px-6 py-6 space-y-6">
        <div
          v-for="(group, gi) in chat.activeGroups"
          :key="gi"
          class="group/msg"
        >
          <!-- Tool result group (only for orphaned results without tool_call blocks) -->
          <div v-if="group.role === 'tool' && group.blocks.some(b => (b.type === 'tool_result' || b.type === 'tool_error') && !hasToolCall(b.tool_call_id))" class="flex flex-col items-start gap-1 max-w-[85%]">
            <template v-for="block in group.blocks" :key="block.id">
              <ToolResultBlock
                v-if="block.type === 'tool_result' && !hasToolCall(block.tool_call_id)"
                :content="block.content"
                :tool-call-id="block.tool_call_id"
                :tool-name="getToolName(block.tool_call_id)"
              />
              <ToolResultBlock
                v-else-if="block.type === 'tool_error' && !hasToolCall(block.tool_call_id)"
                :error="block.error"
                content=""
                :tool-call-id="block.tool_call_id"
                :tool-name="getToolName(block.tool_call_id)"

              />
            </template>
          </div>

          <!-- User group -->
          <div v-else-if="group.role === 'user'" class="flex flex-col items-end gap-1" :data-block-id="groupAnchor(group.blocks)">
            <!-- Inline edit mode -->
            <InlineEdit
              v-if="editingBlockId !== null && group.blocks.some(b => b.id === editingBlockId)"
              :content="groupText(group.blocks)"
              @submit="(blocks) => onEditSubmit(groupAnchor(group.blocks), blocks)"
              @cancel="cancelEdit"
            />

            <!-- Normal message bubble -->
            <div
              v-else
              class="max-w-[80%] px-4 py-3 rounded-2xl rounded-br-md bg-bg ring-2 ring-border text-on-bg text-sm leading-relaxed whitespace-pre-wrap"
            >
              {{ groupText(group.blocks) }}
            </div>

            <!-- Actions row: message actions + branch indicator -->
            <div v-if="!editingBlockId || !group.blocks.some(b => b.id === editingBlockId)" class="flex items-center gap-2">
              <!-- Branch indicator -->
              <div
                v-if="activeBranchPoints.has(groupAnchor(group.blocks))"
                class="flex items-center gap-1 text-on-bg-muted"
              >
                <GitBranch class="w-3 h-3" />
                <span class="text-[10px] tabular-nums">{{ activeBranchPoints.get(groupAnchor(group.blocks)) }}</span>
              </div>

              <!-- Fork menu (positioned relative to actions) -->
              <div class="relative">
                <MessageActions
                  @edit="startEdit(groupAnchor(group.blocks))"
                  @fork="toggleForkMenu(groupAnchor(group.blocks))"
                />
                <ForkMenu
                  :open="forkMenuBlockId === groupAnchor(group.blocks)"
                  :current-model="chat.activeConversation?.model"
                  @close="forkMenuBlockId = null"
                  @duplicate="onForkDuplicate(groupAnchor(group.blocks))"
                  @switch-model="(entry) => onForkSwitchModel(groupAnchor(group.blocks), entry)"
                  @new-thread="onForkNewThread(groupAnchor(group.blocks))"
                />
              </div>
            </div>
          </div>

          <!-- Roleless group (status blocks) -->
          <div v-else-if="!group.role" class="flex items-center gap-2 text-on-bg-muted text-[11px]">
            <template v-for="block in group.blocks" :key="block.id">
              <div v-if="block.type === 'status' && block.status === 'interrupted'" class="flex items-center gap-1.5">
                <OctagonX class="w-3 h-3" />
                <span>Interrupted</span>
              </div>
            </template>
          </div>

          <!-- Assistant group -->
          <div v-else class="relative group/assist flex flex-col gap-1" data-role="assistant" :data-block-id="groupAnchor(group.blocks)">
            <button
              class="absolute top-0 right-0 p-1 rounded text-on-bg-muted hover:text-on-bg-secondary opacity-0 group-hover/assist:opacity-100 transition-opacity duration-150 cursor-pointer"
              @click="copyGroup(gi, group.blocks)"
            >
              <Check v-if="copiedGroup === gi" class="w-3.5 h-3.5 text-accent" />
              <Copy v-else class="w-3.5 h-3.5" />
            </button>
            <div class="space-y-1">
              <template v-for="block in group.blocks" :key="block.id">
                <ThinkingBlock
                  v-if="block.type === 'thinking'"
                  :content="block.content"
                  :summary="block.summary"
                  :done="true"
                  :active="false"
                  :response-started="thinkingInputsFor(block.id).responseStarted"
                  :duration-ms="thinkingInputsFor(block.id).durationMs"
                />
                <ThinkingBlock
                  v-else-if="block.type === 'streaming_thinking' && !group.blocks.some(b => b.type === 'thinking')"
                  :content="block.content"
                  :summary="block.summary"
                  :done="false"
                  :active="thinkingInputsFor(block.id).active"
                  :response-started="thinkingInputsFor(block.id).responseStarted"
                  :duration-ms="thinkingInputsFor(block.id).durationMs"
                />
                <div 
                  v-else-if="block.type === 'tool_call'"
                  class="flex flex-col"
                >
                  <ToolCallBlock
                    :name="block.name"
                    :input="block.input"
                    :running="!chat.toolResults.has(block.tool_call_id) && !chat.toolErrors.has(block.tool_call_id)"
                    :collapsed="chat.collapsedToolCalls.has(block.tool_call_id) || getActivities(block.id).length > 0 || chat.toolResults.has(block.tool_call_id) || chat.toolErrors.has(block.tool_call_id)"
                    :has-result="chat.toolResults.has(block.tool_call_id) || chat.toolErrors.has(block.tool_call_id)"
                  />
                  <template v-for="activity in getActivities(block.id)" :key="activity.id">
                    <SearchActivityBlock
                      v-if="activity.type === 'tool_activity' && activity.activity_type === 'search'"
                      :activity-block-id="activity.id"
                      :query="activity.query ?? ''"
                    />
                  </template>
                  <ToolResultBlock
                    v-if="chat.toolResults.has(block.tool_call_id)"
                    :content="getToolResult(block.tool_call_id)!.content"
                    :tool-call-id="block.tool_call_id"
                    :tool-name="block.name"
                    :following="true"
    
                  />
                  <ToolResultBlock
                    v-else-if="chat.toolErrors.has(block.tool_call_id)"
                    :error="getToolError(block.tool_call_id)!.error"
                    content=""
                    :tool-call-id="block.tool_call_id"
                    :tool-name="block.name"
                    :following="true"
    
                  />
                </div>
                <ToolCallBlock
                  v-else-if="block.type === 'streaming_tool_call' && !group.blocks.some(b => b.type === 'tool_call' && b.tool_call_id === block.tool_call_id)"
                  :name="block.name"
                  :input="block.input"
                  :running="true"
                  :collapsed="false"
                />
                <div
                  v-else-if="block.type === 'text'"
                  class="prose text-sm"
                  v-html="renderMarkdown(block.content)"
                />
                <div
                  v-else-if="block.type === 'streaming' && !group.blocks.some(b => b.type === 'text')"
                  class="prose text-sm"
                  v-html="renderMarkdown(block.content)"
                />
              </template>
            </div>

            <!-- Branch indicator for assistant groups -->
            <div
              v-if="activeBranchPoints.has(groupAnchor(group.blocks))"
              class="flex items-center gap-1 text-on-bg-muted"
            >
              <GitBranch class="w-3 h-3" />
              <span class="text-[10px] tabular-nums">{{ activeBranchPoints.get(groupAnchor(group.blocks)) }}</span>
            </div>
          </div>
        </div>

        <!-- Status indicator -->
        <div v-if="statusLabel" class="flex items-center gap-3 py-1">
          <div class="flex gap-1 items-center">
            <span
              v-for="i in 3"
              :key="i"
              class="thinking-dot w-1.5 h-1.5 rounded-full bg-accent"
              :style="{ animationDelay: `${(i - 1) * 200}ms` }"
            />
          </div>
          <div class="flex flex-col">
            <span class="text-xs text-on-bg-muted">{{ statusLabel }}</span>
            <span v-if="statusSubtitle" class="text-[10px] text-on-bg-muted/60">{{ statusSubtitle }}</span>
          </div>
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
        class="absolute bottom-3 left-1/2 -translate-x-1/2 z-10 w-8 h-8 rounded-full bg-surface-raised ring-1 ring-border shadow-lg flex items-center justify-center text-on-bg-secondary hover:text-on-bg hover:bg-hover-on-bg transition-colors duration-150 cursor-pointer"
      >
        <ArrowDown class="w-4 h-4" />
      </button>
    </Transition>
    </div>

    <!-- Error -->
    <div v-if="activeError" class="mx-6 mb-2 flex items-center gap-2 px-3 py-2 rounded-xl bg-error-subtle text-error text-xs">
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
      :active-search-provider="activeSearchProvider"
      :active-reasoning="activeReasoning"
      :can-send="canSend"
      :is-streaming="chat.isStreaming"
      :following="following"
      :conversation-id="chat.activeConversationId"
      @submit="onSubmit"
      @stop="onStop"
      @model-select="onModelSelect"
      @search-select="onSearchSelect"
      @reasoning-select="onReasoningSelect"
      @toggle-follow="toggle"
    />

    <!-- Provider dialog -->
    <component
      :is="activeDialog?.component"
      v-if="activeDialog"
      :provider-id="activeDialog.providerId"
      :open="true"
      @close="closeProviderDialog"
      @success="onDialogSuccess"
    />
  </div>
</template>
