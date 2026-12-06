<script setup lang="ts">
// The model's task list, as a checklist above the composer: what is done,
// what is being worked on, what is left. The list is the server's: the
// `todo` tool writes it and the `session.directives` push keeps it
// current, so what is shown here is what the model last wrote down.
import { computed } from 'vue'
import { t } from '../../i18n'
import { directives } from '../../lib/store'
import { todoCounts, todoSpent } from '../../lib/todo'
import type { TodoStatus } from '../../lib/types'
import Icon from '../ui/Icon.vue'

const items = computed(() => directives.todo?.items ?? [])
/** Only a list with work left is worth a card. */
const shown = computed(() => !todoSpent(directives.todo))
const counts = computed(() => todoCounts(directives.todo))

/** The mark a status wears, as the model reads its own list. */
function marker(status: TodoStatus): string {
  return status === 'done' ? '[x]' : status === 'in_progress' ? '[~]' : '[ ]'
}

/** The colour a status wears. */
function markerClass(status: TodoStatus): string {
  return status === 'done' ? 'text-pine' : status === 'in_progress' ? 'text-agent' : 'text-ink-3'
}

/** How an item's own words read: a finished one is struck through. */
function itemClass(status: TodoStatus): string {
  return status === 'done' ? 'text-ink-3 line-through' : status === 'in_progress' ? 'text-ink' : 'text-ink-2'
}

/** The word a status goes by. */
function statusWord(status: TodoStatus): string {
  return t(`chat.directives.status.${status}`)
}
</script>

<template>
  <div v-if="shown" class="card-entry overflow-hidden">
    <div class="flex items-center gap-2 border-b border-line-soft px-2.5 py-1.5">
      <Icon name="list" :size="12" class="flex-none text-tool" />
      <span class="text-micro font-semibold text-ink-2">{{ t('chat.directives.todo') }}</span>
      <span
        class="ml-auto text-micro text-ink-3"
        :title="t('chat.directives.todoCount', { done: counts.done, total: counts.total })"
      >
        {{ counts.done }} / {{ counts.total }}
      </span>
    </div>
    <ul class="max-h-40 overflow-y-auto py-1">
      <li v-for="(item, i) in items" :key="i" class="flex items-start gap-2 px-2.5 py-0.5 text-meta">
        <span class="mt-px flex-none font-mono text-micro" :class="markerClass(item.status)">{{
          marker(item.status)
        }}</span>
        <span class="min-w-0 flex-1" :class="itemClass(item.status)" :title="statusWord(item.status)">{{
          item.content
        }}</span>
      </li>
    </ul>
  </div>
</template>
