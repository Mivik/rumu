// What the main line hides above: everything before a point, shown as one
// "N earlier turns" bar at the top. The point is the user's own ("fold
// above" on a message, kept per session in localStorage), else the last
// compaction the session already had when it was opened: the part its
// summary stands for, up to the turn its verbatim tail starts in. A
// compaction written while the session is open folds nothing until the
// next open, so nothing being read goes away. Folding is display only:
// what the model sees does not change. What is folded is not loaded either.

import { computed, shallowRef } from 'vue'
import type { NodeId, SessionId } from '../types'
import { pathNodes } from './derived'
import { state } from './state'
import { compactionOf } from './timeline'

const KEY = 'rumu.folds'
/** Sessions remembered at most, the oldest dropped first. */
const KEEP = 200

function stored(): Record<SessionId, NodeId> {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? '{}') as Record<SessionId, NodeId>
  } catch {
    return {}
  }
}

function store(session: SessionId, node: NodeId | null): void {
  const all = stored()
  delete all[session]
  if (node) all[session] = node
  const keys = Object.keys(all)
  for (const k of keys.slice(0, Math.max(0, keys.length - KEEP))) delete all[k]
  try {
    localStorage.setItem(KEY, JSON.stringify(all))
  } catch {
    // storage full or blocked: the fold lasts until the next open
  }
  manual.value = all
}

const manual = shallowRef(stored())
/** The open session: when it was opened, and whether it was unfolded since. */
const opened = shallowRef<{ session: SessionId | null; at: number; unfolded: boolean }>({
  session: null,
  at: 0,
  unfolded: false,
})

/** A session was opened: its fold starts over. */
export function noteOpened(session: SessionId): void {
  opened.value = { session, at: Date.now(), unfolded: false }
}

/** Fold the main line above message `node`. */
export function foldAbove(node: NodeId): void {
  const session = state.sessionId
  if (!session) return
  store(session, node)
  opened.value = { ...opened.value, unfolded: false }
}

/** Show the main line whole again (until the next open, for a compaction). */
export function unfold(): void {
  const session = state.sessionId
  if (session && manual.value[session]) store(session, null)
  if (!opened.value.unfolded) opened.value = { ...opened.value, unfolded: true }
}

export function forgetFold(session: SessionId): void {
  if (manual.value[session]) store(session, null)
}

/** Where the shown part of the loaded main line starts: -1 when nothing is
 *  folded (0 folds what is not loaded). */
export const foldIndex = computed(() => {
  const session = state.sessionId
  if (!session || opened.value.session !== session || opened.value.unfolded) return -1
  const path = pathNodes.value
  const own = manual.value[session]
  if (own) {
    const i = path.findIndex((n) => n.id === own)
    return i > 0 || (i === 0 && path[0]!.parent) ? i : -1
  }
  for (let c = path.length - 1; c >= 0; c--) {
    const data = compactionOf(path[c]!)
    if (!data) continue
    if (path[c]!.at >= opened.value.at) continue
    let i = data.keep_from ? path.findIndex((n) => n.id === data.keep_from) : c
    // a tail not loaded: all that is loaded before the line is tail
    if (i < 0) i = 0
    // the whole turn the tail starts in
    while (i > 0 && path[i]!.body.type !== 'user') i--
    return i > 0 || path[0]?.parent ? i : -1
  }
  return -1
})

export const folded = computed(() => foldIndex.value >= 0)
