<script setup lang="ts">
// The session's working mode, as a badge above the composer: it says
// "plan" while the agent works out a plan and changes nothing until the
// mode is left. Quiet enough to sit there, clear enough to be read before
// the next message goes out.
import { computed } from 'vue'
import { t } from '../../i18n'
import { directives } from '../../lib/store'
import Icon from '../ui/Icon.vue'

const planning = computed(() => directives.mode === 'plan')
</script>

<template>
  <span
    v-if="planning"
    class="inline-flex flex-none items-center gap-1.5 rounded-full border border-agent/30 bg-agent-soft px-2 py-0.5 text-micro font-semibold text-agent"
    :title="t('chat.directives.planTitle')"
  >
    <Icon name="note" :size="12" />
    {{ t('chat.directives.plan') }}
  </span>
</template>
