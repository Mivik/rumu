// The model's task list: the `session.todo` payload a `todo` tool result
// carries, and the counts the checklist shows. The list itself is the
// server's. The `todo` tool writes it, the `session.directives` push keeps
// it current, so all this does is read what came with a result.

import type { Content, Tagged, TodoList } from './types'
import { TODO_TAG, TODO_VERSION } from './types'

/** The `session.todo` payload, from a tool result. */
export function todoOfData(d: Tagged | null | undefined): TodoList | null {
  return d && d.tag === TODO_TAG && d.v === TODO_VERSION ? (d.data as TodoList) : null
}

/** The `session.todo` payload of a tool result's content, if any. */
export function todoOf(content: Content | null | undefined): TodoList | null {
  return todoOfData(content?.data)
}

/** How many of the items are done, and how many there are. */
export function todoCounts(list: TodoList | null | undefined): { done: number; total: number } {
  const items = list?.items ?? []
  return { done: items.filter((i) => i.status === 'done').length, total: items.length }
}

/** Nothing left to show: no items, or every one of them done. The server
 *  drops such a list, so this only guards what an older session carries. */
export function todoSpent(list: TodoList | null | undefined): boolean {
  const items = list?.items ?? []
  return items.length === 0 || items.every((i) => i.status === 'done')
}
