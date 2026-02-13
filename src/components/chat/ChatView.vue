<script setup lang="ts">
import { ref, computed, watch, nextTick, onMounted } from 'vue'
import { useChatStore } from '@/stores/chat'
import { useSettingsStore } from '@/stores/settings'
import { renderMarkdown } from '@/lib/markdown'
import { listProviders } from '@/lib/tauri'
import type { ModelProvider } from '@/lib/types'
import { SendHorizontal, Loader2, AlertCircle, Sparkles } from 'lucide-vue-next'
import ActionButton from '@/components/shared/ActionButton.vue'
import ModelPicker from './ModelPicker.vue'

const chat = useChatStore()
const settings = useSettingsStore()

const input = ref('')
const inputEl = ref<HTMLTextAreaElement>()
const scrollEl = ref<HTMLDivElement>()
const sending = ref(false)
const error = ref('')

const providers = ref<ModelProvider[]>([])

const hasProvider = computed(() => settings.chatProviderId && settings.chatModel)

const phaseLabels: Record<string, string> = {
  sending: 'Sending…',
  waiting: 'Waiting for response…',
}
const phaseLabel = computed(() => phaseLabels[chat.activePhase ?? ''] ?? '')

const canSend = computed(() =>
  input.value.trim().length > 0 && !sending.value && hasProvider.value,
)

onMounted(async () => {
  providers.value = await listProviders()

  if (!settings.chatProviderId || !providers.value.some((p) => p.id === settings.chatProviderId)) {
    const first = providers.value[0]
    if (first) {
      settings.setChatProvider(first.id)
      settings.setChatModel(defaultModelForProvider(first))
    }
  }

  await chat.ensureLoaded()
  if (chat.activeConversationId) {
    await chat.selectConversation(chat.activeConversationId)
  }
})

function defaultModelForProvider(p: ModelProvider): string {
  const defaults: Record<string, string> = {
    openrouter: 'anthropic/claude-sonnet-4-5-20250929',
    anthropic: 'claude-sonnet-4-5-20250929',
    openai: 'gpt-4o',
  }
  return defaults[p.type] ?? ''
}

watch(() => settings.chatProviderId, (id) => {
  const p = providers.value.find((pv) => pv.id === id)
  if (p) settings.setChatModel(defaultModelForProvider(p))
})

function scrollToBottom() {
  nextTick(() => {
    if (scrollEl.value) {
      scrollEl.value.scrollTop = scrollEl.value.scrollHeight
    }
  })
}

watch(() => chat.activeStreamText, scrollToBottom)
watch(() => chat.activeMessages.length, scrollToBottom)

async function send() {
  if (!canSend.value) return
  error.value = ''

  const text = input.value.trim()
  input.value = ''
  autoResize()

  if (!chat.activeConversation) {
    await chat.create(settings.chatProviderId, settings.chatModel)
  }

  sending.value = true
  try {
    await chat.send(text)
  } catch (e) {
    error.value = String(e)
  } finally {
    sending.value = false
    inputEl.value?.focus()
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    send()
  }
}

function autoResize() {
  const el = inputEl.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = Math.min(el.scrollHeight, 200) + 'px'
}
</script>

<template>
  <div class="flex flex-col h-full">
    <!-- Messages -->
    <div ref="scrollEl" class="flex-1 overflow-y-auto select-text">
      <!-- Empty state -->
      <div
        v-if="chat.activeMessages.length === 0 && !chat.isStreaming"
        class="flex flex-col items-center justify-center h-full px-6"
      >
        <div class="w-14 h-14 rounded-2xl bg-bg flex items-center justify-center mb-5">
          <Sparkles class="w-7 h-7 text-ronna-500" />
        </div>
        <h2 class="text-lg font-semibold text-text-primary tracking-tight mb-2">
          New conversation
        </h2>
        <p class="text-sm text-text-muted text-center max-w-xs leading-relaxed">
          Type a message below to start chatting.
        </p>
      </div>

      <!-- Message list -->
      <div v-else class="max-w-3xl mx-auto px-6 py-6 space-y-6">
        <div
          v-for="msg in chat.activeMessages"
          :key="msg.id"
          class="flex"
          :class="msg.role === 'user' ? 'justify-end' : 'justify-start'"
        >
          <div
            v-if="msg.role === 'user'"
            class="max-w-[80%] px-4 py-3 rounded-2xl rounded-br-md bg-ronna-600 text-white text-sm leading-relaxed whitespace-pre-wrap"
          >
            {{ msg.content }}
          </div>
          <div
            v-else
            class="max-w-[85%] prose text-sm"
            v-html="renderMarkdown(msg.content)"
          />
        </div>

        <!-- Streaming response -->
        <div v-if="chat.activePhase === 'responding'" class="flex justify-start">
          <div class="max-w-[85%] prose text-sm" v-html="renderMarkdown(chat.activeStreamText)" />
        </div>
        <div v-else-if="chat.activePhase" class="flex items-center gap-2 text-text-muted">
          <Loader2 class="w-4 h-4 animate-spin" />
          <span class="text-xs">{{ phaseLabel }}</span>
        </div>
      </div>
    </div>

    <!-- Error -->
    <div v-if="error" class="mx-6 mb-2 flex items-center gap-2 px-3 py-2 rounded-xl bg-red-500/10 text-red-500 text-xs">
      <AlertCircle class="w-3.5 h-3.5 shrink-0" />
      <span class="truncate">{{ error }}</span>
    </div>

    <!-- Input area -->
    <div class="shrink-0 px-6 pb-5 pt-2">
      <!-- Model picker -->
      <div class="mb-2">
        <ModelPicker
          :providers="providers"
          :provider-id="settings.chatProviderId"
          :model="settings.chatModel"
          @update:provider-id="settings.setChatProvider($event)"
          @update:model="settings.setChatModel($event)"
        />
      </div>

      <!-- Composer -->
      <div class="relative flex items-end rounded-2xl bg-bg ring-1 ring-border-subtle focus-within:ring-border transition-shadow duration-150">
        <textarea
          ref="inputEl"
          v-model="input"
          @keydown="onKeydown"
          @input="autoResize"
          rows="1"
          placeholder="Send a message..."
          class="flex-1 resize-none bg-transparent px-4 py-3 text-sm text-text-primary placeholder-text-muted outline-none max-h-[200px] leading-relaxed"
        />
        <ActionButton
          @click="send"
          :disabled="!canSend"
          class="shrink-0 flex items-center justify-center w-9 h-9 m-1.5 rounded-xl transition-all duration-150"
          :class="[
            canSend
              ? 'bg-ronna-600 text-white hover:bg-ronna-700'
              : 'text-text-muted opacity-30'
          ]"
        >
          <Loader2 v-if="sending" class="w-4 h-4 animate-spin" />
          <SendHorizontal v-else class="w-4 h-4" />
        </ActionButton>
      </div>
    </div>
  </div>
</template>
