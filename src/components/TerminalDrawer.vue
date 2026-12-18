<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import {
  ArrowUpRight,
  ChevronDown,
  ChevronUp,
  Copy,
  Loader2,
  Pause,
  Play,
  Search,
  Square,
  Terminal,
  Trash2,
  Check,
  X,
} from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import type { TaskLogEvent, TerminalTaskTab } from '@/types/ipc'

const props = defineProps<{
  logs: TaskLogEvent[]
  activeTaskLabel: string | null
  running: boolean
  canStop?: boolean
  stopping?: boolean
  tabs?: TerminalTaskTab[]
  activeTabEnvId?: string | null
  jumpTarget?: { projectId: string; environmentId: string } | null
  lastStatus: string | null
  lastExitCode: number | null
}>()

const emit = defineEmits<{
  (e: 'clear'): void
  (e: 'stop'): void
  (e: 'select-tab', envId: string): void
  (e: 'dismiss-tab', envId: string): void
  (e: 'jump-to-env', target: { projectId: string; environmentId: string }): void
}>()

const collapsed = ref(false)
const heightPx = ref(240)
const autoScroll = ref(true)
const searchQuery = ref('')
const copied = ref(false)
const viewportRef = ref<HTMLElement | null>(null)

const filteredLogs = computed(() => {
  const q = searchQuery.value.trim().toLowerCase()
  if (!q) return props.logs
  return props.logs.filter((l) => l.line.toLowerCase().includes(q))
})

watch(
  () => props.logs.length,
  async () => {
    if (!autoScroll.value || collapsed.value) return
    await nextTick()
    if (viewportRef.value) {
      viewportRef.value.scrollTop = viewportRef.value.scrollHeight
    }
  },
)

let activeResizeCleanup: (() => void) | null = null

function startResize(startEvt: MouseEvent) {
  startEvt.preventDefault()
  activeResizeCleanup?.()
  const startY = startEvt.clientY
  const startH = heightPx.value
  const onMove = (e: MouseEvent) => {
    const delta = e.clientY - startY
    heightPx.value = Math.min(540, Math.max(140, startH + delta))
  }
  const cleanup = () => {
    window.removeEventListener('mousemove', onMove)
    window.removeEventListener('mouseup', cleanup)
    if (activeResizeCleanup === cleanup) {
      activeResizeCleanup = null
    }
  }
  activeResizeCleanup = cleanup
  window.addEventListener('mousemove', onMove)
  window.addEventListener('mouseup', cleanup)
}

onUnmounted(() => {
  activeResizeCleanup?.()
})

async function copyAll() {
  const text = filteredLogs.value
    .map((l) => `[${l.timestamp}] [${l.stream}] ${l.line}`)
    .join('\n')
  await navigator.clipboard.writeText(text)
  copied.value = true
  setTimeout(() => {
    copied.value = false
  }, 1500)
}
</script>

<template>
  <section class="flex flex-col overflow-hidden rounded-lg border border-terminal-border bg-terminal-bg text-terminal-fg shadow-2xs">
    <!-- Multi-task Tab Strip (auto-shown when background/unread tasks exist in other environments) -->
    <div
      v-if="tabs && tabs.length > 0"
      class="flex items-center gap-1 overflow-x-auto whitespace-nowrap border-b border-terminal-border bg-slate-950/60 px-2 pt-1.5"
    >
      <div
        v-for="tab in tabs"
        :key="tab.environmentId"
        role="button"
        tabindex="0"
        class="inline-flex items-center gap-1.5 rounded-t border-x border-t px-2.5 py-1 text-[11px] transition-colors cursor-pointer"
        :class="
          tab.environmentId === activeTabEnvId
            ? 'border-slate-700 bg-terminal-bg text-slate-100 font-medium -mb-px'
            : tab.resultState === 'success'
              ? 'border-transparent text-emerald-300 hover:bg-slate-900/60 hover:text-emerald-200'
              : tab.resultState === 'failed'
                ? 'border-transparent text-red-300 hover:bg-slate-900/60 hover:text-red-200'
                : 'border-transparent text-slate-400 hover:bg-slate-900/60 hover:text-slate-200'
        "
        @click="emit('select-tab', tab.environmentId)"
        @keydown.enter.prevent="emit('select-tab', tab.environmentId)"
      >
        <span
          v-if="tab.resultState === 'running'"
          class="h-1.5 w-1.5 rounded-full bg-blue-400 animate-pulse shrink-0"
        />
        <Check
          v-else-if="tab.resultState === 'success'"
          class="h-3 w-3 text-emerald-400 shrink-0"
        />
        <X
          v-else-if="tab.resultState === 'failed'"
          class="h-3 w-3 text-red-400 shrink-0"
        />
        <span
          v-else-if="tab.resultState === 'cancelled'"
          class="h-1.5 w-1.5 rounded-full bg-amber-400 shrink-0"
        />
        <span>{{ tab.label }}</span>
        <button
          v-if="tab.dismissible"
          type="button"
          class="ml-0.5 rounded p-0.5 text-slate-500 hover:bg-slate-800 hover:text-slate-200 cursor-pointer"
          title="关闭此任务提醒标签"
          @click.stop="emit('dismiss-tab', tab.environmentId)"
        >
          <X class="h-2.5 w-2.5" />
        </button>
      </div>
    </div>

    <!-- Header bar -->
    <div class="flex h-9 items-center justify-between gap-2 border-b border-terminal-border px-3">
      <div class="flex min-w-0 items-center gap-2.5">
        <button
          type="button"
          class="flex shrink-0 items-center gap-1.5 text-xs font-medium text-slate-200 hover:text-white cursor-pointer"
          @click="collapsed = !collapsed"
        >
          <ChevronDown v-if="!collapsed" class="h-3.5 w-3.5 text-slate-400" />
          <ChevronUp v-else class="h-3.5 w-3.5 text-slate-400" />
          <Terminal class="h-3.5 w-3.5 text-blue-400" />
          <span>任务终端输出</span>
        </button>

        <span v-if="activeTaskLabel" class="truncate font-mono text-[11px] text-slate-400">
          {{ activeTaskLabel }}
        </span>

        <Badge v-if="running" variant="default" class="shrink-0 bg-blue-500/20 text-blue-300 border-blue-500/30">
          <Loader2 class="h-3 w-3 animate-spin" />
          执行中
        </Badge>
        <Badge
          v-else-if="lastStatus === 'success'"
          variant="success"
          class="shrink-0 bg-emerald-500/15 text-emerald-300 border-emerald-500/30"
        >
          完成 (code {{ lastExitCode ?? 0 }})
        </Badge>
        <Badge
          v-else-if="lastStatus === 'cancelled'"
          variant="warning"
          class="shrink-0 bg-amber-500/20 text-amber-300 border-amber-500/30"
        >
          已停止
        </Badge>
        <Badge
          v-else-if="lastStatus === 'failed'"
          variant="destructive"
          class="shrink-0 bg-red-500/20 text-red-300 border-red-500/30"
        >
          失败 (code {{ lastExitCode ?? 1 }})
        </Badge>
      </div>

      <div class="flex shrink-0 items-center gap-1.5">
        <button
          v-if="jumpTarget"
          type="button"
          class="flex h-6 items-center gap-1 rounded border border-blue-500/40 bg-blue-500/15 px-2 text-[11px] text-blue-200 hover:bg-blue-500/25 cursor-pointer"
          title="切换到此任务对应的项目与环境"
          @click="emit('jump-to-env', jumpTarget)"
        >
          <ArrowUpRight class="h-3 w-3" />
          <span>切到此环境</span>
        </button>

        <button
          v-if="running && canStop"
          type="button"
          :disabled="stopping"
          class="flex h-6 items-center gap-1 rounded border border-red-500/50 bg-red-500/20 px-2 text-[11px] font-medium text-red-200 hover:bg-red-500/30 disabled:opacity-60 cursor-pointer"
          title="停止当前构建并自动清理本次构建产物"
          @click="emit('stop')"
        >
          <Loader2 v-if="stopping" class="h-3 w-3 animate-spin" />
          <Square v-else class="h-3 w-3 fill-current" />
          <span>{{ stopping ? '停止中...' : '停止构建' }}</span>
        </button>
        <div class="relative flex items-center">
          <Search class="pointer-events-none absolute left-2 h-3 w-3 text-slate-500" />
          <input
            v-model="searchQuery"
            type="text"
            placeholder="过滤日志..."
            class="h-6 w-36 rounded border border-slate-700 bg-slate-900/90 pl-6 pr-2 font-mono text-[11px] text-slate-200 placeholder:text-slate-500 focus:border-blue-500 focus:outline-none"
          />
        </div>

        <button
          type="button"
          class="flex h-6 items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 text-[11px] text-slate-300 hover:bg-slate-800 cursor-pointer"
          :title="autoScroll ? '暂停自动滚动' : '恢复自动滚动'"
          @click="autoScroll = !autoScroll"
        >
          <Pause v-if="autoScroll" class="h-3 w-3" />
          <Play v-else class="h-3 w-3" />
          <span>{{ autoScroll ? '自动滚动' : '已暂停' }}</span>
        </button>

        <button
          type="button"
          class="flex h-6 items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 text-[11px] text-slate-300 hover:bg-slate-800 cursor-pointer"
          @click="copyAll"
        >
          <Check v-if="copied" class="h-3 w-3 text-emerald-400" />
          <Copy v-else class="h-3 w-3" />
          <span>{{ copied ? '已复制' : '复制' }}</span>
        </button>

        <button
          type="button"
          class="flex h-6 items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 text-[11px] text-slate-400 hover:bg-slate-800 hover:text-slate-200 cursor-pointer"
          title="清空当前视图日志"
          @click="emit('clear')"
        >
          <Trash2 class="h-3 w-3" />
        </button>
      </div>
    </div>

    <!-- Log Viewport -->
    <div
      v-if="!collapsed"
      ref="viewportRef"
      :style="{ height: `${heightPx}px` }"
      class="overflow-y-auto px-3 py-2 font-mono text-[12px] leading-5"
    >
      <div v-if="filteredLogs.length === 0" class="py-8 text-center text-xs text-slate-500">
        等待构建、部署或回滚日志输出...
      </div>
      <div
        v-for="(entry, idx) in filteredLogs"
        :key="idx"
        class="flex gap-2 whitespace-pre-wrap break-all hover:bg-white/[0.03] px-1 rounded"
        :class="{
          'bg-emerald-500/10': entry.stream === 'success',
        }"
      >
        <span class="shrink-0 select-none text-[10px] text-slate-500">
          {{ entry.timestamp.slice(11, 19) }}
        </span>
        <span
          :class="{
            'text-sky-300': entry.stream === 'system',
            'text-emerald-400 font-medium': entry.stream === 'success',
            'text-amber-300 font-medium': entry.stream === 'warn',
            'text-red-400': entry.stream === 'stderr',
            'text-slate-200': entry.stream === 'stdout',
          }"
        >
          {{ entry.line }}
        </span>
      </div>
    </div>

    <!-- Bottom resize bar -->
    <div
      v-if="!collapsed"
      class="h-1.5 cursor-ns-resize bg-slate-900 hover:bg-primary/70 transition-colors"
      title="向下拖拽调整终端面板高度"
      @mousedown="startResize"
    />
  </section>
</template>
