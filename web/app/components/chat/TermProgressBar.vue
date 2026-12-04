<script setup lang="ts">
import { computed } from 'vue'
import type { TermProgress } from '../../lib/types'

const props = defineProps<{
  progress: TermProgress
}>()

const indeterminate = computed(() => props.progress.state === 'indeterminate')
const percent = computed(() => {
  if (indeterminate.value || props.progress.percent === undefined) return null
  return Math.min(100, Math.max(0, Math.round(props.progress.percent)))
})

const fillClass = computed(() => {
  switch (props.progress.state) {
    case 'error':
      return 'bg-danger'
    case 'warning':
      return 'bg-warn'
    default:
      return 'bg-brand'
  }
})
</script>

<template>
  <span
    class="inline-flex flex-none items-center gap-1.5"
    role="progressbar"
    aria-valuemin="0"
    aria-valuemax="100"
    :aria-valuenow="percent ?? undefined"
  >
    <span class="relative h-1.5 w-12 overflow-hidden rounded-full bg-line-soft">
      <span
        v-if="indeterminate"
        class="term-progress-indeterminate absolute inset-y-0 left-0 w-1/2 rounded-full"
        :class="fillClass"
      />
      <span
        v-else
        class="block h-full rounded-full transition-[width] duration-150"
        :class="fillClass"
        :style="{ width: `${percent ?? 0}%` }"
      />
    </span>
    <span v-if="percent !== null" class="font-mono text-micro text-ink-3 tabular-nums"> {{ percent }}% </span>
  </span>
</template>

<style scoped>
.term-progress-indeterminate {
  animation: term-progress-slide 1.1s ease-in-out infinite;
}

@keyframes term-progress-slide {
  0% {
    transform: translateX(-100%);
  }
  100% {
    transform: translateX(200%);
  }
}

@media (prefers-reduced-motion: reduce) {
  .term-progress-indeterminate {
    animation: none;
    width: 100%;
    opacity: 0.6;
  }
}
</style>
