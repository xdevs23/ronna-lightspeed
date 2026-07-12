<script setup lang="ts">
import { ref, computed, watch } from 'vue'
import { ChevronRight } from 'lucide-vue-next'
import { renderMarkdown } from '@/lib/markdown'

const props = defineProps<{
  content: string
  summary?: string
  done: boolean
  /** This block is the live tail: streaming kind, nothing after it, and the
   *  conversation is processing. Parent-computed — no store lookups here. */
  active: boolean
  /** A later visible block exists after this one in the same stream. */
  responseStarted: boolean
  /** Next block's created_at minus this one's; null while unmeasurable. */
  durationMs: number | null
}>()

/** The two treatments are discriminated by DATA, never by provider name:
 *  verbatim content present → classic THINKING header; content empty →
 *  the titled summary treatment. */
const hasContent = computed(() => props.content.length > 0)

// ── Classic treatment (verbatim content) ─────────────────────────────

const classicExpanded = ref(!props.done)
const classicHovered = ref(false)
const classicToggled = ref(props.done)

function classicToggle() {
  classicExpanded.value = !classicExpanded.value
  classicToggled.value = true
}

watch(() => props.done, (isDone) => {
  if (isDone && !classicToggled.value && !classicHovered.value) {
    classicExpanded.value = false
  }
})

watch(classicHovered, (isHovered) => {
  if (!isHovered && props.done && !classicToggled.value) {
    classicExpanded.value = false
  }
})

// ── Titled treatment (summary-only) ──────────────────────────────────

/** The wire concatenates summary sections with no separator before a bold
 *  header ("…duplicates.**Defining names**\n\n" renders as inline bold) —
 *  insert the missing paragraph break. Inline bold followed by same-line
 *  text is untouched. The backend's `joined_summary_delta`
 *  (openai_responses.rs) is the authoritative fix via the wire's
 *  `summary_index`; this display-side regex is the belt-and-suspenders for
 *  pre-v15 rows (stored before that joiner existed) and any header glued
 *  mid-part — a no-op when the backend already separated the parts. */
const fixedSummary = computed(() =>
  (props.summary ?? '').replace(/(\S)(\*\*[^*\n]+\*\*)(\s*\n)/g, '$1\n\n$2$3'),
)

/** The LATEST whole-line bold section title: the bold span must be the
 *  entire trimmed line — never bold inside a list item or sentence. New
 *  titles replace the header live as sections stream in. */
const sectionTitle = computed(() => {
  let title: string | null = null
  for (const line of fixedSummary.value.split('\n')) {
    const match = line.trim().match(/^\*\*(.+?)\*\*$/)
    if (match) title = match[1]!.replace(/\s+/g, ' ').trim()
  }
  return title
})

/** Fallback: the last clean sentence of the summary — rejected when it is
 *  too short/long, carries markdown markup, looks like a list item, or does
 *  not start like prose. */
const lastSentence = computed(() => {
  const spans = fixedSummary.value.match(/[^.!?\n]*[.!?](?=\s|$)/g)
  if (!spans || spans.length === 0) return null
  const candidate = spans[spans.length - 1]!.trim()
  if (candidate.length < 12 || candidate.length > 120) return null
  if (/[*_`#>|]/.test(candidate) || candidate.includes('~~') || candidate.includes('](')) return null
  if (/^\s*(\d+[.)]|[-*+])\s/.test(candidate)) return null
  if (!/^[A-Z"']/.test(candidate)) return null
  return candidate
})

const staticLabel = computed(() => {
  if (props.active) return 'Thinking…'
  if (props.durationMs !== null) {
    return `Thought for ${Math.max(1, Math.round(props.durationMs / 1000))}s`
  }
  return 'Thought'
})

const summaryTitle = computed(
  () => sectionTitle.value ?? lastSentence.value ?? staticLabel.value,
)

/** Expansion resolution: a manual toggle always wins once used; otherwise
 *  auto-open while the response has not started, and after it starts only
 *  hover over the OPEN content holds it open — the collapsed content region
 *  has zero height, so hover can never spontaneously reopen it. */
const summaryToggled = ref(false)
const summaryManual = ref(false)
const summaryContentHovered = ref(false)

function summaryToggle() {
  summaryManual.value = summaryToggled.value ? !summaryManual.value : !summaryExpanded.value
  summaryToggled.value = true
}

const summaryExpanded = computed(() => {
  if (summaryToggled.value) return summaryManual.value
  if (!props.responseStarted) return true
  return summaryContentHovered.value
})
</script>

<template>
  <!-- Classic treatment: verbatim reasoning behind the compact THINKING header -->
  <div
    v-if="hasContent"
    @mouseenter="classicHovered = true"
    @mouseleave="classicHovered = false"
  >
    <button
      @click="classicToggle"
      class="flex items-center gap-1.5 py-1 cursor-pointer select-none group/toggle"
    >
      <ChevronRight
        class="w-3 h-3 text-accent transition-transform duration-200"
        :class="{ 'rotate-90': classicExpanded }"
      />
      <span class="text-[11px] font-medium tracking-wide uppercase text-accent group-hover/toggle:text-accent-hover transition-colors duration-150">
        Thinking
      </span>
      <span
        v-if="!done"
        class="w-1.5 h-1.5 rounded-full bg-accent animate-thinking-pulse"
      />
    </button>

    <div
      class="grid transition-[grid-template-rows] duration-200 ease-out"
      :class="classicExpanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div class="overflow-hidden">
        <div class="pl-[18px] border-l-2 border-accent/20 ml-[5px] mt-0.5 mb-1">
          <div
            class="prose text-[13px] leading-relaxed text-on-bg-secondary opacity-75"
            v-html="renderMarkdown(content)"
          />
        </div>
      </div>
    </div>
  </div>

  <!-- Titled treatment: the summary-derived header, no chevron -->
  <div v-else>
    <button
      @click="summaryToggle"
      class="block w-full py-1 text-left cursor-pointer select-none"
    >
      <span
        class="block truncate text-sm font-semibold"
        :class="active
          ? 'animate-thinking-shimmer bg-[linear-gradient(110deg,var(--color-on-bg-secondary)_35%,var(--color-on-bg)_50%,var(--color-on-bg-secondary)_65%)] bg-[length:200%_100%] bg-clip-text text-transparent'
          : 'text-on-bg-secondary'"
      >
        {{ summaryTitle }}
      </span>
    </button>

    <div
      class="grid transition-[grid-template-rows] duration-200 ease-out"
      :class="summaryExpanded ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
    >
      <div
        class="overflow-hidden"
        @mouseenter="summaryContentHovered = true"
        @mouseleave="summaryContentHovered = false"
      >
        <div class="pl-[18px] border-l-2 border-border ml-[5px] mt-0.5 mb-1">
          <div
            class="prose text-[13px] leading-relaxed text-on-bg-secondary opacity-75"
            v-html="renderMarkdown(fixedSummary)"
          />
        </div>
      </div>
    </div>
  </div>
</template>
