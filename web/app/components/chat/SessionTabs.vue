<script setup lang="ts">
// The open sessions as tabs along the top edge of the chat's sheet, wide
// screens only (below lg the header keeps the title and the sidebar is a
// drawer). Each tab carries its session's dot and title; the one in view is
// a raised block, like the sidebar's current row, inside a strip with a
// gutter: flush tabs read the tinted one as the sheet's own colour. A middle
// click or × closes a tab, a right click opens its menu,
// and + starts a new session. Alt+1…9 picks a tab, Alt+W closes the one in
// view.
import { computed, onBeforeUnmount, onMounted } from 'vue'
import { t } from '../../i18n'
import {
  closeOtherTabs,
  closeSettledTabs,
  closeTab,
  goHome,
  isUnseen,
  markUnread,
  openSession,
  state,
} from '../../lib/store'
import { layout } from '../../lib/layout'
import { allSessions } from '../../lib/machines'
import { tabs } from '../../lib/state/tabs'
import Icon from '../ui/Icon.vue'
import Popover from '../ui/Popover.vue'
import SessionDot from '../ui/SessionDot.vue'

const sessions = computed(() => allSessions(state.sessions))

/** The tabs whose sessions this page knows (another machine's, once its
 *  list is in). */
const open = computed(() =>
  tabs.ids.flatMap((id) => {
    const s = sessions.value.find((x) => x.id === id)
    return s ? [s] : []
  }),
)

const current = computed(() => (state.page ? null : state.sessionId))

const MENU_ITEM =
  'flex w-full items-center gap-2 rounded-control px-2.5 py-1.5 text-left text-secondary text-ink-2 transition-colors duration-150 hover:bg-surface-2 hover:text-ink focus-visible:bg-surface-2 focus-visible:text-ink'

function onKey(e: KeyboardEvent): void {
  if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || !layout.wide) return
  if (e.code === 'KeyW' && state.sessionId) {
    e.preventDefault()
    closeTab(state.sessionId)
  } else if (/^Digit[1-9]$/.test(e.code)) {
    const s = open.value[Number(e.code.slice(5)) - 1]
    if (!s) return
    e.preventDefault()
    if (s.id !== current.value) void openSession(s.id)
  }
}

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <nav
    v-if="open.length"
    class="flex flex-none items-center gap-0.5 overflow-x-auto border-b border-line-soft px-3 py-1.5 [scrollbar-width:none]"
    :aria-label="t('chat.tabs.label')"
  >
    <div v-for="s in open" :key="s.id" class="flex min-w-24 flex-[0_1_13rem]">
      <Popover :label="t('chat.tabs.menu')" placement="bottom-start" menu role="menu" block>
        <template #trigger="{ toggle }">
          <div
            class="group flex h-7.5 w-full min-w-0 cursor-pointer items-center gap-2 rounded-control border pr-1 pl-2.5 text-meta transition-colors duration-150 select-none"
            :class="
              s.id === current
                ? 'border-line bg-surface-2 font-semibold text-ink shadow-soft'
                : 'border-transparent text-ink-2 hover:bg-surface-2/60 hover:text-ink'
            "
            :title="s.title || t('common.untitled')"
            :aria-current="s.id === current ? 'page' : undefined"
            @click="s.id !== current && openSession(s.id)"
            @auxclick.prevent="$event.button === 1 && closeTab(s.id)"
            @mousedown.middle.prevent
            @contextmenu.prevent="toggle"
          >
            <span class="flex size-2 flex-none items-center justify-center">
              <SessionDot :session="s" />
            </span>
            <span class="min-w-0 flex-1 truncate">{{ s.title || t('common.untitled') }}</span>
            <button
              type="button"
              class="icon-btn size-5 flex-none"
              :class="s.id === current ? '' : 'pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100'"
              :title="t('chat.tabs.close')"
              :aria-label="t('chat.tabs.close')"
              @click.stop="closeTab(s.id)"
            >
              <Icon name="close" :size="11" />
            </button>
          </div>
        </template>
        <template #default="{ close }">
          <button
            v-if="!isUnseen(s)"
            type="button"
            role="menuitem"
            :class="MENU_ITEM"
            @click="(close(), markUnread(s.id))"
          >
            {{ t('chat.tabs.markUnread') }}
          </button>
          <button type="button" role="menuitem" :class="MENU_ITEM" @click="(close(), closeTab(s.id))">
            {{ t('chat.tabs.close') }}
          </button>
          <button type="button" role="menuitem" :class="MENU_ITEM" @click="(close(), closeOtherTabs(s.id))">
            {{ t('chat.tabs.closeOthers') }}
          </button>
          <button
            type="button"
            role="menuitem"
            :class="MENU_ITEM"
            @click="(close(), closeSettledTabs(sessions))"
          >
            {{ t('chat.tabs.closeSettled') }}
          </button>
        </template>
      </Popover>
    </div>
    <button
      type="button"
      class="icon-btn ml-0.5 size-7 flex-none"
      :title="t('chat.sidebar.newSession')"
      :aria-label="t('chat.sidebar.newSession')"
      @click="goHome"
    >
      <Icon name="plus" :size="14" />
    </button>
  </nav>
</template>
