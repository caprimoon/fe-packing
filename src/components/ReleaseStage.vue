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
  FileText,
  GitBranch,
  Hammer,
  History,
  Loader2,
  RefreshCw,
  RotateCcw,
  Rocket,
  Server,
  Settings2,
  ShieldAlert,
  AlertTriangle,
  Wifi,
  WifiOff,
} from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import TerminalDrawer from '@/components/TerminalDrawer.vue'
import type {
  ArtifactRecord,
  BranchInfo,
  EnvironmentRecord,
  ProjectRecord,
  ServerProfile,
  TaskLogEvent,
  TaskRecord,
} from '@/types/ipc'
import { formatBytes, formatDuration, formatTime } from '@/lib/utils'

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
  inspectingRemote: boolean
  logs: TaskLogEvent[]
  activeTaskLabel: string | null
  lastTaskStatus: string | null
  lastTaskExitCode: number | null
}>()

const emit = defineEmits<{
  (e: 'select-branch', branchName: string): void
  (e: 'refresh-branches'): void
  (e: 'pull-branch'): void
  (e: 'start-build'): void
  (e: 'select-artifact', artifactId: string): void
  (e: 'inspect-remote'): void
  (e: 'request-deploy', artifact: ArtifactRecord): void
  (e: 'request-rollback'): void
  (e: 'edit-env', env: EnvironmentRecord): void
  (e: 'view-task-log', task: TaskRecord): void
  (e: 'clear-logs'): void
}>()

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
const remoteRelease = computed(() => remoteStatus.value?.current?.release ?? null)
const prevRelease = computed(() => remoteStatus.value?.previous?.release ?? null)

const masterBranch = computed(() => {
  return (
    props.branches.find((b) => b.name === 'master') ??
    props.branches.find((b) => b.name === 'main') ??
    null
  )
})

function isLatestMasterArtifact(art: ArtifactRecord): boolean {
  const m = masterBranch.value
  if (!m) return false
  return art.commit_sha === m.commit_sha || art.commit_short_sha === m.short_sha
}

function isLiveRemoteArtifact(art: ArtifactRecord): boolean {
  const live = remoteRelease.value
  if (!live) return false
  return (
    (!!live.artifact_id && live.artifact_id === art.id) ||
    live.commit_sha === art.commit_sha ||
    (!!live.archive_sha256 && live.archive_sha256 === art.archive_sha256)
  )
}

const isBuilding = computed(() => props.busy && props.activeTaskType === 'build')
const isDeploying = computed(() => props.busy && props.activeTaskType === 'deploy')
const isRollingBack = computed(() => props.busy && props.activeTaskType === 'rollback')

const hasBranchDiff = computed(() => {
  if (!props.branch) return false
  return (props.branch.behind_count ?? 0) > 0 || (props.branch.ahead_count ?? 0) > 0
})

const canDeploy = computed(() => {
  return (
    !props.busy &&
    !!selectedArtifact.value &&
    !!props.environment?.server_id &&
    !!props.environment?.remote_dir
  )
})

const canRollback = computed(() => {
  return (
    !props.busy &&
    !!props.environment?.server_id &&
    !!props.environment?.remote_dir &&
    (remoteStatus.value?.previous?.exists ?? false)
  )
})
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
            :disabled="refreshingBranches || pullingBranch"
            title="执行 git fetch 刷新远端最新提交与差异（不修改本地工作区文件）"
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

      <!-- Workspace Tab -->
      <div v-if="activeTab === 'workspace'" class="flex-1 overflow-y-auto p-5 space-y-4">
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
              <Button variant="default" :disabled="busy || !branch" @click="emit('start-build')">
                <Loader2 v-if="isBuilding" class="h-3.5 w-3.5 animate-spin" />
                <Hammer v-else class="h-3.5 w-3.5" />
                <span>{{ isBuilding ? '构建中...' : '开始构建' }}</span>
              </Button>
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

            <div class="mt-3 rounded-md border border-border bg-muted/40 p-3 text-xs space-y-1.5">
              <div class="flex items-center justify-between">
                <span class="text-muted-foreground">构建分支 / SHA</span>
                <span v-if="branch" class="font-mono font-medium text-foreground">
                  {{ branch.name }} @ {{ branch.short_sha }}
                </span>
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
                <code class="font-mono text-foreground">{{ environment.out_dir }}/</code>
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
                    <Badge v-if="isLatestMasterArtifact(art)" variant="default" class="text-[10px]">
                      最新版本
                    </Badge>
                    <Badge
                      v-if="isLiveRemoteArtifact(art)"
                      variant="success"
                      class="text-[10px] bg-emerald-600 text-white border-emerald-600"
                    >
                      线上版本
                    </Badge>
                  </div>
                  <span class="shrink-0 text-[11px] text-muted-foreground">
                    {{ formatTime(art.built_at) }}
                  </span>
                </div>
                <div class="mt-1 truncate text-[11px] text-muted-foreground">
                  {{ art.commit_message }}
                </div>
                <div class="mt-1.5 flex items-center justify-between font-mono text-[10px] text-muted-foreground">
                  <span>{{ art.file_count }} 文件 · {{ formatBytes(art.total_bytes) }}</span>
                  <span>SHA256: {{ art.archive_sha256.slice(0, 12) }}</span>
                </div>
              </div>
            </div>
          </section>

          <!-- Right: Deploy & Rollback Comparison -->
          <section class="flex flex-col rounded-lg border border-border bg-card p-4 shadow-2xs">
            <div class="flex items-center justify-between border-b border-border pb-3">
              <div>
                <h2 class="text-xs font-semibold text-foreground">2. 版本对照与远端发布 / 回滚</h2>
                <p class="mt-0.5 text-[11px] text-muted-foreground">
                  先传至 -temp 并校验完整性，再原子轮换至正式目录并保留 -bak
                </p>
              </div>
            </div>

            <div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
              <!-- Pending Artifact Box -->
              <div class="rounded-md border border-border bg-muted/30 p-3 text-xs space-y-1.5">
                <div class="flex items-center justify-between gap-1.5">
                  <span class="text-[11px] font-semibold text-primary">待部署产物</span>
                  <div class="flex items-center gap-1">
                    <Badge
                      v-if="selectedArtifact && isLatestMasterArtifact(selectedArtifact)"
                      variant="default"
                      class="px-1 py-0 text-[10px]"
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
              <div class="rounded-md border border-border bg-muted/30 p-3 text-xs space-y-1.5">
                <div class="text-[11px] font-semibold text-emerald-700">线上当前版本</div>
                <template v-if="remoteRelease">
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
                    操作人: {{ remoteRelease.operator }}
                  </div>
                </template>
                <div v-else class="py-4 text-xs text-muted-foreground">
                  {{
                    remoteStatus?.reachable
                      ? remoteStatus.current.exists
                        ? '线上存在目录，但尚无 FE Packing 发布元数据'
                        : '远端目录尚为空'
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
          :running="busy"
          :last-status="lastTaskStatus"
          :last-exit-code="lastTaskExitCode"
          @clear="emit('clear-logs')"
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
                          : 'default'
                    "
                  >
                    {{ t.status }}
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
          v-if="logs.length > 0 || busy"
          :logs="logs"
          :active-task-label="activeTaskLabel"
          :running="busy"
          :last-status="lastTaskStatus"
          :last-exit-code="lastTaskExitCode"
          @clear="emit('clear-logs')"
        />
      </div>
    </div>
  </main>
</template>
