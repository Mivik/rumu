<script setup lang="ts">
// Find a session, project or assistant (Ctrl/⌘+K, or the sidebar's search):
// before anything is typed, the sessions that need the user and the ones
// opened lately; then the projects and assistants whose name (or project
// description) matches, the sessions whose title, project or assistant does, and below them the
// ones whose messages do (the server's full-text index, a snippet each).
// Picking a message hit opens its session at that message.
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { t } from '../../i18n'
import { rumu } from '../../lib/api'
import { assistantCat } from '../../lib/assistantFace'
import { layout } from '../../lib/layout'
import {
  allSessions,
  compatible,
  machineLabel,
  machines,
  multiMachine,
  namesOf,
  switchMachine,
  type MachineName,
  type MachineSession,
} from '../../lib/machines'
import { isUnseen, openSession, sessionStatus, startSessionIn, state } from '../../lib/store'
import { tabs } from '../../lib/state/tabs'
import { focusTarget, toast } from '../../lib/state/ui'
import type { Assistant, Project } from '../../lib/types'
import Icon from '../ui/Icon.vue'
import Modal from '../ui/Modal.vue'
import SessionDot from '../ui/SessionDot.vue'
import ProjectSeal from '../brand/ProjectSeal.vue'
import AssistantAvatar from '../brand/AssistantAvatar.vue'

interface Hit {
  session: string
  node: string
  snippet: string
}

/** A session (with a message hit: the node to open at, and the text
 *  around the match), or a project or assistant to start a session with. */
type Item =
  | { kind: 'session'; s: MachineSession; hit?: Hit }
  | { kind: 'project'; p: Project; machine: MachineName }
  | { kind: 'assistant'; a: Assistant; machine: MachineName }

const session = (s: MachineSession, hit?: Hit): Item => ({ kind: 'session', s, hit })

function keyOf(item: Item): string {
  return item.kind === 'session'
    ? item.s.id
    : `${item.machine}/${item.kind === 'project' ? item.p.id : item.a.id}`
}

/** Every machine the search reaches: this one, and the others that speak
 *  this page's protocol. */
const reached = computed<MachineName[]>(() => [
  machines.current,
  ...machines.all
    .filter((m) => m.name !== machines.current && m.connected && compatible(m))
    .map((m) => m.name),
])

const query = ref('')
const picked = ref(0)
const input = ref<HTMLInputElement | null>(null)
const found = ref<{ q: string; hits: Hit[]; terms: string[] } | null>(null)

const sessions = computed(() => allSessions(state.sessions).sort((a, b) => b.touched_at - a.touched_at))
const byId = computed(() => new Map(sessions.value.map((s) => [s.id, s])))

function needsYou(s: MachineSession): boolean {
  const status = sessionStatus(s)
  return status === 'waiting' || status === 'failed' || (status === 'idle' && isUnseen(s))
}

function projectOf(s: MachineSession) {
  return s.project ? (namesOf(s.machine).projects.find((p) => p.id === s.project) ?? null) : null
}

function assistantName(s: MachineSession): string {
  return namesOf(s.machine).assistants.find((a) => a.id === s.assistant)?.name ?? ''
}

const sections = computed<{ title: string; items: Item[] }[]>(() => {
  const q = query.value.trim().toLowerCase()
  const others = (s: MachineSession) => s.id !== state.sessionId
  if (!q) {
    const needing = sessions.value.filter((s) => others(s) && needsYou(s)).slice(0, 5)
    const shown = new Set(needing.map((s) => s.id))
    const recent = tabs.recent
      .flatMap((id) => {
        const s = byId.value.get(id)
        return s && others(s) && !shown.has(id) ? [s] : []
      })
      .slice(0, 8)
    return [
      { title: t('chat.sidebar.attention'), items: needing.map((s) => session(s)) },
      { title: t('chat.search.recent'), items: recent.map((s) => session(s)) },
    ].filter((sec) => sec.items.length)
  }
  const has = (...xs: (string | undefined)[]) => xs.some((x) => x?.toLowerCase().includes(q))
  const projects = reached.value
    .flatMap((machine) =>
      namesOf(machine)
        .projects.filter((p) => has(p.name, p.description))
        .map((p): Item => ({ kind: 'project', p, machine })),
    )
    .slice(0, 4)
  const assistants = reached.value
    .flatMap((machine) =>
      namesOf(machine)
        .assistants.filter((a) => has(a.name))
        .map((a): Item => ({ kind: 'assistant', a, machine })),
    )
    .slice(0, 4)
  const named = sessions.value
    .filter((s) =>
      [s.title, projectOf(s)?.name ?? '', assistantName(s)].some((x) => x.toLowerCase().includes(q)),
    )
    .slice(0, 8)
  const shown = new Set(named.map((s) => s.id))
  const hits = found.value?.q === query.value.trim() ? found.value.hits : []
  const said = hits.flatMap((hit) => {
    const s = byId.value.get(hit.session)
    return s && !shown.has(s.id) ? [session(s, hit)] : []
  })
  return [
    { title: t('projects.title'), items: projects },
    { title: t('assistants.title'), items: assistants },
    { title: t('chat.search.sessions'), items: named.map((s) => session(s)) },
    { title: t('chat.search.messages'), items: said },
  ].filter((sec) => sec.items.length)
})

const flat = computed(() => sections.value.flatMap((sec) => sec.items))

/** The match in a title or snippet, in pieces to mark. */
function marked(text: string, words: string[]): { text: string; hit: boolean }[] {
  const terms = words.map((w) => w.toLowerCase()).filter(Boolean)
  if (!terms.length) return [{ text, hit: false }]
  const out: { text: string; hit: boolean }[] = []
  const lower = text.toLowerCase()
  let i = 0
  while (i < text.length) {
    let at = -1
    let len = 0
    for (const w of terms) {
      const j = lower.indexOf(w, i)
      if (j >= 0 && (at < 0 || j < at)) [at, len] = [j, w.length]
    }
    if (at < 0) break
    if (at > i) out.push({ text: text.slice(i, at), hit: false })
    out.push({ text: text.slice(at, at + len), hit: true })
    i = at + len
  }
  if (i < text.length) out.push({ text: text.slice(i), hit: false })
  return out
}

const terms = computed(() => {
  const q = query.value.trim()
  return found.value?.q === q ? found.value.terms : q ? [q] : []
})

let timer: ReturnType<typeof setTimeout> | undefined

watch(query, (q) => {
  picked.value = 0
  clearTimeout(timer)
  const text = q.trim()
  if (!text) return
  timer = setTimeout(async () => {
    try {
      // Each machine indexes its own sessions: ask them all, theirs after ours.
      const all = await Promise.allSettled(
        reached.value.map((m) =>
          rumu.request<{ hits: Hit[]; terms: string[] }>('session.search', { query: text, limit: 12 }, m),
        ),
      )
      const ok = all.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
      const failed = all.find((r): r is PromiseRejectedResult => r.status === 'rejected')
      if (!ok.length && failed) throw failed.reason
      const res = { hits: ok.flatMap((r) => r.hits), terms: [...new Set(ok.flatMap((r) => r.terms))] }
      if (query.value.trim() === text) found.value = { q: text, ...res }
    } catch (err) {
      toast('error', t('errors.searchSessions'), (err as Error).message)
    }
  }, 150)
})

watch(
  () => layout.searchOpen,
  (open) => {
    if (!open) return
    query.value = ''
    found.value = null
    picked.value = 0
    void nextTick(() => input.value?.focus())
  },
)

function close(): void {
  layout.searchOpen = false
}

function pick(item: Item | undefined): void {
  if (!item) return
  close()
  layout.sidebarOpen = false
  if (item.kind !== 'session') {
    // a new session with it, on its machine (as the sidebar's + does)
    void switchMachine(item.machine).then(() =>
      item.kind === 'project' ? startSessionIn(item.p.id) : startSessionIn(null, item.a.id),
    )
    return
  }
  if (item.hit) focusTarget.value = { session: item.s.id, node: item.hit.node }
  void openSession(item.s.id)
}

function onKey(e: KeyboardEvent): void {
  if (e.isComposing) return
  const n = flat.value.length
  if (e.key === 'ArrowDown' && n) {
    e.preventDefault()
    picked.value = (picked.value + 1) % n
  } else if (e.key === 'ArrowUp' && n) {
    e.preventDefault()
    picked.value = (picked.value - 1 + n) % n
  } else if (e.key === 'Enter') {
    e.preventDefault()
    pick(flat.value[picked.value])
  } else if (e.key === 'Escape') {
    e.preventDefault()
    e.stopPropagation()
    close()
  }
}

/** Keep the picked row in view as the arrows move it. */
const list = ref<HTMLElement | null>(null)
watch(picked, (i) =>
  nextTick(() => list.value?.querySelector(`[data-i="${i}"]`)?.scrollIntoView({ block: 'nearest' })),
)

function onGlobalKey(e: KeyboardEvent): void {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    layout.searchOpen = !layout.searchOpen
  }
}

onMounted(() => window.addEventListener('keydown', onGlobalKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onGlobalKey)
  clearTimeout(timer)
})

/** An item's place in the flat list (what the arrows move through). */
function indexOf(item: Item): number {
  return flat.value.indexOf(item)
}
</script>

<template>
  <Modal
    :open="layout.searchOpen"
    :label="t('chat.search.label')"
    :z="56"
    wrapper-class="items-start! px-3 pt-[12vh]"
    panel-class="w-[min(40rem,100%)] max-h-[70vh] rounded-sheet ring-1 ring-line"
    @close="close"
  >
    <div class="flex flex-none items-center gap-2.5 border-b border-line-soft px-4">
      <Icon name="search" :size="16" class="flex-none text-ink-3" />
      <input
        ref="input"
        v-model="query"
        type="text"
        class="min-w-0 flex-1 rounded-none border-0 bg-transparent px-0 py-3.5 text-message text-ink shadow-none outline-none placeholder:text-ink-3"
        :placeholder="t('chat.search.placeholder')"
        autocomplete="off"
        spellcheck="false"
        @keydown="onKey"
      />
    </div>
    <div ref="list" class="min-h-0 flex-1 overflow-y-auto p-1.5">
      <template v-for="sec in sections" :key="sec.title">
        <p class="px-2.5 pt-2 pb-1 text-micro font-bold text-ink-3">{{ sec.title }}</p>
        <button
          v-for="item in sec.items"
          :key="sec.title + keyOf(item)"
          type="button"
          :data-i="indexOf(item)"
          class="flex w-full min-w-0 flex-col gap-0.5 rounded-control px-2.5 py-2 text-left text-secondary"
          :class="indexOf(item) === picked ? 'bg-surface-2 text-ink' : 'text-ink-2'"
          @mousemove="picked = indexOf(item)"
          @click="pick(item)"
        >
          <span v-if="item.kind !== 'session'" class="flex w-full min-w-0 items-center gap-2">
            <ProjectSeal v-if="item.kind === 'project'" :project="item.p" :size="14" class="flex-none" />
            <AssistantAvatar
              v-else
              :id="item.a.id"
              :cat="assistantCat(item.a)"
              :size="14"
              class="flex-none"
            />
            <span class="flex-none truncate">
              <template
                v-for="(part, k) in marked(item.kind === 'project' ? item.p.name : item.a.name, terms)"
                :key="k"
              >
                <mark v-if="part.hit" class="rounded-[3px] bg-brand-soft text-brand-strong">{{
                  part.text
                }}</mark>
                <template v-else>{{ part.text }}</template>
              </template>
            </span>
            <span
              v-if="multiMachine"
              class="order-last inline-flex flex-none items-center gap-1 text-micro text-ink-3"
            >
              <Icon name="machine" :size="11" />{{ machineLabel(item.machine) }}
            </span>
            <span
              v-if="item.kind === 'project' && item.p.description"
              class="min-w-0 flex-1 truncate text-meta text-ink-3"
              >{{ item.p.description }}</span
            >
          </span>
          <span v-else class="flex w-full min-w-0 items-center gap-2">
            <span class="flex size-2 flex-none items-center justify-center">
              <SessionDot :session="item.s" />
            </span>
            <span class="min-w-0 flex-1 truncate">
              <template v-for="(part, k) in marked(item.s.title || t('common.untitled'), terms)" :key="k">
                <mark v-if="part.hit" class="rounded-[3px] bg-brand-soft text-brand-strong">{{
                  part.text
                }}</mark>
                <template v-else>{{ part.text }}</template>
              </template>
            </span>
            <span
              v-if="projectOf(item.s)"
              class="inline-flex max-w-[10rem] flex-none items-center gap-1 text-micro text-ink-3"
            >
              <ProjectSeal :project="projectOf(item.s)!" :size="12" />
              <span class="truncate">{{ projectOf(item.s)!.name }}</span>
            </span>
          </span>
          <span
            v-if="item.kind === 'session' && item.hit?.snippet"
            class="truncate pl-4 text-meta text-ink-3"
          >
            <template v-for="(part, k) in marked(item.hit.snippet, terms)" :key="k">
              <mark v-if="part.hit" class="rounded-[3px] bg-brand-soft text-brand-strong">{{
                part.text
              }}</mark>
              <template v-else>{{ part.text }}</template>
            </template>
          </span>
        </button>
      </template>
      <p v-if="!flat.length" class="py-8 text-center text-meta text-ink-3">
        {{ query.trim() ? t('chat.search.none') : t('chat.search.empty') }}
      </p>
    </div>
  </Modal>
</template>
