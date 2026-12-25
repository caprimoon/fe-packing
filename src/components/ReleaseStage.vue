<script setup lang="ts">
import { computed, ref } from 'vue'
import {
  Activity,
  Archive,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  CheckCircle2,
  Clock,
  FileDiff,
  FileText,
  FolderOpen,
  GitBranch,
  Hammer,
  History,
  Loader2,
  Lock,
  RefreshCw,
  RotateCcw,
  Rocket,
  Server,
  Settings2,
  ShieldAlert,
  Square,
  Trash2,
  AlertTriangle,
  Wifi,
  WifiOff,
} from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import TerminalDrawer from '@/components/TerminalDrawer.vue'
import type {
  ArtifactRecord,
  BranchInfo,
  EnvTaskSession,
  EnvironmentRecord,
  ProjectRecord,
  ServerProfile,
  TaskLogEvent,
  TaskRecord,
  TerminalTaskTab,
} from '@/types/ipc'
import { formatBytes, formatDuration, formatTime, isUnboundRepoPath } from '@/lib/utils'

const props = defineProps<{
  project: ProjectRecord | null
  environment: EnvironmentRecord | null
  branches: BranchInfo[]
  selectedBranchName: string
  branch: BranchInfo | null
  branchOnline: boolean | null
  branchFetchError: string | null
  refreshingBranches: boolean
  pullingBranch: boolean
  servers: ServerProfile[]
  artifacts: ArtifactRecord[]
  selectedArtifactId: string | null
  tasks: TaskRecord[]
  busy: boolean
  activeTaskType: 'build' | 'deploy' | 'rollback' | null
  stoppingBuild?: boolean
  sameProjectBusyForBuild?: EnvTaskSession | null
  sameProjectBusyForDeploy?: EnvTaskSession | null
  inspectingRemote: boolean
  comparingDiff?: boolean
  logs: TaskLogEvent[]
  activeTaskLabel: string | null
  terminalRunning?: boolean
  terminalCanStop?: boolean
  terminalStopping?: boolean
  terminalTabs?: TerminalTaskTab[]
  activeTerminalEnvId?: string | null
  terminalJumpTarget?: { projectId: string; environmentId: string } | null
  lastTaskStatus: string | null
  lastTaskExitCode: number | null
  buildNodeMemoryMb?: number
  detectedNodeMemoryMb?: number | null
  detectedNodeMemorySource?: string
  strictLockfileBlockedReason?: string | null
}>()

const emit = defineEmits<{
  (e: 'select-branch', branchName: string): void
  (e: 'refresh-branches'): void
  (e: 'pull-branch'): void
  (e: 'start-build'): void
  (e: 'cancel-build'): void
  (e: 'cancel-terminal-build'): void
  (e: 'select-terminal-tab', envId: string): void
  (e: 'dismiss-terminal-tab', envId: string): void
  (e: 'jump-to-env', target: { projectId: string; environmentId: string }): void
  (e: 'select-artifact', artifactId: string): void
  (e: 'inspect-remote'): void
  (e: 'request-deploy', artifact: ArtifactRecord): void
  (e: 'request-rollback'): void
  (e: 'edit-env', env: EnvironmentRecord): void
  (e: 'view-task-log', task: TaskRecord): void
  (e: 'clear-logs'): void
  (e: 'open-output-dir', artifactId: string | null): void
  (e: 'compare-remote-diff', artifact: ArtifactRecord): void
  (e: 'delete-artifact', artifact: ArtifactRecord): void
  (e: 'rebind-project', project: ProjectRecord): void
  (e: 'auto-bind-projects'): void
  (e: 'open-storage'): void
  (e: 'toggle-lockfile-fallback', allow: boolean): void
  (e: 'retry-build-with-fallback'): void
  (e: 'rescan-project', project: ProjectRecord): void
}>()

const lockfileConfirmMode = ref<'project' | 'once' | null>(null)

function confirmLockfileFallbackAction() {
  const mode = lockfileConfirmMode.value
  lockfileConfirmMode.value = null
  if (mode === 'project') {
    emit('toggle-lockfile-fallback', true)
  } else if (mode === 'once') {
    emit('retry-build-with-fallback')
  }
}

const activeTab = ref<'workspace' | 'history'>('workspace')

const boundServer = computed(() => {
  if (!props.environment?.server_id) return null
  return props.servers.find((s) => s.id === props.environment?.server_id) ?? null
})

const selectedArtifact = computed(() => {
  if (!props.artifacts.length) return null
  return props.artifacts.find((a) => a.id === props.selectedArtifactId) ?? props.artifacts[0]
})

const remoteStatus = computed(() => props.environment?.last_remote_status ?? null)
const remoteCurrent = computed(() => remoteStatus.value?.current ?? null)
const remoteRelease = computed(() => remoteCurrent.value?.release ?? null)
const prevRelease = computed(() => remoteStatus.value?.previous?.release ?? null)

function commitShaMatches(a?: string | null, b?: string | null): boolean {
  if (!a || !b) return false
  const la = a.trim().toLowerCase()
  const lb = b.trim().toLowerCase()
  if (la.length < 7 || lb.length < 7) return false
  return la.startsWith(lb) || lb.startsWith(la)
}

const branchHeadMap = computed(() => {
  const map = new Map<string, BranchInfo>()
  for (const b of props.branches) {
    map.set(b.name, b)
  }
  return map
})

// Match each artifact against its own branch's latest HEAD; if the same commit was built multiple times,
// only mark the newest archived build for that branch.
const latestBranchArtifactIds = computed(() => {
  const ids = new Set<string>()
  const seenBranches = new Set<string>()
  for (const art of props.artifacts) {
    if (seenBranches.has(art.branch)) continue
    const branchInfo = branchHeadMap.value.get(art.branch)
    if (!branchInfo) continue
    if (
      commitShaMatches(art.commit_sha, branchInfo.commit_sha) ||
      art.commit_short_sha === branchInfo.short_sha
    ) {
      ids.add(art.id)
      seenBranches.add(art.branch)
    }
  }
  return ids
})

function isLatestBranchArtifact(art: ArtifactRecord): boolean {
  return latestBranchArtifactIds.value.has(art.id)
}

function isLiveRemoteArtifact(art: ArtifactRecord): boolean {
  const cur = remoteCurrent.value
  if (!cur?.exists) return false

  if (cur.matched_artifact_id && cur.matched_artifact_id === art.id) {
    return true
  }
  if (commitShaMatches(cur.detected_commit_sha, art.commit_sha)) {
    return true
  }
  if (cur.metadata_tampered) {
    return false
  }

  const live = remoteRelease.value
  if (!live) return false
  return (
    (!!live.artifact_id && live.artifact_id === art.id) ||
    live.commit_sha === art.commit_sha ||
    (!!live.archive_sha256 && live.archive_sha256 === art.archive_sha256)
  )
}

const liveRemoteCommit = computed<{
  sha: string
  shortSha: string
  branch: string | null
} | null>(() => {
  const cur = remoteCurrent.value
  if (!cur?.exists) return null
  if (remoteRelease.value && !cur.metadata_tampered) {
    const sha = remoteRelease.value.commit_sha || remoteRelease.value.commit_short_sha
    if (sha) {
      return {
        sha,
        shortSha: remoteRelease.value.commit_short_sha || sha.slice(0, 9),
        branch: remoteRelease.value.branch || null,
      }
    }
  }
  const fallbackSha = cur.detected_commit_sha || cur.matched_commit_short_sha
  if (fallbackSha) {
    return {
      sha: fallbackSha,
      shortSha: fallbackSha.slice(0, 9),
      branch: cur.detected_branch || cur.matched_branch || null,
    }
  }
  return null
})

const latestMatchingBranchArtifact = computed<ArtifactRecord | null>(() => {
  const b = props.branch
  if (!b) return null
  return (
    props.artifacts.find(
      (art) =>
        art.branch === b.name &&
        (commitShaMatches(art.commit_sha, b.commit_sha) || art.commit_short_sha === b.short_sha),
    ) ?? null
  )
})

type VersionDriftKind = 'unknown' | 'synced' | 'unbuilt' | 'pending_deploy' | 'branch_diff'

const versionDrift = computed<{
  kind: VersionDriftKind
  liveShortSha: string
  liveBranch: string | null
  branchShortSha: string
  branchName: string
  matchingArtifact: ArtifactRecord | null
}>(() => {
  const b = props.branch
  const live = liveRemoteCommit.value
  if (!b || !live) {
    return {
      kind: 'unknown',
      liveShortSha: '',
      liveBranch: null,
      branchShortSha: b?.short_sha ?? '',
      branchName: b?.name ?? '',
      matchingArtifact: null,
    }
  }
  const shaMatches = commitShaMatches(b.commit_sha, live.sha)
  const branchDiffers = Boolean(live.branch && live.branch !== b.name)
  const matching = latestMatchingBranchArtifact.value

  if (shaMatches && !branchDiffers) {
    return {
      kind: 'synced',
      liveShortSha: live.shortSha,
      liveBranch: live.branch,
      branchShortSha: b.short_sha,
      branchName: b.name,
      matchingArtifact: matching,
    }
  }
  if (branchDiffers && !shaMatches) {
    return {
      kind: 'branch_diff',
      liveShortSha: live.shortSha,
      liveBranch: live.branch,
      branchShortSha: b.short_sha,
      branchName: b.name,
      matchingArtifact: matching,
    }
  }
  if (matching) {
    return {
      kind: 'pending_deploy',
      liveShortSha: live.shortSha,
      liveBranch: live.branch,
      branchShortSha: b.short_sha,
      branchName: b.name,
      matchingArtifact: matching,
    }
  }
  return {
    kind: 'unbuilt',
    liveShortSha: live.shortSha,
    liveBranch: live.branch,
    branchShortSha: b.short_sha,
    branchName: b.name,
    matchingArtifact: null,
  }
})

const hasVersionDrift = computed(
  () =>
    versionDrift.value.kind === 'unbuilt' ||
    versionDrift.value.kind === 'pending_deploy' ||
    versionDrift.value.kind === 'branch_diff',
)

const isBuilding = computed(() => props.busy && props.activeTaskType === 'build')
const isDeploying = computed(() => props.busy && props.activeTaskType === 'deploy')
const isRollingBack = computed(() => props.busy && props.activeTaskType === 'rollback')
const isProjectUnbound = computed(() =>
  props.project ? isUnboundRepoPath(props.project.repo_path) : false,
)

const hasBranchDiff = computed(() => {
  if (!props.branch) return false
  return (props.branch.behind_count ?? 0) > 0 || (props.branch.ahead_count ?? 0) > 0
})

const canDeploy = computed(() => {
  return (
    !props.busy &&
    !props.sameProjectBusyForDeploy &&
    !!selectedArtifact.value &&
    !!props.environment?.server_id &&
    !!props.environment?.remote_dir
  )
})

const canRollback = computed(() => {
  return (
    !props.busy &&
    !props.sameProjectBusyForDeploy &&
    !!props.environment?.server_id &&
    !!props.environment?.remote_dir &&
    (remoteStatus.value?.previous?.exists ?? false)
  )
})

function handleQuickDeployLatestArtifact() {
  const art = versionDrift.value.matchingArtifact
  if (!art) return
  emit('select-artifact', art.id)
  emit('request-deploy', art)
}

function taskTypeLabel(t: 'build' | 'deploy' | 'rollback'): string {
  if (t === 'build') return '构建'
  if (t === 'deploy') return '部署'
  return '回滚'
}
</script>

<template>
  <main class="flex min-w-0 flex-1 flex-col overflow-hidden bg-background">
    <!-- Empty State -->
    <div
      v-if="!project || !environment"
      class="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center"
    >
      <div class="flex h-12 w-12 items-center justify-center rounded-xl border border-border bg-card shadow-2xs">
        <Archive class="h-6 w-6 text-primary" />
      </div>
      <div class="text-sm font-semibold text-foreground">
        {{ !project ? '欢迎使用 FE Packing 前端发布工作台' : '请选择一个构建环境' }}
      </div>
      <p class="max-w-md text-xs text-muted-foreground leading-relaxed">
        {{
          !project
            ? '点击右上角「添加项目」选择本地前端仓库，系统会自动识别目录名、favicon 图标、打包脚本与包管理器（pnpm / npm）。'
            : '在左侧环境栏选择目标环境后，即可按所选分支的精确 Commit SHA 隔离构建并手动发布或回滚。'
        }}
      </p>
    </div>

    <!-- Active Stage -->
    <div v-else class="flex flex-1 flex-col overflow-hidden">
      <!-- Subheader & Tabs -->
      <div class="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-card px-5 py-2.5">
        <div class="flex items-center gap-2.5">
          <h1 class="text-sm font-semibold text-foreground">
            {{ project.name }} / {{ environment.display_name }}
          </h1>
          <Badge variant="outline" class="font-mono">{{ environment.script_name }}</Badge>
          <Badge v-if="environment.is_prod" variant="warning">
            <ShieldAlert class="h-3 w-3" />
            正式环境（需强确认）
          </Badge>
        </div>

        <div class="flex items-center gap-1 rounded-md border border-border bg-muted p-0.5">
          <button
            type="button"
            class="rounded px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer"
            :class="
              activeTab === 'workspace'
                ? 'bg-card text-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="activeTab = 'workspace'"
          >
            构建与发布对照
          </button>
          <button
            type="button"
            class="flex items-center gap-1 rounded px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer"
            :class="
              activeTab === 'history'
                ? 'bg-card text-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            "
            @click="activeTab = 'history'"
          >
            <History class="h-3 w-3" />
            <span>任务记录 ({{ tasks.length }})</span>
          </button>
        </div>
      </div>

      <!-- Branch & Git Sync Bar -->
      <div class="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/40 px-5 py-2 text-xs">
        <div class="flex flex-wrap items-center gap-2">
          <div class="flex items-center gap-1.5 text-muted-foreground">
            <GitBranch class="h-3.5 w-3.5 text-primary" />
            <span class="font-medium text-foreground">构建分支</span>
          </div>

          <select
            :value="selectedBranchName"
            class="h-7 max-w-56 rounded-md border border-input bg-card px-2 font-mono text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
            @change="emit('select-branch', ($event.target as HTMLSelectElement).value)"
          >
            <option v-if="branches.length === 0" :value="project.default_branch">
              {{ project.default_branch }}
            </option>
            <option v-for="b in branches" :key="b.full_ref" :value="b.name">
              {{ b.name }} ({{ b.short_sha }})
            </option>
          </select>

          <Badge
            v-if="branch"
            variant="default"
            class="font-mono text-[11px]"
            :title="`${branch.commit_sha}\n${branch.subject}`"
          >
            {{ branch.short_sha }}
          </Badge>

          <!-- Ahead / Behind diff indicator (e.g. 16↓ 2↑) -->
          <Badge
            v-if="branch && hasBranchDiff"
            variant="warning"
            class="font-mono text-[11px]"
            :title="`本地与远端 ${project.remote_name}/${branch.name} 存在差异：远端领先 ${branch.behind_count} 个提交，本地未推送 ${branch.ahead_count} 个提交`"
          >
            <span v-if="branch.behind_count > 0" class="inline-flex items-center">
              {{ branch.behind_count }}<ArrowDown class="h-3 w-3" />
            </span>
            <span v-if="branch.ahead_count > 0" class="inline-flex items-center ml-0.5">
              {{ branch.ahead_count }}<ArrowUp class="h-3 w-3" />
            </span>
            <span class="ml-1 font-sans">不同步</span>
          </Badge>
          <Badge
            v-else-if="branch && branch.has_local && branch.has_remote"
            variant="success"
            class="text-[11px]"
          >
            本地与远端一致
          </Badge>
          <Badge
            v-else-if="branch && !branch.has_remote"
            variant="warning"
            class="text-[11px]"
          >
            仅本地分支（未推送远端）
          </Badge>

          <Button
            variant="outline"
            size="sm"
            class="h-7 px-2.5"
            :disabled="isProjectUnbound || refreshingBranches || pullingBranch"
            title="切换项目时会自动静默对比远端（30 秒内防重复）；点击可立即手动执行 git fetch 刷新最新差异（不修改本地工作区文件）"
            @click="emit('refresh-branches')"
          >
            <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': refreshingBranches }" />
            <span>{{ refreshingBranches ? '对比中...' : '对比远端' }}</span>
          </Button>

          <Button
            v-if="branch"
            :variant="
              branch.behind_count > 0 || branch.ahead_count > 0 || !branch.has_remote
                ? 'default'
                : 'outline'
            "
            size="sm"
            class="h-7 px-2.5"
            :disabled="pullingBranch || refreshingBranches || busy"
            title="在工作区干净时，先拉取合并远端提交，无冲突后再推送本地领先提交"
            @click="emit('pull-branch')"
          >
            <Loader2 v-if="pullingBranch" class="h-3 w-3 animate-spin" />
            <ArrowUpDown v-else class="h-3 w-3" />
            <span>
              {{
                pullingBranch
                  ? '同步中...'
                  : branch.behind_count > 0 && branch.ahead_count > 0
                    ? `拉取/推送 (${branch.behind_count}↓ ${branch.ahead_count}↑)`
                    : branch.behind_count > 0
                      ? `拉取/推送 (${branch.behind_count}↓)`
                      : branch.ahead_count > 0
                        ? `拉取/推送 (${branch.ahead_count}↑)`
                        : !branch.has_remote
                          ? '拉取/推送 (待推)'
                          : '拉取/推送'
              }}
            </span>
          </Button>
        </div>

        <div class="flex items-center gap-2">
          <Badge
            v-if="branchOnline === true"
            variant="success"
            :title="`已同步远端 (${formatTime(project.last_fetched_at)})`"
          >
            <Wifi class="h-3 w-3" />
            已同步远端
          </Badge>
          <Badge
            v-else-if="branchOnline === false || project.last_fetched_at"
            :variant="branchOnline === false ? 'warning' : 'outline'"
            :title="branchFetchError ? `远端拉取失败: ${branchFetchError}` : `上次确认: ${formatTime(project.last_fetched_at)}`"
          >
            <WifiOff v-if="branchOnline === false" class="h-3 w-3" />
            <span>
              {{ branchOnline === false ? '离线缓存' : '上次拉取' }} ·
              {{ formatTime(project.last_fetched_at) }}
            </span>
          </Badge>
        </div>
      </div>

      <!-- Scheme 1: Dynamic Branch-vs-Live Version Drift Banner (visible only when mismatched) -->
      <div
        v-if="hasVersionDrift && branch"
        class="flex flex-wrap items-center justify-between gap-2.5 border-b px-5 py-2 text-xs"
        :class="
          versionDrift.kind === 'pending_deploy'
            ? 'border-blue-200 bg-blue-50/90 text-blue-950'
            : 'border-amber-300 bg-amber-50/95 text-amber-950'
        "
      >
        <div class="flex min-w-0 flex-1 items-start gap-2">
          <AlertTriangle
            v-if="versionDrift.kind !== 'pending_deploy'"
            class="mt-0.5 h-4 w-4 shrink-0 text-amber-600"
          />
          <Rocket v-else class="mt-0.5 h-4 w-4 shrink-0 text-blue-600" />
          <div class="min-w-0 space-y-0.5">
            <div class="font-semibold leading-snug">
              <template v-if="versionDrift.kind === 'pending_deploy'">
                已构建最新提交
                <code class="rounded bg-blue-100 px-1 py-0.5 font-mono text-[11px] text-blue-900">{{
                  versionDrift.branchShortSha
                }}</code>
                ，尚未部署到线上（当前线上
                <code class="rounded bg-blue-100/70 px-1 py-0.5 font-mono text-[11px]">{{
                  versionDrift.liveShortSha
                }}</code>
                ）
              </template>
              <template v-else-if="versionDrift.kind === 'branch_diff'">
                分支不一致：当前选定
                <code class="rounded bg-amber-200/70 px-1 py-0.5 font-mono text-[11px]">{{
                  versionDrift.branchName
                }} @ {{ versionDrift.branchShortSha }}</code>
                ，线上运行的是
                <code class="rounded bg-amber-200/50 px-1 py-0.5 font-mono text-[11px]">{{
                  versionDrift.liveBranch
                }} @ {{ versionDrift.liveShortSha }}</code>
              </template>
              <template v-else>
                当前分支有新提交尚未构建：
                <code class="rounded bg-amber-200/70 px-1 py-0.5 font-mono text-[11px]">{{
                  versionDrift.branchName
                }} @ {{ versionDrift.branchShortSha }}</code>
                ≠ 线上
                <code class="rounded bg-amber-200/50 px-1 py-0.5 font-mono text-[11px]">{{
                  versionDrift.liveShortSha
                }}</code>
              </template>
            </div>
            <div
              class="truncate text-[11px]"
              :class="versionDrift.kind === 'pending_deploy' ? 'text-blue-800/90' : 'text-amber-800/90'"
              :title="branch.subject"
            >
              <template v-if="versionDrift.kind === 'pending_deploy'">
                无需重复打包，可直接点击右侧按钮将最新构建产物发布到 {{ environment.display_name }}。
              </template>
              <template v-else>
                最新提交：{{ branch.subject }}（{{ branch.author }}）
              </template>
            </div>
          </div>
        </div>

        <div class="flex shrink-0 items-center gap-2">
          <Button
            v-if="versionDrift.kind === 'pending_deploy' && versionDrift.matchingArtifact"
            variant="default"
            size="sm"
            class="h-7 px-3 text-[11px]"
            :disabled="busy || !!sameProjectBusyForDeploy || !environment.server_id || !environment.remote_dir"
            @click="handleQuickDeployLatestArtifact"
          >
            <Rocket class="h-3 w-3" />
            <span>直接部署 {{ versionDrift.branchShortSha }}</span>
          </Button>
          <Button
            v-else-if="versionDrift.matchingArtifact"
            variant="default"
            size="sm"
            class="h-7 px-3 text-[11px]"
            :disabled="busy || !!sameProjectBusyForDeploy || !environment.server_id || !environment.remote_dir"
            @click="handleQuickDeployLatestArtifact"
          >
            <Rocket class="h-3 w-3" />
            <span>部署 {{ versionDrift.branchShortSha }}</span>
          </Button>
          <Button
            v-else
            variant="default"
            size="sm"
            class="h-7 bg-amber-600 px-3 text-[11px] text-white hover:bg-amber-700"
            :disabled="busy || !!sameProjectBusyForBuild || isProjectUnbound || !branch"
            @click="emit('start-build')"
          >
            <Loader2 v-if="isBuilding" class="h-3 w-3 animate-spin" />
            <Hammer v-else class="h-3 w-3" />
            <span>{{ isBuilding ? '正在构建...' : `立即构建 ${versionDrift.branchShortSha}` }}</span>
          </Button>
        </div>
      </div>

      <!-- Workspace Tab -->
      <div v-if="activeTab === 'workspace'" class="flex-1 overflow-y-auto p-5 space-y-4">
        <!-- Unbound Local Repo Directory Banner -->
        <section
          v-if="isProjectUnbound"
          class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-amber-300 bg-amber-50 px-4 py-3 text-xs text-amber-900"
        >
          <div class="flex items-start gap-2.5">
            <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-amber-600" />
            <div class="space-y-0.5">
              <div class="font-semibold">该项目通过配置导入，尚未绑定本机源码目录</div>
              <div class="text-[11px] text-amber-800/90">
                打包脚本、目标服务器与远端部署路径已就绪；请先选择你电脑上该仓库的实际文件夹，或选择父目录自动批量绑定所有同名项目。
              </div>
            </div>
          </div>
          <div class="flex items-center gap-2">
            <Button
              variant="default"
              size="sm"
              @click="emit('rebind-project', project)"
            >
              <FolderOpen class="h-3.5 w-3.5" />
              <span>绑定此项目目录</span>
            </Button>
            <Button
              variant="outline"
              size="sm"
              class="border-amber-300 bg-card text-amber-900 hover:bg-amber-100"
              @click="emit('auto-bind-projects')"
            >
              <span>按父目录批量绑定</span>
            </Button>
          </div>
        </section>

        <!-- Remote Target & Live Status Strip -->
        <section class="rounded-lg border border-border bg-card p-4 shadow-2xs">
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div class="space-y-1.5">
              <div class="flex items-center gap-2 text-xs font-semibold text-foreground">
                <Server class="h-3.5 w-3.5 text-primary" />
                <span>目标服务器与远端目录</span>
                <Badge v-if="remoteStatus && remoteStatus.reachable" variant="success">
                  <CheckCircle2 class="h-3 w-3" />
                  SSH 可达
                </Badge>
                <Badge
                  v-else-if="remoteStatus && !remoteStatus.reachable"
                  variant="destructive"
                >
                  <WifiOff class="h-3 w-3" />
                  离线 / 检查失败
                </Badge>
                <Badge v-else variant="outline">未检测远端</Badge>
              </div>

              <div class="flex flex-wrap items-center gap-x-5 gap-y-1 text-xs text-muted-foreground">
                <span>
                  服务器：
                  <strong class="font-medium text-foreground">
                    {{
                      boundServer
                        ? `${boundServer.name} (${boundServer.username}@${boundServer.host}:${boundServer.port})`
                        : '未绑定'
                    }}
                  </strong>
                </span>
                <span>
                  正式目录：
                  <code class="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-foreground">
                    {{ environment.remote_dir || '未配置远端路径' }}
                  </code>
                </span>
                <span v-if="environment.last_checked_at">
                  上次确认：{{ formatTime(environment.last_checked_at) }}
                </span>
              </div>

              <div
                v-if="remoteStatus?.error"
                class="flex items-center gap-1.5 text-xs text-destructive"
              >
                <AlertTriangle class="h-3.5 w-3.5 shrink-0" />
                <span>{{ remoteStatus.error }}</span>
              </div>
            </div>

            <div class="flex items-center gap-2">
              <Button variant="outline" size="sm" @click="emit('edit-env', environment)">
                <Settings2 class="h-3.5 w-3.5" />
                <span>配置目标</span>
              </Button>
              <Button
                variant="outline"
                size="sm"
                :disabled="inspectingRemote || !environment.server_id || !environment.remote_dir"
                @click="emit('inspect-remote')"
              >
                <Loader2 v-if="inspectingRemote" class="h-3.5 w-3.5 animate-spin" />
                <Activity v-else class="h-3.5 w-3.5" />
                <span>{{ inspectingRemote ? '巡检中...' : '检测远端状态' }}</span>
              </Button>
            </div>
          </div>

          <!-- Three-directory state indicator -->
          <div
            v-if="environment.remote_dir"
            class="mt-3 grid grid-cols-1 gap-2 border-t border-border pt-3 sm:grid-cols-3"
          >
            <div class="rounded border border-border bg-muted/40 px-3 py-2 text-[11px]">
              <div class="flex items-center justify-between text-muted-foreground">
                <span>当前正式目录</span>
                <Badge :variant="remoteStatus?.current?.exists ? 'success' : 'outline'">
                  {{ remoteStatus ? (remoteStatus.current.exists ? '存在' : '空/不存在') : '未知' }}
                </Badge>
              </div>
              <div class="mt-1 truncate font-mono text-[10px] text-foreground">
                {{ environment.remote_dir }}
              </div>
            </div>

            <div class="rounded border border-border bg-muted/40 px-3 py-2 text-[11px]">
              <div class="flex items-center justify-between text-muted-foreground">
                <span>上一回滚目录 (-bak)</span>
                <Badge :variant="remoteStatus?.previous?.exists ? 'default' : 'outline'">
                  {{
                    remoteStatus
                      ? remoteStatus.previous.exists
                        ? prevRelease?.commit_short_sha || '可回滚'
                        : '暂无'
                      : '未知'
                  }}
                </Badge>
              </div>
              <div class="mt-1 truncate font-mono text-[10px] text-foreground">
                {{ environment.remote_dir }}-bak
              </div>
            </div>

            <div class="rounded border border-border bg-muted/40 px-3 py-2 text-[11px]">
              <div class="flex items-center justify-between text-muted-foreground">
                <span>临时上传目录 (-temp)</span>
                <Badge :variant="remoteStatus?.staging?.exists ? 'warning' : 'outline'">
                  {{ remoteStatus ? (remoteStatus.staging.exists ? '有残留' : '干净') : '未知' }}
                </Badge>
              </div>
              <div class="mt-1 truncate font-mono text-[10px] text-foreground">
                {{ environment.remote_dir }}-temp
              </div>
            </div>
          </div>
        </section>

        <!-- Dual-column Build vs Deploy Comparison -->
        <div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
          <!-- Left: Local Build -->
          <section class="flex flex-col rounded-lg border border-border bg-card p-4 shadow-2xs">
            <div class="flex items-center justify-between border-b border-border pb-3">
              <div>
                <h2 class="text-xs font-semibold text-foreground">1. 独立隔离构建（仅生成产物）</h2>
                <p class="mt-0.5 text-[11px] text-muted-foreground">
                  在临时 git worktree 按精确 Commit SHA 打包，绝不修改业务仓库工作区
                </p>
              </div>
              <div class="flex items-center gap-2">
                <Button
                  v-if="isBuilding"
                  variant="destructive"
                  :disabled="stoppingBuild"
                  @click="emit('cancel-build')"
                >
                  <Loader2 v-if="stoppingBuild" class="h-3.5 w-3.5 animate-spin" />
                  <Square v-else class="h-3.5 w-3.5 fill-current" />
                  <span>{{ stoppingBuild ? '停止中...' : '停止构建' }}</span>
                </Button>
                <Button
                  v-else
                  variant="default"
                  :class="
                    versionDrift.kind === 'unbuilt' || versionDrift.kind === 'branch_diff'
                      ? 'ring-2 ring-amber-400/70'
                      : ''
                  "
                  :disabled="busy || !!sameProjectBusyForBuild || isProjectUnbound || !branch"
                  @click="emit('start-build')"
                >
                  <Loader2 v-if="sameProjectBusyForBuild" class="h-3.5 w-3.5 animate-spin" />
                  <Hammer v-else class="h-3.5 w-3.5" />
                  <span>
                    {{
                      sameProjectBusyForBuild
                        ? `等待 ${sameProjectBusyForBuild.environmentName} 完成...`
                        : versionDrift.kind === 'unbuilt'
                          ? '构建新提交'
                          : '开始构建'
                    }}
                  </span>
                </Button>
              </div>
            </div>

            <!-- Notice when another environment in the SAME project is currently busy -->
            <div
              v-if="sameProjectBusyForBuild"
              class="mt-3 flex items-center justify-between gap-2 rounded-md border border-amber-300 bg-amber-50 px-3 py-2 text-[11px] text-amber-900"
            >
              <div class="flex items-center gap-1.5 min-w-0">
                <Loader2 class="h-3.5 w-3.5 shrink-0 animate-spin text-amber-600" />
                <span class="truncate">
                  同项目「<strong>{{ sameProjectBusyForBuild.environmentName }}</strong>」正在{{
                    taskTypeLabel(sameProjectBusyForBuild.taskType)
                  }}中（共享隔离工作树，完成后即可启动当前环境）
                </span>
              </div>
              <button
                type="button"
                class="shrink-0 font-medium text-amber-900 underline hover:text-amber-700 cursor-pointer"
                @click="
                  emit('jump-to-env', {
                    projectId: sameProjectBusyForBuild.projectId,
                    environmentId: sameProjectBusyForBuild.environmentId,
                  })
                "
              >
                切过去查看
              </button>
            </div>

            <!-- Actionable banner when strict lockfile check blocked the build -->
            <div
              v-if="strictLockfileBlockedReason && !busy"
              class="mt-3 rounded-md border border-red-300 bg-red-50/90 px-3 py-2.5 text-[11px] text-red-900 space-y-2"
            >
              <div class="flex items-start gap-2">
                <ShieldAlert class="mt-0.5 h-4 w-4 shrink-0 text-red-600" />
                <div class="space-y-1">
                  <div class="font-semibold text-red-950">严格锁文件校验已中止本次构建</div>
                  <p class="leading-relaxed text-red-900/90">{{ strictLockfileBlockedReason }}</p>
                </div>
              </div>
              <div class="flex flex-wrap items-center justify-end gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  class="h-7 border-red-300 bg-white text-[11px] text-red-900 hover:bg-red-100"
                  @click="emit('rescan-project', project)"
                >
                  <RefreshCw class="h-3 w-3" />
                  <span>重扫 / 切包管理器</span>
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  class="h-7 border-amber-400 bg-amber-50 text-[11px] text-amber-900 hover:bg-amber-100"
                  :disabled="!branch || !!sameProjectBusyForBuild"
                  @click="lockfileConfirmMode = 'once'"
                >
                  <AlertTriangle class="h-3 w-3" />
                  <span>仅本次降级重试</span>
                </Button>
              </div>
            </div>

            <!-- Warning banner when local/remote branch is out of sync -->
            <div
              v-if="branch && hasBranchDiff"
              class="mt-3 flex items-start gap-2 rounded-md border border-amber-300 bg-amber-50 px-3 py-2 text-[11px] text-amber-900"
            >
              <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600" />
              <div>
                <div class="font-medium">
                  当前分支本地与远端不同步（
                  <span v-if="branch.behind_count > 0">待拉取 {{ branch.behind_count }}↓</span>
                  <span v-if="branch.behind_count > 0 && branch.ahead_count > 0"> / </span>
                  <span v-if="branch.ahead_count > 0">未推送 {{ branch.ahead_count }}↑</span>
                  ）
                </div>
                <div class="mt-0.5 text-amber-800/90">
                  本次构建目标为
                  <code class="font-mono font-semibold">{{ branch.is_remote ? `${project.remote_name}/${branch.name}` : branch.name }}</code>
                  （<code class="font-mono">{{ branch.short_sha }}</code>
                  <template v-if="branch.local_sha && branch.remote_sha && branch.local_sha !== branch.remote_sha">
                    ，本地工作区为 <code class="font-mono">{{ branch.local_sha }}</code>
                  </template>
                  ）。如刚改了代码或需同步远端最新提交，可点击上方「对比远端」或「拉取/推送」。
                </div>
              </div>
            </div>

            <div
              class="mt-3 rounded-md border p-3 text-xs space-y-1.5 transition-colors"
              :class="
                versionDrift.kind === 'unbuilt' || versionDrift.kind === 'branch_diff'
                  ? 'border-amber-300 bg-amber-50/50'
                  : versionDrift.kind === 'pending_deploy'
                    ? 'border-blue-300/80 bg-blue-50/40'
                    : 'border-border bg-muted/40'
              "
            >
              <div class="flex flex-wrap items-center justify-between gap-1.5">
                <span class="text-muted-foreground">构建分支 / SHA</span>
                <div v-if="branch" class="flex flex-wrap items-center gap-1.5">
                  <span class="font-mono font-medium text-foreground">
                    {{ branch.name }} @ {{ branch.short_sha }}
                  </span>
                  <Badge
                    v-if="versionDrift.kind === 'unbuilt'"
                    variant="warning"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    新提交 · 未构建
                  </Badge>
                  <Badge
                    v-else-if="versionDrift.kind === 'branch_diff'"
                    variant="warning"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    跨分支
                  </Badge>
                  <Badge
                    v-else-if="versionDrift.kind === 'pending_deploy'"
                    variant="default"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    已构建 · 待发布
                  </Badge>
                  <Badge
                    v-else-if="versionDrift.kind === 'synced'"
                    variant="success"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    与线上一致
                  </Badge>
                </div>
                <span v-else class="text-amber-600">请先选择或拉取分支</span>
              </div>
              <div v-if="branch" class="truncate text-[11px] text-muted-foreground" :title="branch.subject">
                提交信息：{{ branch.subject }}（{{ branch.author }}）
              </div>
              <div class="flex items-center justify-between text-[11px]">
                <span class="text-muted-foreground">执行命令</span>
                <code class="font-mono text-foreground">
                  {{ project.package_manager }} run {{ environment.script_name }}
                </code>
              </div>
              <div class="flex items-center justify-between text-[11px]">
                <span class="text-muted-foreground">产物输出目录</span>
                <button
                  type="button"
                  class="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono text-primary hover:bg-primary/10 hover:underline transition-colors cursor-pointer"
                  :title="
                    selectedArtifact
                      ? `在资源管理器中打开已归档产物 ${selectedArtifact.commit_short_sha} 的 ${environment.out_dir}/ 文件夹`
                      : `在资源管理器中打开项目本地 ${environment.out_dir}/ 文件夹`
                  "
                  @click="emit('open-output-dir', selectedArtifact?.id ?? null)"
                >
                  <FolderOpen class="h-3 w-3" />
                  <span>{{ environment.out_dir }}/</span>
                </button>
              </div>
              <div class="flex items-center justify-between text-[11px]">
                <span class="text-muted-foreground">Node 构建内存</span>
                <button
                  type="button"
                  class="rounded px-1.5 py-0.5 font-mono text-foreground hover:bg-secondary hover:text-primary transition-colors cursor-pointer"
                  :title="
                    buildNodeMemoryMb && buildNodeMemoryMb > 0
                      ? `全局配置：--max-old-space-size=${buildNodeMemoryMb}（点击调整）`
                      : `跟随系统（来源：${detectedNodeMemorySource || '系统检测'}，点击调整）`
                  "
                  @click="emit('open-storage')"
                >
                  {{
                    buildNodeMemoryMb && buildNodeMemoryMb > 0
                      ? `${buildNodeMemoryMb} MB (全局配置)`
                      : detectedNodeMemoryMb
                        ? `跟随系统 (${detectedNodeMemoryMb} MB)`
                        : '跟随系统 / 注册表'
                  }}
                </button>
              </div>
              <div class="flex items-center justify-between gap-2 text-[11px]">
                <span class="text-muted-foreground">锁文件策略</span>
                <div class="flex items-center gap-1.5">
                  <Badge
                    v-if="!project.allow_lockfile_fallback"
                    variant="outline"
                    class="px-1.5 py-0 text-[10px] border-emerald-300/80 bg-emerald-50/70 text-emerald-800"
                  >
                    <Lock class="mr-0.5 h-2.5 w-2.5" />
                    严格模式
                  </Badge>
                  <Badge
                    v-else
                    variant="warning"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    <AlertTriangle class="mr-0.5 h-2.5 w-2.5" />
                    允许非严格降级
                  </Badge>
                  <button
                    v-if="!project.allow_lockfile_fallback"
                    type="button"
                    class="rounded px-1.5 py-0.5 text-[10px] text-muted-foreground hover:bg-amber-50 hover:text-amber-900 transition-colors cursor-pointer"
                    :disabled="busy"
                    title="为该项目显式开启非严格锁文件降级（允许无锁或锁过期时降级安装）"
                    @click="lockfileConfirmMode = 'project'"
                  >
                    开启降级
                  </button>
                  <button
                    v-else
                    type="button"
                    class="rounded px-1.5 py-0.5 text-[10px] text-emerald-700 hover:bg-emerald-50 font-medium transition-colors cursor-pointer"
                    :disabled="busy"
                    title="关闭降级开关，恢复默认严格锁文件校验"
                    @click="emit('toggle-lockfile-fallback', false)"
                  >
                    恢复严格
                  </button>
                </div>
              </div>
            </div>

            <!-- Archived Artifacts List -->
            <div class="mt-4 flex items-center justify-between text-xs font-medium text-foreground">
              <span>已归档构建产物（{{ artifacts.length }}）</span>
              <span class="text-[11px] font-normal text-muted-foreground">点击选择待部署版本</span>
            </div>

            <div class="mt-2 max-h-52 flex-1 space-y-1.5 overflow-y-auto pr-0.5">
              <div
                v-if="artifacts.length === 0"
                class="rounded border border-dashed border-border py-8 text-center text-xs text-muted-foreground"
              >
                暂无本环境构建产物，请点击「开始构建」
              </div>

              <div
                v-for="art in artifacts"
                :key="art.id"
                role="button"
                tabindex="0"
                class="rounded-md border p-2.5 text-xs transition-colors cursor-pointer"
                :class="
                  selectedArtifact?.id === art.id
                    ? 'border-primary bg-accent/50'
                    : 'border-border bg-card hover:bg-muted/50'
                "
                @click="emit('select-artifact', art.id)"
              >
                <div class="flex items-center justify-between gap-2">
                  <div class="flex flex-wrap items-center gap-1.5 min-w-0">
                    <Badge variant="default" class="font-mono">{{ art.commit_short_sha }}</Badge>
                    <span class="font-medium text-foreground truncate max-w-32" :title="art.branch">
                      {{ art.branch }}
                    </span>
                    <Badge
                      v-if="isLatestBranchArtifact(art)"
                      variant="default"
                      class="text-[10px]"
                      :title="`与 ${art.branch} 分支最新提交一致`"
                    >
                      最新版本
                    </Badge>
                    <Badge
                      v-if="isLiveRemoteArtifact(art)"
                      variant="success"
                      class="text-[10px] bg-emerald-600 text-white border-emerald-600"
                    >
                      线上版本
                    </Badge>
                    <Badge
                      v-if="isLiveRemoteArtifact(art) && hasVersionDrift && !isLatestBranchArtifact(art)"
                      variant="warning"
                      class="text-[10px]"
                      :title="`当前分支已推进至 ${versionDrift.branchShortSha}，该线上版本非最新提交`"
                    >
                      非最新提交
                    </Badge>
                  </div>
                  <span class="shrink-0 text-[11px] text-muted-foreground">
                    {{ formatTime(art.built_at) }}
                  </span>
                </div>
                <div class="mt-1 truncate text-[11px] text-muted-foreground">
                  {{ art.commit_message }}
                </div>
                <div class="mt-1.5 flex items-center justify-between gap-2 font-mono text-[10px] text-muted-foreground">
                  <span>{{ art.file_count }} 文件 · {{ formatBytes(art.total_bytes) }}</span>
                  <div class="flex items-center gap-2">
                    <span>SHA256: {{ art.archive_sha256.slice(0, 12) }}</span>
                    <button
                      type="button"
                      class="inline-flex items-center gap-0.5 rounded px-1 py-0.5 font-sans text-primary hover:bg-primary/10 cursor-pointer"
                      :title="`打开此构建产物的 ${environment.out_dir}/ 文件夹`"
                      @click.stop="emit('open-output-dir', art.id)"
                    >
                      <FolderOpen class="h-3 w-3" />
                      <span>目录</span>
                    </button>
                    <button
                      type="button"
                      class="inline-flex items-center rounded p-0.5 text-muted-foreground hover:bg-red-50 hover:text-red-600 cursor-pointer"
                      title="删除此归档产物"
                      @click.stop="emit('delete-artifact', art)"
                    >
                      <Trash2 class="h-3 w-3" />
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </section>

          <!-- Right: Deploy & Rollback Comparison -->
          <section class="flex flex-col rounded-lg border border-border bg-card p-4 shadow-2xs">
            <div class="flex items-center justify-between gap-2 border-b border-border pb-3">
              <div>
                <h2 class="text-xs font-semibold text-foreground">2. 版本对照与远端发布 / 回滚</h2>
                <p class="mt-0.5 text-[11px] text-muted-foreground">
                  先传至 -temp 并校验完整性，再原子轮换至正式目录并保留 -bak
                </p>
              </div>
              <Button
                variant="outline"
                size="sm"
                :disabled="!selectedArtifact || !environment.server_id || !environment.remote_dir || !!comparingDiff"
                title="逐文件比对当前选中产物与线上正式目录的所有文件 SHA256 差异"
                @click="selectedArtifact && emit('compare-remote-diff', selectedArtifact)"
              >
                <Loader2 v-if="comparingDiff" class="h-3.5 w-3.5 animate-spin" />
                <FileDiff v-else class="h-3.5 w-3.5" />
                <span>{{ comparingDiff ? '比对中...' : '对比文件差异' }}</span>
              </Button>
            </div>

            <!-- Version comparison notice inside Card 2 -->
            <div
              v-if="selectedArtifact && versionDrift.kind !== 'unknown'"
              class="mt-3 rounded-md border px-3 py-2 text-[11px]"
              :class="
                isLiveRemoteArtifact(selectedArtifact) && hasVersionDrift
                  ? versionDrift.kind === 'pending_deploy'
                    ? 'border-blue-200 bg-blue-50/70 text-blue-900'
                    : 'border-amber-300 bg-amber-50/80 text-amber-900'
                  : !isLiveRemoteArtifact(selectedArtifact)
                    ? 'border-blue-200 bg-blue-50/70 text-blue-900'
                    : 'border-emerald-200 bg-emerald-50/70 text-emerald-800'
              "
            >
              <template v-if="isLiveRemoteArtifact(selectedArtifact) && (versionDrift.kind === 'unbuilt' || versionDrift.kind === 'branch_diff')">
                当前选中的待部署产物 <code class="font-mono font-semibold">{{ selectedArtifact.commit_short_sha }}</code> 已是线上旧版，但分支最新为
                <code class="font-mono font-semibold">{{ versionDrift.branchShortSha }}</code>，请先在左侧重新构建。
              </template>
              <template v-else-if="isLiveRemoteArtifact(selectedArtifact) && versionDrift.kind === 'pending_deploy' && versionDrift.matchingArtifact">
                分支最新提交 <code class="font-mono font-semibold">{{ versionDrift.branchShortSha }}</code> 已构建完成，
                <button
                  type="button"
                  class="font-semibold underline hover:text-blue-700 cursor-pointer"
                  @click="emit('select-artifact', versionDrift.matchingArtifact.id)"
                >
                  点此切换选中最新产物
                </button>
                即可发布。
              </template>
              <template v-else-if="!isLiveRemoteArtifact(selectedArtifact)">
                将从线上 <code class="font-mono font-semibold">{{ versionDrift.liveShortSha }}</code> 更新至待部署产物
                <code class="font-mono font-semibold">{{ selectedArtifact.commit_short_sha }}</code>
                <span v-if="isLatestBranchArtifact(selectedArtifact)">（分支最新提交）</span>。
              </template>
              <template v-else>
                线上当前版本与当前分支最新提交一致，无需重复发布。
              </template>
            </div>

            <div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
              <!-- Pending Artifact Box -->
              <div class="rounded-md border border-border bg-muted/30 p-3 text-xs space-y-1.5">
                <div class="flex items-center justify-between gap-1.5">
                  <span class="text-[11px] font-semibold text-primary">待部署产物</span>
                  <div class="flex items-center gap-1">
                    <Badge
                      v-if="selectedArtifact && isLatestBranchArtifact(selectedArtifact)"
                      variant="default"
                      class="px-1 py-0 text-[10px]"
                      :title="`与 ${selectedArtifact.branch} 分支最新提交一致`"
                    >
                      最新版本
                    </Badge>
                    <Badge
                      v-if="selectedArtifact && isLiveRemoteArtifact(selectedArtifact)"
                      variant="success"
                      class="px-1 py-0 text-[10px] bg-emerald-600 text-white border-emerald-600"
                    >
                      线上版本
                    </Badge>
                  </div>
                </div>
                <template v-if="selectedArtifact">
                  <div class="font-mono text-sm font-semibold text-foreground">
                    {{ selectedArtifact.commit_short_sha }}
                  </div>
                  <div class="truncate text-[11px] text-muted-foreground" :title="selectedArtifact.branch">
                    分支：{{ selectedArtifact.branch }}
                  </div>
                  <div class="text-[11px] text-muted-foreground">
                    构建：{{ formatTime(selectedArtifact.built_at) }}
                  </div>
                  <div class="truncate font-mono text-[10px] text-muted-foreground">
                    Hash: {{ selectedArtifact.archive_sha256.slice(0, 16) }}
                  </div>
                </template>
                <div v-else class="py-4 text-xs text-muted-foreground">尚未选择构建产物</div>
              </div>

              <!-- Live Remote Box -->
              <div
                class="rounded-md border p-3 text-xs space-y-1.5"
                :class="
                  hasVersionDrift
                    ? 'border-amber-300/90 bg-amber-50/40'
                    : 'border-border bg-muted/30'
                "
              >
                <div class="flex items-center justify-between gap-1.5">
                  <span class="text-[11px] font-semibold text-emerald-700">线上当前版本</span>
                  <div class="flex items-center gap-1">
                    <Badge
                      v-if="hasVersionDrift"
                      variant="warning"
                      class="px-1 py-0 text-[10px]"
                      :title="`当前分支为 ${versionDrift.branchName} @ ${versionDrift.branchShortSha}`"
                    >
                      落后分支
                    </Badge>
                    <Badge
                      v-if="remoteCurrent?.metadata_tampered"
                      variant="warning"
                      class="px-1 py-0 text-[10px]"
                      title="远端实际 index.html 或文件数量与 .fe-packing-release.json 记录不符，可能已被外部工具覆盖"
                    >
                      已被外部覆盖
                    </Badge>
                    <Badge
                      v-else-if="!remoteRelease && (remoteCurrent?.detected_commit_sha || remoteCurrent?.matched_commit_short_sha)"
                      variant="outline"
                      class="px-1 py-0 text-[10px] border-blue-300 text-blue-700 bg-blue-50"
                    >
                      {{ remoteCurrent?.detected_commit_sha ? '嵌入版本标识' : '内容指纹匹配' }}
                    </Badge>
                  </div>
                </div>

                <!-- Case 1: Valid FE Packing metadata (not tampered) -->
                <template v-if="remoteRelease && !remoteCurrent?.metadata_tampered">
                  <div class="font-mono text-sm font-semibold text-foreground">
                    {{ remoteRelease.commit_short_sha }}
                  </div>
                  <div class="truncate text-[11px] text-muted-foreground" :title="remoteRelease.branch">
                    分支：{{ remoteRelease.branch }}
                  </div>
                  <div class="text-[11px] text-muted-foreground">
                    部署：{{ formatTime(remoteRelease.deployed_at) }}
                  </div>
                  <div class="truncate font-mono text-[10px] text-muted-foreground">
                    <template v-if="remoteCurrent?.index_html_sha256">
                      index: {{ remoteCurrent.index_html_sha256.slice(0, 12) }} · {{ remoteCurrent.file_count ?? '-' }} 文件
                    </template>
                    <template v-else>
                      操作人: {{ remoteRelease.operator }}
                    </template>
                  </div>
                </template>

                <!-- Case 2: Tampered or non-FE-Packing upload, but embedded commit / local fingerprint matched -->
                <template v-else-if="remoteCurrent?.exists && (remoteCurrent.detected_commit_sha || remoteCurrent.matched_commit_short_sha)">
                  <div class="font-mono text-sm font-semibold text-foreground">
                    {{ (remoteCurrent.detected_commit_sha || remoteCurrent.matched_commit_short_sha || '').slice(0, 8) }}
                  </div>
                  <div class="truncate text-[11px] text-muted-foreground">
                    分支：{{ remoteCurrent.detected_branch || remoteCurrent.matched_branch || '未知' }}
                  </div>
                  <div v-if="remoteCurrent.index_html_mtime" class="text-[11px] text-muted-foreground">
                    修改：{{ formatTime(remoteCurrent.index_html_mtime) }}
                  </div>
                  <div class="truncate font-mono text-[10px] text-muted-foreground">
                    <template v-if="remoteCurrent.index_html_sha256">
                      index: {{ remoteCurrent.index_html_sha256.slice(0, 12) }} · {{ remoteCurrent.file_count ?? '-' }} 文件
                    </template>
                  </div>
                </template>

                <!-- Case 3: Remote dir exists without metadata or recognized version -->
                <template v-else-if="remoteStatus?.reachable && remoteCurrent?.exists">
                  <div class="text-[11px] font-medium text-amber-800">
                    {{
                      remoteCurrent.metadata_tampered
                        ? '线上文件已被外部覆盖（旧发布记录已失效）'
                        : '非 FE Packing 上传（未检测到版本标识）'
                    }}
                  </div>
                  <div v-if="remoteCurrent.index_html_mtime" class="text-[11px] text-muted-foreground">
                    文件时间：{{ formatTime(remoteCurrent.index_html_mtime) }}
                  </div>
                  <div v-if="remoteCurrent.index_html_sha256" class="truncate font-mono text-[10px] text-muted-foreground">
                    index: {{ remoteCurrent.index_html_sha256.slice(0, 12) }} · {{ remoteCurrent.file_count ?? '-' }} 文件
                  </div>
                  <div class="text-[10px] text-muted-foreground">
                    可点击右上角「对比文件差异」核验线上文件
                  </div>
                </template>

                <div v-else class="py-4 text-xs text-muted-foreground">
                  {{
                    remoteStatus?.reachable
                      ? '远端目录尚为空'
                      : '点击「检测远端状态」获取线上版本'
                  }}
                </div>
              </div>
            </div>

            <div
              v-if="!environment.server_id || !environment.remote_dir"
              class="mt-3 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800"
            >
              请先点击上方「配置目标」，为该环境绑定 SSH 服务器和远端部署目录后再执行部署。
            </div>

            <div class="mt-auto pt-4 flex flex-wrap items-center gap-2.5 border-t border-border">
              <Button
                variant="default"
                size="lg"
                class="flex-1"
                :disabled="!canDeploy"
                @click="selectedArtifact && emit('request-deploy', selectedArtifact)"
              >
                <Loader2 v-if="isDeploying" class="h-4 w-4 animate-spin" />
                <Rocket v-else class="h-4 w-4" />
                <span>{{ isDeploying ? '部署中...' : `部署到 ${environment.display_name}` }}</span>
              </Button>

              <Button
                variant="outline"
                size="lg"
                :disabled="!canRollback"
                title="保留当前问题版本至 -failed-* 并将 -bak 恢复为正式目录"
                @click="emit('request-rollback')"
              >
                <Loader2 v-if="isRollingBack" class="h-4 w-4 animate-spin" />
                <RotateCcw v-else class="h-4 w-4" />
                <span>{{ isRollingBack ? '回滚中...' : '回滚到上一版本' }}</span>
              </Button>
            </div>
          </section>
        </div>

        <!-- Embedded Terminal Output inside main workspace -->
        <TerminalDrawer
          :logs="logs"
          :active-task-label="activeTaskLabel"
          :running="terminalRunning ?? busy"
          :can-stop="terminalCanStop ?? isBuilding"
          :stopping="terminalStopping ?? stoppingBuild"
          :tabs="terminalTabs"
          :active-tab-env-id="activeTerminalEnvId"
          :jump-target="terminalJumpTarget"
          :last-status="lastTaskStatus"
          :last-exit-code="lastTaskExitCode"
          @clear="emit('clear-logs')"
          @stop="emit('cancel-terminal-build')"
          @select-tab="(envId) => emit('select-terminal-tab', envId)"
          @dismiss-tab="(envId) => emit('dismiss-terminal-tab', envId)"
          @jump-to-env="(target) => emit('jump-to-env', target)"
        />
      </div>

      <!-- History Tab -->
      <div v-else class="flex-1 overflow-y-auto p-5 space-y-4">
        <div class="rounded-lg border border-border bg-card overflow-hidden">
          <table class="w-full text-left text-xs">
            <thead class="border-b border-border bg-muted/60 text-[11px] text-muted-foreground">
              <tr>
                <th class="px-3.5 py-2.5 font-medium">类型</th>
                <th class="px-3.5 py-2.5 font-medium">状态</th>
                <th class="px-3.5 py-2.5 font-medium">分支 / SHA</th>
                <th class="px-3.5 py-2.5 font-medium">命令摘要</th>
                <th class="px-3.5 py-2.5 font-medium">版本变更</th>
                <th class="px-3.5 py-2.5 font-medium">操作人 / 时间</th>
                <th class="px-3.5 py-2.5 font-medium">耗时</th>
                <th class="px-3.5 py-2.5 text-right font-medium">日志</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-border">
              <tr v-if="tasks.length === 0">
                <td colspan="8" class="px-4 py-10 text-center text-muted-foreground">
                  暂无任务执行记录
                </td>
              </tr>
              <tr v-for="t in tasks" :key="t.id" class="hover:bg-muted/30">
                <td class="px-3.5 py-2.5 font-medium capitalize">{{ t.task_type }}</td>
                <td class="px-3.5 py-2.5">
                  <Badge
                    :variant="
                      t.status === 'success'
                        ? 'success'
                        : t.status === 'failed'
                          ? 'destructive'
                          : t.status === 'cancelled'
                            ? 'warning'
                            : 'default'
                    "
                  >
                    {{ t.status === 'cancelled' ? '已停止' : t.status }}
                  </Badge>
                </td>
                <td class="px-3.5 py-2.5 font-mono text-[11px]">
                  <span v-if="t.branch">{{ t.branch }}</span>
                  <span v-if="t.commit_sha"> @ {{ t.commit_sha.slice(0, 7) }}</span>
                  <span v-if="!t.branch && !t.commit_sha">—</span>
                </td>
                <td class="max-w-xs truncate px-3.5 py-2.5 font-mono text-[11px]" :title="t.command_summary">
                  {{ t.command_summary }}
                </td>
                <td class="px-3.5 py-2.5 font-mono text-[11px]">
                  <span v-if="t.remote_version_before || t.remote_version_after">
                    {{ t.remote_version_before ?? '空' }} → {{ t.remote_version_after ?? '—' }}
                  </span>
                  <span v-else>—</span>
                </td>
                <td class="px-3.5 py-2.5 text-[11px] text-muted-foreground">
                  <div>{{ t.operator }}</div>
                  <div class="flex items-center gap-1">
                    <Clock class="h-3 w-3" />
                    {{ formatTime(t.started_at) }}
                  </div>
                </td>
                <td class="px-3.5 py-2.5 font-mono text-[11px]">
                  {{ formatDuration(t.duration_ms) }}
                </td>
                <td class="px-3.5 py-2.5 text-right">
                  <Button variant="ghost" size="sm" @click="emit('view-task-log', t)">
                    <FileText class="h-3.5 w-3.5" />
                    <span>查看</span>
                  </Button>
                </td>
              </tr>
            </tbody>
          </table>
        </div>

        <TerminalDrawer
          v-if="logs.length > 0 || (terminalRunning ?? busy) || (terminalTabs?.length ?? 0) > 0"
          :logs="logs"
          :active-task-label="activeTaskLabel"
          :running="terminalRunning ?? busy"
          :can-stop="terminalCanStop ?? isBuilding"
          :stopping="terminalStopping ?? stoppingBuild"
          :tabs="terminalTabs"
          :active-tab-env-id="activeTerminalEnvId"
          :jump-target="terminalJumpTarget"
          :last-status="lastTaskStatus"
          :last-exit-code="lastTaskExitCode"
          @clear="emit('clear-logs')"
          @stop="emit('cancel-terminal-build')"
          @select-tab="(envId) => emit('select-terminal-tab', envId)"
          @dismiss-tab="(envId) => emit('dismiss-terminal-tab', envId)"
          @jump-to-env="(target) => emit('jump-to-env', target)"
        />
      </div>
    </div>

    <Dialog
      :open="lockfileConfirmMode !== null"
      :title="
        lockfileConfirmMode === 'once'
          ? '确认仅本次以非严格锁文件模式重试'
          : '确认开启项目级非严格锁文件降级'
      "
      :description="
        lockfileConfirmMode === 'once'
          ? '本次构建将临时允许在缺锁或锁不同步时降级安装依赖，不会修改项目默认的严格模式设置'
          : '开启后该项目在缺少锁文件或锁文件过期时会自动降级安装依赖（改动仅限隔离 worktree，不污染本地仓库）'
      "
      max-width-class="max-w-md"
      @update:open="(v) => { if (!v) lockfileConfirmMode = null }"
    >
      <div class="space-y-2.5 text-xs">
        <div class="flex items-start gap-2 rounded-md border border-amber-300 bg-amber-50 px-3 py-2 text-amber-900">
          <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-amber-600" />
          <div class="space-y-1">
            <div class="font-semibold">注意：非严格安装存在依赖版本漂移风险</div>
            <p class="leading-relaxed">
              当锁文件缺失或与 <code class="font-mono">package.json</code> 不同步时，包管理器会按语义化版本区间（如 <code class="font-mono">^</code>）重新解析上游新版本，可能导致构建异常或与本地行为不一致。
            </p>
          </div>
        </div>
        <div
          v-if="environment?.is_prod"
          class="flex items-start gap-2 rounded-md border border-red-300 bg-red-50 px-3 py-2 text-red-900"
        >
          <ShieldAlert class="mt-0.5 h-4 w-4 shrink-0 text-red-600" />
          <span>当前为 <strong>正式/生产环境</strong>，强烈建议优先在仓库中提交完整同步的锁文件后再打包发布。</span>
        </div>
      </div>
      <template #footer>
        <Button variant="outline" @click="lockfileConfirmMode = null">取消</Button>
        <Button variant="default" @click="confirmLockfileFallbackAction">
          {{ lockfileConfirmMode === 'once' ? '确认本次降级重试' : '确认开启项目降级' }}
        </Button>
      </template>
    </Dialog>
  </main>
</template>
