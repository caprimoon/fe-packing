<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { open as openDirectoryDialog } from '@tauri-apps/plugin-dialog'
import {
  Archive,
  ArrowRightLeft,
  CheckCircle2,
  FileText,
  FolderGit2,
  FolderOpen,
  HardDrive,
  Loader2,
  Package,
  RefreshCw,
  RotateCcw,
  Trash2,
} from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import Badge from '@/components/ui/Badge.vue'
import { api } from '@/lib/api'
import { formatBytes } from '@/lib/utils'
import type { AppSettings, StorageStats, WorktreeCacheEntry } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const emit = defineEmits<{
  (e: 'cleaned'): void
  (e: 'settings-saved', settings: AppSettings): void
}>()

const stats = ref<StorageStats | null>(null)
const loading = ref(false)
const busy = ref(false)
const migrating = ref(false)
const deletingDirName = ref<string | null>(null)
const errorMsg = ref<string | null>(null)
const successMsg = ref<string | null>(null)

const artifactRetention = ref<number>(2)
const taskLogRetention = ref<number>(50)
const buildNodeMemoryMb = ref<number>(0)
const worktreesDirInput = ref<string>('')
const migrateExistingWorktrees = ref<boolean>(true)

const isCustomWorktreesDir = computed(() => Boolean(stats.value?.custom_worktrees_dir?.trim()))

function normalizeComparePath(raw: string): string {
  return raw.trim().replace(/[\\/]+$/, '').replace(/\//g, '\\').toLowerCase()
}

const isWorktreesDirDirty = computed(() => {
  if (!stats.value) return false
  const current = normalizeComparePath(stats.value.worktrees_dir)
  const targetRaw = worktreesDirInput.value.trim()
  const effectiveTarget = normalizeComparePath(targetRaw || stats.value.default_worktrees_dir)
  return current !== effectiveTarget
})

const isInputDefaultDir = computed(() => {
  if (!stats.value) return true
  const targetRaw = worktreesDirInput.value.trim()
  if (!targetRaw) return true
  return (
    normalizeComparePath(targetRaw) === normalizeComparePath(stats.value.default_worktrees_dir)
  )
})

const migrateButtonLabel = computed(() => {
  if (migrating.value) {
    return migrateExistingWorktrees.value && (stats.value?.worktrees_count ?? 0) > 0
      ? '迁移中...'
      : '切换中...'
  }
  if ((stats.value?.worktrees_count ?? 0) === 0) {
    return isInputDefaultDir.value ? '恢复默认目录' : '应用新目录'
  }
  return migrateExistingWorktrees.value ? '一键迁移并切换' : '清空旧缓存并切换'
})

watch(open, async (val) => {
  if (!val) return
  errorMsg.value = null
  successMsg.value = null
  migrateExistingWorktrees.value = true
  await refreshStats()
})

async function refreshStats() {
  loading.value = true
  errorMsg.value = null
  try {
    const res = await api.getStorageStats()
    stats.value = res
    artifactRetention.value = res.artifact_retention_count
    taskLogRetention.value = res.task_log_retention_count
    buildNodeMemoryMb.value = res.build_node_memory_mb ?? 0
    worktreesDirInput.value = res.worktrees_dir
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    loading.value = false
  }
}

async function handleBrowseWorktreesDir() {
  try {
    const selected = await openDirectoryDialog({
      directory: true,
      multiple: false,
      defaultPath: worktreesDirInput.value.trim() || stats.value?.worktrees_dir || undefined,
      title: '选择 Worktree 构建缓存根目录（建议选择非系统盘空文件夹）',
    })
    if (!selected || Array.isArray(selected)) return
    const trimmed = selected.trim()
    // If user picks a bare drive root like "D:\", automatically append a dedicated subfolder.
    if (/^[A-Za-z]:[\\/]?$/.test(trimmed)) {
      worktreesDirInput.value = `${trimmed.slice(0, 2)}\\fe-packing-worktrees`
    } else {
      worktreesDirInput.value = trimmed
    }
    errorMsg.value = null
  } catch (err) {
    errorMsg.value = String(err)
  }
}

function handleFillDefaultWorktreesDir() {
  if (!stats.value) return
  worktreesDirInput.value = stats.value.default_worktrees_dir
  errorMsg.value = null
}

async function handleMigrateWorktreesDir() {
  if (!stats.value || !isWorktreesDirDirty.value) return
  migrating.value = true
  errorMsg.value = null
  successMsg.value = null
  try {
    const rawTarget = worktreesDirInput.value.trim()
    const targetDir =
      !rawTarget ||
      normalizeComparePath(rawTarget) === normalizeComparePath(stats.value.default_worktrees_dir)
        ? ''
        : rawTarget
    const res = await api.migrateWorktreesDirectory({
      targetDir,
      migrateExisting: migrateExistingWorktrees.value,
    })
    await refreshStats()
    try {
      const latestSettings = await api.getAppSettings()
      emit('settings-saved', latestSettings)
    } catch {
      // Ignore secondary refresh error
    }
    emit('cleaned')

    const parts: string[] = [
      res.is_default
        ? `已恢复为默认 Worktree 目录（${res.new_worktrees_dir}）`
        : `已切换 Worktree 目录至 ${res.new_worktrees_dir}`,
    ]
    if (res.migrated_count > 0) {
      parts.push(`成功迁移 ${res.migrated_count} 个项目 Worktree`)
    }
    if (res.cleaned_count > 0) {
      parts.push(`清理旧目录缓存 ${res.cleaned_count} 项`)
    }
    if (res.freed_old_bytes > 0) {
      parts.push(`释放原目录 ${formatBytes(res.freed_old_bytes)}`)
    }
    if (res.skipped_pnpm_node_modules_count > 0) {
      parts.push(
        `其中 ${res.skipped_pnpm_node_modules_count} 个 pnpm/联接项目的 node_modules 已自动重置，下次构建将快速重新链接`,
      )
    }
    successMsg.value = parts.join('；')
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    migrating.value = false
  }
}

async function handleSaveAndCleanup() {
  busy.value = true
  errorMsg.value = null
  successMsg.value = null
  try {
    const artKeep = Math.max(0, Math.floor(Number(artifactRetention.value) || 0))
    const logKeep = Math.max(0, Math.floor(Number(taskLogRetention.value) || 0))
    const memMb = Math.max(0, Math.floor(Number(buildNodeMemoryMb.value) || 0))
    const saved = await api.saveStorageSettings(artKeep, logKeep, memMb)
    emit('settings-saved', saved)

    const cleaned = await api.runStorageCleanup({
      cleanArtifacts: artKeep > 0,
      cleanLogs: logKeep > 0,
      cleanUpdates: true,
    })
    await refreshStats()
    emit('cleaned')
    const memLabel =
      saved.build_node_memory_mb > 0
        ? `${saved.build_node_memory_mb} MB（全局配置）`
        : saved.detected_node_memory_mb
          ? `跟随系统（${saved.detected_node_memory_mb} MB）`
          : '跟随系统'
    successMsg.value = `已保存策略（Node 内存：${memLabel}）并完成清理：归档产物 ${cleaned.artifacts_removed} 份、日志 ${cleaned.logs_removed} 条、更新缓存 ${cleaned.updates_removed} 项（共释放 ${formatBytes(cleaned.freed_bytes)}）`
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    busy.value = false
  }
}

async function handleClearAllLogs() {
  busy.value = true
  errorMsg.value = null
  successMsg.value = null
  try {
    const cleaned = await api.runStorageCleanup({ clearAllLogs: true })
    await refreshStats()
    emit('cleaned')
    successMsg.value = `已清空 ${cleaned.logs_removed} 条已完成任务日志，释放 ${formatBytes(cleaned.freed_bytes)}`
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    busy.value = false
  }
}

async function handleCleanWorktrees() {
  busy.value = true
  errorMsg.value = null
  successMsg.value = null
  try {
    const cleaned = await api.runStorageCleanup({ cleanWorktrees: true })
    await refreshStats()
    emit('cleaned')
    successMsg.value = `已清理 ${cleaned.worktrees_removed} 个空闲 Worktree 缓存，释放 ${formatBytes(cleaned.freed_bytes)}（下次构建会自动重新拉取安装依赖）`
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    busy.value = false
  }
}

async function handleDeleteSingleWorktree(entry: WorktreeCacheEntry) {
  deletingDirName.value = entry.dir_name
  errorMsg.value = null
  successMsg.value = null
  try {
    const res = await api.deleteWorktreeItem(entry.dir_name)
    await refreshStats()
    emit('cleaned')
    successMsg.value = res.removed
      ? `已清理项目「${res.project_name}」的 Worktree 缓存，释放 ${formatBytes(res.freed_bytes)}（下次构建将重新创建并安装依赖）`
      : `项目「${res.project_name}」当前已无 Worktree 缓存`
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    deletingDirName.value = null
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    title="存储空间与清理策略"
    description="控制构建产物与任务日志的自动保留上限，在线更新缓存会在启动及自更新后自动清理"
    max-width-class="max-w-2xl"
  >
    <div class="space-y-4 text-xs">
      <!-- Live Storage Stats Grid -->
      <div class="space-y-2">
        <div class="flex items-center justify-between">
          <span class="font-semibold text-foreground">当前本地空间占用</span>
          <Button variant="ghost" size="sm" :disabled="loading || busy || migrating" @click="refreshStats">
            <RefreshCw class="h-3 w-3" :class="loading ? 'animate-spin' : ''" />
            <span>刷新统计</span>
          </Button>
        </div>

        <div class="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
          <div class="rounded-lg border border-border bg-muted/30 p-2.5 space-y-1">
            <div class="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <Archive class="h-3.5 w-3.5 text-primary" />
              <span>归档产物</span>
            </div>
            <div class="font-mono text-sm font-semibold text-foreground">
              {{ stats ? formatBytes(stats.artifacts_bytes) : '-' }}
            </div>
            <div class="text-[10px] text-muted-foreground">
              {{ stats?.artifacts_count ?? 0 }} 份归档
            </div>
          </div>

          <div class="rounded-lg border border-border bg-muted/30 p-2.5 space-y-1">
            <div class="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <FolderGit2 class="h-3.5 w-3.5 text-amber-600" />
              <span>Worktree</span>
            </div>
            <div class="font-mono text-sm font-semibold text-foreground">
              {{ stats ? formatBytes(stats.worktrees_bytes) : '-' }}
            </div>
            <div class="text-[10px] text-muted-foreground">
              {{ stats?.worktrees_count ?? 0 }} 个项目缓存
            </div>
          </div>

          <div class="rounded-lg border border-border bg-muted/30 p-2.5 space-y-1">
            <div class="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <FileText class="h-3.5 w-3.5 text-emerald-600" />
              <span>任务日志</span>
            </div>
            <div class="font-mono text-sm font-semibold text-foreground">
              {{ stats ? formatBytes(stats.logs_bytes) : '-' }}
            </div>
            <div class="text-[10px] text-muted-foreground">
              {{ stats?.logs_count ?? 0 }} 条记录
            </div>
          </div>

          <div class="rounded-lg border border-border bg-muted/30 p-2.5 space-y-1">
            <div class="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <Package class="h-3.5 w-3.5 text-blue-600" />
              <span>更新缓存</span>
            </div>
            <div class="font-mono text-sm font-semibold text-foreground">
              {{ stats ? formatBytes(stats.updates_bytes) : '-' }}
            </div>
            <div class="text-[10px] text-muted-foreground">
              {{ stats?.updates_count ?? 0 }} 个文件
            </div>
          </div>
        </div>

        <div v-if="stats" class="truncate font-mono text-[10px] text-muted-foreground" :title="stats.data_dir">
          数据根目录：{{ stats.data_dir }}
        </div>
      </div>

      <!-- Custom Worktree Cache Directory & One-click Migration -->
      <div class="rounded-lg border border-border bg-card p-3.5 space-y-2.5">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-1.5 font-semibold text-foreground">
            <FolderOpen class="h-3.5 w-3.5 text-amber-600" />
            <span>Worktree 构建缓存目录</span>
            <Badge v-if="isCustomWorktreesDir" variant="success" class="text-[10px]">
              自定义目录
            </Badge>
            <Badge v-else variant="outline" class="text-[10px]">
              默认目录
            </Badge>
          </div>
          <Button
            v-if="isCustomWorktreesDir || !isInputDefaultDir"
            variant="ghost"
            size="sm"
            class="h-6 px-2 text-[11px]"
            :disabled="busy || migrating || deletingDirName !== null"
            @click="handleFillDefaultWorktreesDir"
          >
            <RotateCcw class="h-3 w-3" />
            <span>恢复默认路径</span>
          </Button>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <Input
            v-model="worktreesDirInput"
            placeholder="例如 D:\fe-packing-worktrees"
            class="min-w-0 flex-1 font-mono text-[11px]"
            :disabled="busy || migrating"
          />
          <Button
            variant="outline"
            size="sm"
            :disabled="busy || migrating || deletingDirName !== null"
            @click="handleBrowseWorktreesDir"
          >
            <FolderOpen class="h-3.5 w-3.5" />
            <span>浏览目录</span>
          </Button>
          <Button
            variant="default"
            size="sm"
            :disabled="busy || migrating || deletingDirName !== null || !isWorktreesDirDirty"
            @click="handleMigrateWorktreesDir"
          >
            <Loader2 v-if="migrating" class="h-3.5 w-3.5 animate-spin" />
            <ArrowRightLeft v-else class="h-3.5 w-3.5" />
            <span>{{ migrateButtonLabel }}</span>
          </Button>
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2">
          <label class="flex items-center gap-2 cursor-pointer select-none text-[11px] text-foreground">
            <Checkbox v-model="migrateExistingWorktrees" :disabled="busy || migrating" />
            <span>
              一键迁移现有 Worktree 缓存并清理旧目录
              <span class="text-muted-foreground">（取消勾选则清空旧目录后直接切换）</span>
            </span>
          </label>
        </div>

        <p class="text-[10px] leading-relaxed text-muted-foreground">
          建议改到非系统盘（如 <code class="font-mono">D:\fe-packing-worktrees</code>），与 <code class="font-mono">pnpm store</code> 同盘还可走硬链接加速且节省空间。迁移时请确保无运行中的构建或部署任务；pnpm 项目的 <code class="font-mono">node_modules</code> 因 Windows 绝对路径联接限制会自动跳过，下次构建将快速重新链接。
        </p>
      </div>

      <!-- Per-project Worktree Cache List -->
      <div class="rounded-lg border border-border bg-card p-3.5 space-y-2">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-1.5 font-semibold text-foreground">
            <FolderGit2 class="h-3.5 w-3.5 text-amber-600" />
            <span>项目 Worktree 缓存明细（{{ stats?.worktrees.length ?? 0 }}）</span>
          </div>
          <span class="text-[11px] text-muted-foreground">
            npm/pnpm 依赖安装失败时，可仅清理单个出错项目，不影响其他项目缓存
          </span>
        </div>

        <div
          v-if="(stats?.worktrees.length ?? 0) === 0"
          class="rounded border border-dashed border-border py-4 text-center text-[11px] text-muted-foreground"
        >
          当前暂无项目 Worktree 缓存
        </div>

        <div
          v-else
          class="max-h-48 overflow-y-auto divide-y divide-border rounded-md border border-border bg-background"
        >
          <div
            v-for="wt in stats?.worktrees"
            :key="wt.dir_name"
            class="flex items-center justify-between gap-2 px-3 py-2"
          >
            <div class="min-w-0 flex-1 space-y-0.5">
              <div class="flex flex-wrap items-center gap-1.5">
                <span class="truncate font-semibold text-foreground" :title="wt.path">
                  {{ wt.project_name }}
                </span>
                <Badge v-if="wt.package_manager" variant="outline" class="font-mono text-[10px] uppercase">
                  {{ wt.package_manager }}
                </Badge>
                <Badge v-if="wt.has_node_modules" variant="default" class="text-[10px]">
                  含 node_modules
                </Badge>
                <Badge v-if="wt.is_orphan" variant="warning" class="text-[10px]">
                  已移除项目残留
                </Badge>
                <Badge v-if="wt.is_busy" variant="warning" class="text-[10px]">
                  任务执行中
                </Badge>
              </div>
              <div class="truncate font-mono text-[10px] text-muted-foreground" :title="wt.path">
                {{ formatBytes(wt.bytes) }} · {{ wt.file_count }} 文件 · {{ wt.path }}
              </div>
            </div>

            <Button
              variant="outline"
              size="sm"
              class="h-7 shrink-0 px-2.5 text-[11px] text-destructive hover:bg-destructive/10 hover:text-destructive"
              :disabled="busy || migrating || wt.is_busy || deletingDirName !== null"
              :title="
                wt.is_busy
                  ? '该项目正在执行构建/部署任务，暂不可清理'
                  : `清理 ${wt.project_name} 的 Worktree 目录`
              "
              @click="handleDeleteSingleWorktree(wt)"
            >
              <Loader2 v-if="deletingDirName === wt.dir_name" class="h-3 w-3 animate-spin" />
              <Trash2 v-else class="h-3 w-3" />
              <span>{{ deletingDirName === wt.dir_name ? '清理中...' : '清理' }}</span>
            </Button>
          </div>
        </div>
      </div>

      <!-- Retention Policies -->
      <div class="rounded-lg border border-border bg-card p-3.5 space-y-3">
        <div class="font-semibold text-foreground">自动保留上限配置（0 表示不自动限制）</div>

        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div class="space-y-1.5">
            <label class="block font-medium text-foreground">每环境保留构建产物份数</label>
            <Input v-model.number="artifactRetention" type="number" min="0" max="100" class="font-mono" />
            <div class="flex flex-wrap gap-1">
              <button
                v-for="n in [2, 3, 5, 10, 0]"
                :key="`art-${n}`"
                type="button"
                class="rounded border px-1.5 py-0.5 text-[10px] cursor-pointer"
                :class="
                  artifactRetention === n
                    ? 'border-primary bg-primary/10 text-primary font-medium'
                    : 'border-border text-muted-foreground hover:bg-muted'
                "
                @click="artifactRetention = n"
              >
                {{ n === 0 ? '不限制' : `${n} 份` }}
              </button>
            </div>
            <p class="text-[10px] text-muted-foreground">
              自动保护各环境当前正在线上运行的归档版本，不会被误删。
            </p>
          </div>

          <div class="space-y-1.5">
            <label class="block font-medium text-foreground">全局保留最近任务日志条数</label>
            <Input v-model.number="taskLogRetention" type="number" min="0" max="500" class="font-mono" />
            <div class="flex flex-wrap gap-1">
              <button
                v-for="n in [20, 50, 100, 0]"
                :key="`log-${n}`"
                type="button"
                class="rounded border px-1.5 py-0.5 text-[10px] cursor-pointer"
                :class="
                  taskLogRetention === n
                    ? 'border-primary bg-primary/10 text-primary font-medium'
                    : 'border-border text-muted-foreground hover:bg-muted'
                "
                @click="taskLogRetention = n"
              >
                {{ n === 0 ? '不限制' : `${n} 条` }}
              </button>
            </div>
            <p class="text-[10px] text-muted-foreground">
              每次构建、部署、回滚后自动清理超出上限的历史日志及磁盘 `.log` 文件。
            </p>
          </div>
        </div>

        <p class="rounded bg-muted/40 px-2.5 py-1.5 text-[11px] text-muted-foreground">
          提示：在线更新下载的安装包缓存会在便携版自替换完成后、以及软件每次启动时自动清除。
        </p>

        <!-- Global Node Build Memory Limit -->
        <div class="border-t border-border pt-3 space-y-1.5">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <label class="font-medium text-foreground">
              全局 Node 构建堆内存上限（<code class="font-mono text-[11px]">--max-old-space-size</code>，单位 MB）
            </label>
            <span class="text-[10px] text-muted-foreground">
              0 = 跟随系统（并自动回读 Windows 注册表 NODE_OPTIONS）
            </span>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <Input
              v-model.number="buildNodeMemoryMb"
              type="number"
              min="0"
              max="65536"
              step="1024"
              class="w-36 font-mono"
            />
            <div class="flex flex-wrap gap-1">
              <button
                v-for="opt in [
                  {
                    label: stats?.detected_node_memory_mb
                      ? `跟随系统 (${stats.detected_node_memory_mb} MB)`
                      : '跟随系统',
                    val: 0,
                  },
                  { label: '4 GB (4096)', val: 4096 },
                  { label: '8 GB (8192)', val: 8192 },
                  { label: '12 GB (12288)', val: 12288 },
                  { label: '16 GB (16384)', val: 16384 },
                ]"
                :key="`mem-${opt.val}`"
                type="button"
                class="rounded border px-2 py-1 text-[10px] cursor-pointer"
                :class="
                  buildNodeMemoryMb === opt.val
                    ? 'border-primary bg-primary/10 text-primary font-medium'
                    : 'border-border text-muted-foreground hover:bg-muted'
                "
                @click="buildNodeMemoryMb = opt.val"
              >
                {{ opt.label }}
              </button>
            </div>
          </div>
          <div class="rounded border border-border bg-muted/40 px-2.5 py-1.5 text-[11px] text-foreground">
            <template v-if="buildNodeMemoryMb > 0">
              当前将生效：<strong class="font-mono text-primary">{{ buildNodeMemoryMb }} MB</strong>
              <span class="text-muted-foreground">
                （覆盖系统检测值
                <code class="font-mono">{{
                  stats?.detected_node_memory_mb ? `${stats.detected_node_memory_mb} MB` : '默认'
                }}</code>
                ，保存后即时生效）
              </span>
            </template>
            <template v-else>
              当前实际生效：<strong class="font-mono text-primary">{{
                stats?.detected_node_memory_mb ? `${stats.detected_node_memory_mb} MB` : '检测中...'
              }}</strong>
              <span class="text-muted-foreground">
                （来源：{{ stats?.detected_node_memory_source || '系统环境'
                }}<template v-if="stats?.detected_node_options">
                  · <code class="font-mono">{{ stats.detected_node_options }}</code></template
                >）
              </span>
            </template>
          </div>
          <p class="text-[10px] text-muted-foreground">
            大型 Vite / Vue 项目打包报 JavaScript heap out of memory (134) 时，推荐设为 8192 MB（无需改项目代码，对所有项目即时生效）。
          </p>
        </div>
      </div>

      <!-- Feedback Banners -->
      <div
        v-if="successMsg"
        class="flex items-start gap-2 rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2 text-xs text-emerald-800"
      >
        <CheckCircle2 class="mt-0.5 h-4 w-4 shrink-0 text-emerald-600" />
        <span>{{ successMsg }}</span>
      </div>
      <div
        v-if="errorMsg"
        class="rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
      >
        {{ errorMsg }}
      </div>
    </div>

    <template #footer>
      <div class="flex w-full flex-wrap items-center justify-between gap-2">
        <div class="flex flex-wrap items-center gap-1.5">
          <Button variant="outline" size="sm" :disabled="busy || migrating" @click="handleClearAllLogs">
            <Trash2 class="h-3.5 w-3.5" />
            <span>清空已完成日志</span>
          </Button>
          <Button
            variant="outline"
            size="sm"
            :disabled="busy || migrating || deletingDirName !== null || (stats?.worktrees_count ?? 0) === 0"
            title="清理所有空闲项目的 git worktree 与 node_modules 缓存（下次构建会自动重新拉取安装）"
            @click="handleCleanWorktrees"
          >
            <HardDrive class="h-3.5 w-3.5" />
            <span>清理全部空闲 Worktree</span>
          </Button>
        </div>

        <div class="flex items-center gap-2">
          <Button variant="outline" :disabled="busy || migrating" @click="open = false">关闭</Button>
          <Button variant="default" :disabled="busy || migrating" @click="handleSaveAndCleanup">
            <Loader2 v-if="busy" class="h-3.5 w-3.5 animate-spin" />
            <span>{{ busy ? '处理中...' : '保存策略并立即清理' }}</span>
          </Button>
        </div>
      </div>
    </template>
  </Dialog>
</template>
