<script setup lang="ts">
import type { EscalationRequest } from '@/lib/types'
import * as tauri from '@/lib/tauri'

const props = defineProps<{
  request: EscalationRequest
}>()

const emit = defineEmits<{
  resolved: []
}>()

async function respond(approved: boolean) {
  await tauri.respondToEscalation({ request_id: props.request.id, approved })
  emit('resolved')
}

function kindLabel(kind: EscalationRequest['kind']): string {
  if (kind.type === 'network') return 'Network access'
  if (kind.type === 'read_path') return `Read: ${kind.path}`
  if (kind.type === 'write_path') return `Write: ${kind.path}`
  return 'Unknown'
}
</script>

<template>
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 dark:bg-black/60 backdrop-blur-sm">
    <div class="bg-zinc-50 dark:bg-zinc-900 border border-zinc-200 dark:border-zinc-800 rounded-xl shadow-2xl w-96 overflow-hidden">
      <div class="px-5 pt-5 pb-3">
        <div class="flex items-center gap-2 mb-3">
          <div class="h-2 w-2 rounded-full bg-amber-400 animate-pulse" />
          <h3 class="text-sm font-semibold text-zinc-800 dark:text-zinc-200">Escalation Request</h3>
        </div>
        <div class="space-y-2">
          <div class="flex items-center gap-2">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-zinc-400 dark:text-zinc-600 w-14">Agent</span>
            <span class="text-xs font-mono text-zinc-700 dark:text-zinc-300">{{ request.agent_id }}</span>
          </div>
          <div class="flex items-center gap-2">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-zinc-400 dark:text-zinc-600 w-14">Access</span>
            <span class="text-xs font-mono text-amber-600 dark:text-amber-400">{{ kindLabel(request.kind) }}</span>
          </div>
          <div class="flex gap-2">
            <span class="text-[10px] font-semibold uppercase tracking-wider text-zinc-400 dark:text-zinc-600 w-14 pt-0.5">Reason</span>
            <p class="text-xs text-zinc-600 dark:text-zinc-400 leading-relaxed">{{ request.reason }}</p>
          </div>
        </div>
      </div>
      <div class="flex border-t border-zinc-200 dark:border-zinc-800">
        <button
          @click="respond(false)"
          class="flex-1 py-3 text-xs font-medium text-zinc-500 dark:text-zinc-500 hover:bg-zinc-100 dark:hover:bg-zinc-800/50 transition-colors"
        >
          Deny
        </button>
        <button
          @click="respond(true)"
          class="flex-1 py-3 text-xs font-medium text-ronna-600 dark:text-ronna-400 border-l border-zinc-200 dark:border-zinc-800 hover:bg-ronna-50 dark:hover:bg-ronna-500/10 transition-colors"
        >
          Allow
        </button>
      </div>
    </div>
  </div>
</template>
