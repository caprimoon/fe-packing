<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import {
  Check,
  Copy,
  ExternalLink,
  Layers,
  Loader2,
  Pause,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCw,
  Search,
  Terminal,
  Trash2,
} from 'lucide-vue-next'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Badge from '@/components/ui/Badge.vue'
import Dialog from '@/components/ui/Dialog.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import { api } from '@/lib/api'
import { isUnboundRepoPath } from '@/lib/utils'
import type {
  DevGroup,
  DevGroupItem,
  DevLogLine,
  DevProjectSummary,
  DevServerStatus,
  ProjectRecord,
} from '@/types/ipc'

const props = defineProps<{
  projects: ProjectRecord[]
  selectedProjectId: string | null
  devSummaries: Record<string, DevProjectSummary>
  devLogs: Record<string, DevLogLine[]>
  devGroups: DevGroup[]
  refreshing: boolean
}>()

const emit = defineEmits<{
  (e: 'select-project', projectId: string): void
  (e: 'refresh'): void
  (e: 'start', projectId: string, scriptName: string): void
  (e: 'stop', projectId: string): void
  (e: 'restart', projectId: string, scriptName: string): void
  (e: 'stop-all'): void
  (e: 'clear-logs', projectId: string): void
  (e: 'ensure-logs-loaded', projectId: string): void
  (e: 'start-group', groupId: string): void
  (e: 'stop-group', groupId: string): void
  (e: 'save-group', group: DevGroup): void
  (e: 'delete-group', groupId: string, stopRunning: boolean): void
}>()

const selectedScripts = ref<Record<string, string>>({})
const activeLogProjectId = ref<string | null>(null)
const logSearch = ref('')
const autoScroll = ref(true)
const copiedLogs = ref(false)
const copiedUrlKey = ref<string | null>(null)
const logViewportRef = ref<HTMLElement | null>(null)

// Group editor & delete confirm dialogs
const groupDialogOpen = ref(false)
const editingGroupId = ref('')
const groupNameInput = ref('')
const groupSelectedProjectIds = ref<string[]>([])
const groupScriptOverrides = ref<Record<string, string>>({})
const groupError = ref<string | null>(null)

const deleteGroupDialogOpen = ref(false)
const deletingGroup = ref<DevGroup | null>(null)
const deleteGroupStopRunning = ref(true)

watch(
  () => props.devSummaries,
  (map) => {
    const next = { ...selectedScripts.value }
    for (const [pid, summary] of Object.entries(map)) {
      if (!next[pid]) {
        const preferred =
          summary.status.status === 'running' || summary.status.status === 'starting'
            ? summary.status.script_name
            : summary.default_script || summary.scripts[0]?.script_name || ''
        if (preferred) {
          next[pid] = preferred
        }
      } else if (
        summary.scripts.length > 0 &&
        !summary.scripts.some((s) => s.script_name === next[pid])
      ) {
        next[pid] = summary.default_script || summary.scripts[0].script_name
      }
    }
    selectedScripts.value = next
  },
  { immediate: true, deep: true },
)

watch(
  () => props.selectedProjectId,
  (pid) => {
    if (pid) {
      activeLogProjectId.value = pid
      emit('ensure-logs-loaded', pid)
    }
  },
  { immediate: true },
)

const orderedProjects = computed(() => {
  return [...props.projects].sort((a, b) => {
    const sa = isActiveStatus(getStatus(a.id)?.status) ? 0 : 1
    const sb = isActiveStatus(getStatus(b.id)?.status) ? 0 : 1
    if (sa !== sb) return sa - sb
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1
    return a.name.localeCompare(b.name, 'zh-CN')
  })
})

const runningList = computed(() => {
  return props.projects
    .map((p) => ({
      project: p,
      summary: props.devSummaries[p.id],
      status: getStatus(p.id),
    }))
    .filter((item) => isActiveStatus(item.status?.status))
})

const logTabProjects = computed(() => {
  const seen = new Set<string>()
  const list: ProjectRecord[] = []
  for (const item of runningList.value) {
    seen.add(item.project.id)
    list.push(item.project)
  }
  const curId = activeLogProjectId.value ?? props.selectedProjectId
  if (curId && !seen.has(curId)) {
    const found = props.projects.find((p) => p.id === curId)
    if (found) list.push(found)
  }
  return list
})

const currentLogProjectId = computed(
  () => activeLogProjectId.value ?? runningList.value[0]?.project.id ?? props.selectedProjectId,
)

const currentLogProject = computed(
  () => props.projects.find((p) => p.id === currentLogProjectId.value) ?? null,
)

const currentLogs = computed<DevLogLine[]>(() => {
  const pid = currentLogProjectId.value
  if (!pid) return []
  return props.devLogs[pid] ?? []
})

const filteredLogs = computed<DevLogLine[]>(() => {
  const q = logSearch.value.trim().toLowerCase()
  if (!q) return currentLogs.value
  return currentLogs.value.filter((l) => l.line.toLowerCase().includes(q))
})

watch(
  () => currentLogs.value.length,
  async () => {
    if (!autoScroll.value) return
    await nextTick()
    if (logViewportRef.value) {
      logViewportRef.value.scrollTop = logViewportRef.value.scrollHeight
    }
  },
)

function isActiveStatus(status?: string | null): boolean {
  return status === 'running' || status === 'starting'
}

function getStatus(projectId: string): DevServerStatus | null {
  return props.devSummaries[projectId]?.status ?? null
}

function getScripts(projectId: string) {
  return props.devSummaries[projectId]?.scripts ?? []
}

function getEffectiveScript(projectId: string): string {
  return (
    selectedScripts.value[projectId] ||
    props.devSummaries[projectId]?.default_script ||
    props.devSummaries[projectId]?.scripts[0]?.script_name ||
    ''
  )
}

function selectLogTab(projectId: string) {
  activeLogProjectId.value = projectId
  emit('ensure-logs-loaded', projectId)
}

function handleStartOrStop(proj: ProjectRecord) {
  const st = getStatus(proj.id)
  if (isActiveStatus(st?.status)) {
    emit('stop', proj.id)
  } else {
    const script = getEffectiveScript(proj.id)
    if (!script) return
    activeLogProjectId.value = proj.id
    emit('start', proj.id, script)
  }
}

function handleRestart(projectId: string) {
  const st = getStatus(projectId)
  const script = getEffectiveScript(projectId) || st?.script_name || 'dev'
  activeLogProjectId.value = projectId
  emit('restart', projectId, script)
}

async function copyUrl(url: string, key: string) {
  try {
    await navigator.clipboard.writeText(url)
    copiedUrlKey.value = key
    setTimeout(() => {
      if (copiedUrlKey.value === key) copiedUrlKey.value = null
    }, 1500)
  } catch {
    // Ignore clipboard failure
  }
}

async function copyCurrentLogs() {
  const text = filteredLogs.value
    .map((l) => `[${formatTime(l.timestamp)}] [${l.stream}] ${l.line}`)
    .join('\n')
  try {
    await navigator.clipboard.writeText(text)
    copiedLogs.value = true
    setTimeout(() => {
      copiedLogs.value = false
    }, 1500)
  } catch {
    // Ignore clipboard failure
  }
}

function formatTime(iso: string): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toTimeString().slice(0, 8)
}

function openCreateGroupDialog() {
  editingGroupId.value = ''
  groupNameInput.value = ''
  groupSelectedProjectIds.value = runningList.value.map((r) => r.project.id)
  groupScriptOverrides.value = {}
  groupError.value = null
  groupDialogOpen.value = true
}

function openEditGroupDialog(group: DevGroup) {
  editingGroupId.value = group.id
  groupNameInput.value = group.name
  groupSelectedProjectIds.value = group.items.map((i) => i.project_id)
  const overrides: Record<string, string> = {}
  for (const item of group.items) {
    if (item.script_name) overrides[item.project_id] = item.script_name
  }
  groupScriptOverrides.value = overrides
  groupError.value = null
  groupDialogOpen.value = true
}

function toggleGroupProject(projectId: string, checked: boolean) {
  if (checked) {
    if (!groupSelectedProjectIds.value.includes(projectId)) {
      groupSelectedProjectIds.value = [...groupSelectedProjectIds.value, projectId]
    }
  } else {
    groupSelectedProjectIds.value = groupSelectedProjectIds.value.filter((id) => id !== projectId)
  }
}

function getGroupMembers(group: DevGroup) {
  return group.items
    .map((item) => {
      const proj = props.projects.find((p) => p.id === item.project_id)
      if (!proj) return null
      const status = getStatus(proj.id)
      return {
        project: proj,
        scriptName: item.script_name || getEffectiveScript(proj.id),
        status,
        active: isActiveStatus(status?.status),
      }
    })
    .filter((m): m is NonNullable<typeof m> => m !== null)
}

function getGroupStats(group: DevGroup) {
  const members = getGroupMembers(group)
  const total = members.length
  const running = members.filter((m) => m.active).length
  return {
    members,
    total,
    running,
    allRunning: total > 0 && running === total,
    someRunning: running > 0 && running < total,
  }
}

function openDeleteGroupConfirm(group: DevGroup) {
  deletingGroup.value = group
  deleteGroupStopRunning.value = true
  deleteGroupDialogOpen.value = true
}

function confirmDeleteGroup() {
  if (!deletingGroup.value) return
  emit('delete-group', deletingGroup.value.id, deleteGroupStopRunning.value)
  deleteGroupDialogOpen.value = false
  deletingGroup.value = null
}

function handleSaveGroup() {
  const name = groupNameInput.value.trim()
  if (!name) {
    groupError.value = '请输入联调组合名称'
    return
  }
  if (groupSelectedProjectIds.value.length === 0) {
    groupError.value = '请至少勾选一个项目'
    return
  }
  const items: DevGroupItem[] = groupSelectedProjectIds.value.map((pid) => ({
    project_id: pid,
    script_name: groupScriptOverrides.value[pid] || getEffectiveScript(pid) || null,
  }))
  emit('save-group', {
    id: editingGroupId.value,
    name,
    items,
  })
  groupDialogOpen.value = false
}
</script>

<template>
  <div class="flex min-w-0 flex-1 overflow-hidden">
    <!-- Middle Column: Dev Groups + Per-Project Script Launcher -->
    <aside class="flex w-80 shrink-0 flex-col border-r border-border bg-card">
      <!-- Dev Groups (One-Click Batch Launch) -->
      <div class="border-b border-border p-3 space-y-2">
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-1.5 text-xs font-semibold text-foreground">
            <Layers class="h-3.5 w-3.5 text-primary" />
            <span>联调组合（一键拉起）</span>
          </div>
          <div class="flex items-center gap-1">
            <Button variant="ghost" size="sm" class="h-6 px-1.5 text-[11px]" @click="openCreateGroupDialog">
              <Plus class="h-3 w-3" />
              <span>新建</span>
            </Button>
            <Button
              variant="ghost"
              size="sm"
              class="h-6 px-1.5 text-[11px]"
              :disabled="refreshing"
              title="重新扫描全部项目的 dev/serve/start 脚本"
              @click="emit('refresh')"
            >
              <RefreshCw class="h-3 w-3" :class="refreshing ? 'animate-spin' : ''" />
            </Button>
          </div>
        </div>

        <div
          v-if="devGroups.length === 0"
          class="rounded-md border border-dashed border-border px-2.5 py-2 text-[11px] text-muted-foreground"
        >
          常同时跑多个关联项目？点「新建」保存联调组合，支持一键启动或停止整套服务。
        </div>

        <div v-else class="max-h-52 space-y-2 overflow-y-auto pr-0.5">
          <div
            v-for="g in devGroups"
            :key="g.id"
            class="rounded-lg border p-2.5 space-y-2 transition-colors"
            :class="
              getGroupStats(g).allRunning
                ? 'border-emerald-400/70 bg-emerald-500/5'
                : getGroupStats(g).someRunning
                  ? 'border-amber-400/70 bg-amber-500/5'
                  : 'border-border bg-background'
            "
          >
            <!-- Row 1: Group Name + Running Ratio + Edit/Delete -->
            <div class="flex items-center justify-between gap-2">
              <div class="flex min-w-0 flex-1 items-center gap-1.5">
                <span
                  class="h-2 w-2 shrink-0 rounded-full"
                  :class="
                    getGroupStats(g).allRunning
                      ? 'bg-emerald-500 animate-pulse'
                      : getGroupStats(g).someRunning
                        ? 'bg-amber-500 animate-pulse'
                        : 'bg-muted-foreground/30'
                  "
                />
                <span class="truncate text-xs font-semibold text-foreground" :title="g.name">
                  {{ g.name }}
                </span>
                <span
                  class="shrink-0 rounded-full px-1.5 py-0.5 font-mono text-[10px] font-medium leading-none"
                  :class="
                    getGroupStats(g).allRunning
                      ? 'bg-emerald-500/15 text-emerald-700'
                      : getGroupStats(g).someRunning
                        ? 'bg-amber-500/15 text-amber-700'
                        : 'bg-muted text-muted-foreground'
                  "
                >
                  {{ getGroupStats(g).running }}/{{ getGroupStats(g).total }}
                </span>
              </div>

              <div class="flex shrink-0 items-center gap-0.5">
                <button
                  type="button"
                  class="rounded p-1 text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer"
                  title="编辑联调组合"
                  @click="openEditGroupDialog(g)"
                >
                  <Pencil class="h-3 w-3" />
                </button>
                <button
                  type="button"
                  class="rounded p-1 text-muted-foreground hover:bg-destructive/10 hover:text-destructive cursor-pointer"
                  title="删除联调组合"
                  @click="openDeleteGroupConfirm(g)"
                >
                  <Trash2 class="h-3 w-3" />
                </button>
              </div>
            </div>

            <!-- Row 2: Member Preview Pills -->
            <div class="flex flex-wrap gap-1">
              <button
                v-for="m in getGroupStats(g).members"
                :key="m.project.id"
                type="button"
                class="inline-flex max-w-full items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] leading-none transition-colors cursor-pointer"
                :class="
                  m.active
                    ? 'border-emerald-300 bg-emerald-500/10 text-emerald-800 hover:bg-emerald-500/20'
                    : 'border-border bg-card text-muted-foreground hover:text-foreground'
                "
                :title="`${m.project.name} (${m.scriptName || 'dev'})`"
                @click="
                  () => {
                    selectLogTab(m.project.id)
                    emit('select-project', m.project.id)
                  }
                "
              >
                <span
                  class="h-1.5 w-1.5 shrink-0 rounded-full"
                  :class="m.active ? 'bg-emerald-500' : 'bg-muted-foreground/40'"
                />
                <span class="max-w-28 truncate">{{ m.project.name }}</span>
                <span v-if="m.active && m.status?.port" class="font-mono text-emerald-700">
                  :{{ m.status.port }}
                </span>
              </button>
            </div>

            <!-- Row 3: Explicit Start / Stop Actions -->
            <div class="flex items-center justify-end gap-1.5 pt-0.5">
              <Button
                v-if="!getGroupStats(g).allRunning"
                size="sm"
                variant="default"
                class="h-6 gap-1 px-2.5 text-[11px] leading-none"
                @click="emit('start-group', g.id)"
              >
                <Play class="h-2.5 w-2.5 shrink-0 fill-current" />
                <span class="leading-none">
                  {{ getGroupStats(g).someRunning ? '启动其余' : '启动组合' }}
                </span>
              </Button>
              <Button
                v-if="getGroupStats(g).running > 0"
                size="sm"
                variant="outline"
                class="h-6 gap-1 border-destructive/40 px-2.5 text-[11px] leading-none text-destructive hover:bg-destructive/10 hover:text-destructive"
                @click="emit('stop-group', g.id)"
              >
                <span class="inline-block h-2 w-2 shrink-0 rounded-[2px] bg-current" />
                <span class="leading-none">停止组合</span>
              </Button>
            </div>
          </div>
        </div>
      </div>

      <!-- Per-Project Dev Script Control List -->
      <div class="flex items-center justify-between border-b border-border px-3 py-2">
        <span class="text-[11px] font-semibold text-muted-foreground">
          各项目本地开发服务 ({{ projects.length }})
        </span>
        <button
          v-if="runningList.length > 0"
          type="button"
          class="text-[11px] font-medium text-destructive hover:underline cursor-pointer"
          @click="emit('stop-all')"
        >
          全部停止 ({{ runningList.length }})
        </button>
      </div>

      <div class="flex-1 overflow-y-auto p-2 space-y-2">
        <div
          v-if="projects.length === 0"
          class="py-8 text-center text-xs text-muted-foreground"
        >
          暂无前端项目，请先添加项目
        </div>

        <div
          v-for="proj in orderedProjects"
          :key="proj.id"
          class="rounded-lg border p-2.5 space-y-2 transition-colors cursor-pointer"
          :class="
            currentLogProjectId === proj.id
              ? 'border-primary bg-accent/40'
              : 'border-border bg-background hover:border-border/80 hover:bg-muted/30'
          "
          @click="
            () => {
              selectLogTab(proj.id)
              emit('select-project', proj.id)
            }
          "
        >
          <div class="flex items-center justify-between gap-2">
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5 min-w-0">
                <span
                  class="h-2 w-2 shrink-0 rounded-full"
                  :class="
                    getStatus(proj.id)?.status === 'running'
                      ? 'bg-emerald-500 animate-pulse'
                      : getStatus(proj.id)?.status === 'starting'
                        ? 'bg-amber-500 animate-pulse'
                        : getStatus(proj.id)?.status === 'error'
                          ? 'bg-red-500'
                          : 'bg-muted-foreground/30'
                  "
                />
                <span class="truncate text-xs font-semibold text-foreground" :title="proj.name">
                  {{ proj.name }}
                </span>
              </div>
              <div class="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-muted-foreground">
                <span class="uppercase">{{ proj.package_manager }}</span>
                <span>·</span>
                <span class="truncate">{{ proj.default_branch }}</span>
              </div>
            </div>

            <span
              v-if="getStatus(proj.id)?.status === 'running'"
              class="shrink-0 rounded-full bg-emerald-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-emerald-700"
            >
              {{ getStatus(proj.id)?.port ? `:${getStatus(proj.id)?.port}` : '运行中' }}
            </span>
            <span
              v-else-if="getStatus(proj.id)?.status === 'starting'"
              class="inline-flex shrink-0 items-center gap-1 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-700"
            >
              <Loader2 class="h-2.5 w-2.5 animate-spin" />
              启动中
            </span>
            <span
              v-else-if="getStatus(proj.id)?.status === 'error'"
              class="shrink-0 rounded-full bg-red-500/15 px-2 py-0.5 text-[10px] font-medium text-red-700"
              :title="getStatus(proj.id)?.error_message ?? ''"
            >
              异常退出
            </span>
          </div>

          <div
            v-if="isUnboundRepoPath(proj.repo_path)"
            class="text-[10px] text-amber-600"
          >
            未绑定本机源码目录，暂不可启动
          </div>
          <div
            v-else-if="getScripts(proj.id).length === 0"
            class="text-[10px] text-muted-foreground"
          >
            package.json 中未检测到 dev / serve / start 脚本
          </div>
          <div v-else class="flex items-center gap-1.5" @click.stop>
            <select
              v-model="selectedScripts[proj.id]"
              :disabled="isActiveStatus(getStatus(proj.id)?.status)"
              class="h-7 min-w-0 flex-1 rounded-md border border-input bg-card px-2 font-mono text-[11px] text-foreground disabled:opacity-60"
            >
              <option
                v-for="sc in getScripts(proj.id)"
                :key="sc.script_name"
                :value="sc.script_name"
                :title="sc.command"
              >
                {{ sc.script_name }}
              </option>
            </select>

            <Button
              size="sm"
              :variant="isActiveStatus(getStatus(proj.id)?.status) ? 'outline' : 'default'"
              class="h-7 shrink-0 gap-1.5 px-2.5 text-[11px] leading-none"
              :class="
                isActiveStatus(getStatus(proj.id)?.status)
                  ? 'border-destructive/40 text-destructive hover:bg-destructive/10 hover:text-destructive'
                  : ''
              "
              @click="handleStartOrStop(proj)"
            >
              <span
                v-if="isActiveStatus(getStatus(proj.id)?.status)"
                class="inline-block h-2.5 w-2.5 shrink-0 rounded-[2px] bg-current"
              />
              <Play v-else class="h-2.5 w-2.5 shrink-0 fill-current" />
              <span class="leading-none">{{ isActiveStatus(getStatus(proj.id)?.status) ? '停止' : '启动' }}</span>
            </Button>
          </div>
        </div>
      </div>
    </aside>

    <!-- Right Column: Running Services Grid + Live Multi-Tab Dev Logs -->
    <main class="flex min-w-0 flex-1 flex-col overflow-hidden bg-background p-4 gap-3">
      <!-- Running Services Overview -->
      <section class="shrink-0 space-y-2">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <h2 class="text-xs font-semibold text-foreground">
              运行中的本地开发服务 ({{ runningList.length }})
            </h2>
            <Badge variant="outline" class="text-[10px]">
              直接运行于本机源码目录 · 与构建发布完全并行不冲突
            </Badge>
          </div>
          <Button
            v-if="runningList.length > 0"
            variant="outline"
            size="sm"
            class="h-7 gap-1.5 px-2.5 text-[11px] leading-none text-destructive hover:bg-destructive/10 hover:text-destructive"
            @click="emit('stop-all')"
          >
            <span class="inline-block h-2.5 w-2.5 shrink-0 rounded-[2px] bg-current" />
            <span class="leading-none">一键全部停止</span>
          </Button>
        </div>

        <div
          v-if="runningList.length === 0"
          class="rounded-lg border border-dashed border-border bg-card/50 px-4 py-5 text-center text-xs text-muted-foreground"
        >
          当前暂无运行中的本地开发服务。可在左侧选择项目点击「启动」，或点击「联调组合」一键拉起多个项目。
        </div>

        <div
          v-else
          class="grid max-h-48 grid-cols-1 gap-2.5 overflow-y-auto pr-0.5 sm:grid-cols-2 xl:grid-cols-3"
        >
          <div
            v-for="item in runningList"
            :key="item.project.id"
            class="rounded-lg border bg-card p-2.5 space-y-2 transition-colors cursor-pointer"
            :class="
              currentLogProjectId === item.project.id
                ? 'border-primary shadow-2xs'
                : 'border-border hover:border-border/80'
            "
            @click="selectLogTab(item.project.id)"
          >
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-1.5 min-w-0">
                <span
                  class="h-2 w-2 shrink-0 rounded-full"
                  :class="
                    item.status?.status === 'running'
                      ? 'bg-emerald-500 animate-pulse'
                      : 'bg-amber-500 animate-pulse'
                  "
                />
                <span class="truncate text-xs font-semibold text-foreground">
                  {{ item.project.name }}
                </span>
              </div>
              <Badge variant="outline" class="shrink-0 font-mono text-[10px]">
                {{ item.status?.script_name }}
              </Badge>
            </div>

            <div class="space-y-1 text-[11px]">
              <button
                v-if="item.status?.local_url"
                type="button"
                class="inline-flex max-w-full items-center gap-1 truncate font-mono text-primary hover:underline cursor-pointer"
                :title="`在浏览器打开 ${item.status.local_url}`"
                @click.stop="api.openExternalUrl(item.status.local_url)"
              >
                <span class="truncate">{{ item.status.local_url }}</span>
                <ExternalLink class="h-3 w-3 shrink-0" />
              </button>
              <div v-else class="inline-flex items-center gap-1 text-muted-foreground">
                <Loader2 class="h-3 w-3 animate-spin" />
                <span>等待服务输出本地端口...</span>
              </div>

              <div class="flex items-center justify-between gap-2 pt-0.5">
                <div
                  v-if="item.status?.network_url"
                  class="flex min-w-0 flex-1 items-center gap-1 font-mono text-[10px] text-muted-foreground"
                >
                  <span class="truncate" :title="item.status.network_url">{{ item.status.network_url }}</span>
                  <button
                    type="button"
                    class="shrink-0 hover:text-foreground cursor-pointer"
                    title="复制局域网访问地址"
                    @click.stop="copyUrl(item.status.network_url, `net-${item.project.id}`)"
                  >
                    <Check v-if="copiedUrlKey === `net-${item.project.id}`" class="h-2.5 w-2.5 text-emerald-600" />
                    <Copy v-else class="h-2.5 w-2.5" />
                  </button>
                </div>
                <div v-else class="flex-1" />

                <div class="flex shrink-0 items-center gap-1" @click.stop>
                  <Button
                    variant="outline"
                    size="sm"
                    class="h-6 gap-1 px-2 text-[10px] leading-none"
                    title="重启开发服务"
                    @click="handleRestart(item.project.id)"
                  >
                    <RotateCw class="h-2.5 w-2.5 shrink-0" />
                    <span class="leading-none">重启</span>
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    class="h-6 gap-1 px-2 text-[10px] leading-none text-destructive hover:bg-destructive/10 hover:text-destructive"
                    title="停止开发服务"
                    @click="emit('stop', item.project.id)"
                  >
                    <span class="inline-block h-2 w-2 shrink-0 rounded-[2px] bg-current" />
                    <span class="leading-none">停止</span>
                  </Button>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Live Dev Terminal Panel -->
      <section class="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border border-border bg-card">
        <!-- Tab Bar & Controls -->
        <div class="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/40 px-3 py-1.5">
          <div class="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto whitespace-nowrap">
            <Terminal class="mr-1 h-3.5 w-3.5 shrink-0 text-primary" />
            <template v-if="logTabProjects.length > 0">
              <button
                v-for="p in logTabProjects"
                :key="p.id"
                type="button"
                class="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[11px] font-medium transition-colors cursor-pointer"
                :class="
                  currentLogProjectId === p.id
                    ? 'bg-primary text-primary-foreground'
                    : 'text-muted-foreground hover:bg-secondary hover:text-foreground'
                "
                @click="selectLogTab(p.id)"
              >
                <span
                  class="h-1.5 w-1.5 rounded-full"
                  :class="
                    getStatus(p.id)?.status === 'running'
                      ? currentLogProjectId === p.id
                        ? 'bg-emerald-300'
                        : 'bg-emerald-500'
                      : getStatus(p.id)?.status === 'starting'
                        ? 'bg-amber-400'
                        : 'bg-muted-foreground/40'
                  "
                />
                <span>{{ p.name }}</span>
                <span v-if="getStatus(p.id)?.port" class="font-mono text-[10px] opacity-85">
                  :{{ getStatus(p.id)?.port }}
                </span>
              </button>
            </template>
            <span v-else class="text-[11px] text-muted-foreground">实时 Dev 终端日志</span>
          </div>

          <div class="flex shrink-0 items-center gap-1.5">
            <div class="relative">
              <Search class="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2 text-muted-foreground" />
              <input
                v-model="logSearch"
                type="text"
                placeholder="过滤日志..."
                class="h-6 w-32 rounded border border-input bg-background pl-6 pr-2 text-[11px] text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring"
              />
            </div>

            <button
              type="button"
              class="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10px] text-muted-foreground hover:text-foreground cursor-pointer"
              :title="autoScroll ? '暂停自动滚动' : '恢复自动滚动'"
              @click="autoScroll = !autoScroll"
            >
              <Pause v-if="autoScroll" class="h-2.5 w-2.5" />
              <Play v-else class="h-2.5 w-2.5" />
              <span>{{ autoScroll ? '自动滚屏' : '已暂停' }}</span>
            </button>

            <button
              type="button"
              class="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10px] text-muted-foreground hover:text-foreground cursor-pointer"
              :disabled="filteredLogs.length === 0"
              @click="copyCurrentLogs"
            >
              <Check v-if="copiedLogs" class="h-2.5 w-2.5 text-emerald-600" />
              <Copy v-else class="h-2.5 w-2.5" />
              <span>{{ copiedLogs ? '已复制' : '复制' }}</span>
            </button>

            <button
              type="button"
              class="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10px] text-muted-foreground hover:text-destructive cursor-pointer"
              :disabled="!currentLogProjectId || currentLogs.length === 0"
              @click="currentLogProjectId && emit('clear-logs', currentLogProjectId)"
            >
              <Trash2 class="h-2.5 w-2.5" />
              <span>清空</span>
            </button>
          </div>
        </div>

        <!-- Log Output Viewport -->
        <div
          ref="logViewportRef"
          class="flex-1 overflow-y-auto bg-slate-950 p-3 font-mono text-[11px] leading-relaxed text-slate-200 select-text"
        >
          <div
            v-if="filteredLogs.length === 0"
            class="flex h-full items-center justify-center text-slate-500"
          >
            {{
              currentLogProject
                ? `项目「${currentLogProject.name}」暂无 Dev 日志输出（内存环形缓冲上限 1500 行，不落盘）`
                : '请选择或启动一个本地开发服务查看实时输出'
            }}
          </div>
          <div
            v-for="(entry, idx) in filteredLogs"
            :key="idx"
            class="flex gap-2 whitespace-pre-wrap break-all hover:bg-white/5 px-1 rounded"
          >
            <span class="shrink-0 text-slate-500 select-none">{{ formatTime(entry.timestamp) }}</span>
            <span
              :class="
                entry.stream === 'stderr'
                  ? 'text-red-400'
                  : entry.stream === 'system'
                    ? 'text-sky-400'
                    : 'text-slate-200'
              "
            >
              {{ entry.line }}
            </span>
          </div>
        </div>
      </section>
    </main>

    <!-- Create / Edit Dev Group Dialog -->
    <Dialog
      v-model:open="groupDialogOpen"
      :title="editingGroupId ? '编辑联调组合' : '新建联调组合'"
      description="将经常一起联调的前端项目打包为一组，支持一键同时拉起"
      max-width-class="max-w-lg"
    >
      <div class="space-y-3 text-xs">
        <div class="space-y-1">
          <label class="block font-medium text-foreground">组合名称</label>
          <Input
            v-model="groupNameInput"
            placeholder="例如：微前端全套 / 主站 + H5"
          />
        </div>

        <div class="space-y-1.5">
          <label class="block font-medium text-foreground">
            勾选要包含的项目（已选 {{ groupSelectedProjectIds.length }} 个）
          </label>
          <div class="max-h-64 divide-y divide-border overflow-y-auto rounded-md border border-border bg-background">
            <div
              v-for="proj in projects"
              :key="proj.id"
              class="flex items-center justify-between gap-2 px-3 py-2"
            >
              <label class="flex min-w-0 flex-1 items-center gap-2 cursor-pointer">
                <Checkbox
                  :model-value="groupSelectedProjectIds.includes(proj.id)"
                  :disabled="isUnboundRepoPath(proj.repo_path) || getScripts(proj.id).length === 0"
                  @update:model-value="(val) => toggleGroupProject(proj.id, val)"
                />
                <div class="min-w-0">
                  <div class="truncate font-medium text-foreground">{{ proj.name }}</div>
                  <div class="text-[10px] text-muted-foreground">
                    {{
                      isUnboundRepoPath(proj.repo_path)
                        ? '未绑定目录'
                        : getScripts(proj.id).length === 0
                          ? '无可用 dev 脚本'
                          : `${proj.package_manager} · ${getScripts(proj.id).length} 个脚本`
                    }}
                  </div>
                </div>
              </label>

              <select
                v-if="groupSelectedProjectIds.includes(proj.id) && getScripts(proj.id).length > 0"
                :value="groupScriptOverrides[proj.id] || getEffectiveScript(proj.id)"
                class="h-7 rounded border border-input bg-card px-2 font-mono text-[11px]"
                @change="
                  (e) => {
                    groupScriptOverrides[proj.id] = (e.target as HTMLSelectElement).value
                  }
                "
              >
                <option
                  v-for="sc in getScripts(proj.id)"
                  :key="sc.script_name"
                  :value="sc.script_name"
                >
                  {{ sc.script_name }}
                </option>
              </select>
            </div>
          </div>
        </div>

        <div v-if="groupError" class="rounded border border-red-200 bg-red-50 px-2.5 py-1.5 text-red-700">
          {{ groupError }}
        </div>
      </div>

      <template #footer>
        <Button variant="outline" @click="groupDialogOpen = false">取消</Button>
        <Button variant="default" @click="handleSaveGroup">保存组合</Button>
      </template>
    </Dialog>

    <!-- Delete Dev Group Confirm Dialog -->
    <Dialog
      v-model:open="deleteGroupDialogOpen"
      title="确认删除联调组合"
      description="删除组合配置不会影响项目本身与源码目录"
      max-width-class="max-w-sm"
    >
      <div v-if="deletingGroup" class="space-y-3 text-xs">
        <div>
          确定删除联调组合「<strong>{{ deletingGroup.name }}</strong>」吗？
        </div>

        <div
          v-if="getGroupStats(deletingGroup).running > 0"
          class="rounded-md border border-amber-300 bg-amber-50 p-2.5 space-y-2 text-amber-900"
        >
          <div class="font-medium">
            检测到该组合内有 {{ getGroupStats(deletingGroup).running }} 个开发服务正在运行：
          </div>
          <div class="flex flex-wrap gap-1">
            <span
              v-for="m in getGroupStats(deletingGroup).members.filter((x) => x.active)"
              :key="m.project.id"
              class="rounded border border-amber-300 bg-white/80 px-1.5 py-0.5 font-mono text-[10px]"
            >
              {{ m.project.name }}{{ m.status?.port ? `:${m.status.port}` : '' }}
            </span>
          </div>
          <label class="flex items-center gap-2 cursor-pointer select-none text-[11px]">
            <Checkbox v-model="deleteGroupStopRunning" />
            <span>删除组合的同时自动停止上述运行中的开发服务</span>
          </label>
        </div>
      </div>

      <template #footer>
        <Button variant="outline" @click="deleteGroupDialogOpen = false">取消</Button>
        <Button variant="destructive" @click="confirmDeleteGroup">
          {{
            deletingGroup && getGroupStats(deletingGroup).running > 0 && deleteGroupStopRunning
              ? '删除并停止服务'
              : '确认删除'
          }}
        </Button>
      </template>
    </Dialog>
  </div>
</template>
