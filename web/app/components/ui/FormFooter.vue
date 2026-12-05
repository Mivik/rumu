<script setup lang="ts">
// The foot of an edit form (an assistant, a project, a workspace, a settings
// entry): Delete on the left as a quiet action, then Discard and the primary
// button. Delete asks in place: the row turns into the question with Cancel
// and the red confirm, and Escape takes the question back.
import { onBeforeUnmount, watch } from 'vue'

import { t } from '../../i18n'
import Icon from './Icon.vue'

const props = defineProps<{
  /** The primary button's label (Save, Create, Add). */
  submitLabel: string
  canSave: boolean
  /** A request is out: the primary button spins, the confirm is disabled. */
  busy?: boolean
  /** Whether Discard shows (a saved entry with changes). */
  discardable?: boolean
  /** Whether Delete shows; the question names `name`. */
  deletable?: boolean
  name?: string
  error?: string
  /** The primary button submits the enclosing form instead of emitting `save`. */
  submit?: boolean
  /** The row's own width, centered (a wide page). */
  innerClass?: string
}>()

const emit = defineEmits<{ save: []; discard: []; delete: [] }>()

/** Whether the delete question is up; the owner closes it when it loads another entry. */
const confirming = defineModel<boolean>('confirming', { default: false })

function onKey(e: KeyboardEvent): void {
  if (e.key !== 'Escape') return
  e.stopPropagation()
  confirming.value = false
}

watch(
  confirming,
  (on) => {
    if (on) window.addEventListener('keydown', onKey, true)
    else window.removeEventListener('keydown', onKey, true)
  },
  { immediate: true },
)
watch(
  () => props.deletable,
  (can) => {
    if (!can) confirming.value = false
  },
)
onBeforeUnmount(() => window.removeEventListener('keydown', onKey, true))
</script>

<template>
  <footer class="flex-none border-t border-line-soft py-3">
    <div class="flex flex-col gap-2 px-4 sm:px-6" :class="innerClass">
      <p v-if="error" class="text-meta text-danger">{{ error }}</p>
      <div v-if="confirming" class="flex items-center gap-3">
        <Icon name="trash" :size="14" class="flex-none text-danger" />
        <p class="min-w-0 flex-1 text-meta font-semibold text-ink">
          {{ t('common.deletePrompt', { name: name ?? '' }) }}
        </p>
        <button type="button" class="btn" @click="confirming = false">
          {{ t('common.cancel') }}
        </button>
        <button type="button" class="btn btn-danger" :disabled="busy" @click="emit('delete')">
          {{ t('common.delete') }}
        </button>
      </div>
      <div v-else class="flex flex-wrap items-center gap-2">
        <button
          v-if="deletable"
          type="button"
          class="-ml-2 flex items-center gap-1.5 rounded-control px-2 py-1.5 text-meta font-semibold text-ink-3 transition-colors duration-150 hover:bg-danger-soft hover:text-danger"
          @click="confirming = true"
        >
          <Icon name="trash" :size="14" />
          {{ t('common.delete') }}
        </button>
        <slot />
        <span class="flex-1" />
        <button v-if="discardable" type="button" class="btn" :disabled="busy" @click="emit('discard')">
          {{ t('common.discard') }}
        </button>
        <button
          :type="submit ? 'submit' : 'button'"
          class="btn btn-primary"
          :disabled="!canSave"
          @click="submit || emit('save')"
        >
          <span
            v-if="busy"
            class="size-3.5 animate-spin rounded-full border-2 border-current border-t-transparent"
          />
          {{ submitLabel }}
        </button>
      </div>
    </div>
  </footer>
</template>
