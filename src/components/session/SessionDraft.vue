<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { ref, computed, watch } from 'vue'
import { listBranches, listProfiles } from '@/lib/tauri'
import { GitBranch, ChevronDown, Check, Loader2, ArrowUp } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'

const DEFAULT_PROFILE = 'pair'
const DEFAULT_BRANCHES = ['main', 'master'] as const

const sessions = useSessionsStore()

const selectedProfileId = ref(DEFAULT_PROFILE)
const branch = ref('')
const branches = ref<string[]>([])
const branchOpen = ref(false)
const loadingBranches = ref(false)
const starting = ref(false)
const error = ref('')
const isGitRepo = ref(false)
const prompt = ref('')

const canSubmit = computed(() => {
  if (!prompt.value.trim()) return false
  if (isGitRepo.value && !branch.value) return false
  return true
})

watch(() => sessions.activeSession?.id, async (id) => {
  if (!id || sessions.activeSession?.state !== 'draft') return
  await Promise.all([loadBranches(), loadProfiles()])
}, { immediate: true })

async function loadProfiles() {
  const path = sessions.activeSession?.project_path
  if (!path) return

  try {
    const profiles = await listProfiles(path)
    const hasProject = profiles.some((p) => p.source === 'project')
    selectedProfileId.value = hasProject ? 'project' : DEFAULT_PROFILE
  } catch {
    selectedProfileId.value = DEFAULT_PROFILE
  }
}

async function loadBranches() {
  const path = sessions.activeSession?.project_path
  if (!path) return

  loadingBranches.value = true
  error.value = ''
  branch.value = ''
  branches.value = []
  isGitRepo.value = false

  try {
    branches.value = await listBranches(path)
    isGitRepo.value = true
    branch.value = selectDefaultBranch(branches.value)
  } catch {
    isGitRepo.value = false
  } finally {
    loadingBranches.value = false
  }
}

function selectDefaultBranch(available: string[]): string {
  return DEFAULT_BRANCHES.find((b) => available.includes(b)) ?? available[0] ?? ''
}

function selectBranch(name: string) {
  branch.value = name
  branchOpen.value = false
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    submit()
  }
}

async function submit() {
  if (!canSubmit.value || !sessions.activeSessionId || starting.value) return

  starting.value = true
  error.value = ''
  try {
    await sessions.start(
      sessions.activeSessionId,
      selectedProfileId.value,
      isGitRepo.value ? branch.value : undefined,
    )
  } catch (e) {
    error.value = String(e)
  } finally {
    starting.value = false
  }
}
</script>

<template>
  <div class="flex-1 flex flex-col">
    <div class="flex-1" />

    <div class="w-full max-w-2xl mx-auto px-6 pb-8 space-y-3">
      <!-- Branch picker -->
      <div class="flex items-center gap-2 flex-wrap">
        <div v-if="isGitRepo && !loadingBranches" class="relative">
          <ActionButton
            @click="branches.length > 0 && (branchOpen = !branchOpen)"
            :disabled="branches.length === 0"
            class="inline-flex items-center gap-2 px-3 py-1.5 rounded-xl text-xs font-mono transition-all duration-150"
            :class="[
              branch
                ? 'bg-bg ring-1 ring-border text-text-secondary hover:ring-border-hover'
                : 'bg-bg/50 text-text-muted opacity-50'
            ]"
          >
            <GitBranch class="w-3 h-3" />
            <span>{{ branch || 'No branches' }}</span>
            <ChevronDown
              v-if="branches.length > 0"
              class="w-3 h-3 text-text-muted transition-transform duration-200"
              :class="branchOpen ? 'rotate-180' : ''"
            />
          </ActionButton>

          <Transition
            enter-active-class="duration-150 ease-out"
            enter-from-class="opacity-0 -translate-y-1 scale-[0.98]"
            enter-to-class="opacity-100 translate-y-0 scale-100"
            leave-active-class="duration-100 ease-in"
            leave-from-class="opacity-100 translate-y-0 scale-100"
            leave-to-class="opacity-0 -translate-y-1 scale-[0.98]"
          >
            <div
              v-if="branchOpen"
              class="absolute z-10 left-0 bottom-full mb-2 min-w-48 rounded-2xl bg-surface-raised shadow-xl ring-1 ring-border overflow-hidden max-h-56 overflow-y-auto"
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

        <!-- Loading branches -->
        <div v-else-if="loadingBranches" class="flex items-center gap-2 text-text-muted">
          <Loader2 class="w-3.5 h-3.5 animate-spin" />
          <span class="text-xs">Loading branches...</span>
        </div>
      </div>

      <!-- Input -->
      <div
        class="relative rounded-2xl bg-bg ring-1 ring-border transition-all duration-150 focus-within:ring-ronna-500/50 focus-within:shadow-sm"
      >
        <textarea
          v-model="prompt"
          @keydown="handleKeydown"
          placeholder="Describe what you'd like to work on..."
          rows="3"
          class="w-full resize-none bg-transparent px-4 pt-4 pb-12 text-sm text-text-primary placeholder:text-text-muted/60 focus:outline-none"
        />
        <div class="absolute bottom-3 right-3">
          <ActionButton
            @click="submit"
            :disabled="!canSubmit || starting"
            class="flex items-center justify-center w-8 h-8 rounded-xl bg-ronna-600 text-white hover:bg-ronna-700 disabled:opacity-30 transition-all duration-150"
          >
            <Loader2 v-if="starting" class="w-4 h-4 animate-spin" />
            <ArrowUp v-else class="w-4 h-4" />
          </ActionButton>
        </div>
      </div>

      <!-- Error -->
      <p v-if="error" class="text-xs text-red-500 px-1">{{ error }}</p>
    </div>
  </div>
</template>
