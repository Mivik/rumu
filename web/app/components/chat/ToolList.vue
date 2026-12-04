<script setup lang="ts">
// One step's tool calls, inside an opened activity run: one outlined box,
// one terse log line per call, hairlines between:
//   [status icon] name · short target · short result · [card chip/status]
// Rows stay abbreviated — a basename, a clipped first line, a count; the
// full call/result lives in the row's tooltip and its own expansion
// (args/output). "ok" rows carry no status word (the icon suffices), errors
// keep theirs, and a call a hook blocked gets a small rubber stamp (stamped
// on, when it happens live) and starts expanded. An `agent` row carries an
// "open sub-agent" chip (a background one: its task chip); the AgentCard
// below the run is where a sub-agent shows.
import { computed } from 'vue'
import { t } from '../../i18n'
import type { ToolRowInfo } from '../../lib/store'
import { clipLive, openAgentView, state, taskOutput, useTaskWatch } from '../../lib/store'
import { plainTerm } from '../../lib/term'
import type { Attachment } from '../../lib/types'
import type { ToolRowView } from '../../lib/toolrows'
import {
  argsOf,
  bashExtraArgs,
  isRowOpen,
  outputJson,
  resultRenderer,
  toggleRow,
  toolRowTitle,
  toolRowView,
} from '../../lib/toolrows'
import { taskStatusWord } from '../../lib/tasks'
import { shortId } from '../../lib/util'
import { toolIcon } from '../../lib/toolIcon'
import { vEnter } from '../../lib/motion'
import { blobUrl, kindOf } from '../../lib/attachments'
import Icon from '../ui/Icon.vue'
import Chip from '../ui/Chip.vue'
import CardChip from './CardChip.vue'
import CodeCalls from './CodeCalls.vue'
import TaskChip from './TaskChip.vue'
import BashView from './BashView.vue'
import FileDiff from './FileDiff.vue'
import FileView from './FileView.vue'
import ImageThumb from './ImageThumb.vue'
import DocumentChip from './DocumentChip.vue'
import JsonTree from './JsonTree.vue'
import PluginView from '../plugins/PluginView.vue'
import { useWorkView } from '../../lib/state/appearance'

const props = defineProps<{ rows: ToolRowInfo[] }>()
const work = useWorkView()

const views = computed<ToolRowView[]>(() => props.rows.map(toolRowView))

// An opened row of a running task shows its live output.
useTaskWatch(() =>
  views.value.flatMap((v) =>
    v.taskId && v.taskStatus === 'running' && isRowOpen(v, work.value) ? [v.taskId] : [],
  ),
)

/** Rows already there when the box opened reveal with it; later ones slide in. */
const revealed = new Set(props.rows.map((r) => r.result.id))

/** A string arg of the call: a `code` script, a `bash` command. */
function callArg(v: ToolRowView, key: string): string {
  const raw = argsOf(v.row.call)?.[key]
  return typeof raw === 'string' ? raw.trim() : ''
}

/** An open bash row: the whole command and the exit code are in its body,
 * so the line keeps only its intent. */
function isShellOpen(v: ToolRowView): boolean {
  return v.name === 'bash' && isRowOpen(v, work.value)
}

/** A bash row's label: `$` when the clipped command follows it, the tool
 * name otherwise. */
function nameLabel(v: ToolRowView): string {
  return v.name === 'bash' && !isShellOpen(v) && !v.description ? '$' : v.name
}

/** A result's images: the ones a thumbnail fits. */
function imagesOf(v: ToolRowView): Attachment[] {
  return v.attachments.filter((a) => kindOf(a) === 'image')
}

/** A result's documents: the ones a chip names. */
function documentsOf(v: ToolRowView): Attachment[] {
  return v.attachments.filter((a) => kindOf(a) === 'document')
}

/** The dedicated body an expanded row gets: a successful write/edit its
 * diff, a text read the file, any bash its terminal. Everything else (and
 * a failed file call) keeps the args/output view. */
function bodyOf(v: ToolRowView): 'diff' | 'file' | 'bash' | null {
  if (!v.row.call) return null
  if (v.name === 'bash') return 'bash'
  if (v.status !== 'ok') return null
  if (v.name === 'write' || v.name === 'edit' || v.name === 'delete') return 'diff'
  if (v.name === 'read' && !v.attachments.length) return 'file'
  return null
}

/** A background bash shows its task: live output while it runs, the final
 * result (with its exit code) once done. The row's own result is only the
 * "started task" line — all that is left after a reload drops the task. */
function bashOf(v: ToolRowView): {
  output: string
  failed: boolean
  running: boolean
  terminal?: boolean
  command: string
  args: [string, unknown][]
} {
  const own = { command: callArg(v, 'command'), args: bashExtraArgs(argsOf(v.row.call)) }
  const task = v.taskId ? state.tasks[v.taskId] : undefined
  if (!task) return { ...own, output: v.output, failed: v.status !== 'ok', running: false }
  const live = taskOutput(task.id)
  const running = task.status === 'running'
  return {
    ...own,
    output: running ? live : (task.result?.text ?? live),
    failed: task.is_error,
    running,
    terminal: running,
  }
}

/** What a plugin's result renderer gets: the payload, its version and the
 *  text the model saw. */
function pluginProps(v: ToolRowView): Record<string, unknown> {
  const body = v.row.result.body
  const data = body.type === 'tool_result' ? body.content.data : null
  return { data: data?.data, v: data?.v, text: v.output }
}

/** Status color of a row's icon and name: failures danger, else tool. */
function statusClass(v: ToolRowView): string {
  return v.status === 'ok' ? 'text-tool' : 'text-danger'
}
</script>

<template>
  <div class="flex flex-col divide-y divide-line-soft overflow-hidden rounded-control border border-line">
    <div
      v-for="v in views"
      :key="v.row.result.id"
      v-enter="revealed.has(v.row.result.id) ? false : 'enter-slide'"
      :data-path-node="v.row.result.id"
      class="flex flex-col"
      :class="{ 'bg-danger-soft/40': v.status !== 'ok' }"
    >
      <button
        class="flex w-full min-w-0 items-center gap-2 px-2.5 py-1 text-left transition-colors"
        :class="isRowOpen(v, work) ? 'bg-surface-2' : 'hover:bg-surface-2/70'"
        :title="toolRowTitle(v)"
        :aria-expanded="isRowOpen(v, work)"
        @click="toggleRow(v, work)"
      >
        <Icon
          :name="v.status === 'ok' ? toolIcon(v.name) : v.status === 'blocked' ? 'blocked' : 'error'"
          :size="12"
          :class="statusClass(v)"
        />
        <span
          class="max-w-[40%] flex-none truncate font-mono text-meta font-medium"
          :class="statusClass(v)"
          >{{ nameLabel(v) }}</span
        >
        <span v-if="v.description" class="min-w-0 truncate text-meta text-ink-2">{{ v.description }}</span>
        <CardChip
          v-else-if="v.toolCardId && v.status === 'ok'"
          class="text-meta"
          :id="v.toolCardId"
          :use-ref="v.cardUseRef ?? undefined"
        />
        <span
          v-else-if="v.callText && !isShellOpen(v)"
          class="min-w-0 truncate font-mono text-meta text-ink-2"
          >{{ v.callText }}</span
        >
        <span v-if="v.diff" class="max-w-[40%] flex-none truncate text-micro text-ink-3">
          ·
          <span v-if="v.diff.added || !v.diff.removed" class="font-medium text-pine"
            >+{{ v.diff.added }}</span
          >
          <span v-if="v.diff.removed" class="font-medium text-danger">−{{ v.diff.removed }}</span>
        </span>
        <span
          v-else-if="v.resultText && !isShellOpen(v)"
          class="max-w-[40%] flex-none truncate text-micro text-ink-3"
        >
          · {{ v.resultText }}
        </span>
        <span class="ml-auto flex flex-none items-center gap-2">
          <Chip
            v-if="v.agentChild && !v.taskId"
            icon="agent"
            tone="agent"
            clickable
            :title="t('tools.row.subAgentTitle', { id: shortId(v.agentChild.id) })"
            @click.stop="openAgentView(v.agentChild.id)"
          >
            {{ t('tools.row.openSubAgent') }}
          </Chip>
          <TaskChip v-if="v.taskId" :id="v.taskId" />
          <span
            v-if="v.status === 'blocked'"
            v-enter="'enter-stamp'"
            class="rotate-[-4deg] rounded-xs border-[1.5px] border-danger/60 px-1.5 text-micro font-bold tracking-wide text-danger"
            :title="v.statusLabel"
            >{{ v.statusLabel }}</span
          >
          <span
            v-else-if="v.status === 'error'"
            class="text-micro font-semibold text-danger"
            :title="v.statusLabel"
            >{{ v.statusLabel }}</span
          >
          <Icon
            name="chevron"
            :size="12"
            class="transition-transform duration-100"
            :class="isRowOpen(v, work) ? 'rotate-90 text-ink-2' : 'text-ink-3/70'"
          />
        </span>
      </button>

      <!-- dedicated bodies fill the expanded row edge to edge -->
      <FileDiff
        v-if="isRowOpen(v, work) && bodyOf(v) === 'diff'"
        class="reveal"
        :patch="v.patch"
        :path="v.toolCardId ? 'card.md' : v.callFull"
        :args="argsOf(v.row.call)"
      />
      <FileView
        v-else-if="isRowOpen(v, work) && bodyOf(v) === 'file'"
        class="reveal"
        :text="v.output"
        :path="v.toolCardId ? 'card.md' : v.callFull"
        :args="argsOf(v.row.call)"
      />
      <BashView v-else-if="isRowOpen(v, work) && bodyOf(v) === 'bash'" class="reveal" v-bind="bashOf(v)" />
      <div v-else-if="isRowOpen(v, work)" class="reveal flex flex-col gap-2 pt-1 pr-2.5 pb-2.5 pl-[30px]">
        <div v-if="v.row.call && v.name === 'code'">
          <div class="mb-1 text-micro font-semibold text-ink-3">{{ t('tools.detail.script') }}</div>
          <pre class="code">{{ callArg(v, 'code') }}</pre>
        </div>
        <div v-else-if="v.row.call">
          <div class="mb-1 text-micro font-semibold text-ink-3">{{ t('tools.detail.args') }}</div>
          <div class="code whitespace-normal"><JsonTree :value="v.args" bare /></div>
        </div>
        <PluginView
          v-if="resultRenderer(v)"
          :plugin="resultRenderer(v)!.plugin"
          :is="resultRenderer(v)!.component"
          :props="pluginProps(v)"
          :title="v.output"
        />
        <div v-else>
          <div class="mb-1 text-micro font-semibold text-ink-3">
            {{ v.status === 'ok' ? t('tools.detail.output') : t('tools.detail.outputError') }}
          </div>
          <div v-if="outputJson(v)" class="code whitespace-normal">
            <JsonTree :value="outputJson(v)" bare />
          </div>
          <pre v-else class="code" :class="{ 'border-danger/40 text-danger': v.status !== 'ok' }">{{
            v.output || t('common.empty')
          }}</pre>
        </div>
        <div v-if="imagesOf(v).length">
          <div class="mb-1 text-micro font-semibold text-ink-3">{{ t('tools.detail.images') }}</div>
          <div class="flex flex-wrap items-start gap-2">
            <ImageThumb
              v-for="(a, i) in imagesOf(v)"
              :key="`${a.hash}:${i}`"
              :attachment="a"
              :max-h="160"
              :max-w="240"
              :tile="imagesOf(v).length > 1"
            />
          </div>
        </div>
        <div v-if="documentsOf(v).length">
          <div class="mb-1 text-micro font-semibold text-ink-3">{{ t('tools.detail.documents') }}</div>
          <div class="flex flex-wrap items-start gap-2">
            <DocumentChip
              v-for="(a, i) in documentsOf(v)"
              :key="`${a.hash}:${i}`"
              :name="a.name ?? t('chat.document.untitled')"
              :size="a.size"
              :href="blobUrl(a.hash)"
            />
          </div>
        </div>
        <div v-if="v.taskId && (v.taskStatus === 'running' || taskOutput(v.taskId))">
          <div class="mb-1 flex items-center gap-2 text-micro font-semibold text-ink-3">
            {{ t('tools.detail.liveOutput') }}
            <span v-if="v.taskStatus === 'running'" class="flex items-center gap-1 text-pine">
              <Icon name="running" :size="12" />{{ taskStatusWord('running') }}
            </span>
          </div>
          <pre class="code">{{ clipLive(plainTerm(taskOutput(v.taskId))).text || t('common.noOutput') }}</pre>
        </div>
        <CodeCalls v-if="v.name === 'code' && v.row.call" :invokes="v.row.invokes" />
      </div>
    </div>
  </div>
</template>
