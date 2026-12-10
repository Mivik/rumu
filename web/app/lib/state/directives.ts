// What the open session is set to do: the goal the user gave it (`/goal`),
// the mode it works in (`/plan`), and the task list the model keeps (the
// `todo` tool). The server owns all three: this holds the last word it
// gave and keeps it current from the `session.directives` push.
//
// The goal and the mode belong to the session; the task list belongs to the
// branch that wrote it, so a sub-agent's list never overwrites the main
// line's. The list is read when the session opens and again when the
// branch shown changes; the push keeps it current from then on.

import { reactive, watch } from 'vue'
import { rumu } from '../api'
import { t } from '../../i18n'
import { todoOf, todoSpent } from '../todo'
import type {
  BranchId,
  Directives,
  DirectivesPush,
  Goal,
  Node,
  SessionId,
  SessionMode,
  TodoList,
} from '../types'
import { state } from './state'
import { toast } from './ui'

/** What the open session is set to do. */
export const directives = reactive({
  /** The goal the user set, if any. */
  goal: null as Goal | null,
  /** The mode the session works in. */
  mode: 'normal' as SessionMode,
  /** The task list of the branch shown, if it has one. */
  todo: null as TodoList | null,
  /** The branch the task list belongs to. */
  branch: null as BranchId | null,
})

/** The goal and the mode, as the server has them. The task list is left
 *  alone: only a full read and the push speak for it. */
function applyGoalMode(d: Directives): void {
  directives.goal = d.goal
  directives.mode = d.mode
}

/** Forget what the last session was set to do. */
function clear(): void {
  directives.goal = null
  directives.mode = 'normal'
  directives.todo = null
  directives.branch = null
}

/** The mode that is not this one. */
export function otherMode(mode: SessionMode): SessionMode {
  return mode === 'plan' ? 'normal' : 'plan'
}

/** The latest read; a slower earlier one is dropped, not applied. */
let seq = 0
/** Bumped by every push that brought a list: a read that started before the
 *  last one is older than it, and does not overwrite what it brought. */
let todoRev = 0

/**
 * The session's directives: the goal, the mode, and the task list of the
 * branch asked about (the session's own line when no branch is named).
 */
export async function loadDirectives(session: SessionId, branch?: BranchId | null): Promise<void> {
  const mine = ++seq
  const rev = todoRev
  // The branch is known before the answer is: a push that lands while the
  // read is on its way must find the list it belongs to.
  if (branch && branch !== directives.branch) {
    directives.branch = branch
    directives.todo = null
  }
  try {
    const d = await rumu.request<Directives>('session.directives', {
      session,
      branch: branch ?? undefined,
    })
    if (mine !== seq || state.sessionId !== session) return
    applyGoalMode(d)
    if (todoRev === rev) directives.todo = d.todo
  } catch (err) {
    if (mine !== seq) return
    toast('error', t('errors.loadingDirectives'), (err as Error).message)
  }
}

/** Set the session's goal (`null` clears it); true when the server took it. */
export async function setGoal(goal: string | null): Promise<boolean> {
  const session = state.sessionId
  if (!session) return false
  try {
    const d = await rumu.request<Directives>('session.set_goal', { session, goal })
    applyGoalMode(d)
    return true
  } catch (err) {
    toast('error', t('errors.settingGoal'), (err as Error).message)
    return false
  }
}

/** Set the session's mode; true when the server took it. */
export async function setMode(mode: SessionMode): Promise<boolean> {
  const session = state.sessionId
  if (!session) return false
  try {
    const d = await rumu.request<Directives>('session.set_mode', { session, mode })
    applyGoalMode(d)
    return true
  } catch (err) {
    toast('error', t('errors.settingMode'), (err as Error).message)
    return false
  }
}

/** Work in the other mode. */
export function toggleMode(): Promise<boolean> {
  return setMode(otherMode(directives.mode))
}

/** The server's word on what the session is set to do: the goal and the
 *  mode are the session's, the task list the branch's. A push for another
 *  branch says nothing about the one shown. */
function onDirectives(p: DirectivesPush): void {
  if (p.session !== state.sessionId) return
  directives.goal = p.goal
  directives.mode = p.mode
  // A push without a branch speaks for the session as a whole (the goal or
  // the mode changed) and carries no list of its own.
  if (p.branch === null) {
    if (p.todo) {
      directives.todo = p.todo
      todoRev++
    }
    return
  }
  if (p.branch !== directives.branch) return
  directives.todo = p.todo
  todoRev++
}

/** Subscribe to the directives push. */
export function watchDirectives(): () => void {
  return rumu.onPush('session.directives', (p) => onDirectives(p as unknown as DirectivesPush))
}

/**
 * A `todo` tool result carries the list it wrote: the checklist follows it
 * until the server's own word (the push) says otherwise.
 */
export function applyTodoResult(branch: BranchId, node: Node): void {
  if (node.body.type !== 'tool_result') return
  const list = todoOf(node.body.content)
  if (!list) return
  if (directives.branch && branch !== directives.branch) return
  // A list with nothing left in it clears the checklist: the server drops it,
  // and a spent one (an older session's, say) must not stand there either.
  directives.todo = todoSpent(list) ? null : list
  todoRev++
}

// The session's directives are read when it opens, and again when the
// branch shown changes (the task list belongs to that branch).
watch(
  () => [state.sessionId, state.mainBranch] as const,
  ([session, branch]) => {
    if (!session || !branch) {
      clear()
      return
    }
    void loadDirectives(session, branch)
  },
)
