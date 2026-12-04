<script setup lang="ts">
import type { ITheme, Terminal } from '@xterm/xterm'
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'

const COLS = 120
const INLINE_ROWS = 16
const DEFAULT_FILL_ROWS = 24

const props = defineProps<{
  data: string
  fill?: boolean
}>()

const wrap = ref<HTMLElement | null>(null)
const host = ref<HTMLElement | null>(null)

let term: Terminal | null = null
let written = ''
let currentRows = INLINE_ROWS
let disposed = false
let resizeObserver: ResizeObserver | null = null
let themeObserver: MutationObserver | null = null

function readTheme(): ITheme {
  const style = getComputedStyle(document.documentElement)
  const get = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback
  const bg = get('--surface', '#ffffff')
  const fg = get('--ink', '#2b2622')
  const pine = get('--pine', '#2f5d50')
  const danger = get('--danger', '#be3144')
  const warn = get('--warn', '#a8670f')
  const tool = get('--tool', '#4f6f8f')
  const memory = get('--memory', '#7a5cc7')
  const agent = get('--agent', '#0c7f84')
  const ink2 = get('--ink-2', '#6b625a')
  const ink3 = get('--ink-3', '#8a8076')
  const surface2 = get('--surface-2', '#f5efe7')
  return {
    background: bg,
    foreground: fg,
    cursor: bg,
    cursorAccent: bg,
    selectionBackground: get('--brand-soft', '#fde8e1'),
    black: ink2,
    red: danger,
    green: pine,
    yellow: warn,
    blue: tool,
    magenta: memory,
    cyan: agent,
    white: fg,
    brightBlack: ink3,
    brightRed: danger,
    brightGreen: pine,
    brightYellow: warn,
    brightBlue: tool,
    brightMagenta: memory,
    brightCyan: agent,
    brightWhite: surface2,
  }
}

function measureRows(): number {
  if (!props.fill || !wrap.value) return INLINE_ROWS
  const rowEl = host.value?.querySelector('.xterm-rows > div')
  const cellH = rowEl ? rowEl.getBoundingClientRect().height : 0
  const step = cellH > 4 ? cellH : 16
  const h = wrap.value.clientHeight
  return h > 0 ? Math.max(4, Math.floor(h / step)) : DEFAULT_FILL_ROWS
}

function updateRows(): void {
  if (!term || !props.fill) return
  const nextRows = measureRows()
  if (nextRows !== currentRows) {
    currentRows = nextRows
    term.resize(COLS, nextRows)
  }
}

function syncData(next: string): void {
  if (!term || next === written) return
  if (next.startsWith(written)) {
    const delta = next.slice(written.length)
    if (delta) term.write(delta)
  } else {
    term.reset()
    if (next) term.write(next)
  }
  written = next
}

onMounted(async () => {
  const [{ Terminal }] = await Promise.all([import('@xterm/xterm'), import('@xterm/xterm/css/xterm.css')])
  if (disposed || !host.value) return

  currentRows = props.fill ? DEFAULT_FILL_ROWS : INLINE_ROWS
  term = new Terminal({
    cols: COLS,
    rows: currentRows,
    convertEol: true,
    disableStdin: true,
    cursorBlink: false,
    scrollback: 5000,
    fontFamily: 'JetBrains Mono Variable, ui-monospace, SF Mono, monospace',
    fontSize: 12,
    theme: readTheme(),
  })
  term.open(host.value)
  updateRows()
  syncData(props.data)

  if (props.fill && wrap.value) {
    resizeObserver = new ResizeObserver(() => updateRows())
    resizeObserver.observe(wrap.value)
  }

  themeObserver = new MutationObserver(() => {
    if (term) term.options.theme = readTheme()
  })
  themeObserver.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ['data-theme'],
  })
})

watch(
  () => props.data,
  (next) => syncData(next),
)

onBeforeUnmount(() => {
  disposed = true
  resizeObserver?.disconnect()
  resizeObserver = null
  themeObserver?.disconnect()
  themeObserver = null
  term?.dispose()
  term = null
})
</script>

<template>
  <div ref="wrap" class="term-screen overflow-x-auto bg-surface" :class="fill ? 'min-h-[180px] flex-1' : ''">
    <div ref="host" class="w-fit min-w-full" />
  </div>
</template>

<style scoped>
.term-screen :deep(.xterm) {
  padding: 6px 10px;
}

.term-screen :deep(.xterm-cursor-layer) {
  display: none;
}
</style>
