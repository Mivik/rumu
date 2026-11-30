// The sessions open as tabs above the chat, left to right, remembered in
// this browser. Opening a session opens its tab (right of the one in view);
// only closing the tab takes it off, so a session looked at stays at hand.

import { reactive, watch } from 'vue'
import type { SessionId, SessionInfo } from '../types'

const KEY = 'rumu.tabs'

function load(): SessionId[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(KEY) ?? '[]')
    return Array.isArray(stored) ? stored.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

export const tabs = reactive<{ ids: SessionId[] }>({ ids: load() })

watch(
  () => tabs.ids,
  (ids) => localStorage.setItem(KEY, JSON.stringify(ids)),
  { deep: true },
)

/** Open `id`'s tab, right of `after`'s (at the end when that has none). */
export function addTab(id: SessionId, after: SessionId | null): void {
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
  return tabs.ids[at] ?? tabs.ids[at - 1] ?? null
}

/** Keep only the tabs of sessions that still exist. */
export function pruneTabs(sessions: SessionInfo[]): void {
  const known = new Set(sessions.map((s) => s.id))
  const kept = tabs.ids.filter((id) => known.has(id))
  if (kept.length !== tabs.ids.length) tabs.ids = kept
}
