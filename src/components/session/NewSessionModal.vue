<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import { open } from '@tauri-apps/plugin-dialog'
import { useSessionsStore } from '@/stores/sessions'
import { useRouter } from 'vue-router'
import { listBranches } from '@/lib/tauri'
import { X, FolderOpen, GitBranch, ChevronDown, Check, Loader2 } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const emit = defineEmits<{ close: [] }>()

const sessions = useSessionsStore()
const router = useRouter()

const projectPath = ref('')
const branch = ref('')
const branches = ref<string[]>([])
const branchOpen = ref(false)
const loading = ref(false)
const loadingBranches = ref(false)
const error = ref('')

const projectName = computed(() => {
  if (!projectPath.value) return ''
  return projectPath.value.split('/').pop() ?? ''
})

const canCreate = computed(() => {
  return projectPath.value !== '' && branch.value !== ''
})

watch(projectPath, async (path) => {
  if (!path) {
    branches.value = []
    branch.value = ''
    return
  }

  loadingBranches.value = true
  error.value = ''
  try {
    branches.value = await listBranches(path)
    branch.value = branches.value.includes('main')
      ? 'main'
      : branches.value.includes('master')
        ? 'master'
        : branches.value[0] ?? ''
  } catch (e) {
    error.value = String(e)
    branches.value = []
    branch.value = ''
  } finally {
    loadingBranches.value = false
  }
})

async function pickFolder() {
  const selected = await open({ directory: true, title: 'Select project directory' })
  if (selected) {
    projectPath.value = selected
  }
}

function selectBranch(name: string) {
  branch.value = name
  branchOpen.value = false
}

async function create() {
  if (!canCreate.value || loading.value) return

  loading.value = true
  error.value = ''
  try {
    const id = await sessions.create({
      project_path: projectPath.value,
      branch: branch.value,
      roles: [
        { name: 'Team Lead', count: 1, authority: 100, skills: [] },
        { name: 'Developer', count: 1, authority: 10, skills: [] },
      ],
    })
    router.push('/session')
    emit('close')
  } catch (e) {
    error.value = String(e)
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <Teleport to="body">
    <Transition
      enter-active-class="duration-200"
      enter-from-class="opacity-0"
      enter-to-class="opacity-100"
      leave-active-class="duration-150"
      leave-from-class="opacity-100"
      leave-to-class="opacity-0"
    >
      <div class="fixed inset-0 z-50 flex items-center justify-center">
        <div class="absolute inset-0 bg-black/40 backdrop-blur-sm" @click="emit('close')" />

        <Transition
          enter-active-class="duration-200 ease-out"
          enter-from-class="opacity-0 scale-95"
          enter-to-class="opacity-100 scale-100"
          leave-active-class="duration-150 ease-in"
          leave-from-class="opacity-100 scale-100"
          leave-to-class="opacity-0 scale-95"
        >
          <div class="relative w-full max-w-md rounded-3xl bg-surface-raised shadow-2xl ring-1 ring-border p-6 space-y-5">
            <!-- Header -->
            <div class="flex items-center justify-between">
              <h2 class="text-lg font-semibold text-text-primary">New Session</h2>
              <ActionButton
                @click="emit('close')"
                class="flex items-center justify-center w-7 h-7 rounded-[10px] text-text-muted hover:text-text-secondary bg-bg hover:bg-surface-hover transition-all duration-150"
              >
                <X class="w-3.5 h-3.5" />
              </ActionButton>
            </div>

            <!-- Form -->
            <div class="space-y-4">
              <!-- Project selector -->
              <div>
                <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">Project</label>
                <ActionButton
                  @click="pickFolder"
                  class="w-full flex items-center gap-3 px-4 py-3.5 rounded-xl bg-bg hover:bg-surface-hover transition-all duration-150 text-left"
                >
                  <FolderOpen class="w-5 h-5 shrink-0 text-text-muted" />
                  <div v-if="projectPath" class="flex-1 min-w-0">
                    <span class="block text-sm font-medium text-text-primary truncate">{{ projectName }}</span>
                    <span class="block text-xs text-text-muted font-mono truncate mt-0.5">{{ projectPath }}</span>
                  </div>
                  <span v-else class="flex-1 text-sm text-text-muted">Select a project folder</span>
                </ActionButton>
              </div>

              <!-- Branch selector -->
              <div class="relative">
                <label class="block text-[11px] font-medium text-text-muted uppercase tracking-wider mb-1.5">Branch</label>
                <ActionButton
                  @click="branches.length > 0 && (branchOpen = !branchOpen)"
                  :disabled="branches.length === 0"
                  class="w-full flex items-center justify-between px-4 py-3 rounded-xl bg-bg transition-all duration-150"
                  :class="branches.length > 0 ? 'hover:bg-surface-hover' : 'opacity-50'"
                >
                  <div class="flex items-center gap-2.5">
                    <GitBranch class="w-4 h-4 shrink-0 text-text-muted" />
                    <span v-if="loadingBranches" class="text-sm text-text-muted">Loading branches...</span>
                    <span v-else-if="branch" class="text-sm font-medium text-text-primary">{{ branch }}</span>
                    <span v-else class="text-sm text-text-muted">{{ projectPath ? 'No branches found' : 'Select a project first' }}</span>
                  </div>
                  <Loader2 v-if="loadingBranches" class="w-4 h-4 shrink-0 text-text-muted animate-spin" />
                  <ChevronDown
                    v-else-if="branches.length > 0"
                    class="w-4 h-4 shrink-0 text-text-muted transition-transform duration-150"
                    :class="branchOpen ? 'rotate-180' : ''"
                  />
                </ActionButton>

                <Transition
                  enter-active-class="duration-150 ease-out"
                  enter-from-class="opacity-0 -translate-y-1"
                  enter-to-class="opacity-100 translate-y-0"
                  leave-active-class="duration-100 ease-in"
                  leave-from-class="opacity-100 translate-y-0"
                  leave-to-class="opacity-0 -translate-y-1"
                >
                  <div
                    v-if="branchOpen"
                    class="absolute z-10 left-0 right-0 mt-1.5 rounded-xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden max-h-48 overflow-y-auto"
                  >
                    <ActionButton
                      v-for="b in branches"
                      :key="b"
                      @click="selectBranch(b)"
                      class="w-full flex items-center justify-between gap-3 px-4 py-2.5 text-left transition-colors duration-100"
                      :class="branch === b ? 'bg-bg' : 'hover:bg-bg/50'"
                    >
                      <span class="text-sm font-mono text-text-primary truncate">{{ b }}</span>
                      <Check v-if="branch === b" class="w-4 h-4 shrink-0 text-ronna-500" />
                    </ActionButton>
                  </div>
                </Transition>
              </div>

              <!-- Error -->
              <p v-if="error" class="text-xs text-red-500 px-1">{{ error }}</p>
            </div>

            <!-- Actions -->
            <div class="flex items-center justify-end gap-2 pt-1">
              <ActionButton
                @click="emit('close')"
                class="px-4 py-2 rounded-xl text-sm font-medium text-text-muted hover:text-text-secondary transition-colors duration-150"
              >
                Cancel
              </ActionButton>
              <ActionButton
                @click="create"
                :disabled="!canCreate || loading"
                class="px-5 py-2 rounded-xl text-sm font-medium bg-ronna-600 text-white hover:bg-ronna-700 disabled:opacity-30 transition-all duration-150"
              >
                {{ loading ? 'Creating...' : 'Create' }}
              </ActionButton>
            </div>
          </div>
        </Transition>
      </div>
    </Transition>
  </Teleport>
</template>
