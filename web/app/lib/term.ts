import { TERM_PROGRESS_TAG, TERM_PROGRESS_VERSION, type Tagged, type TermProgress } from './types'

const MAX_ESC_BYTES = 4 * 1024
const MAX_LINE_BYTES = 64 * 1024

type EscState = 'ground' | 'esc' | 'escCharset' | 'csi' | 'osc' | 'oscEsc'

/**
 * Strip ANSI/VT escape sequences and collapse `\r` line overwrites and `\x08`
 * backspaces into plain text, matching `rumu_core::TermCleaner`.
 */
export function plainTerm(text: string): string {
  if (!text) return ''
  let state = 'ground' as EscState
  let escLen = 0
  let line: string[] = []
  let pendingCr = false
  const out: string[] = []

  const flushLine = () => {
    out.push(line.join(''), '\n')
    line = []
  }

  const flushPendingCr = () => {
    if (pendingCr) {
      line = []
      pendingCr = false
    }
  }

  const pushChar = (ch: string) => {
    line.push(ch)
    if (line.length > MAX_LINE_BYTES) {
      flushLine()
    }
  }

  const stepEsc = (ch: string) => {
    escLen = 0
    if (ch === '[') state = 'csi'
    else if (ch === ']') state = 'osc'
    else if (ch === '(' || ch === ')' || ch === '#') state = 'escCharset'
    else state = 'ground'
  }

  for (const ch of text) {
    switch (state) {
      case 'ground': {
        if (ch === '\r') {
          flushPendingCr()
          pendingCr = true
        } else if (ch === '\n') {
          pendingCr = false
          flushLine()
        } else if (ch === '\x1b') {
          flushPendingCr()
          state = 'esc'
          escLen = 0
        } else if (ch === '\x08') {
          flushPendingCr()
          line.pop()
        } else if (ch === '\t') {
          flushPendingCr()
          pushChar('\t')
        } else {
          const code = ch.codePointAt(0) ?? 0
          flushPendingCr()
          if (code >= 0x20 && code !== 0x7f) {
            pushChar(ch)
          }
        }
        break
      }
      case 'esc':
        stepEsc(ch)
        break
      case 'escCharset':
        state = 'ground'
        break
      case 'csi': {
        const code = ch.codePointAt(0) ?? 0
        if (code >= 0x40 && code <= 0x7e) {
          if (ch === 'K') line = []
          state = 'ground'
          escLen = 0
        } else {
          escLen += ch.length
          if (escLen > MAX_ESC_BYTES) {
            state = 'ground'
            escLen = 0
          }
        }
        break
      }
      case 'osc':
        if (ch === '\x07') {
          state = 'ground'
          escLen = 0
        } else if (ch === '\x1b') {
          state = 'oscEsc'
        } else {
          escLen += ch.length
          if (escLen > MAX_ESC_BYTES) {
            state = 'ground'
            escLen = 0
          }
        }
        break
      case 'oscEsc':
        if (ch === '\\' || ch === '\x07') {
          state = 'ground'
          escLen = 0
        } else {
          stepEsc(ch)
        }
        break
    }
  }

  if (line.length > 0) {
    out.push(line.join(''))
  }
  return out.join('')
}

/** Decode a `term.progress` v1 payload, returning `null` when absent or `none`. */
export function termProgressOf(d: Tagged | null | undefined): TermProgress | null {
  if (!d || d.tag !== TERM_PROGRESS_TAG || d.v !== TERM_PROGRESS_VERSION) return null
  const raw = d.data as Partial<TermProgress> | null | undefined
  if (!raw || typeof raw !== 'object') return null
  const state = raw.state
  if (state !== 'normal' && state !== 'error' && state !== 'indeterminate' && state !== 'warning') {
    return null
  }
  const percent =
    typeof raw.percent === 'number' && Number.isFinite(raw.percent)
      ? Math.min(100, Math.max(0, Math.round(raw.percent)))
      : undefined
  return percent === undefined ? { state } : { state, percent }
}
