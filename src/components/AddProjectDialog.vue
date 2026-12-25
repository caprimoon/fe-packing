<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { open as openFolderDialog } from '@tauri-apps/plugin-dialog'
import {
  FolderOpen,
  SearchCheck,
  AlertCircle,
  AlertTriangle,
  ShieldAlert,
  Loader2,
  SlidersHorizontal,
  ArrowLeft,
  Search,
} from 'lucide-vue-next'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Badge from '@/components/ui/Badge.vue'
import Checkbox from '@/components/ui/Checkbox.vue'
import { api } from '@/lib/api'
import type { EnvironmentRecord, ProjectRecord, ProjectScanResult } from '@/types/ipc'

const open = defineModel<boolean>('open', { required: true })

const props = defineProps<{
  existingProject?: ProjectRecord | null
  existingEnvironments?: EnvironmentRecord[]
  existingRepoPaths?: string[]
}>()

const emit = defineEmits<{
  (e: 'saved', project: ProjectRecord): void
}>()

interface ScriptSelectionRow {
  checked: boolean
  script_name: string
  command: string
  default_label: string
  display_name: string
  default_branch: string
  is_prod: boolean
  out_dir: string
}

interface BatchCustomConfig {
  name: string
  remoteName: string
  packageManager: string
  allowLockfileFallback: boolean
  defaultBranch: string
  scriptRows: ScriptSelectionRow[]
}

interface BatchProjectRow {
  checked: boolean
  alreadyExists: boolean
  scan: ProjectScanResult
  selectedScriptCount: number
  customConfig?: BatchCustomConfig
}

const dirPath = ref('')
const selectedPaths = ref<string[]>([])
const scanning = ref(false)
const saving = ref(false)
const errorMsg = ref<string | null>(null)

// Single-project state
const scanResult = ref<ProjectScanResult | null>(null)
const projectName = ref('')
const remoteName = ref('origin')
const packageManager = ref('pnpm')
const allowLockfileFallback = ref(false)
const defaultBranch = ref('master')
const scriptRows = ref<ScriptSelectionRow[]>([])

const liveLockfileWarning = computed(() => {
  const res = scanResult.value
  if (!res || !res.is_git_repo) return null
  const expectedLock = packageManager.value === 'npm' ? 'package-lock.json' : 'pnpm-lock.yaml'
  const tracked = res.tracked_lockfiles ?? []
  if (!tracked.includes(expectedLock)) {
    if (tracked.length > 0) {
      return `锁文件错位：当前选择了 ${packageManager.value}，但 Git 仓库未跟踪 ${expectedLock}（已跟踪：${tracked.join('、')}）。默认严格模式下隔离 worktree 构建会中止，建议切换包管理器或补交 ${expectedLock}。`
    }
    return `Git 仓库未跟踪任何锁文件（${expectedLock} 缺失或被 .gitignore 忽略）。默认严格模式下隔离 worktree 构建会中止，建议在仓库提交锁文件，或勾选下方「允许非严格锁文件降级」。`
  }
  return res.lockfile_mismatch_warning ?? null
})

// Batch-project state
const batchRows = ref<BatchProjectRow[]>([])
const batchSearch = ref('')
const cameFromBatch = ref(false)
const editingBatchPath = ref<string | null>(null)

const existingPathSet = computed(() => {
  return new Set((props.existingRepoPaths ?? []).map((p) => p.trim().toLowerCase()))
})

const filteredBatchRows = computed(() => {
  const q = batchSearch.value.trim().toLowerCase()
  if (!q) return batchRows.value
  return batchRows.value.filter((r) => {
    const scripts = r.scan.scripts.map((s) => s.script_name).join(' ').toLowerCase()
    return (
      r.scan.package_name.toLowerCase().includes(q) ||
      r.scan.repo_path.toLowerCase().includes(q) ||
      scripts.includes(q)
    )
  })
})

const selectedBatchCount = computed(() => batchRows.value.filter((r) => r.checked).length)

watch(open, async (isOpen) => {
  if (!isOpen) return
  errorMsg.value = null
  scanResult.value = null
  scriptRows.value = []
  batchRows.value = []
  batchSearch.value = ''
  selectedPaths.value = []
  cameFromBatch.value = false
  editingBatchPath.value = null

  if (props.existingProject) {
    dirPath.value = props.existingProject.repo_path
    await runSingleRescan(
      props.existingProject.repo_path,
      props.existingProject,
      props.existingEnvironments,
    )
  } else {
    dirPath.value = ''
    projectName.value = ''
    remoteName.value = 'origin'
    packageManager.value = 'pnpm'
    allowLockfileFallback.value = false
    defaultBranch.value = 'master'
  }
})

async function browseDir() {
  const picked = await openFolderDialog({
    directory: true,
    multiple: true,
    title: '选择前端项目目录（可多选，或选择父级目录自动扫描子项目）',
  })
  if (!picked) return
  const paths = Array.isArray(picked) ? picked : [picked]
  if (paths.length === 0) return

  selectedPaths.value = paths
  dirPath.value = paths.length === 1 ? paths[0] : paths.join('; ')
  await runScanPaths(paths)
}

async function runScanFromInput() {
  const raw = dirPath.value.trim()
  if (!raw) {
    errorMsg.value = '请先选择或输入前端项目路径（或父级目录）'
    return
  }
  const paths = raw
    .split(/[;\r\n]+/)
    .map((s) => s.trim())
    .filter(Boolean)
  await runScanPaths(paths)
}

function loadSingleProject(
  res: ProjectScanResult,
  existingProj?: ProjectRecord | null,
  existingEnvs?: EnvironmentRecord[],
) {
  scanResult.value = res
  projectName.value = existingProj?.name ?? res.package_name
  remoteName.value = existingProj?.remote_name ?? res.default_remote
  packageManager.value = existingProj?.package_manager ?? res.detected_package_manager
  allowLockfileFallback.value = existingProj?.allow_lockfile_fallback ?? false
  defaultBranch.value = existingProj?.default_branch ?? res.default_branch

  const existingMap = new Map((existingEnvs ?? []).map((e) => [e.script_name, e]))
  scriptRows.value = res.scripts.map((s) => {
    const prev = existingMap.get(s.script_name)
    const isExistingMode = !!existingProj
    const checked = isExistingMode ? !!prev : s.script_name !== 'build' || res.scripts.length === 1
    return {
      checked,
      script_name: s.script_name,
      command: s.command,
      default_label: s.default_label,
      display_name: prev ? (prev.display_name === s.default_label ? '' : prev.display_name) : '',
      default_branch: prev?.default_branch ?? '',
      is_prod: prev ? prev.is_prod : s.suggested_prod,
      out_dir: prev ? prev.out_dir : res.out_dir_hint,
    }
  })
}

async function runSingleRescan(
  pathToScan: string,
  existingProj: ProjectRecord,
  existingEnvs?: EnvironmentRecord[],
) {
  scanning.value = true
  errorMsg.value = null
  try {
    const res = await api.scanProjectDirectory(pathToScan)
    loadSingleProject(res, existingProj, existingEnvs)
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    scanning.value = false
  }
}

async function runScanPaths(paths: string[]) {
  scanning.value = true
  errorMsg.value = null
  scanResult.value = null
  batchRows.value = []
  cameFromBatch.value = false
  editingBatchPath.value = null
  try {
    const results = await api.scanProjectsBatch(paths)
    if (results.length === 1) {
      loadSingleProject(results[0])
    } else {
      batchRows.value = results.map((scan) => {
        const alreadyExists = existingPathSet.value.has(scan.repo_path.trim().toLowerCase())
        const defaultSelectedScripts = scan.scripts.filter(
          (s) => s.script_name !== 'build' || scan.scripts.length === 1,
        )
        return {
          checked: !alreadyExists && defaultSelectedScripts.length > 0,
          alreadyExists,
          scan,
          selectedScriptCount: defaultSelectedScripts.length,
        }
      })
    }
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    scanning.value = false
  }
}

function enterSingleFromBatch(row: BatchProjectRow) {
  errorMsg.value = null
  cameFromBatch.value = true
  editingBatchPath.value = row.scan.repo_path
  if (row.customConfig) {
    scanResult.value = row.scan
    projectName.value = row.customConfig.name
    remoteName.value = row.customConfig.remoteName
    packageManager.value = row.customConfig.packageManager
    allowLockfileFallback.value = row.customConfig.allowLockfileFallback
    defaultBranch.value = row.customConfig.defaultBranch
    scriptRows.value = row.customConfig.scriptRows.map((r) => ({ ...r }))
  } else {
    loadSingleProject(row.scan)
  }
}

function backToBatchList() {
  scanResult.value = null
  cameFromBatch.value = false
  editingBatchPath.value = null
  errorMsg.value = null
}

function applySingleBackToBatch() {
  if (!scanResult.value || !editingBatchPath.value) return
  const selected = scriptRows.value.filter((r) => r.checked)
  if (selected.length === 0) {
    errorMsg.value = '请至少勾选一个构建脚本'
    return
  }
  const targetRow = batchRows.value.find((r) => r.scan.repo_path === editingBatchPath.value)
  if (targetRow) {
    targetRow.checked = true
    targetRow.selectedScriptCount = selected.length
    targetRow.customConfig = {
      name: projectName.value.trim() || scanResult.value.package_name,
      remoteName: remoteName.value,
      packageManager: packageManager.value,
      allowLockfileFallback: allowLockfileFallback.value,
      defaultBranch: defaultBranch.value,
      scriptRows: scriptRows.value.map((r) => ({ ...r })),
    }
  }
  backToBatchList()
}

function selectAllNewInBatch(checked: boolean) {
  for (const row of filteredBatchRows.value) {
    if (checked) {
      if (!row.alreadyExists && row.scan.scripts.length > 0) {
        row.checked = true
      }
    } else {
      row.checked = false
    }
  }
}

async function handleSaveSingle() {
  if (!scanResult.value) {
    errorMsg.value = '请先扫描项目目录'
    return
  }
  const selected = scriptRows.value.filter((r) => r.checked)
  if (selected.length === 0) {
    errorMsg.value = '请至少勾选一个构建脚本'
    return
  }
  saving.value = true
  errorMsg.value = null
  try {
    const saved = await api.saveProjectWithEnvs({
      id: props.existingProject?.id ?? null,
      name: projectName.value.trim() || scanResult.value.package_name,
      repo_path: scanResult.value.repo_path,
      remote_name: remoteName.value,
      package_manager: packageManager.value,
      detected_package_manager: scanResult.value.detected_package_manager,
      allow_lockfile_fallback: allowLockfileFallback.value,
      default_branch: defaultBranch.value,
      branches: scanResult.value.branches,
      environments: selected.map((r, idx) => ({
        script_name: r.script_name,
        display_name: r.display_name.trim() || r.default_label,
        is_prod: r.is_prod,
        out_dir: r.out_dir.trim() || 'dist',
        default_branch: r.default_branch.trim() ? r.default_branch.trim() : null,
        enabled: true,
        sort_order: idx,
      })),
    })
    emit('saved', saved)
    open.value = false
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    saving.value = false
  }
}

async function handleSaveBatch() {
  const targets = batchRows.value.filter((r) => r.checked)
  if (targets.length === 0) {
    errorMsg.value = '请至少勾选一个前端项目'
    return
  }
  saving.value = true
  errorMsg.value = null
  let lastSaved: ProjectRecord | null = null
  try {
    for (const item of targets) {
      const s = item.scan
      if (item.customConfig) {
        const cfg = item.customConfig
        const selected = cfg.scriptRows.filter((r) => r.checked)
        if (selected.length === 0) continue
        lastSaved = await api.saveProjectWithEnvs({
          id: null,
          name: cfg.name,
          repo_path: s.repo_path,
          remote_name: cfg.remoteName,
          package_manager: cfg.packageManager,
          detected_package_manager: s.detected_package_manager,
          allow_lockfile_fallback: cfg.allowLockfileFallback,
          default_branch: cfg.defaultBranch,
          branches: s.branches,
          environments: selected.map((r, idx) => ({
            script_name: r.script_name,
            display_name: r.display_name.trim() || r.default_label,
            is_prod: r.is_prod,
            out_dir: r.out_dir.trim() || 'dist',
            default_branch: r.default_branch.trim() ? r.default_branch.trim() : null,
            enabled: true,
            sort_order: idx,
          })),
        })
        continue
      }

      const envs = s.scripts.filter((sc) => sc.script_name !== 'build' || s.scripts.length === 1)
      if (envs.length === 0) continue
      lastSaved = await api.saveProjectWithEnvs({
        id: null,
        name: s.package_name,
        repo_path: s.repo_path,
        remote_name: s.default_remote,
        package_manager: s.detected_package_manager,
        detected_package_manager: s.detected_package_manager,
        allow_lockfile_fallback: false,
        default_branch: s.default_branch,
        branches: s.branches,
        environments: envs.map((sc, idx) => ({
          script_name: sc.script_name,
          display_name: sc.default_label,
          is_prod: sc.suggested_prod,
          out_dir: s.out_dir_hint || 'dist',
          default_branch: null,
          enabled: true,
          sort_order: idx,
        })),
      })
    }
    if (lastSaved) {
      emit('saved', lastSaved)
    }
    open.value = false
  } catch (err) {
    errorMsg.value = String(err)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Dialog
    v-model:open="open"
    :title="existingProject ? `重新扫描项目 · ${existingProject.name}` : '添加前端项目'"
    description="支持选择单个项目、按住 Ctrl/Shift 多选多个项目，或直接选择父级目录自动扫描子项目"
    max-width-class="max-w-3xl"
  >
    <div class="space-y-4">
      <!-- Directory Picker (hidden while fine-configuring a row from batch list) -->
      <div v-if="!cameFromBatch" class="space-y-1.5">
        <label class="text-xs font-medium text-foreground">项目目录或父级工作目录</label>
        <div class="flex items-center gap-2">
          <Input
            v-model="dirPath"
            placeholder="例如 D:\workspace\my-web-app 或父级目录 D:\workspace"
            class="font-mono"
            :disabled="!!existingProject"
          />
          <Button v-if="!existingProject" variant="outline" :disabled="scanning" @click="browseDir">
            <FolderOpen class="h-3.5 w-3.5" />
            <span>浏览(可多选)</span>
          </Button>
          <Button
            variant="secondary"
            :disabled="scanning || !dirPath.trim()"
            @click="
              () =>
                existingProject
                  ? runSingleRescan(existingProject.repo_path, existingProject, existingEnvironments)
                  : runScanFromInput()
            "
          >
            <Loader2 v-if="scanning" class="h-3.5 w-3.5 animate-spin" />
            <SearchCheck v-else class="h-3.5 w-3.5" />
            <span>{{ scanning ? '扫描中...' : '扫描' }}</span>
          </Button>
        </div>
      </div>

      <div
        v-if="errorMsg"
        class="flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
      >
        <AlertCircle class="mt-0.5 h-4 w-4 shrink-0" />
        <span>{{ errorMsg }}</span>
      </div>

      <!-- Mode A: Batch Multi-Project Selection -->
      <template v-if="!scanResult && batchRows.length > 0">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="relative flex flex-1 min-w-52 items-center">
            <Search class="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-muted-foreground" />
            <input
              v-model="batchSearch"
              type="text"
              placeholder="过滤扫描到的子项目或打包脚本..."
              class="h-8 w-full rounded-md border border-input bg-card pl-8 pr-2.5 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
            />
          </div>

          <div class="flex items-center gap-2 text-xs">
            <Button variant="outline" size="sm" @click="selectAllNewInBatch(true)">
              全选未添加
            </Button>
            <Button variant="outline" size="sm" @click="selectAllNewInBatch(false)">
              清空勾选
            </Button>
          </div>
        </div>

        <div class="max-h-96 divide-y divide-border overflow-y-auto rounded-md border border-border bg-card">
          <div
            v-for="row in filteredBatchRows"
            :key="row.scan.repo_path"
            class="flex items-center justify-between gap-3 px-3 py-2.5 text-xs hover:bg-muted/40"
          >
            <div class="flex min-w-0 flex-1 items-center gap-2.5">
              <Checkbox v-model="row.checked" :disabled="row.scan.scripts.length === 0" />

              <div class="flex h-7 w-7 shrink-0 items-center justify-center overflow-hidden rounded border border-border bg-muted/60">
                <img
                  v-if="row.scan.icon_data_url"
                  :src="row.scan.icon_data_url"
                  :alt="row.scan.package_name"
                  class="h-full w-full object-contain p-0.5"
                />
                <span v-else class="text-xs font-bold uppercase text-primary">
                  {{ row.scan.package_name.slice(0, 1) }}
                </span>
              </div>

              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-1.5">
                  <span class="font-semibold text-foreground truncate">
                    {{ row.customConfig ? row.customConfig.name : row.scan.package_name }}
                  </span>
                  <Badge variant="outline" class="font-mono uppercase text-[10px]">
                    {{ row.customConfig ? row.customConfig.packageManager : row.scan.detected_package_manager }}
                  </Badge>
                  <Badge variant="secondary" class="font-mono text-[10px]">
                    {{ row.customConfig ? row.customConfig.defaultBranch : row.scan.default_branch }}
                  </Badge>
                  <Badge v-if="row.customConfig" variant="default" class="text-[10px]">
                    已精细配置
                  </Badge>
                  <Badge v-if="row.customConfig?.allowLockfileFallback" variant="warning" class="text-[10px]">
                    允许降级锁
                  </Badge>
                  <Badge
                    v-if="row.scan.lockfile_mismatch_warning"
                    variant="warning"
                    class="text-[10px]"
                    :title="row.scan.lockfile_mismatch_warning"
                  >
                    锁文件需确认
                  </Badge>
                  <Badge v-if="row.alreadyExists" variant="success" class="text-[10px]">
                    已添加
                  </Badge>
                </div>
                <div class="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                  {{
                    row.customConfig
                      ? row.customConfig.scriptRows
                          .filter((r) => r.checked)
                          .map((r) => r.script_name)
                          .join(' · ')
                      : row.scan.scripts.length > 0
                        ? row.scan.scripts.map((s) => s.script_name).join(' · ')
                        : '未检测到 build / build:* 脚本'
                  }}
                </div>
              </div>
            </div>

            <Button
              variant="ghost"
              size="sm"
              class="shrink-0"
              title="进入单项目精细配置"
              @click="enterSingleFromBatch(row)"
            >
              <SlidersHorizontal class="h-3.5 w-3.5" />
              <span>精细配置</span>
            </Button>
          </div>
        </div>
      </template>

      <!-- Mode B: Single Project Fine Configuration -->
      <template v-if="scanResult">
        <div
          v-if="cameFromBatch"
          class="flex items-center justify-between rounded-md border border-primary/25 bg-accent/50 px-3 py-2 text-xs"
        >
          <div class="flex items-center gap-2">
            <Button variant="outline" size="sm" @click="backToBatchList">
              <ArrowLeft class="h-3.5 w-3.5" />
              <span>返回批量项目列表</span>
            </Button>
            <span class="text-muted-foreground">
              正在精细配置 <strong class="text-foreground">{{ projectName || scanResult.package_name }}</strong>
            </span>
          </div>
          <span class="text-[11px] text-muted-foreground">应用后返回列表继续批量添加</span>
        </div>

        <div class="grid grid-cols-1 gap-3 rounded-md border border-border bg-muted/40 p-3.5 sm:grid-cols-2">
          <div class="space-y-1">
            <label class="text-[11px] font-medium text-muted-foreground">项目显示名称（默认取目录名）</label>
            <Input v-model="projectName" />
          </div>

          <div class="space-y-1">
            <label class="text-[11px] font-medium text-muted-foreground">
              包管理器（自动识别：{{ scanResult.detected_package_manager }}）
            </label>
            <select
              v-model="packageManager"
              class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
            >
              <option value="pnpm">pnpm</option>
              <option value="npm">npm</option>
            </select>
            <p class="text-[10px] text-muted-foreground">{{ scanResult.detection_reason }}</p>
            <p v-if="scanResult.is_git_repo" class="text-[10px] text-muted-foreground">
              Git 已跟踪锁文件：
              <span class="font-mono text-foreground">
                {{
                  scanResult.tracked_lockfiles && scanResult.tracked_lockfiles.length > 0
                    ? scanResult.tracked_lockfiles.join(', ')
                    : '无'
                }}
              </span>
            </p>
          </div>

          <div class="space-y-1">
            <label class="text-[11px] font-medium text-muted-foreground">Git Remote</label>
            <select
              v-model="remoteName"
              class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs font-mono text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
            >
              <option v-if="scanResult.remotes.length === 0" value="origin">origin</option>
              <option v-for="r in scanResult.remotes" :key="r" :value="r">{{ r }}</option>
            </select>
          </div>

          <div class="space-y-1">
            <label class="text-[11px] font-medium text-muted-foreground">项目兜底默认分支</label>
            <select
              v-model="defaultBranch"
              class="h-8 w-full rounded-md border border-input bg-card px-2.5 text-xs font-mono text-foreground focus:outline-none focus:ring-2 focus:ring-ring"
            >
              <option v-if="scanResult.branches.length === 0" value="master">master</option>
              <option v-for="b in scanResult.branches" :key="b.full_ref" :value="b.name">
                {{ b.name }} ({{ b.short_sha }})
              </option>
            </select>
          </div>

          <div
            v-if="liveLockfileWarning"
            class="sm:col-span-2 flex items-start gap-2 rounded-md border border-amber-300 bg-amber-50 px-3 py-2 text-[11px] text-amber-900"
          >
            <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600" />
            <span>{{ liveLockfileWarning }}</span>
          </div>

          <div class="sm:col-span-2 flex items-start justify-between gap-3 rounded-md border border-border bg-card px-3 py-2.5">
            <label class="flex items-start gap-2.5 cursor-pointer">
              <Checkbox v-model="allowLockfileFallback" class="mt-0.5" />
              <div class="space-y-0.5">
                <div class="flex items-center gap-1.5 text-xs font-medium text-foreground">
                  <span>允许非严格锁文件降级</span>
                  <Badge
                    :variant="allowLockfileFallback ? 'warning' : 'outline'"
                    class="px-1.5 py-0 text-[10px]"
                  >
                    {{ allowLockfileFallback ? '已开启 · 有漂移风险' : '默认关闭 · 严格模式' }}
                  </Badge>
                </div>
                <p class="text-[11px] text-muted-foreground">
                  默认强制严格锁定（<code class="font-mono">pnpm --frozen-lockfile</code> /
                  <code class="font-mono">npm ci</code>）。仅在老项目未提交锁文件或锁文件暂未同步时手动开启，开启后允许在隔离 worktree 内降级安装，但可能导致依赖版本漂移。
                </p>
              </div>
            </label>
          </div>
        </div>

        <!-- Scripts checklist -->
        <div class="space-y-2">
          <div class="flex items-center justify-between">
            <span class="text-xs font-semibold text-foreground">
              勾选需要纳管的打包脚本（来自 package.json）
            </span>
            <span class="text-[11px] text-muted-foreground">
              备注名留空将默认使用后缀（如 237 / 207 / 93）
            </span>
          </div>

          <div class="divide-y divide-border rounded-md border border-border bg-card overflow-hidden">
            <div
              v-if="scriptRows.length > 0"
              class="grid grid-cols-12 items-center gap-2 bg-muted/60 px-3 py-2 text-[11px] font-medium text-muted-foreground"
            >
              <div class="col-span-3">构建脚本</div>
              <div class="col-span-3">备注名</div>
              <div class="col-span-3">默认分支</div>
              <div class="col-span-2">产物目录</div>
              <div class="col-span-1 text-right">正式</div>
            </div>

            <div
              v-if="scriptRows.length === 0"
              class="p-4 text-center text-xs text-muted-foreground"
            >
              未在 package.json 中检测到 build 或 build:* 脚本
            </div>

            <div
              v-for="row in scriptRows"
              :key="row.script_name"
              class="grid grid-cols-12 items-center gap-2 px-3 py-2.5 text-xs"
            >
              <div class="col-span-3 flex items-center gap-2 min-w-0">
                <Checkbox v-model="row.checked" />
                <div class="min-w-0">
                  <div class="font-mono font-semibold text-foreground truncate">
                    {{ row.script_name }}
                  </div>
                  <div class="font-mono text-[10px] text-muted-foreground truncate" :title="row.command">
                    {{ row.command }}
                  </div>
                </div>
              </div>

              <div class="col-span-3">
                <Input
                  v-model="row.display_name"
                  :disabled="!row.checked"
                  :placeholder="`备注名（默认 ${row.default_label}）`"
                />
              </div>

              <div class="col-span-3">
                <select
                  v-model="row.default_branch"
                  :disabled="!row.checked"
                  class="h-8 w-full rounded-md border border-input bg-card px-2 text-xs font-mono text-foreground focus:outline-none focus:ring-2 focus:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <option value="">继承项目默认 ({{ defaultBranch }})</option>
                  <option v-for="b in scanResult.branches" :key="b.full_ref" :value="b.name">
                    {{ b.name }}
                  </option>
                </select>
              </div>

              <div class="col-span-2">
                <Input
                  v-model="row.out_dir"
                  :disabled="!row.checked"
                  placeholder="dist"
                  class="font-mono"
                />
              </div>

              <div class="col-span-1 flex items-center justify-end gap-1">
                <Checkbox v-model="row.is_prod" :disabled="!row.checked" />
                <Badge v-if="row.is_prod" variant="warning" class="px-1 py-0 text-[10px]">
                  <ShieldAlert class="h-2.5 w-2.5" />
                </Badge>
              </div>
            </div>
          </div>
        </div>
      </template>
    </div>

    <template #footer>
      <template v-if="cameFromBatch && scanResult">
        <Button variant="outline" @click="backToBatchList">返回列表</Button>
        <Button variant="default" @click="applySingleBackToBatch">
          应用配置并返回列表
        </Button>
      </template>
      <template v-else>
        <Button variant="outline" @click="open = false">取消</Button>
        <Button
          v-if="!scanResult && batchRows.length > 0"
          variant="default"
          :disabled="saving || selectedBatchCount === 0"
          @click="handleSaveBatch"
        >
          {{ saving ? '批量保存中...' : `批量添加已选项目 (${selectedBatchCount})` }}
        </Button>
        <Button
          v-else
          variant="default"
          :disabled="saving || !scanResult"
          @click="handleSaveSingle"
        >
          {{ saving ? '保存中...' : '保存项目与环境' }}
        </Button>
      </template>
    </template>
  </Dialog>
</template>
