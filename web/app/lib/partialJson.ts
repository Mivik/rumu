// Best-effort parse of JSON cut off mid-way: a tool call's arguments while
// the model is still writing them. Strings, arrays and objects left open are
// closed where the text stops; a key with no value yet, a dangling comma or
// a half-written literal is dropped.

import type { JsonValue } from './generated/serde_json/JsonValue'

/** The value `text` starts, as far as it goes; `undefined` when nothing
 *  usable has arrived yet. */
export function partialJson(text: string): JsonValue | undefined {
  try {
    return JSON.parse(text) as JsonValue
  } catch {
    // unfinished: close it below
  }
  const closers: string[] = []
  let inString = false
  let escaped = false
  for (const ch of text) {
    if (inString) {
      if (escaped) escaped = false
      else if (ch === '\\') escaped = true
      else if (ch === '"') inString = false
      continue
    }
    if (ch === '"') inString = true
    else if (ch === '{') closers.push('}')
    else if (ch === '[') closers.push(']')
    else if (ch === '}' || ch === ']') closers.pop()
  }
  let head = text
  if (inString) {
    // a cut escape (`\`, `\u00`) would not parse: drop it
    head = head.replace(/\\(u[0-9a-fA-F]{0,3})?$/, '') + '"'
  }
  head = head.trimEnd()
  const tail = closers.reverse().join('')
  // Each try drops a bit more of the end: a half literal or number, then a
  // dangling colon or comma, then a key with no value yet.
  const steps: [RegExp, string][] = [
    [/(?:-|\d+\.|[\d.]+[eE][-+]?|\b(?:t|tr|tru|f|fa|fal|fals|n|nu|nul))$/, ''],
    [/\s*[,:]\s*$/, ''],
    [/,?\s*"(?:[^"\\]|\\.)*"$/, ''],
  ]
  let t = head
  for (let i = 0; ; i++) {
    try {
      return JSON.parse(t + tail) as JsonValue
    } catch {
      const step = steps[i]
      if (!step) return undefined
      t = t.replace(step[0], step[1]).trimEnd()
    }
  }
}
