<script setup lang="ts">
import type { EscalationRequest } from '@/lib/types'
import * as tauri from '@/lib/tauri'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModalTransition from '@/components/shared/ModalTransition.vue'

const props = defineProps<{
  open: boolean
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
  <ModalTransition :open="open" @close="respond(false)">
    <div class="bg-surface-raised rounded-3xl shadow-2xl ring-1 ring-border w-[26rem] overflow-hidden">
      <div class="px-6 pt-6 pb-4">
        <div class="flex items-center gap-2.5 mb-4">
          <div class="h-2.5 w-2.5 rounded-full bg-warning animate-pulse" />
          <h3 class="text-base font-semibold text-on-surface-raised">Escalation Request</h3>
        </div>
        <div class="space-y-3">
          <div class="flex items-center gap-3">
            <span class="text-[11px] font-medium uppercase tracking-wider text-on-surface-raised-muted w-14">Agent</span>
            <span class="text-sm font-mono text-on-surface-raised-secondary">{{ request.agent_id }}</span>
          </div>
          <div class="flex items-center gap-3">
            <span class="text-[11px] font-medium uppercase tracking-wider text-on-surface-raised-muted w-14">Access</span>
            <span class="text-sm font-mono text-warning">{{ kindLabel(request.kind) }}</span>
          </div>
          <div class="flex gap-3">
            <span class="text-[11px] font-medium uppercase tracking-wider text-on-surface-raised-muted w-14 pt-0.5">Reason</span>
            <p class="text-sm text-on-surface-raised-secondary leading-relaxed">{{ request.reason }}</p>
          </div>
        </div>
      </div>
      <div class="flex gap-3 px-6 pb-6 pt-2">
        <ActionButton
          @click="respond(false)"
          class="flex-1 py-2.5 rounded-2xl text-sm font-medium text-on-surface-raised-secondary bg-bg hover:bg-hover-on-surface transition-colors duration-150"
        >
          Deny
        </ActionButton>
        <ActionButton
          @click="respond(true)"
          class="flex-1 py-2.5 rounded-2xl text-sm font-medium text-on-accent bg-accent hover:bg-accent-hover transition-colors duration-150"
        >
          Allow
        </ActionButton>
      </div>
    </div>
  </ModalTransition>
</template>
