<script setup lang="ts">
import { computed, ref } from 'vue'
import { CheckCircle2, FolderOpen, GitBranch, HardDrive, Layers, Loader2, Settings2, RefreshCw, ShieldAlert, Trash2, XCircle } from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import type { EnvRunningSummary, EnvironmentRecord, ProjectRecord, ServerProfile } from '@/types/ipc'
import { formatTime, isUnboundRepoPath } from '@/lib/utils'

const props = defineProps<{
  project: ProjectRecord | null
  environments: EnvironmentRecord[]
  selectedEnvironmentId: string | null
  servers: ServerProfile[]
  runningByEnv?: Record<string, EnvRunningSummary>
}>()

const emit = defineEmits<{
  (e: 'select-env', envId: string): void
  (e: 'edit-env', env: EnvironmentRecord): void
  (e: 'rescan-project', project: ProjectRecord): void
  (e: 'rebind-project', project: ProjectRecord): void
  (e: 'clean-project-worktree', project: ProjectRecord): void
  (e: 'delete-project', project: ProjectRecord): void
}>()

const confirmDeleteOpen = ref(false)
const projectUnbound = computed(() =>
  props.project ? isUnboundRepoPath(props.project.repo_path) : false,
)

function effectiveBranch(env: EnvironmentRecord): string {
  return env.default_branch?.trim() || props.project?.default_branch?.trim() || ''
}

function shaMatches(a?: string | null, b?: string | null): boolean {
  const x = a?.trim().toLowerCase()
  const y = b?.trim().toLowerCase()
  if (!x || !y) return false
  return x === y || x.startsWith(y) || y.startsWith(x)
}

function envDriftState(env: EnvironmentRecord): 'drift' | 'synced' | 'unknown' {
  const cur = env.last_remote_status?.current
  if (!cur?.exists) return 'unknown'
  const liveSha =
    (cur.release && !cur.metadata_tampered
      ? cur.release.commit_sha || cur.release.commit_short_sha
      : null) ||
    cur.detected_commit_sha ||
    cur.matched_commit_short_sha
  if (!liveSha) return 'unknown'
  const branchName = effectiveBranch(env)
  if (!branchName) return 'unknown'
  const branchInfo = props.project?.last_branches?.find((b) => b.name === branchName)
  if (!branchInfo?.commit_sha) return 'unknown'
  return shaMatches(branchInfo.commit_sha, liveSha) ? 'synced' : 'drift'
}

function envLiveShortSha(env: EnvironmentRecord): string | null {
  const cur = env.last_remote_status?.current
  if (!cur?.exists) return null
  if (cur.release && !cur.metadata_tampered) {
    return cur.release.commit_short_sha || cur.release.commit_sha?.slice(0, 9) || null
  }
  const fallback = cur.detected_commit_sha || cur.matched_commit_short_sha
  return fallback ? fallback.slice(0, 9) : null
}

function serverName(serverId: string | null): string {
  if (!serverId) return '未绑定服务器'
  return props.servers.find((s) => s.id === serverId)?.name ?? '未知服务器'
}
</script>

<template>
  <aside class="flex w-56 shrink-0 flex-col border-r border-border bg-card/70">
    <div class="flex items-center justify-between border-b border-border px-3 py-2.5">
      <div class="flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <Layers class="h-3.5 w-3.5 text-primary" />
        <span>打包环境</span>
      </div>
      <div v-if="project" class="flex items-center gap-1">
        <Button
          v-if="projectUnbound"
          variant="outline"
          size="sm"
          class="h-6 px-1.5 text-[11px] border-amber-300 bg-amber-50 text-amber-800 hover:bg-amber-100"
          title="选择本机对应的前端项目文件夹完成绑定"
          @click="emit('rebind-project', project)"
        >
          <FolderOpen class="h-3 w-3" />
          <span>绑定目录</span>
        </Button>
        <Button
          v-else
          variant="ghost"
          size="sm"
          class="h-6 px-1.5 text-[11px]"
          title="重新扫描 package.json 勾选构建脚本"
          @click="emit('rescan-project', project)"
        >
          <RefreshCw class="h-3 w-3" />
          <span>重扫</span>
        </Button>
        <Button
          variant="ghost"
          size="sm"
          class="h-6 px-1.5 text-destructive hover:text-destructive"
          title="移除此项目配置（不删除本地源码）"
          @click="confirmDeleteOpen = true"
        >
          <Trash2 class="h-3 w-3" />
        </Button>
      </div>
    </div>

    <div v-if="project" class="border-b border-border bg-muted/40 px-3 py-2 text-[11px] text-muted-foreground">
      <div class="flex items-center justify-between gap-1.5">
        <div class="flex items-center gap-1.5 min-w-0">
          <span>包管理器</span>
          <Badge variant="outline" class="font-mono uppercase">{{ project.package_manager }}</Badge>
          <Badge
            v-if="project.allow_lockfile_fallback"
            variant="warning"
            class="px-1 py-0 text-[10px]"
            title="当前项目已显式开启非严格锁文件降级（存在依赖漂移风险，建议补交锁文件后恢复严格模式）"
          >
            非严格锁
          </Badge>
        </div>
        <button
          v-if="!projectUnbound"
          type="button"
          class="inline-flex items-center gap-1 rounded border border-border bg-card px-1.5 py-0.5 text-[10px] text-muted-foreground hover:border-amber-300 hover:bg-amber-50 hover:text-amber-800 transition-colors cursor-pointer"
          title="仅清理当前项目的 Worktree 与 node_modules 缓存（解决依赖安装失败等问题）"
          @click="emit('clean-project-worktree', project)"
        >
          <HardDrive class="h-2.5 w-2.5" />
          <span>清 Worktree</span>
        </button>
      </div>
    </div>

    <div class="flex-1 overflow-y-auto p-2 space-y-1.5">
      <div
        v-if="!project"
        class="px-3 py-8 text-center text-xs text-muted-foreground"
      >
        请在最左侧选择项目
      </div>

      <div
        v-else-if="environments.length === 0"
        class="px-3 py-8 text-center text-xs text-muted-foreground"
      >
        当前项目未勾选任何构建脚本，请点击「重扫」勾选
      </div>

      <div
        v-for="env in environments"
        :key="env.id"
        role="button"
        tabindex="0"
        class="group relative rounded-md border p-2.5 transition-all cursor-pointer"
        :class="
          env.id === selectedEnvironmentId
            ? 'border-primary bg-accent/60 shadow-2xs'
            : 'border-border bg-card hover:border-primary/40 hover:bg-muted/50'
        "
        @click="emit('select-env', env.id)"
      >
        <div class="flex items-start justify-between gap-1.5">
          <div class="min-w-0 flex-1">
            <div class="flex items-center gap-1.5 min-w-0">
              <div class="truncate text-xs font-semibold text-foreground" :title="env.display_name">
                {{ env.display_name }}
              </div>
              <span
                v-if="runningByEnv?.[env.id]"
                class="inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] font-medium"
                :class="
                  runningByEnv[env.id].state === 'running'
                    ? 'bg-primary text-primary-foreground'
                    : runningByEnv[env.id].state === 'success'
                      ? 'bg-emerald-600 text-white'
                      : runningByEnv[env.id].state === 'failed'
                        ? 'bg-red-600 text-white'
                        : 'bg-amber-500 text-white'
                "
              >
                <Loader2 v-if="runningByEnv[env.id].state === 'running'" class="h-2.5 w-2.5 animate-spin" />
                <CheckCircle2 v-else-if="runningByEnv[env.id].state === 'success'" class="h-2.5 w-2.5" />
                <XCircle v-else-if="runningByEnv[env.id].state === 'failed'" class="h-2.5 w-2.5" />
                <span>{{ runningByEnv[env.id].label }}</span>
              </span>
              <span
                v-else-if="envDriftState(env) === 'drift'"
                class="inline-flex shrink-0 items-center gap-1 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-800"
                title="该环境默认分支的最新提交与线上当前版本不一致，建议重新构建发布"
              >
                <span class="h-1.5 w-1.5 rounded-full bg-amber-500" />
                <span>待更新</span>
              </span>
              <span
                v-else-if="envDriftState(env) === 'synced'"
                class="inline-flex shrink-0 items-center rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700"
                title="线上当前版本与该环境默认分支最新提交一致"
              >
                已最新
              </span>
            </div>
            <div class="mt-1 flex flex-wrap items-center gap-1 font-mono text-[11px] text-muted-foreground">
              <span>{{ env.script_name }}</span>
              <span
                v-if="effectiveBranch(env)"
                class="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px]"
                :class="
                  env.default_branch
                    ? 'bg-muted text-foreground'
                    : 'bg-muted/70 text-muted-foreground'
                "
                :title="
                  env.default_branch
                    ? `环境默认分支: ${env.default_branch}`
                    : `继承项目默认分支: ${effectiveBranch(env)}`
                "
              >
                <GitBranch
                  class="h-2.5 w-2.5"
                  :class="env.default_branch ? 'text-primary' : 'text-muted-foreground'"
                />
                {{ effectiveBranch(env) }}
              </span>
            </div>
          </div>

          <button
            type="button"
            class="shrink-0 rounded p-1 text-muted-foreground opacity-70 hover:bg-secondary hover:text-foreground group-hover:opacity-100 cursor-pointer"
            title="编辑环境与目标服务器"
            @click.stop="emit('edit-env', env)"
          >
            <Settings2 class="h-3.5 w-3.5" />
          </button>
        </div>

        <div class="mt-2 flex items-center justify-between gap-2 text-[10px] text-muted-foreground">
          <span class="truncate">{{ serverName(env.server_id) }}</span>
          <div class="flex shrink-0 items-center gap-1">
            <span
              v-if="envLiveShortSha(env)"
              class="font-mono"
              :class="envDriftState(env) === 'drift' ? 'font-semibold text-amber-700' : 'text-primary'"
            >
              {{ envLiveShortSha(env) }}
            </span>
            <Badge
              v-if="env.is_prod"
              variant="warning"
              class="shrink-0 whitespace-nowrap px-1 py-0 text-[10px]"
            >
              <ShieldAlert class="h-2.5 w-2.5" />
              正式
            </Badge>
          </div>
        </div>
        <div v-if="env.last_checked_at" class="mt-0.5 text-[10px] text-muted-foreground/80">
          确认: {{ formatTime(env.last_checked_at) }}
        </div>
      </div>
    </div>

    <Dialog
      v-model:open="confirmDeleteOpen"
      title="确认移除项目"
      description="仅从 FE Packing 配置列表中移除，不会删除你磁盘上的前端源码目录"
      max-width-class="max-w-sm"
    >
      <div v-if="project" class="text-xs space-y-1.5">
        <div>项目名称：<strong>{{ project.name }}</strong></div>
        <div class="font-mono text-[11px] text-muted-foreground break-all">
          {{ isUnboundRepoPath(project.repo_path) ? '未绑定本地源码目录' : project.repo_path }}
        </div>
      </div>
      <template #footer>
        <Button variant="outline" @click="confirmDeleteOpen = false">取消</Button>
        <Button
          variant="destructive"
          @click="
            () => {
              confirmDeleteOpen = false
              if (project) emit('delete-project', project)
            }
          "
        >
          确认移除
        </Button>
      </template>
    </Dialog>
  </aside>
</template>
