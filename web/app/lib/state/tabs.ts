// The sessions open as tabs above the chat, left to right, and the ones
// opened lately, newest first (search lists them before anything is typed);
// both remembered in this browser. Opening a session opens its tab (right of
// the one in view); only closing the tab takes it off, so a session looked
// at stays at hand.

import { reactive, watch } from 'vue'
import type { SessionView, StatsRange } from '../router'
import type { Artifact, BranchId, NodeId, SessionId, SessionInfo, TaskId } from '../types'
import { rememberPlace } from './scrollPlace'

/** What a tab shows when it is left, so going back shows it again: the view
 *  and the panel beside the chat. (Where its conversation was read is the
 *  scroll place, kept per session.) */
export interface TabState {
  view: SessionView
  statsRange: StatsRange | null
  viewAgent: BranchId | null
  artifact: NodeId | Artifact | null
  agentView: BranchId | null
  taskDetail: TaskId | null
  panelBack: BranchId | null
}

/** The open tabs' states, for this page's life. */
export const tabStates: Record<SessionId, TabState> = {}

const KEY = 'rumu.tabs'
const RECENT_KEY = 'rumu.recent'

/** How many lately opened sessions are remembered. */
const RECENT = 20

function load(key: string): SessionId[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(key) ?? '[]')
    return Array.isArray(stored) ? stored.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

export const tabs = reactive<{ ids: SessionId[]; recent: SessionId[] }>({
  ids: load(KEY),
  recent: load(RECENT_KEY),
})

watch(
  () => tabs.ids,
  (ids) => localStorage.setItem(KEY, JSON.stringify(ids)),
  { deep: true },
)
watch(
  () => tabs.recent,
  (ids) => localStorage.setItem(RECENT_KEY, JSON.stringify(ids)),
  { deep: true },
)

/** Open `id`'s tab, right of `after`'s (at the end when that has none),
 *  and put it first among the lately opened. */
export function addTab(id: SessionId, after: SessionId | null): void {
  tabs.recent = [id, ...tabs.recent.filter((x) => x !== id)].slice(0, RECENT)
  if (tabs.ids.includes(id)) return
  const at = after ? tabs.ids.indexOf(after) : -1
  tabs.ids.splice(at < 0 ? tabs.ids.length : at + 1, 0, id)
}

/** Take `id`'s tab off; the tab now in its place (else the one before it),
 *  for a closed tab that was in view. */
export function dropTab(id: SessionId): SessionId | null {
  const at = tabs.ids.indexOf(id)
  if (at < 0) return null
  tabs.ids.splice(at, 1)
  delete tabStates[id]
  rememberPlace(id, null)
  return tabs.ids[at] ?? tabs.ids[at - 1] ?? null
}

/** Keep only the tabs (and lately opened) of sessions that still exist. */
export function pruneTabs(sessions: SessionInfo[]): void {
  const known = new Set(sessions.map((s) => s.id))
  const kept = tabs.ids.filter((id) => known.has(id))
  if (kept.length !== tabs.ids.length) tabs.ids = kept
  const recent = tabs.recent.filter((id) => known.has(id))
  if (recent.length !== tabs.recent.length) tabs.recent = recent
}
