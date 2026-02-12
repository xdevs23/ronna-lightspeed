<script setup lang="ts">
import { useSessionsStore } from '@/stores/sessions'
import { computed } from 'vue'
import SessionDraft from './SessionDraft.vue'
import SessionActive from './SessionActive.vue'

const sessions = useSessionsStore()

const isDraft = computed(() => sessions.activeSession?.state === 'draft')
</script>

<template>
  <div class="flex h-full">
    <!-- No active session -->
    <div v-if="!sessions.activeSession" class="flex-1 flex items-center justify-center">
      <div class="text-center max-w-sm">
        <div class="flex justify-center mb-8">
          <div class="h-20 w-20 rounded-3xl bg-bg flex items-center justify-center">
            <div class="h-3.5 w-3.5 rounded-full bg-ronna-500 animate-pulse" />
          </div>
        </div>
        <h2 class="text-xl font-semibold text-text-primary tracking-tight">Ronna Lightspeed</h2>
        <p class="mt-3 text-sm text-text-muted leading-relaxed">
          Multi-agent coding orchestration.<br />
          Track a project to get started.
        </p>
      </div>
    </div>

    <SessionDraft v-else-if="isDraft" />
    <SessionActive v-else />
  </div>
</template>
