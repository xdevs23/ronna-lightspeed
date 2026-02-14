<script setup lang="ts" generic="T">
import { ref, computed, watch, onMounted, onBeforeUnmount, nextTick } from 'vue'

const props = withDefaults(
  defineProps<{
    items: T[]
    itemHeight: number
    overscan?: number
  }>(),
  { overscan: 20 },
)

const wrapperEl = ref<HTMLElement>()
const scrollY = ref(0)
const viewportHeight = ref(0)
const offsetInScroller = ref(0)

let scrollParent: HTMLElement | null = null

function findScrollParent(el: HTMLElement): HTMLElement | null {
  let node = el.parentElement
  while (node) {
    const { overflowY } = getComputedStyle(node)
    if (overflowY === 'auto' || overflowY === 'scroll') return node
    node = node.parentElement
  }
  return null
}

function measureOffset() {
  if (!scrollParent || !wrapperEl.value) return
  const parentRect = scrollParent.getBoundingClientRect()
  const wrapperRect = wrapperEl.value.getBoundingClientRect()
  offsetInScroller.value = wrapperRect.top - parentRect.top + scrollParent.scrollTop
}

function onScroll() {
  if (!scrollParent) return
  scrollY.value = scrollParent.scrollTop
  viewportHeight.value = scrollParent.clientHeight
}

const totalHeight = computed(() => props.items.length * props.itemHeight)

const visibleRange = computed(() => {
  const relTop = scrollY.value - offsetInScroller.value
  const start = Math.max(0, Math.floor(relTop / props.itemHeight) - props.overscan)
  const end = Math.min(
    props.items.length,
    Math.ceil((relTop + viewportHeight.value) / props.itemHeight) + props.overscan,
  )
  return { start, end }
})

const visibleItems = computed(() =>
  props.items.slice(visibleRange.value.start, visibleRange.value.end),
)

const translateY = computed(() => visibleRange.value.start * props.itemHeight)

watch(() => props.items.length, () => nextTick(measureOffset))

onMounted(() => {
  if (!wrapperEl.value) return
  scrollParent = findScrollParent(wrapperEl.value)
  if (scrollParent) {
    scrollParent.addEventListener('scroll', onScroll, { passive: true })
    measureOffset()
    onScroll()
  }
})

onBeforeUnmount(() => {
  scrollParent?.removeEventListener('scroll', onScroll)
})
</script>

<template>
  <div ref="wrapperEl" class="relative overflow-hidden" :style="{ height: totalHeight + 'px' }">
    <div class="absolute inset-x-0" :style="{ top: translateY + 'px' }">
      <template v-for="(item, i) in visibleItems" :key="visibleRange.start + i">
        <slot :item="item" :index="visibleRange.start + i" />
      </template>
    </div>
  </div>
</template>
