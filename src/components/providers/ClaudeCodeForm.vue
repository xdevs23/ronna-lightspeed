<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import type { ClaudeCodeConfig, ClaudeCodeProbe, ClaudeCodeSource } from '@/lib/types'
import { probeProvider } from '@/lib/tauri'
import { open } from '@tauri-apps/plugin-dialog'
import { Search, Package, FolderOpen, Loader2 } from 'lucide-vue-next'

const props = defineProps<{
  modelValue: ClaudeCodeConfig
}>()

const emit = defineEmits<{
  'update:modelValue': [value: ClaudeCodeConfig]
}>()

function update(patch: Partial<ClaudeCodeConfig>) {
  emit('update:modelValue', { ...props.modelValue, ...patch })
}

const probe = ref<ClaudeCodeProbe | null>(null)
const probing = ref(true)

onMounted(async () => {
  try {
    probe.value = await probeProvider<ClaudeCodeProbe>('claude_code')

    // Pre-select best available source
    if (probe.value.cli_path) {
      update({ source: 'auto_detect' })
    } else if (probe.value.nix_available) {
      update({ source: 'nix_flake' })
    } else {
      update({ source: 'absolute_path' })
    }
  } catch (err) {
    // Probe failed — fall back to manual
    update({ source: 'absolute_path' })
  } finally {
    probing.value = false
  }
})

const SOURCE_OPTIONS: { id: ClaudeCodeSource; label: string; hint: string; icon: typeof Search }[] = [
  { id: 'auto_detect', label: 'Auto-detect', hint: 'Find in PATH', icon: Search },
  { id: 'nix_flake', label: 'Nix Flake', hint: 'Build from flake', icon: Package },
  { id: 'absolute_path', label: 'Manual Path', hint: 'Specify binary', icon: FolderOpen },
]

function isDisabled(sourceId: ClaudeCodeSource): boolean {
  if (!probe.value) return true
  if (sourceId === 'auto_detect') return !probe.value.cli_path
  if (sourceId === 'nix_flake') return !probe.value.nix_available
  return false
}

function sourceSubtext(sourceId: ClaudeCodeSource): string | null {
  if (!probe.value) return null
  if (sourceId === 'auto_detect') {
    return probe.value.cli_path
      ? probe.value.cli_path
      : 'Not in PATH'
  }
  if (sourceId === 'nix_flake' && !probe.value.nix_available) {
    return 'nix not installed'
  }
  return null
}

async function browseBinary() {
  const selected = await open({
    title: 'Select Claude CLI binary',
    multiple: false,
    directory: false,
  })
  if (selected) update({ binary_path: selected })
}

const authIndicator = computed(() => {
  const status = probe.value?.auth_status ?? props.modelValue.auth_status
  switch (status) {
    case 'authenticated':
      return { label: 'Authenticated', dot: 'bg-success', text: 'text-success' }
    case 'not_authenticated':
      return { label: 'Not authenticated — run claude login', dot: 'bg-warning', text: 'text-warning' }
    case 'cli_not_found':
      return null
    default:
      return null
  }
})
</script>

<template>
  <div class="space-y-5">
    <!-- Source selector -->
    <div>
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-2">CLI Source</label>

      <!-- Loading state -->
      <div v-if="probing" class="flex items-center justify-center gap-2 py-6">
        <Loader2 class="w-4 h-4 text-on-surface-raised-muted animate-spin" />
        <span class="text-xs text-on-surface-raised-muted">Detecting environment...</span>
      </div>

      <!-- Source cards -->
      <div v-else class="grid grid-cols-3 gap-2">
        <button
          v-for="opt in SOURCE_OPTIONS"
          :key="opt.id"
          :disabled="isDisabled(opt.id)"
          @click="!isDisabled(opt.id) && update({ source: opt.id })"
          class="flex flex-col items-center gap-1 px-3 py-3 rounded-xl text-center transition-all duration-150"
          :class="[
            isDisabled(opt.id)
              ? 'opacity-30 cursor-not-allowed'
              : 'cursor-pointer',
            modelValue.source === opt.id && !isDisabled(opt.id)
              ? 'bg-accent/10 ring-2 ring-accent/30 text-accent'
              : !isDisabled(opt.id)
                ? 'bg-bg hover:bg-hover-on-surface text-on-surface-raised-muted hover:text-on-surface-raised-secondary'
                : 'bg-bg text-on-surface-raised-muted'
          ]"
        >
          <component :is="opt.icon" class="w-4 h-4" />
          <span class="text-xs font-medium leading-tight">{{ opt.label }}</span>
          <span
            v-if="sourceSubtext(opt.id)"
            class="text-[10px] leading-tight font-mono truncate max-w-full opacity-60"
          >{{ sourceSubtext(opt.id) }}</span>
          <span v-else class="text-[10px] leading-tight opacity-60">{{ opt.hint }}</span>
        </button>
      </div>
    </div>

    <!-- Nix flake URL -->
    <div v-if="!probing && modelValue.source === 'nix_flake'">
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">Flake URL</label>
      <input
        :value="modelValue.flake_url ?? ''"
        @input="update({ flake_url: ($event.target as HTMLInputElement).value || null })"
        type="text"
        placeholder="github:owner/repo or path:/local/flake"
        class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
      />
    </div>

    <!-- Absolute binary path -->
    <div v-if="!probing && modelValue.source === 'absolute_path'">
      <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">Binary Path</label>
      <div class="flex gap-2">
        <input
          :value="modelValue.binary_path ?? ''"
          @input="update({ binary_path: ($event.target as HTMLInputElement).value || null })"
          type="text"
          placeholder="/usr/local/bin/claude"
          class="flex-1 px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
        />
        <button
          @click="browseBinary"
          class="shrink-0 px-3 py-2.5 rounded-xl bg-bg hover:bg-hover-on-surface text-on-surface-raised-muted hover:text-on-surface-raised-secondary transition-all duration-150 cursor-pointer"
        >
          <FolderOpen class="w-4 h-4" />
        </button>
      </div>
    </div>

    <!-- Auth status -->
    <div v-if="!probing && authIndicator" class="flex items-center gap-2.5 px-3.5 py-2.5 rounded-xl bg-bg">
      <span class="w-2 h-2 rounded-full shrink-0" :class="authIndicator.dot" />
      <span class="text-xs font-medium" :class="authIndicator.text">{{ authIndicator.label }}</span>
    </div>

    <template v-if="!probing">
      <!-- Divider -->
      <div class="border-t border-border-subtle" />

      <!-- Subscription toggle -->
      <div class="flex items-center justify-between gap-4">
        <div>
          <span class="block text-sm font-medium text-on-surface-raised">Use Claude subscription</span>
          <span class="block text-xs text-on-surface-raised-muted mt-0.5">Authenticate with your existing plan</span>
        </div>
        <button
          @click="update({ use_subscription: !modelValue.use_subscription })"
          role="switch"
          :aria-checked="modelValue.use_subscription"
          class="relative w-9 h-5 rounded-full transition-colors duration-200 cursor-pointer shrink-0"
          :class="modelValue.use_subscription ? 'bg-accent' : 'bg-border'"
        >
          <span
            class="absolute top-0.5 left-0.5 w-4 h-4 rounded-full bg-white shadow-sm transition-transform duration-200"
            :class="modelValue.use_subscription ? 'translate-x-4' : ''"
          />
        </button>
      </div>

      <!-- API key (when not using subscription) -->
      <div v-if="!modelValue.use_subscription">
        <label class="block text-[11px] font-medium text-on-surface-raised-muted uppercase tracking-wider mb-1.5">API Key</label>
        <input
          :value="modelValue.api_key ?? ''"
          @input="update({ api_key: ($event.target as HTMLInputElement).value || null })"
          type="password"
          placeholder="sk-ant-..."
          class="w-full px-3.5 py-2.5 rounded-xl text-sm font-mono bg-bg text-on-surface-raised placeholder-on-surface-raised-muted outline-none focus:ring-2 focus:ring-accent/30 transition-shadow duration-150"
        />
      </div>
    </template>
  </div>
</template>
