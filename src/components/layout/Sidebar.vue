<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { open } from '@tauri-apps/plugin-dialog'
import { useProjectsStore } from '@/stores/projects'
import { useSessionsStore } from '@/stores/sessions'
import { useSettingsStore } from '@/stores/settings'
import { useRouter, useRoute } from 'vue-router'
import {
  Settings, Plus, PanelLeftClose, PanelLeftOpen,
  FolderOpen, ChevronRight, Trash2, GitBranch,
} from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import NewSessionModal from '@/components/session/NewSessionModal.vue'

const projects = useProjectsStore()
const sessions = useSessionsStore()
const settings = useSettingsStore()
const router = useRouter()
const route = useRoute()

const newSessionProjectPath = ref<string | null>(null)

onMounted(() => projects.ensureLoaded())

function selectSession(id: string) {
  sessions.setActive(id)
  router.push('/session')
}

function toggleSettings() {
  router.push(route.path === '/settings' ? '/session' : '/settings')
}

async function addProject() {
  const selected = await open({ directory: true, title: 'Track a project directory' })
  if (selected) {
    await projects.add(selected)
  }
}

function openNewSession(projectPath: string) {
  newSessionProjectPath.value = projectPath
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
      <span v-if="!settings.sidebarCollapsed" class="text-sm font-semibold tracking-wide uppercase text-text-muted pointer-events-none">Ronna</span>
    </div>

    <!-- Project tree -->
    <nav class="flex-1 overflow-y-auto pt-4" :class="settings.sidebarCollapsed ? 'px-2' : 'px-3'">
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
              @click.stop="projects.untrack(project.id)"
              class="shrink-0 flex items-center justify-center w-6 h-6 rounded-lg opacity-0 group-hover:opacity-100 text-text-muted hover:text-red-500 transition-all duration-150 mr-1"
              title="Untrack project"
            >
              <Trash2 class="w-3 h-3" />
            </ActionButton>
          </div>

          <!-- Sessions (expanded) -->
          <div
            v-if="projects.isExpanded(project.id)"
            class="ml-5 pl-3 border-l border-border-subtle"
          >
            <ActionButton
              v-for="session in sessions.forProject(project.path)"
              :key="session.id"
              @click="selectSession(session.id)"
              class="w-full flex items-center gap-2 px-2 py-1.5 rounded-lg text-left transition-colors duration-150"
              :class="[
                session.id === sessions.activeSessionId
                  ? 'bg-surface-hover text-text-primary'
                  : 'text-text-secondary hover:bg-surface-hover'
              ]"
            >
              <GitBranch class="w-3 h-3 shrink-0 text-text-muted" />
              <span class="text-[13px] truncate">{{ session.branch }}</span>
              <span class="ml-auto text-[11px] text-text-muted tabular-nums">{{ session.agent_count }}</span>
            </ActionButton>

            <!-- New session button inside project -->
            <ActionButton
              @click="openNewSession(project.path)"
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

  <NewSessionModal
    v-if="newSessionProjectPath"
    :project-path="newSessionProjectPath"
    @close="newSessionProjectPath = null"
  />
</template>
