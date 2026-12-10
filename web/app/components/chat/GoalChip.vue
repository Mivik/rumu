<script setup lang="ts">
// The session's goal: one line above the composer, saying what the user
// set the session to achieve. Clicking it opens a small writing to change
// it; the cross beside it takes it away. `/goal` in the composer says the
// same thing.
import { nextTick, ref, watch } from 'vue'
import { t } from '../../i18n'
import { directives, setGoal } from '../../lib/store'
import Icon from '../ui/Icon.vue'

/** The text being written, while the chip is open. */
const draft = ref('')
/** Whether the writing is open. */
const editing = ref(false)
const inputEl = ref<HTMLInputElement>()

watch(editing, async (open) => {
  if (!open) return
  draft.value = directives.goal?.text ?? ''
  await nextTick()
  inputEl.value?.focus()
  inputEl.value?.select()
})

/** Open the writing, with what is there to begin with. */
function open(): void {
  editing.value = true
}

/** Leave the writing as it was. */
function cancel(): void {
  editing.value = false
}

/** Keep what was written; an empty writing takes the goal away. */
async function save(): Promise<void> {
  if (!editing.value) return
  const text = draft.value.trim()
  editing.value = false
  if (!text) {
    if (directives.goal) await setGoal(null)
    return
  }
  if (text === directives.goal?.text) return
  await setGoal(text)
}

/** Take the goal away. */
async function clear(): Promise<void> {
  editing.value = false
  await setGoal(null)
}
</script>

<template>
  <div v-if="directives.goal || editing" class="flex min-w-0 flex-1 items-center gap-1.5">
    <Icon name="pin" :size="12" class="flex-none text-brand" />
    <span class="flex-none text-micro font-semibold text-ink-3">{{ t('chat.directives.goal') }}</span>
    <input
      v-if="editing"
      ref="inputEl"
      v-model="draft"
      type="text"
      class="min-w-0 flex-1 px-1.5 py-0.5 text-meta"
      :placeholder="t('chat.directives.goalPlaceholder')"
      @keydown.enter.prevent="save"
      @keydown.esc.prevent="cancel"
      @blur="save"
    />
    <template v-else>
      <button
        type="button"
        class="min-w-0 flex-1 truncate text-left text-meta text-ink-2 transition-colors hover:text-ink"
        :title="t('chat.directives.goalTitle')"
        @click="open"
      >
        {{ directives.goal?.text }}
      </button>
      <button
        type="button"
        class="icon-btn size-5 flex-none"
        :title="t('chat.directives.clearGoal')"
        :aria-label="t('chat.directives.clearGoal')"
        @click="clear"
      >
        <Icon name="close" :size="12" />
      </button>
    </template>
  </div>
</template>
