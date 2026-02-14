<script setup lang="ts">
import { ref, computed } from 'vue'
import { useRouter } from 'vue-router'
import { useChatStore } from '@/stores/chat'
import { useSettingsStore } from '@/stores/settings'
import { Plus, GitBranch, MessageSquare, Loader2 } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ConfirmDialog from '@/components/shared/ConfirmDialog.vue'
import ConversationMenu from '@/components/layout/ConversationMenu.vue'
import type { Conversation } from '@/lib/types'

const chat = useChatStore()
const settings = useSettingsStore()
const router = useRouter()

const pendingDeleteConv = ref<Conversation | null>(null)
const convMenuId = ref<number | null>(null)

const conversationTree = computed(() => {
  const roots: Conversation[] = []
  const byId = new Map<number, Conversation>()
  const childMap = new Map<number, Conversation[]>()
  const depthMap = new Map<number, number>()

  for (const conv of chat.conversations) byId.set(conv.id, conv)

  function findRoot(conv: Conversation): { rootId: number; depth: number } {
    let current = conv
    let depth = 0
    while (current.parent_id !== null) {
      depth++
      const parent = byId.get(current.parent_id)
      if (!parent) break
      current = parent
    }
    return { rootId: current.id, depth }
  }

  for (const conv of chat.conversations) {
    if (conv.parent_id === null) {
      roots.push(conv)
    } else {
      const { rootId, depth } = findRoot(conv)
      depthMap.set(conv.id, depth)
      const siblings = childMap.get(rootId) ?? []
      siblings.push(conv)
      childMap.set(rootId, siblings)
    }
  }

  return { roots, childMap, depthMap }
})

function selectConversation(id: number) {
  chat.selectConversation(id)
  router.push('/chat')
}

function newConversation() {
  chat.activeConversationId = null
  router.push('/chat')
}

async function unlinkConv(conv: Conversation) {
  await chat.unlinkFromParent(conv.id)
  convMenuId.value = null
}

async function executeDeleteConv() {
  if (!pendingDeleteConv.value) return
  await chat.remove(pendingDeleteConv.value.id)
  pendingDeleteConv.value = null
}

function convTitle(conv: Conversation) {
  return conv.title ?? 'New conversation'
}

function depthColor(depth: number): string {
  const hue = 330 - 70 * Math.exp(-0.4 * (depth - 2))
  return `oklch(0.72 0.14 ${hue})`
}
</script>

<template>
  <nav class="flex-1 overflow-y-auto" :class="settings.sidebarCollapsed ? 'px-2' : 'px-3'">
    <!-- Header: expanded -->
    <div v-if="!settings.sidebarCollapsed" class="flex items-center justify-between px-2 mb-2">
      <p class="text-[11px] font-medium text-text-muted uppercase tracking-wider">Conversations</p>
      <ActionButton
        @click="newConversation"
        class="flex items-center justify-center w-5 h-5 rounded-md text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
        title="New conversation"
      >
        <Plus class="w-3.5 h-3.5" />
      </ActionButton>
    </div>

    <!-- Header: collapsed -->
    <ActionButton
      v-if="settings.sidebarCollapsed"
      @click="newConversation"
      class="w-full flex items-center justify-center py-2 mb-2 rounded-xl text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
      title="New conversation"
    >
      <Plus class="w-4 h-4" />
    </ActionButton>

    <!-- Empty state -->
    <div v-if="chat.conversations.length === 0 && !settings.sidebarCollapsed" class="px-2 py-8 text-center">
      <p class="text-[13px] text-text-muted">No conversations yet</p>
    </div>

    <!-- Conversation list: expanded (nested tree) -->
    <template v-if="!settings.sidebarCollapsed">
      <div v-for="conv in conversationTree.roots" :key="conv.id" class="mb-0.5">
        <!-- Root conversation row -->
        <div class="group/conv flex items-center">
          <ActionButton
            @click="selectConversation(conv.id)"
            class="flex-1 flex items-center gap-2 px-2 py-2 rounded-xl text-left transition-colors duration-150 min-w-0"
            :class="[
              conv.id === chat.activeConversationId
                ? 'bg-surface-hover text-text-primary'
                : 'text-text-secondary hover:bg-surface-hover'
            ]"
          >
            <Loader2
              v-if="chat.streamingConversations.has(conv.id)"
              class="w-3.5 h-3.5 shrink-0 text-ronna-500 animate-spin"
            />
            <MessageSquare v-else class="w-3.5 h-3.5 shrink-0 text-text-muted" />
            <span class="text-[13px] truncate" :class="!conv.title && 'italic text-text-muted'">
              {{ convTitle(conv) }}
            </span>
          </ActionButton>
          <ConversationMenu
            :conversation="conv"
            :open="convMenuId === conv.id"
            @toggle="convMenuId = convMenuId === conv.id ? null : conv.id"
            @close="convMenuId = null"
            @unlink="unlinkConv(conv)"
            @delete="pendingDeleteConv = conv; convMenuId = null"
          />
        </div>

        <!-- Child conversations (nested) -->
        <div
          v-if="conversationTree.childMap.has(conv.id)"
          class="ml-4 pl-3 border-l border-border-subtle"
        >
          <div
            v-for="child in conversationTree.childMap.get(conv.id)"
            :key="child.id"
            class="group/conv flex items-center"
          >
            <ActionButton
              @click="selectConversation(child.id)"
              class="flex-1 flex items-center gap-2 px-2 py-1.5 rounded-lg text-left transition-colors duration-150 min-w-0"
              :class="[
                child.id === chat.activeConversationId
                  ? 'bg-surface-hover text-text-primary'
                  : 'text-text-secondary hover:bg-surface-hover'
              ]"
            >
              <Loader2
                v-if="chat.streamingConversations.has(child.id)"
                class="w-3 h-3 shrink-0 text-ronna-500 animate-spin"
              />
              <GitBranch v-else class="w-3 h-3 shrink-0 text-text-muted" />
              <span class="text-[13px] truncate" :class="!child.title && 'italic text-text-muted'">
                {{ convTitle(child) }}
              </span>
              <span
                v-if="(conversationTree.depthMap.get(child.id) ?? 0) >= 2"
                class="shrink-0 ml-auto inline-flex items-center justify-center w-4 h-4 rounded-full text-[9px] font-medium leading-none border border-(--depth-color) text-(--depth-color) bg-(--depth-color)/10"
                :style="{ '--depth-color': depthColor(conversationTree.depthMap.get(child.id)!) }"
              >{{ conversationTree.depthMap.get(child.id) }}</span>
            </ActionButton>
            <ConversationMenu
              :conversation="child"
              :open="convMenuId === child.id"
              @toggle="convMenuId = convMenuId === child.id ? null : child.id"
              @close="convMenuId = null"
              @unlink="unlinkConv(child)"
              @delete="pendingDeleteConv = child; convMenuId = null"
            />
          </div>
        </div>
      </div>
    </template>

    <!-- Conversation list: collapsed (letter avatars) -->
    <template v-if="settings.sidebarCollapsed">
      <ActionButton
        v-for="conv in conversationTree.roots"
        :key="conv.id"
        @click="selectConversation(conv.id)"
        class="w-full flex items-center justify-center py-1"
        :title="convTitle(conv)"
      >
        <div
          class="w-9 h-9 rounded-xl flex items-center justify-center text-xs font-mono font-medium transition-colors duration-150"
          :class="conv.id === chat.activeConversationId ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
        >
          <Loader2
            v-if="chat.streamingConversations.has(conv.id)"
            class="w-3.5 h-3.5 text-ronna-500 animate-spin"
          />
          <span v-else>{{ (conv.title ?? 'N').charAt(0).toUpperCase() }}</span>
        </div>
      </ActionButton>
    </template>
  </nav>

  <ConfirmDialog
    :open="!!pendingDeleteConv"
    title="Delete conversation"
    :message="`Delete &quot;${pendingDeleteConv?.title ?? 'this conversation'}&quot;? This cannot be undone.`"
    confirm-label="Delete"
    variant="danger"
    @confirm="executeDeleteConv"
    @cancel="pendingDeleteConv = null"
  />
</template>
