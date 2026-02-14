<script setup lang="ts">
import { ref, onMounted, computed } from 'vue'
import { open } from '@tauri-apps/plugin-dialog'
import { useProjectsStore } from '@/stores/projects'
import { useSessionsStore } from '@/stores/sessions'
import { useSettingsStore } from '@/stores/settings'
import { useChatStore } from '@/stores/chat'
import { useRouter, useRoute } from 'vue-router'
import {
  Settings, Plus, PanelLeftClose, PanelLeftOpen,
  FolderOpen, ChevronRight, X, GitBranch, Circle, Trash2,
  MessageSquare, Code2, MoreHorizontal, Loader2, Link2Off,
} from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ConfirmDialog from '@/components/shared/ConfirmDialog.vue'
import ContextMenu from '@/components/shared/ContextMenu.vue'
import type { TrackedProject, SessionInfo, Conversation } from '@/lib/types'

const projects = useProjectsStore()
const sessions = useSessionsStore()
const settings = useSettingsStore()
const chat = useChatStore()
const router = useRouter()
const route = useRoute()

const pendingUntrack = ref<TrackedProject | null>(null)
const pendingDelete = ref<SessionInfo | null>(null)
const pendingDeleteConv = ref<Conversation | null>(null)
const convMenuId = ref<number | null>(null)

const isChat = computed(() => settings.mode === 'chat')

const conversationTree = computed(() => {
  const roots: Conversation[] = []
  const byId = new Map<number, Conversation>()
  const childMap = new Map<number, Conversation[]>()

  for (const conv of chat.conversations) byId.set(conv.id, conv)

  const depthMap = new Map<number, number>()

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

onMounted(() => {
  projects.ensureLoaded()
  sessions.ensureLoaded()
  chat.ensureLoaded()
})

function switchMode(mode: 'chat' | 'code') {
  settings.setMode(mode)
  router.push(mode === 'chat' ? '/chat' : '/session')
}

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}

function selectConversation(id: number) {
  chat.selectConversation(id)
  router.push('/chat')
}

function newConversation() {
  chat.activeConversationId = null
  router.push('/chat')
}

function toggleSettings() {
  const back = isChat.value ? '/chat' : '/session'
  router.push(route.path === '/settings' ? back : '/settings')
}

async function addProject() {
  const selected = await open({ directory: true, title: 'Track a project directory' })
  if (selected) {
    await projects.add(selected)
  }
}

async function newSession(projectPath: string) {
  await sessions.create(projectPath)
  router.push('/session')
}

async function executeUntrack() {
  if (!pendingUntrack.value) return
  await projects.untrack(pendingUntrack.value.id)
  pendingUntrack.value = null
}

async function executeDelete() {
  if (!pendingDelete.value) return
  await sessions.destroy(pendingDelete.value.id)
  pendingDelete.value = null
}

async function executeDeleteConv() {
  if (!pendingDeleteConv.value) return
  await chat.remove(pendingDeleteConv.value.id)
  pendingDeleteConv.value = null
}

async function unlinkConv(conv: Conversation) {
  await chat.unlinkFromParent(conv.id)
  convMenuId.value = null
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
  <aside
    class="flex flex-col overflow-hidden pt-2 transition-[width] duration-200 ease-out"
    :class="settings.sidebarCollapsed ? 'w-16' : 'w-72'"
  >
    <!-- Branding (drag region) -->
    <div
      data-tauri-drag-region
      class="flex items-center h-13 shrink-0"
      :class="settings.sidebarCollapsed ? 'justify-center' : 'gap-2.5 px-5'"
    >
      <div class="h-2 w-2 rounded-full bg-ronna-500 animate-pulse pointer-events-none" />
      <span v-if="!settings.sidebarCollapsed" class="text-sm font-semibold tracking-wide text-text-muted pointer-events-none">ronna</span>
    </div>

    <!-- Mode switcher -->
    <div v-if="!settings.sidebarCollapsed" class="px-3 mb-3">
      <div class="flex p-0.5 rounded-xl bg-bg">
        <ActionButton
          @click="switchMode('chat')"
          class="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-[10px] text-[12px] font-medium transition-all duration-150"
          :class="[
            isChat
              ? 'bg-surface text-text-primary shadow-sm'
              : 'text-text-muted hover:text-text-secondary'
          ]"
        >
          <MessageSquare class="w-3.5 h-3.5" />
          Chat
        </ActionButton>
        <ActionButton
          @click="switchMode('code')"
          class="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-[10px] text-[12px] font-medium transition-all duration-150"
          :class="[
            !isChat
              ? 'bg-surface text-text-primary shadow-sm'
              : 'text-text-muted hover:text-text-secondary'
          ]"
        >
          <Code2 class="w-3.5 h-3.5" />
          Code
        </ActionButton>
      </div>
    </div>

    <!-- Collapsed mode icons -->
    <div v-if="settings.sidebarCollapsed" class="flex flex-col items-center gap-1 px-2 mb-3">
      <ActionButton
        @click="switchMode('chat')"
        class="w-9 h-9 flex items-center justify-center rounded-xl transition-colors duration-150"
        :class="isChat ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
        title="Chat"
      >
        <MessageSquare class="w-4 h-4" />
      </ActionButton>
      <ActionButton
        @click="switchMode('code')"
        class="w-9 h-9 flex items-center justify-center rounded-xl transition-colors duration-150"
        :class="!isChat ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
        title="Code"
      >
        <Code2 class="w-4 h-4" />
      </ActionButton>
    </div>

    <!-- ====== CHAT MODE NAV ====== -->
    <nav v-if="isChat" class="flex-1 overflow-y-auto" :class="settings.sidebarCollapsed ? 'px-2' : 'px-3'">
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
            <ContextMenu
              :open="convMenuId === conv.id"
              @close="convMenuId = null"
            >
              <template #trigger>
                <ActionButton
                  @click.stop="convMenuId = convMenuId === conv.id ? null : conv.id"
                  class="shrink-0 flex items-center justify-center w-5 h-5 rounded-md opacity-0 group-hover/conv:opacity-100 text-text-muted hover:text-text-secondary transition-all duration-150 mr-1"
                  title="More options"
                >
                  <MoreHorizontal class="w-3 h-3" />
                </ActionButton>
              </template>
              <div class="w-44 space-y-0.5">
                <ActionButton
                  v-if="conv.parent_id !== null"
                  @click="unlinkConv(conv)"
                  class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-text-secondary hover:bg-surface-hover transition-colors duration-150"
                >
                  <Link2Off class="w-3.5 h-3.5 text-text-muted" />
                  Unlink from parent
                </ActionButton>
                <ActionButton
                  @click="pendingDeleteConv = conv; convMenuId = null"
                  class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-red-500 hover:bg-red-500/10 transition-colors duration-150"
                >
                  <Trash2 class="w-3 h-3" />
                  Delete
                </ActionButton>
              </div>
            </ContextMenu>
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
              <ContextMenu
                :open="convMenuId === child.id"
                @close="convMenuId = null"
              >
                <template #trigger>
                  <ActionButton
                    @click.stop="convMenuId = convMenuId === child.id ? null : child.id"
                    class="shrink-0 flex items-center justify-center w-5 h-5 rounded-md opacity-0 group-hover/conv:opacity-100 text-text-muted hover:text-text-secondary transition-all duration-150 mr-1"
                    title="More options"
                  >
                    <MoreHorizontal class="w-3 h-3" />
                  </ActionButton>
                </template>
                <div class="w-44 space-y-0.5">
                  <ActionButton
                    @click="unlinkConv(child)"
                    class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-text-secondary hover:bg-surface-hover transition-colors duration-150"
                  >
                    <Link2Off class="w-3.5 h-3.5 text-text-muted" />
                    Unlink from parent
                  </ActionButton>
                  <ActionButton
                    @click="pendingDeleteConv = child; convMenuId = null"
                    class="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-[13px] text-red-500 hover:bg-red-500/10 transition-colors duration-150"
                  >
                    <Trash2 class="w-3 h-3" />
                    Delete
                  </ActionButton>
                </div>
              </ContextMenu>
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

    <!-- ====== CODE MODE NAV ====== -->
    <nav v-else class="flex-1 overflow-y-auto" :class="settings.sidebarCollapsed ? 'px-2' : 'px-3'">
      <!-- Header: expanded -->
      <div v-if="!settings.sidebarCollapsed" class="flex items-center justify-between px-2 mb-2">
        <p class="text-[11px] font-medium text-text-muted uppercase tracking-wider">Projects</p>
        <ActionButton
          @click="addProject"
          class="flex items-center justify-center w-5 h-5 rounded-md text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
          title="Track a project"
        >
          <Plus class="w-3.5 h-3.5" />
        </ActionButton>
      </div>

      <!-- Header: collapsed -->
      <ActionButton
        v-if="settings.sidebarCollapsed"
        @click="addProject"
        class="w-full flex items-center justify-center py-2 mb-2 rounded-xl text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150"
        title="Track a project"
      >
        <Plus class="w-4 h-4" />
      </ActionButton>

      <!-- Empty state: expanded -->
      <div v-if="projects.sorted.length === 0 && !settings.sidebarCollapsed" class="px-2 py-8 text-center">
        <p class="text-[13px] text-text-muted">No projects tracked</p>
      </div>

      <!-- Project list: expanded -->
      <template v-if="!settings.sidebarCollapsed">
        <div v-for="project in projects.sorted" :key="project.id" class="mb-1">
          <!-- Project row -->
          <div class="group flex items-center">
            <ActionButton
              @click="projects.toggleExpanded(project.id)"
              class="flex-1 flex items-center gap-2 px-2 py-2 rounded-xl text-left transition-colors duration-150 hover:bg-surface-hover min-w-0"
            >
              <ChevronRight
                class="w-3.5 h-3.5 shrink-0 text-text-muted transition-transform duration-150"
                :class="projects.isExpanded(project.id) ? 'rotate-90' : ''"
              />
              <FolderOpen class="w-4 h-4 shrink-0 text-text-muted" />
              <span class="text-sm font-medium text-text-secondary truncate">{{ project.name }}</span>
            </ActionButton>
            <ActionButton
              @click.stop="pendingUntrack = project"
              class="shrink-0 flex items-center justify-center w-6 h-6 rounded-lg opacity-0 group-hover:opacity-100 text-text-muted hover:text-text-secondary transition-all duration-150 mr-1"
              title="Untrack project"
            >
              <X class="w-3 h-3" />
            </ActionButton>
          </div>

          <!-- Sessions (expanded) -->
          <div
            v-if="projects.isExpanded(project.id)"
            class="ml-5 pl-3 border-l border-border-subtle"
          >
            <div
              v-for="session in sessions.forProject(project.path)"
              :key="session.id"
              class="group/session flex items-center"
            >
              <ActionButton
                @click="selectSession(session.id)"
                class="flex-1 flex items-center gap-2 px-2 py-1.5 rounded-lg text-left transition-colors duration-150 min-w-0"
                :class="[
                  session.id === sessions.activeSessionId
                    ? 'bg-surface-hover text-text-primary'
                    : 'text-text-secondary hover:bg-surface-hover'
                ]"
              >
                <GitBranch v-if="session.branch" class="w-3 h-3 shrink-0 text-text-muted" />
                <Circle v-else class="w-3 h-3 shrink-0 text-text-muted" />
                <span class="text-[13px] truncate" :class="!session.branch && 'italic text-text-muted'">{{ session.branch ?? 'Unnamed session' }}</span>
                <span v-if="session.agent_count" class="ml-auto text-[11px] text-text-muted tabular-nums">{{ session.agent_count }}</span>
              </ActionButton>
              <ActionButton
                @click.stop="pendingDelete = session"
                class="shrink-0 flex items-center justify-center w-5 h-5 rounded-md opacity-0 group-hover/session:opacity-100 text-text-muted hover:text-red-500 transition-all duration-150 mr-1"
                title="Delete session"
              >
                <Trash2 class="w-2.5 h-2.5" />
              </ActionButton>
            </div>

            <!-- New session button inside project -->
            <ActionButton
              @click="newSession(project.path)"
              class="w-full flex items-center gap-2 px-2 py-1.5 rounded-lg text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-all duration-150 mt-0.5"
            >
              <Plus class="w-3 h-3" />
              <span class="text-[13px]">New session</span>
            </ActionButton>
          </div>
        </div>
      </template>

      <!-- Project list: collapsed (letter avatars) -->
      <template v-if="settings.sidebarCollapsed">
        <ActionButton
          v-for="project in projects.sorted"
          :key="project.id"
          @click="projects.toggleExpanded(project.id)"
          class="w-full flex items-center justify-center py-1"
          :title="project.name"
        >
          <div
            class="w-9 h-9 rounded-xl flex items-center justify-center text-xs font-mono font-medium transition-colors duration-150"
            :class="projects.isExpanded(project.id) ? 'bg-surface-hover text-text-primary' : 'text-text-muted hover:bg-surface-hover hover:text-text-secondary'"
          >
            {{ project.name.charAt(0).toUpperCase() }}
          </div>
        </ActionButton>
      </template>
    </nav>

    <!-- Bottom controls -->
    <div class="border-t border-border-subtle space-y-0.5" :class="settings.sidebarCollapsed ? 'px-2 py-2' : 'px-3 py-3'">
      <ActionButton
        @click="toggleSettings()"
        class="w-full flex items-center rounded-xl text-sm transition-colors duration-150"
        :class="[
          settings.sidebarCollapsed ? 'justify-center py-2.5' : 'gap-2.5 px-3 py-2.5',
          route.path === '/settings'
            ? 'bg-surface-hover text-text-primary'
            : 'text-text-secondary hover:bg-surface-hover'
        ]"
        :title="settings.sidebarCollapsed ? 'Settings' : undefined"
      >
        <Settings class="w-4 h-4" />
        <span v-if="!settings.sidebarCollapsed">Settings</span>
      </ActionButton>

      <ActionButton
        @click="settings.toggleSidebar()"
        class="w-full flex items-center rounded-xl text-sm text-text-muted hover:text-text-secondary hover:bg-surface-hover transition-colors duration-150"
        :class="settings.sidebarCollapsed ? 'justify-center py-2.5' : 'gap-2.5 px-3 py-2.5'"
        :title="settings.sidebarCollapsed ? 'Expand sidebar' : 'Collapse sidebar'"
      >
        <PanelLeftOpen v-if="settings.sidebarCollapsed" class="w-4 h-4" />
        <PanelLeftClose v-else class="w-4 h-4" />
        <span v-if="!settings.sidebarCollapsed">Collapse</span>
      </ActionButton>
    </div>
  </aside>

  <ConfirmDialog
    :open="!!pendingUntrack"
    title="Untrack project"
    :message="`Stop tracking ${pendingUntrack?.name}? Its sessions will also be removed. The project directory itself is not affected.`"
    confirm-label="Untrack"
    variant="danger"
    @confirm="executeUntrack"
    @cancel="pendingUntrack = null"
  />

  <ConfirmDialog
    :open="!!pendingDelete"
    title="Delete session"
    :message="`Delete the session${pendingDelete?.branch ? ` on branch ${pendingDelete.branch}` : ''}? This cannot be undone.`"
    confirm-label="Delete"
    variant="danger"
    @confirm="executeDelete"
    @cancel="pendingDelete = null"
  />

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
