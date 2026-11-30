<script setup lang="ts">
// The dot left of a session's title (a sidebar row, a tab), one at a time:
// what the session is doing, else activity not seen yet. The open session's
// composer asks for its decisions, so there it reads as running.
import { computed } from 'vue'
import { t } from '../../i18n'
import type { MessageKey } from '../../i18n'
import { isUnseen, sessionStatus, state } from '../../lib/store'
import type { SessionInfo } from '../../lib/types'

const props = defineProps<{ session: SessionInfo }>()

type Dot = 'waiting' | 'running' | 'failed' | 'background' | 'unseen'

const DOTS: Record<Dot, { class: string; title: MessageKey }> = {
  waiting: { class: 'size-2 bg-brand ring-3 ring-brand-soft', title: 'chat.ask.waiting' },
  running: { class: 'dot-live dot-run size-1.5 bg-pine', title: 'common.working' },
  failed: { class: 'size-1.5 bg-danger', title: 'chat.sidebar.failed' },
  background: { class: 'size-1.5 bg-pine', title: 'chat.sidebar.background' },
  unseen: { class: 'size-1.5 bg-brand', title: 'chat.sidebar.unseen' },
}

const dot = computed<Dot | null>(() => {
  const s = props.session
  const status = sessionStatus(s)
  if (status === 'waiting') return s.id === state.sessionId ? 'running' : 'waiting'
  if (status !== 'idle') return status
  return s.id !== state.sessionId && isUnseen(s) ? 'unseen' : null
})
</script>

<template>
  <span v-if="dot" class="flex-none rounded-full" :class="DOTS[dot].class" :title="t(DOTS[dot].title)" />
</template>
