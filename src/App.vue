<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { open as openDirectoryDialog } from '@tauri-apps/plugin-dialog'
import { ShieldCheck, AlertTriangle, CheckCircle2, Sparkles } from 'lucide-vue-next'
import TopWorkbenchBar from '@/components/TopWorkbenchBar.vue'
import ProjectRail from '@/components/ProjectRail.vue'
import EnvironmentRail from '@/components/EnvironmentRail.vue'
import ReleaseStage from '@/components/ReleaseStage.vue'
import DevWorkbench from '@/components/DevWorkbench.vue'
import AddProjectDialog from '@/components/AddProjectDialog.vue'
import EditEnvironmentDialog from '@/components/EditEnvironmentDialog.vue'
import ServerManagerDialog from '@/components/ServerManagerDialog.vue'
import ConfigImportExportDialog from '@/components/ConfigImportExportDialog.vue'
import DeployConfirmDialog from '@/components/DeployConfirmDialog.vue'
import NotificationSettingsDialog from '@/components/NotificationSettingsDialog.vue'
import StorageDialog from '@/components/StorageDialog.vue'
import UpdateDialog from '@/components/UpdateDialog.vue'
import QuickSearchDialog from '@/components/QuickSearchDialog.vue'
import Dialog from '@/components/ui/Dialog.vue'
import Button from '@/components/ui/Button.vue'
import { api } from '@/lib/api'
import { formatBytes, isUnboundRepoPath } from '@/lib/utils'
import type {
  ActiveTaskKind,
  AppSettings,
  AppVersionInfo,
  ArtifactRecord,
  BranchInfo,
  DevGroup,
  DevLogLine,
  DevProjectSummary,
  DevServerStatus,
  EnvRunningSummary,
  EnvTaskSession,
  EnvironmentRecord,
  ProjectRecord,
  ProjectRunningSummary,
  RemoteDiffResult,
  ServerProfile,
  TaskLogEvent,
  TaskRecord,
  TerminalTaskTab,
  UpdateCheckResult,
} from '@/types/ipc'
import type { UnlistenFn } from '@tauri-apps/api/event'

const projects = ref<ProjectRecord[]>([])
const servers = ref<ServerProfile[]>([])
const environmentsMap = ref<Record<string, EnvironmentRecord[]>>({})

const selectedProjectId = ref<string | null>(null)
const selectedBranchName = ref<string>('')
const selectedEnvironmentId = ref<string | null>(null)
const selectedArtifactId = ref<string | null>(null)

const artifacts = ref<ArtifactRecord[]>([])
const tasks = ref<TaskRecord[]>([])

const branchOnline = ref<boolean | null>(null)
const branchFetchError = ref<string | null>(null)
const refreshingBranches = ref(false)
const pullingBranch = ref(false)
const inspectingRemote = ref(false)
const comparingDiff = ref(false)
const MAX_LOG_LINES_PER_SESSION = 5000
const MAX_DEV_LOG_LINES = 1500
const envSessions = ref<Record<string, EnvTaskSession>>({})
const terminalOverrideEnvId = ref<string | null>(null)
const historyLogView = ref<{
  environmentId: string
  label: string
  status: string | null
  exitCode: number | null
  logs: TaskLogEvent[]
} | null>(null)

// Dual-mode workbench (Scheme A: Release vs Local Dev)
const workMode = ref<'release' | 'dev'>('release')
const devSummaries = ref<Record<string, DevProjectSummary>>({})
const devLogs = ref<Record<string, DevLogLine[]>>({})
const devGroups = ref<DevGroup[]>([])
const refreshingDevProjects = ref(false)
let unlistenDevStatus: UnlistenFn | null = null
let unlistenDevLog: UnlistenFn | null = null

const devStatusByProject = computed<Record<string, DevServerStatus>>(() => {
  const out: Record<string, DevServerStatus> = {}
  for (const [pid, summary] of Object.entries(devSummaries.value)) {
    out[pid] = summary.status
  }
  return out
})

const runningDevCount = computed(
  () =>
    Object.values(devSummaries.value).filter(
      (s) => s.status.status === 'running' || s.status.status === 'starting',
    ).length,
)

// Dialog states
const addProjectOpen = ref(false)
const rescanTargetProject = ref<ProjectRecord | null>(null)
const editEnvOpen = ref(false)
const editingEnv = ref<EnvironmentRecord | null>(null)
const serverManagerOpen = ref(false)
const importExportOpen = ref(false)
const quickSearchOpen = ref(false)
const notificationSettingsOpen = ref(false)
const updateDialogOpen = ref(false)
const storageDialogOpen = ref(false)

const deployConfirmOpen = ref(false)
const deployConfirmMode = ref<'deploy' | 'rollback'>('deploy')
const pendingDeployArtifact = ref<ArtifactRecord | null>(null)
const syncConfirmOpen = ref(false)
const diffDialogOpen = ref(false)
const diffResult = ref<RemoteDiffResult | null>(null)
const diffArtifactLabel = ref('')

// TOFU Host Fingerprint trust prompt
const trustPromptOpen = ref(false)
const trustPromptInfo = ref<{
  serverId: string
  serverName: string
  keyType: string
  fingerprint: string
  retryAction: (() => Promise<void>) | null
} | null>(null)

const toastError = ref<string | null>(null)
const toastErrorTarget = ref<{ projectId: string; environmentId: string } | null>(null)
const toastSuccess = ref<string | null>(null)
const toastSuccessTarget = ref<{ projectId: string; environmentId: string } | null>(null)
const appSettings = ref<AppSettings | null>(null)
const versionInfo = ref<AppVersionInfo | null>(null)
const updateCheckResult = ref<UpdateCheckResult | null>(null)
const appVersion = computed(() => versionInfo.value?.version ?? '1.0.20')
const hasAppUpdate = computed(() => updateCheckResult.value?.has_update ?? false)
const dismissedUpdateTag = ref<string | null>(null)
const showUpdateBanner = computed(() => {
  const latestTag = updateCheckResult.value?.latest_release?.tag_name
  return Boolean(hasAppUpdate.value && latestTag && latestTag !== dismissedUpdateTag.value)
})
const systemNotificationsEnabled = computed(
  () => appSettings.value?.system_notifications_enabled ?? true,
)
const wecomEnabled = computed(() => appSettings.value?.wecom_enabled ?? false)
let toastSuccessTimer: ReturnType<typeof setTimeout> | null = null
let autoUpdateTimer: ReturnType<typeof setTimeout> | null = null
let autoUpdateInterval: ReturnType<typeof setInterval> | null = null
let lastAutoUpdateCheckAt = 0
let autoUpdateChecking = false

function showSuccessToast(
  msg: string,
  durationMs = 4500,
  target: { projectId: string; environmentId: string } | null = null,
) {
  toastSuccess.value = msg
  toastSuccessTarget.value = target
  if (toastSuccessTimer) {
    clearTimeout(toastSuccessTimer)
  }
  toastSuccessTimer = setTimeout(() => {
    toastSuccess.value = null
    toastSuccessTarget.value = null
    toastSuccessTimer = null
  }, durationMs)
}

function dismissSuccessToast() {
  toastSuccess.value = null
  toastSuccessTarget.value = null
  if (toastSuccessTimer) {
    clearTimeout(toastSuccessTimer)
    toastSuccessTimer = null
  }
}

function showErrorToast(
  msg: string,
  target: { projectId: string; environmentId: string } | null = null,
) {
  toastError.value = msg
  toastErrorTarget.value = target
}

function dismissErrorToast() {
  toastError.value = null
  toastErrorTarget.value = null
}

function isViewingEnvLive(projectId: string, environmentId: string): boolean {
  return (
    selectedProjectId.value === projectId &&
    selectedEnvironmentId.value === environmentId &&
    (!terminalOverrideEnvId.value || terminalOverrideEnvId.value === environmentId)
  )
}

function markEnvSessionRead(envId: string | null | undefined) {
  if (!envId) return
  const s = envSessions.value[envId]
  if (s && s.unreadResult !== null) {
    s.unreadResult = null
  }
}

function normalizeFinishedResult(
  status: string | null | undefined,
): 'success' | 'failed' | 'cancelled' {
  if (status === 'success') return 'success'
  if (status === 'cancelled') return 'cancelled'
  return 'failed'
}

function finalizeEnvSession(
  session: EnvTaskSession,
  status: string | null | undefined,
  exitCode: number | null,
) {
  const normalized = normalizeFinishedResult(status)
  session.running = false
  session.stopping = false
  session.status = normalized
  session.exitCode = exitCode
  session.finishedAt = Date.now()
  if (!isViewingEnvLive(session.projectId, session.environmentId)) {
    session.unreadResult = normalized
  } else {
    session.unreadResult = null
  }
}

function pushLogToSession(session: EnvTaskSession, evt: TaskLogEvent) {
  if (session.logs.length >= MAX_LOG_LINES_PER_SESSION) {
    session.logs.splice(0, 500)
  }
  session.logs.push(evt)
}

function appendSystemLog(
  environmentId: string,
  stream: 'system' | 'success' | 'warn' | 'stderr',
  line: string,
) {
  const session = envSessions.value[environmentId]
  if (!session) return
  pushLogToSession(session, {
    task_id: 'wecom-notify',
    environment_id: environmentId,
    stream,
    line,
    timestamp: new Date().toISOString(),
    done: false,
    status: null,
    exit_code: null,
  })
}

async function notifyWecomAfterTask(params: {
  taskType: 'deploy' | 'rollback'
  projectId: string
  environmentId: string
  artifactId?: string | null
  durationMs?: number | null
  baseSuccessMsg: string
}) {
  try {
    const res = await api.notifyWecomTaskResult({
      taskType: params.taskType,
      projectId: params.projectId,
      environmentId: params.environmentId,
      artifactId: params.artifactId ?? null,
      durationMs: params.durationMs ?? null,
    })
    if (res.sent) {
      appendSystemLog(params.environmentId, 'success', `✓ [企微通知] ${res.message}`)
      showSuccessToast(`${params.baseSuccessMsg} · 已推送企微通知`)
    } else if (res.skipped && res.message) {
      appendSystemLog(params.environmentId, 'system', `[企微通知] ${res.message}`)
    }
  } catch (err) {
    const errText = String(err)
    appendSystemLog(params.environmentId, 'stderr', `[企微通知] 发送失败: ${errText}`)
    toastError.value = `${params.taskType === 'deploy' ? '部署' : '回滚'}已成功，但企微通知发送失败：${errText}`
  }
}

const selectedProject = computed(
  () => projects.value.find((p) => p.id === selectedProjectId.value) ?? null,
)
const currentEnvironments = computed(() =>
  selectedProjectId.value ? (environmentsMap.value[selectedProjectId.value] ?? []) : [],
)
const selectedEnvironment = computed(
  () => currentEnvironments.value.find((e) => e.id === selectedEnvironmentId.value) ?? null,
)
const currentBranches = computed<BranchInfo[]>(() => selectedProject.value?.last_branches ?? [])
const selectedBranch = computed(
  () => currentBranches.value.find((b) => b.name === selectedBranchName.value) ?? null,
)
const boundServer = computed(() => {
  if (!selectedEnvironment.value?.server_id) return null
  return servers.value.find((s) => s.id === selectedEnvironment.value?.server_id) ?? null
})

const runningSessions = computed<EnvTaskSession[]>(() =>
  Object.values(envSessions.value)
    .filter((s) => s.running)
    .sort((a, b) => a.startedAt - b.startedAt),
)

const runningByProject = computed<Record<string, ProjectRunningSummary>>(() => {
  const allRelevant = Object.values(envSessions.value).filter(
    (s) => s.projectId && (s.running || s.unreadResult !== null),
  )
  const grouped = new Map<string, EnvTaskSession[]>()
  for (const s of allRelevant) {
    const arr = grouped.get(s.projectId) ?? []
    arr.push(s)
    grouped.set(s.projectId, arr)
  }
  const verbFor = (s: EnvTaskSession) => {
    const kind = s.taskType === 'build' ? '构建' : s.taskType === 'deploy' ? '部署' : '回滚'
    if (s.running) return s.stopping ? `${kind}停止中` : `${kind}中`
    if (s.unreadResult === 'success') return `${kind}完成`
    if (s.unreadResult === 'cancelled') return `${kind}已停止`
    return `${kind}失败`
  }

  const out: Record<string, ProjectRunningSummary> = {}
  for (const [projId, list] of grouped.entries()) {
    const running = list.filter((s) => s.running)
    const failed = list.filter((s) => !s.running && s.unreadResult === 'failed')
    const succeeded = list.filter((s) => !s.running && s.unreadResult === 'success')
    const cancelled = list.filter((s) => !s.running && s.unreadResult === 'cancelled')
    const tooltip = list.map((s) => `${s.environmentName} ${verbFor(s)}`).join(' · ')

    if (running.length > 0) {
      out[projId] = {
        state: 'running',
        count: running.length,
        label: running.length > 1 ? `${running.length}任务` : '运行中',
        tooltip,
        taskType: running[0].taskType,
      }
    } else if (failed.length > 0) {
      out[projId] = {
        state: 'failed',
        count: failed.length,
        label: failed.length > 1 ? `${failed.length}失败` : '失败',
        tooltip,
        taskType: failed[0].taskType,
      }
    } else if (succeeded.length > 0) {
      out[projId] = {
        state: 'success',
        count: succeeded.length,
        label: succeeded.length > 1 ? `${succeeded.length}完成` : '已完成',
        tooltip,
        taskType: succeeded[0].taskType,
      }
    } else if (cancelled.length > 0) {
      out[projId] = {
        state: 'cancelled',
        count: cancelled.length,
        label: '已停止',
        tooltip,
        taskType: cancelled[0].taskType,
      }
    }
  }
  return out
})

const runningByEnv = computed<Record<string, EnvRunningSummary>>(() => {
  const out: Record<string, EnvRunningSummary> = {}
  for (const s of Object.values(envSessions.value)) {
    const kind = s.taskType === 'build' ? '构建' : s.taskType === 'deploy' ? '部署' : '回滚'
    if (s.running) {
      out[s.environmentId] = {
        state: 'running',
        taskType: s.taskType,
        stopping: s.stopping,
        label: s.stopping ? '停止中' : `${kind}中`,
      }
    } else if (s.unreadResult) {
      out[s.environmentId] = {
        state: s.unreadResult,
        taskType: s.taskType,
        stopping: false,
        label:
          s.unreadResult === 'success'
            ? `${kind}完成`
            : s.unreadResult === 'cancelled'
              ? '已停止'
              : `${kind}失败`,
      }
    }
  }
  return out
})

const currentEnvSession = computed<EnvTaskSession | null>(() => {
  const eid = selectedEnvironmentId.value
  return eid ? (envSessions.value[eid] ?? null) : null
})

const currentEnvBusy = computed(() => currentEnvSession.value?.running ?? false)
const currentEnvActiveTaskType = computed<ActiveTaskKind | null>(() =>
  currentEnvSession.value?.running ? currentEnvSession.value.taskType : null,
)
const currentEnvStoppingBuild = computed(
  () =>
    (currentEnvSession.value?.running &&
      currentEnvSession.value.taskType === 'build' &&
      currentEnvSession.value.stopping) ||
    false,
)

// Another environment in the SAME project is currently busy (blocks starting a new build because worktree is shared)
const sameProjectBusyForBuild = computed<EnvTaskSession | null>(() => {
  const pid = selectedProjectId.value
  const eid = selectedEnvironmentId.value
  if (!pid) return null
  return (
    runningSessions.value.find((s) => s.projectId === pid && s.environmentId !== eid) ?? null
  )
})

// Another environment in the SAME project is currently BUILDING (blocks deploy/rollback in this project)
const sameProjectBusyForDeploy = computed<EnvTaskSession | null>(() => {
  const pid = selectedProjectId.value
  const eid = selectedEnvironmentId.value
  if (!pid) return null
  return (
    runningSessions.value.find(
      (s) => s.projectId === pid && s.environmentId !== eid && s.taskType === 'build',
    ) ?? null
  )
})

// Viewed terminal session: either user clicked a running tab override, or follows selected environment
const activeTerminalEnvId = computed<string | null>(() => {
  if (terminalOverrideEnvId.value && envSessions.value[terminalOverrideEnvId.value]) {
    return terminalOverrideEnvId.value
  }
  return selectedEnvironmentId.value
})

const viewedTerminalSession = computed<EnvTaskSession | null>(() => {
  const eid = activeTerminalEnvId.value
  return eid ? (envSessions.value[eid] ?? null) : null
})

const isViewingHistoryLogs = computed(
  () =>
    !terminalOverrideEnvId.value &&
    !!historyLogView.value &&
    historyLogView.value.environmentId === selectedEnvironmentId.value,
)

const terminalLogs = computed<TaskLogEvent[]>(() => {
  if (isViewingHistoryLogs.value && historyLogView.value) {
    return historyLogView.value.logs
  }
  return viewedTerminalSession.value?.logs ?? []
})

const terminalTaskLabel = computed<string | null>(() => {
  if (isViewingHistoryLogs.value && historyLogView.value) {
    return historyLogView.value.label
  }
  return viewedTerminalSession.value?.label ?? null
})

const terminalRunning = computed<boolean>(() => {
  if (isViewingHistoryLogs.value) return false
  return viewedTerminalSession.value?.running ?? false
})

const terminalCanStop = computed<boolean>(() => {
  if (isViewingHistoryLogs.value) return false
  return (
    (viewedTerminalSession.value?.running && viewedTerminalSession.value.taskType === 'build') ||
    false
  )
})

const terminalStopping = computed<boolean>(() => {
  if (isViewingHistoryLogs.value) return false
  return viewedTerminalSession.value?.stopping ?? false
})

const terminalLastStatus = computed<string | null>(() => {
  if (isViewingHistoryLogs.value && historyLogView.value) {
    return historyLogView.value.status
  }
  return viewedTerminalSession.value?.status ?? null
})

const terminalLastExitCode = computed<number | null>(() => {
  if (isViewingHistoryLogs.value && historyLogView.value) {
    return historyLogView.value.exitCode
  }
  return viewedTerminalSession.value?.exitCode ?? null
})

const terminalTabs = computed<TerminalTaskTab[]>(() => {
  const curEnvId = selectedEnvironmentId.value
  const curProj = selectedProject.value
  const curEnv = selectedEnvironment.value

  // Other environments that are either still running OR have an unread completion result
  const otherNotable = Object.values(envSessions.value)
    .filter((s) => s.environmentId !== curEnvId && (s.running || s.unreadResult !== null))
    .sort((a, b) => {
      if (a.running !== b.running) return a.running ? -1 : 1
      return (b.finishedAt ?? b.startedAt) - (a.finishedAt ?? a.startedAt)
    })

  // Keep terminal super clean when no other background/unread tasks exist and no override is active
  if (otherNotable.length === 0 && !terminalOverrideEnvId.value) {
    return []
  }

  const tabs: TerminalTaskTab[] = []
  if (curEnvId && curProj && curEnv) {
    const curSess = envSessions.value[curEnvId]
    tabs.push({
      environmentId: curEnvId,
      projectId: curProj.id,
      label: `当前 · ${curProj.name}/${curEnv.display_name}`,
      running: curSess?.running ?? false,
      resultState: curSess?.running
        ? 'running'
        : (curSess?.status === 'success' ||
            curSess?.status === 'failed' ||
            curSess?.status === 'cancelled'
            ? curSess.status
            : null),
      taskType: curSess?.taskType ?? 'build',
      isCurrentEnv: true,
      dismissible: false,
    })
  }
  for (const s of otherNotable) {
    tabs.push({
      environmentId: s.environmentId,
      projectId: s.projectId,
      label: `${s.projectName}/${s.environmentName}`,
      running: s.running,
      resultState: s.running ? 'running' : s.unreadResult,
      taskType: s.taskType,
      isCurrentEnv: false,
      dismissible: !s.running,
    })
  }
  // If user is peeking at an override session that isn't already listed, keep its tab until dismissed/switched
  if (
    terminalOverrideEnvId.value &&
    terminalOverrideEnvId.value !== curEnvId &&
    !tabs.some((t) => t.environmentId === terminalOverrideEnvId.value)
  ) {
    const s = envSessions.value[terminalOverrideEnvId.value]
    if (s) {
      tabs.push({
        environmentId: s.environmentId,
        projectId: s.projectId,
        label: `${s.projectName}/${s.environmentName}`,
        running: s.running,
        resultState: s.running
          ? 'running'
          : s.status === 'success' || s.status === 'failed' || s.status === 'cancelled'
            ? s.status
            : null,
        taskType: s.taskType,
        isCurrentEnv: false,
        dismissible: !s.running,
      })
    }
  }
  return tabs
})

const terminalJumpTarget = computed<{ projectId: string; environmentId: string } | null>(() => {
  if (!terminalOverrideEnvId.value || terminalOverrideEnvId.value === selectedEnvironmentId.value) {
    return null
  }
  const s = envSessions.value[terminalOverrideEnvId.value]
  return s ? { projectId: s.projectId, environmentId: s.environmentId } : null
})

let unlistenLog: UnlistenFn | null = null

function handleGlobalKeydown(e: KeyboardEvent) {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    quickSearchOpen.value = true
  }
}

async function runBackgroundUpdateCheck(force = false) {
  if (!(appSettings.value?.auto_check_updates ?? true) || autoUpdateChecking) return
  const now = Date.now()
  if (!force && now - lastAutoUpdateCheckAt < 60 * 60 * 1000) return

  autoUpdateChecking = true
  lastAutoUpdateCheckAt = now
  try {
    const res = await api.checkForUpdates()
    updateCheckResult.value = res
  } catch {
    // Background update check stays silent on transient network failures
  } finally {
    autoUpdateChecking = false
  }
}

function handleWindowFocus() {
  void runBackgroundUpdateCheck(false)
}

onMounted(async () => {
  window.addEventListener('keydown', handleGlobalKeydown)
  window.addEventListener('focus', handleWindowFocus)
  unlistenLog = await api.onTaskLog((evt) => {
    const envId = evt.environment_id
    if (!envId) return
    let session = envSessions.value[envId]
    if (!session) {
      session = {
        environmentId: envId,
        projectId: '',
        projectName: '',
        environmentName: envId,
        taskType: 'build',
        label: evt.task_id,
        running: !evt.done,
        stopping: false,
        status: evt.done ? evt.status : null,
        exitCode: evt.done ? evt.exit_code : null,
        startedAt: Date.now(),
        finishedAt: null,
        unreadResult: null,
        logs: [],
      }
      envSessions.value[envId] = session
    }
    pushLogToSession(session, evt)
    if (evt.done) {
      finalizeEnvSession(session, evt.status, evt.exit_code)
    }
  })
  unlistenDevStatus = await api.onDevStatusChanged((st) => {
    const existing = devSummaries.value[st.project_id]
    if (existing) {
      devSummaries.value = {
        ...devSummaries.value,
        [st.project_id]: { ...existing, status: st },
      }
    } else {
      void refreshDevData()
    }
  })
  unlistenDevLog = await api.onDevLog((evt) => {
    const cur = devLogs.value[evt.project_id] ?? []
    const next = cur.length >= MAX_DEV_LOG_LINES ? cur.slice(cur.length - MAX_DEV_LOG_LINES + 1) : [...cur]
    next.push({
      timestamp: evt.timestamp,
      stream: evt.stream,
      line: evt.line,
    })
    devLogs.value = { ...devLogs.value, [evt.project_id]: next }
  })
  await Promise.all([
    loadAllData(),
    refreshDevData(),
    api
      .getAppSettings()
      .then((s) => {
        appSettings.value = s
      })
      .catch(() => {}),
    api
      .getAppVersionInfo()
      .then((info) => {
        versionInfo.value = info
      })
      .catch(() => {}),
  ])

  if (appSettings.value?.auto_check_updates ?? true) {
    autoUpdateTimer = setTimeout(() => {
      void runBackgroundUpdateCheck(true)
    }, 1500)
  }
  autoUpdateInterval = setInterval(() => {
    void runBackgroundUpdateCheck(true)
  }, 2 * 60 * 60 * 1000)
})

onUnmounted(() => {
  window.removeEventListener('keydown', handleGlobalKeydown)
  window.removeEventListener('focus', handleWindowFocus)
  if (toastSuccessTimer) clearTimeout(toastSuccessTimer)
  if (autoUpdateTimer) clearTimeout(autoUpdateTimer)
  if (autoUpdateInterval) clearInterval(autoUpdateInterval)
  if (unlistenLog) unlistenLog()
  if (unlistenDevStatus) unlistenDevStatus()
  if (unlistenDevLog) unlistenDevLog()
})

async function refreshDevData() {
  refreshingDevProjects.value = true
  try {
    const [summaryList, groups] = await Promise.all([
      api.listDevProjects(),
      api.listDevGroups(),
    ])
    const map: Record<string, DevProjectSummary> = {}
    for (const item of summaryList) {
      map[item.project_id] = item
    }
    devSummaries.value = map
    devGroups.value = groups
  } catch {
    // Ignore transient dev refresh errors
  } finally {
    refreshingDevProjects.value = false
  }
}

async function handleEnsureDevLogsLoaded(projectId: string) {
  if (devLogs.value[projectId] && devLogs.value[projectId].length > 0) return
  try {
    const lines = await api.getDevServerLogs(projectId)
    if (lines.length > 0) {
      devLogs.value = { ...devLogs.value, [projectId]: lines.slice(-MAX_DEV_LOG_LINES) }
    }
  } catch {
    // Ignore
  }
}

async function handleStartDevServer(projectId: string, scriptName: string) {
  toastError.value = null
  try {
    const st = await api.startDevServer(projectId, scriptName)
    const existing = devSummaries.value[projectId]
    if (existing) {
      devSummaries.value = {
        ...devSummaries.value,
        [projectId]: { ...existing, default_script: scriptName, status: st },
      }
    }
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleStopDevServer(projectId: string) {
  toastError.value = null
  try {
    const st = await api.stopDevServer(projectId)
    const existing = devSummaries.value[projectId]
    if (existing) {
      devSummaries.value = {
        ...devSummaries.value,
        [projectId]: { ...existing, status: st },
      }
    }
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleRestartDevServer(projectId: string, scriptName: string) {
  toastError.value = null
  try {
    const st = await api.restartDevServer(projectId, scriptName)
    const existing = devSummaries.value[projectId]
    if (existing) {
      devSummaries.value = {
        ...devSummaries.value,
        [projectId]: { ...existing, default_script: scriptName, status: st },
      }
    }
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleStopAllDevServers() {
  toastError.value = null
  try {
    const count = await api.stopAllDevServers()
    if (count > 0) {
      showSuccessToast(`已停止全部 ${count} 个本地开发服务`)
    }
    await refreshDevData()
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleClearDevLogs(projectId: string) {
  try {
    await api.clearDevServerLogs(projectId)
  } catch {
    // Ignore
  }
  devLogs.value = { ...devLogs.value, [projectId]: [] }
}

async function handleStartDevGroup(groupId: string) {
  toastError.value = null
  try {
    const started = await api.startDevGroup(groupId)
    showSuccessToast(`已启动联调组合中的 ${started.length} 个本地开发服务`)
    await refreshDevData()
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleStopDevGroup(groupId: string) {
  toastError.value = null
  try {
    const count = await api.stopDevGroup(groupId)
    if (count > 0) {
      showSuccessToast(`已停止联调组合中的 ${count} 个本地开发服务`)
    }
    await refreshDevData()
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleSaveDevGroup(group: DevGroup) {
  toastError.value = null
  try {
    devGroups.value = await api.saveDevGroup(group)
    showSuccessToast(`已保存联调组合「${group.name}」`)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleDeleteDevGroup(groupId: string, stopRunning = true) {
  toastError.value = null
  try {
    devGroups.value = await api.deleteDevGroup(groupId, stopRunning)
    if (stopRunning) {
      await refreshDevData()
    }
    showSuccessToast(stopRunning ? '已删除联调组合并停止组内运行中的服务' : '已删除联调组合')
  } catch (err) {
    toastError.value = String(err)
  }
}

async function loadAllData() {
  const [projList, srvList] = await Promise.all([api.listProjects(), api.listServers()])
  projects.value = projList
  servers.value = srvList

  const map: Record<string, EnvironmentRecord[]> = {}
  await Promise.all(
    projList.map(async (p) => {
      map[p.id] = await api.listEnvironments(p.id)
    }),
  )
  environmentsMap.value = map
  void refreshDevData()

  if (!selectedProjectId.value || !projList.some((p) => p.id === selectedProjectId.value)) {
    if (projList.length > 0) {
      await selectProject(projList[0].id)
    } else {
      selectedProjectId.value = null
      selectedEnvironmentId.value = null
      artifacts.value = []
      tasks.value = []
    }
  } else {
    await refreshCurrentEnvData()
  }
}

function syncBranchForEnvironment(
  proj: ProjectRecord | null | undefined,
  env: EnvironmentRecord | null | undefined,
) {
  if (!proj) return
  const target = env?.default_branch?.trim() || proj.default_branch
  const matched = proj.last_branches.find((b) => b.name === target)
  if (matched) {
    selectedBranchName.value = matched.name
  } else if (proj.last_branches.length > 0) {
    const fallback = proj.last_branches.find((b) => b.name === proj.default_branch)
    selectedBranchName.value = fallback?.name ?? proj.last_branches[0].name
  } else {
    selectedBranchName.value = target
  }
}

const AUTO_FETCH_COOLDOWN_MS = 30_000
const lastAutoFetchByProject = new Map<string, number>()
const lastFetchOnlineByProject = new Map<string, boolean>()
const inFlightFetchProjects = new Set<string>()

async function syncLocalBranchDiffs(projectId: string) {
  try {
    const freshBranches = await api.readProjectBranches(projectId)
    projects.value = projects.value.map((p) =>
      p.id === projectId ? { ...p, last_branches: freshBranches } : p,
    )
  } catch {
    // Ignore local git diff errors when directory is temporarily unavailable
  }
}

async function refreshBranchesForProject(
  projectId: string,
  options: { silent: boolean; force: boolean },
) {
  const proj = projects.value.find((p) => p.id === projectId)
  if (!proj || isUnboundRepoPath(proj.repo_path)) return

  if (inFlightFetchProjects.has(projectId)) {
    if (selectedProjectId.value === projectId) {
      refreshingBranches.value = true
    }
    return
  }

  if (!options.force) {
    const lastAt = lastAutoFetchByProject.get(projectId) ?? 0
    if (Date.now() - lastAt < AUTO_FETCH_COOLDOWN_MS) {
      if (selectedProjectId.value === projectId && lastFetchOnlineByProject.has(projectId)) {
        branchOnline.value = lastFetchOnlineByProject.get(projectId) ?? null
      }
      return
    }
  }

  inFlightFetchProjects.add(projectId)
  if (selectedProjectId.value === projectId) {
    refreshingBranches.value = true
  }
  if (!options.silent) {
    toastError.value = null
    toastSuccess.value = null
  }

  try {
    const res = await api.refreshProjectBranches(projectId)
    lastAutoFetchByProject.set(projectId, Date.now())
    lastFetchOnlineByProject.set(projectId, res.online)
    projects.value = projects.value.map((p) =>
      p.id === projectId
        ? {
            ...p,
            last_branches: res.branches,
            last_fetched_at: res.online ? res.fetched_at : p.last_fetched_at,
          }
        : p,
    )
    if (selectedProjectId.value === projectId) {
      branchOnline.value = res.online
      branchFetchError.value = res.fetch_error
      const updatedProj = projects.value.find((p) => p.id === projectId)
      if (
        res.branches.length > 0 &&
        !res.branches.some((b) => b.name === selectedBranchName.value)
      ) {
        syncBranchForEnvironment(updatedProj, selectedEnvironment.value)
      }
    }
  } catch (err) {
    if (selectedProjectId.value === projectId) {
      if (!options.silent) {
        toastError.value = String(err)
      } else {
        branchOnline.value = false
        branchFetchError.value = String(err)
      }
    }
  } finally {
    inFlightFetchProjects.delete(projectId)
    if (selectedProjectId.value === projectId) {
      refreshingBranches.value = false
    }
  }
}

async function selectProject(projectId: string, preferredEnvId?: string) {
  selectedProjectId.value = projectId
  terminalOverrideEnvId.value = null
  historyLogView.value = null
  branchOnline.value = lastFetchOnlineByProject.get(projectId) ?? null
  branchFetchError.value = null
  refreshingBranches.value = inFlightFetchProjects.has(projectId)

  await syncLocalBranchDiffs(projectId)
  if (selectedProjectId.value !== projectId) return

  const proj = projects.value.find((p) => p.id === projectId)
  const envs = environmentsMap.value[projectId] ?? (await api.listEnvironments(projectId))
  if (selectedProjectId.value !== projectId) return

  environmentsMap.value = { ...environmentsMap.value, [projectId]: envs }
  if (preferredEnvId && envs.some((e) => e.id === preferredEnvId)) {
    selectedEnvironmentId.value = preferredEnvId
  } else {
    // Prefer an environment in this project that is running or has an unread completion result
    const notableEnv =
      envs.find((e) => envSessions.value[e.id]?.running) ??
      envs.find((e) => envSessions.value[e.id]?.unreadResult === 'failed') ??
      envs.find((e) => envSessions.value[e.id]?.unreadResult !== null && envSessions.value[e.id]?.unreadResult !== undefined)
    selectedEnvironmentId.value = notableEnv?.id ?? envs[0]?.id ?? null
  }
  markEnvSessionRead(selectedEnvironmentId.value)
  const activeEnv = envs.find((e) => e.id === selectedEnvironmentId.value) ?? null
  syncBranchForEnvironment(proj, activeEnv)
  await refreshCurrentEnvData()
  if (selectedProjectId.value !== projectId) return

  // Non-blocking background remote fetch with 30s per-project cooldown
  void refreshBranchesForProject(projectId, { silent: true, force: false })
}

async function selectEnvironment(envId: string) {
  selectedEnvironmentId.value = envId
  selectedArtifactId.value = null
  terminalOverrideEnvId.value = null
  historyLogView.value = null
  markEnvSessionRead(envId)
  const envs = selectedProjectId.value ? (environmentsMap.value[selectedProjectId.value] ?? []) : []
  const env = envs.find((e) => e.id === envId) ?? null
  syncBranchForEnvironment(selectedProject.value, env)
  await refreshCurrentEnvData()
}

async function refreshCurrentEnvData() {
  const targetProjectId = selectedProjectId.value
  const targetEnvId = selectedEnvironmentId.value
  if (!targetProjectId) return

  const envs = await api.listEnvironments(targetProjectId)
  environmentsMap.value = { ...environmentsMap.value, [targetProjectId]: envs }
  if (selectedProjectId.value !== targetProjectId || selectedEnvironmentId.value !== targetEnvId) {
    return
  }

  const [arts, tks] = await Promise.all([
    api.listArtifacts(targetProjectId, targetEnvId),
    api.listTasks(targetProjectId, targetEnvId),
  ])
  if (selectedProjectId.value !== targetProjectId || selectedEnvironmentId.value !== targetEnvId) {
    return
  }
  artifacts.value = arts
  tasks.value = tks
  if (!selectedArtifactId.value || !arts.some((a) => a.id === selectedArtifactId.value)) {
    selectedArtifactId.value = arts[0]?.id ?? null
  }
}

async function handleRefreshBranches() {
  if (!selectedProject.value) return
  await refreshBranchesForProject(selectedProject.value.id, { silent: false, force: true })
}

function handleSyncBranchRequest() {
  if (!selectedProject.value || !selectedBranch.value) return
  if (selectedBranch.value.ahead_count > 0 || !selectedBranch.value.has_remote) {
    syncConfirmOpen.value = true
    return
  }
  executeSyncBranch()
}

async function executeSyncBranch() {
  if (!selectedProject.value || !selectedBranchName.value) return
  syncConfirmOpen.value = false
  pullingBranch.value = true
  toastError.value = null
  toastSuccess.value = null
  try {
    const projectId = selectedProject.value.id
    const res = await api.syncProjectBranch(projectId, selectedBranchName.value)
    lastAutoFetchByProject.set(projectId, Date.now())
    lastFetchOnlineByProject.set(projectId, true)
    branchOnline.value = true
    branchFetchError.value = null
    projects.value = await api.listProjects()
    showSuccessToast(res.message)
  } catch (err) {
    toastError.value = String(err)
  } finally {
    pullingBranch.value = false
  }
}

function openAddProject() {
  rescanTargetProject.value = null
  addProjectOpen.value = true
}

function openRescanProject(proj: ProjectRecord) {
  rescanTargetProject.value = proj
  addProjectOpen.value = true
}

async function handleProjectSaved(proj: ProjectRecord) {
  await loadAllData()
  await selectProject(proj.id)
}

async function handleDeleteProject(proj: ProjectRecord) {
  toastError.value = null
  try {
    await api.deleteProject(proj.id)
    if (selectedProjectId.value === proj.id) {
      selectedProjectId.value = null
    }
    await loadAllData()
    showSuccessToast(`已移除项目配置：${proj.name}`, 2500)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleDeleteProjectsBatch(targets: ProjectRecord[]) {
  if (targets.length === 0) return
  toastError.value = null
  try {
    const deletedCount = await api.deleteProjectsBatch(targets.map((p) => p.id))
    if (selectedProjectId.value && targets.some((p) => p.id === selectedProjectId.value)) {
      selectedProjectId.value = null
      selectedEnvironmentId.value = null
    }
    await loadAllData()
    showSuccessToast(`已批量移除 ${deletedCount} 个项目配置（未删除本地源码）`, 3500)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleRebindProject(proj: ProjectRecord) {
  toastError.value = null
  try {
    const selected = await openDirectoryDialog({
      directory: true,
      multiple: false,
      title: `选择项目「${proj.name}」对应的本机前端源码目录`,
    })
    if (!selected || Array.isArray(selected)) return
    const updated = await api.rebindProjectRepoPath(proj.id, selected)
    await loadAllData()
    await selectProject(updated.id, selectedEnvironmentId.value ?? undefined)
    showSuccessToast(`已绑定目录：${updated.name} -> ${updated.repo_path}`, 3500)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleAutoBindProjects() {
  toastError.value = null
  try {
    const selected = await openDirectoryDialog({
      directory: true,
      multiple: false,
      title: '选择存放前端项目的父级文件夹（按项目名自动批量绑定）',
    })
    if (!selected || Array.isArray(selected)) return
    const res = await api.autoBindUnboundProjects(selected)
    await loadAllData()
    if (res.bound_count > 0) {
      showSuccessToast(
        `已自动绑定 ${res.bound_count} 个项目（${res.bound_projects.join('、')}）`,
        4500,
      )
    } else {
      toastError.value = '所选父目录下未匹配到未绑定的同名项目文件夹'
    }
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleCleanProjectWorktree(proj: ProjectRecord) {
  toastError.value = null
  try {
    const res = await api.deleteWorktreeItem(proj.id)
    showSuccessToast(
      res.removed
        ? `已清理「${res.project_name}」的 Worktree 缓存，释放 ${formatBytes(res.freed_bytes)}（下次构建将重新安装依赖）`
        : `项目「${res.project_name}」当前暂无 Worktree 缓存`,
      3800,
    )
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleTogglePinProject(proj: ProjectRecord) {
  const nextPinned = !proj.pinned
  try {
    await api.setProjectPinned(proj.id, nextPinned)
    projects.value = await api.listProjects()
    showSuccessToast(
      nextPinned ? `已置顶项目：${proj.name}` : `已取消置顶：${proj.name}`,
      2200,
    )
  } catch (err) {
    toastError.value = String(err)
  }
}

function openEditEnv(env: EnvironmentRecord) {
  editingEnv.value = env
  editEnvOpen.value = true
}

async function handleToggleLockfileFallback(allow: boolean) {
  const proj = selectedProject.value
  if (!proj) return
  toastError.value = null
  try {
    const updated = await api.setProjectLockfileFallback(proj.id, allow)
    projects.value = projects.value.map((p) => (p.id === updated.id ? updated : p))
    if (allow) {
      showSuccessToast(`已为「${proj.name}」开启非严格锁文件降级（存在依赖漂移风险）`, 4000)
    } else {
      showSuccessToast(`已为「${proj.name}」恢复严格锁文件模式`, 3000)
    }
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleStartBuild(allowLockfileFallbackOverride?: boolean) {
  if (!selectedProject.value || !selectedEnvironment.value || !selectedBranch.value) return
  const proj = selectedProject.value
  const env = selectedEnvironment.value
  const branch = selectedBranch.value

  toastError.value = null
  terminalOverrideEnvId.value = null
  if (historyLogView.value?.environmentId === env.id) {
    historyLogView.value = null
  }

  const session: EnvTaskSession = {
    environmentId: env.id,
    projectId: proj.id,
    projectName: proj.name,
    environmentName: env.display_name,
    taskType: 'build',
    label: `BUILD · ${proj.name} (${env.script_name}) @ ${branch.name} (${branch.short_sha})${
      allowLockfileFallbackOverride ? ' [临时降级]' : ''
    }`,
    running: true,
    stopping: false,
    status: null,
    exitCode: null,
    startedAt: Date.now(),
    finishedAt: null,
    unreadResult: null,
    strictLockfileBlockedReason: null,
    logs: [],
  }
  envSessions.value[env.id] = session

  let outcomeStatus: 'success' | 'failed' | 'cancelled' = 'failed'
  try {
    const [, art] = await api.startBuild(
      proj.id,
      env.id,
      branch.name,
      branch.commit_sha,
      allowLockfileFallbackOverride ?? null,
    )
    outcomeStatus = 'success'
    const isHere = selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id
    if (isHere) {
      selectedArtifactId.value = art.id
    }
    const msg = `构建成功：${proj.name} / ${env.display_name} (${art.commit_short_sha})`
    showSuccessToast(msg, isHere ? 4500 : 7000, { projectId: proj.id, environmentId: env.id })
    void api.sendSystemNotification(
      'FE Packing 构建完成',
      `${proj.name} · ${env.display_name} (${art.branch} @ ${art.commit_short_sha})`,
    )
  } catch (err) {
    const errText = String(err)
    if (errText.includes('BUILD_CANCELLED')) {
      outcomeStatus = 'cancelled'
      showSuccessToast(
        `已停止构建并自动清理：${proj.name} / ${env.display_name}`,
        4000,
        { projectId: proj.id, environmentId: env.id },
      )
    } else {
      outcomeStatus = 'failed'
      const strictMarkerIdx = errText.indexOf('LOCKFILE_STRICT_BLOCKED:')
      if (strictMarkerIdx >= 0) {
        const cleanReason = errText
          .slice(strictMarkerIdx + 'LOCKFILE_STRICT_BLOCKED:'.length)
          .trim()
        const s = envSessions.value[env.id]
        if (s) {
          s.strictLockfileBlockedReason = cleanReason || errText
        }
      }
      showErrorToast(`${proj.name} / ${env.display_name} 构建失败：${errText}`, {
        projectId: proj.id,
        environmentId: env.id,
      })
    }
  } finally {
    const s = envSessions.value[env.id]
    if (s && s.running) {
      finalizeEnvSession(s, outcomeStatus, outcomeStatus === 'success' ? 0 : null)
    }
    if (selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id) {
      await refreshCurrentEnvData()
    }
  }
}

async function cancelBuildForSession(session: EnvTaskSession | null) {
  if (!session || !session.running || session.taskType !== 'build' || session.stopping) return
  session.stopping = true
  try {
    await api.cancelBuild(session.projectId)
  } catch (err) {
    toastError.value = `停止构建失败：${String(err)}`
    session.stopping = false
  }
}

async function handleCancelCurrentEnvBuild() {
  await cancelBuildForSession(currentEnvSession.value)
}

async function handleCancelTerminalBuild() {
  await cancelBuildForSession(viewedTerminalSession.value)
}

function handleSelectTerminalTab(envId: string) {
  historyLogView.value = null
  if (envId === selectedEnvironmentId.value) {
    terminalOverrideEnvId.value = null
  } else {
    terminalOverrideEnvId.value = envId
  }
}

function handleDismissTerminalTab(envId: string) {
  markEnvSessionRead(envId)
  if (terminalOverrideEnvId.value === envId) {
    terminalOverrideEnvId.value = null
  }
  const s = envSessions.value[envId]
  if (s && !s.running && envId !== selectedEnvironmentId.value) {
    const next = { ...envSessions.value }
    delete next[envId]
    envSessions.value = next
  }
}

function handleClearTerminalLogs() {
  if (isViewingHistoryLogs.value) {
    historyLogView.value = null
    return
  }
  const s = viewedTerminalSession.value
  if (s) {
    s.logs = []
  }
}

async function handleJumpToEnv(target: { projectId: string; environmentId: string }) {
  terminalOverrideEnvId.value = null
  historyLogView.value = null
  if (selectedProjectId.value === target.projectId) {
    await selectEnvironment(target.environmentId)
  } else {
    await selectProject(target.projectId, target.environmentId)
  }
}

function maybeHandleFingerprintError(errStr: string, retry: () => Promise<void>): boolean {
  const marker = 'HOST_FINGERPRINT_UNVERIFIED|'
  const idx = errStr.indexOf(marker)
  if (idx === -1 || !boundServer.value) return false
  const parts = errStr.slice(idx + marker.length).split('|')
  if (parts.length < 2) return false
  trustPromptInfo.value = {
    serverId: boundServer.value.id,
    serverName: `${boundServer.value.name} (${boundServer.value.host})`,
    keyType: parts[0],
    fingerprint: parts[1].trim(),
    retryAction: retry,
  }
  trustPromptOpen.value = true
  return true
}

async function confirmTrustAndRetry() {
  if (!trustPromptInfo.value) return
  const info = trustPromptInfo.value
  await api.trustServerFingerprint(info.serverId, info.fingerprint)
  servers.value = await api.listServers()
  trustPromptOpen.value = false
  if (info.retryAction) {
    await info.retryAction()
  }
}

async function handleInspectRemote() {
  if (!selectedEnvironment.value) return
  inspectingRemote.value = true
  toastError.value = null
  try {
    await api.inspectRemoteState(selectedEnvironment.value.id)
    await refreshCurrentEnvData()
  } catch (err) {
    const s = String(err)
    if (!maybeHandleFingerprintError(s, handleInspectRemote)) {
      toastError.value = s
    }
  } finally {
    inspectingRemote.value = false
  }
}

async function handleOpenOutputDir(artifactId: string | null) {
  if (!selectedProject.value || !selectedEnvironment.value) return
  toastError.value = null
  try {
    const openedPath = await api.openArtifactOutputFolder({
      projectId: selectedProject.value.id,
      environmentId: selectedEnvironment.value.id,
      artifactId,
    })
    showSuccessToast(`已打开目录：${openedPath}`, 3000)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleDeleteArtifact(art: ArtifactRecord) {
  toastError.value = null
  try {
    await api.deleteArtifactItem(art.id)
    if (selectedArtifactId.value === art.id) {
      selectedArtifactId.value = null
    }
    await refreshCurrentEnvData()
    showSuccessToast(`已删除归档产物 ${art.commit_short_sha}`, 2500)
  } catch (err) {
    toastError.value = String(err)
  }
}

async function handleCompareRemoteDiff(art: ArtifactRecord) {
  if (!selectedEnvironment.value) return
  comparingDiff.value = true
  toastError.value = null
  try {
    const res = await api.compareArtifactWithRemote(selectedEnvironment.value.id, art.id)
    diffResult.value = res
    diffArtifactLabel.value = `${art.branch} @ ${art.commit_short_sha}`
    diffDialogOpen.value = true
  } catch (err) {
    const s = String(err)
    if (!maybeHandleFingerprintError(s, () => handleCompareRemoteDiff(art))) {
      toastError.value = s
    }
  } finally {
    comparingDiff.value = false
  }
}

function requestDeploy(art: ArtifactRecord) {
  pendingDeployArtifact.value = art
  deployConfirmMode.value = 'deploy'
  deployConfirmOpen.value = true
}

function requestRollback() {
  deployConfirmMode.value = 'rollback'
  deployConfirmOpen.value = true
}

async function executeConfirmedAction() {
  if (!selectedEnvironment.value || !selectedProject.value) return
  if (deployConfirmMode.value === 'deploy') {
    if (!pendingDeployArtifact.value) return
    await executeDeploy(pendingDeployArtifact.value)
  } else {
    await executeRollback()
  }
}

async function executeDeploy(art: ArtifactRecord) {
  if (!selectedEnvironment.value || !selectedProject.value) return
  const proj = selectedProject.value
  const env = selectedEnvironment.value

  toastError.value = null
  terminalOverrideEnvId.value = null
  if (historyLogView.value?.environmentId === env.id) {
    historyLogView.value = null
  }

  envSessions.value[env.id] = {
    environmentId: env.id,
    projectId: proj.id,
    projectName: proj.name,
    environmentName: env.display_name,
    taskType: 'deploy',
    label: `DEPLOY · ${proj.name} -> ${env.display_name} (${art.commit_short_sha})`,
    running: true,
    stopping: false,
    status: null,
    exitCode: null,
    startedAt: Date.now(),
    finishedAt: null,
    unreadResult: null,
    logs: [],
  }

  let outcomeStatus: 'success' | 'failed' = 'failed'
  try {
    const task = await api.startDeploy(env.id, art.id)
    outcomeStatus = 'success'
    const isHere = selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id
    const msg = `部署成功：${proj.name} → ${env.display_name} (${art.commit_short_sha})`
    showSuccessToast(msg, isHere ? 4500 : 7000, { projectId: proj.id, environmentId: env.id })
    void api.sendSystemNotification(
      'FE Packing 部署成功',
      `${proj.name} 已发布到 ${env.display_name} (${art.commit_short_sha})`,
    )
    void notifyWecomAfterTask({
      taskType: 'deploy',
      projectId: proj.id,
      environmentId: env.id,
      artifactId: art.id,
      durationMs: task.duration_ms,
      baseSuccessMsg: msg,
    })
  } catch (err) {
    const s = String(err)
    if (!maybeHandleFingerprintError(s, () => executeDeploy(art))) {
      showErrorToast(`${proj.name} → ${env.display_name} 部署失败：${s}`, {
        projectId: proj.id,
        environmentId: env.id,
      })
    }
  } finally {
    const sess = envSessions.value[env.id]
    if (sess && sess.running) {
      finalizeEnvSession(sess, outcomeStatus, outcomeStatus === 'success' ? 0 : 1)
    }
    if (selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id) {
      await refreshCurrentEnvData()
    } else {
      const updatedEnvs = await api.listEnvironments(proj.id).catch(() => null)
      if (updatedEnvs) {
        environmentsMap.value = { ...environmentsMap.value, [proj.id]: updatedEnvs }
      }
    }
  }
}

async function executeRollback() {
  if (!selectedEnvironment.value || !selectedProject.value) return
  const proj = selectedProject.value
  const env = selectedEnvironment.value

  toastError.value = null
  terminalOverrideEnvId.value = null
  if (historyLogView.value?.environmentId === env.id) {
    historyLogView.value = null
  }

  envSessions.value[env.id] = {
    environmentId: env.id,
    projectId: proj.id,
    projectName: proj.name,
    environmentName: env.display_name,
    taskType: 'rollback',
    label: `ROLLBACK · ${proj.name} -> ${env.display_name}`,
    running: true,
    stopping: false,
    status: null,
    exitCode: null,
    startedAt: Date.now(),
    finishedAt: null,
    unreadResult: null,
    logs: [],
  }

  let outcomeStatus: 'success' | 'failed' = 'failed'
  try {
    const task = await api.startRollback(env.id)
    outcomeStatus = 'success'
    const isHere = selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id
    const msg = `回滚成功：${proj.name} → ${env.display_name}`
    showSuccessToast(msg, isHere ? 4500 : 7000, { projectId: proj.id, environmentId: env.id })
    void api.sendSystemNotification(
      'FE Packing 回滚完成',
      `${proj.name} · ${env.display_name} 已恢复上一版本`,
    )
    void notifyWecomAfterTask({
      taskType: 'rollback',
      projectId: proj.id,
      environmentId: env.id,
      durationMs: task.duration_ms,
      baseSuccessMsg: msg,
    })
  } catch (err) {
    const s = String(err)
    if (!maybeHandleFingerprintError(s, executeRollback)) {
      showErrorToast(`${proj.name} → ${env.display_name} 回滚失败：${s}`, {
        projectId: proj.id,
        environmentId: env.id,
      })
    }
  } finally {
    const sess = envSessions.value[env.id]
    if (sess && sess.running) {
      finalizeEnvSession(sess, outcomeStatus, outcomeStatus === 'success' ? 0 : 1)
    }
    if (selectedProjectId.value === proj.id && selectedEnvironmentId.value === env.id) {
      await refreshCurrentEnvData()
    } else {
      const updatedEnvs = await api.listEnvironments(proj.id).catch(() => null)
      if (updatedEnvs) {
        environmentsMap.value = { ...environmentsMap.value, [proj.id]: updatedEnvs }
      }
    }
  }
}

async function handleViewTaskLog(task: TaskRecord) {
  const raw = await api.readTaskLog(task.id)
  terminalOverrideEnvId.value = null
  const nonEmptyLines = raw.split(/\r?\n/).filter((line) => line.trim().length > 0)
  const cappedLines =
    nonEmptyLines.length > MAX_LOG_LINES_PER_SESSION
      ? nonEmptyLines.slice(nonEmptyLines.length - MAX_LOG_LINES_PER_SESSION)
      : nonEmptyLines
  historyLogView.value = {
    environmentId: task.environment_id,
    label: `历史日志 · ${task.task_type.toUpperCase()} · ${task.command_summary}`,
    status: task.status,
    exitCode: task.exit_code,
    logs: cappedLines.map((line) => ({
      task_id: task.id,
      environment_id: task.environment_id,
      stream: line.includes('[stderr]')
        ? 'stderr'
        : line.includes('[success]')
          ? 'success'
          : line.includes('[warn]')
            ? 'warn'
            : line.includes('[stdout]')
              ? 'stdout'
              : 'system',
      line,
      timestamp: task.started_at,
      done: false,
      status: null,
      exit_code: null,
    })),
  }
}
</script>

<template>
  <div class="flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground">
    <!-- Top Bar -->
    <TopWorkbenchBar
      :system-notifications-enabled="systemNotificationsEnabled"
      :wecom-enabled="wecomEnabled"
      :app-version="appVersion"
      :has-update="hasAppUpdate"
      :work-mode="workMode"
      :running-dev-count="runningDevCount"
      @update:work-mode="(m) => (workMode = m)"
      @open-add-project="openAddProject"
      @open-servers="serverManagerOpen = true"
      @open-import-export="importExportOpen = true"
      @open-quick-search="quickSearchOpen = true"
      @open-notification-settings="notificationSettingsOpen = true"
      @open-updates="updateDialogOpen = true"
      @open-storage="storageDialogOpen = true"
    />

    <!-- Auto-discovered App Update Banner -->
    <div
      v-if="showUpdateBanner"
      class="flex items-center justify-between border-b border-emerald-300 bg-emerald-50 px-4 py-1.5 text-xs text-emerald-900"
    >
      <div class="flex items-center gap-2">
        <Sparkles class="h-3.5 w-3.5 shrink-0 text-emerald-600" />
        <span>
          检测到新版本 <strong>{{ updateCheckResult?.latest_release?.tag_name }}</strong>（当前 v{{ appVersion }}），支持在线更新并自动重启。
        </span>
      </div>
      <div class="flex items-center gap-2">
        <button
          type="button"
          class="rounded bg-emerald-600 px-2.5 py-0.5 text-[11px] font-medium text-white hover:bg-emerald-700 cursor-pointer"
          @click="updateDialogOpen = true"
        >
          查看更新日志 / 立即更新
        </button>
        <button
          type="button"
          class="text-[11px] text-emerald-800 hover:underline cursor-pointer"
          @click="dismissedUpdateTag = updateCheckResult?.latest_release?.tag_name ?? null"
        >
          稍后提醒
        </button>
      </div>
    </div>

    <!-- Error Toast Banner -->
    <div
      v-if="toastError"
      class="flex items-center justify-between gap-3 border-b border-red-200 bg-red-50 px-4 py-2 text-xs text-red-700"
    >
      <div class="flex items-center gap-2 min-w-0">
        <AlertTriangle class="h-4 w-4 shrink-0" />
        <span class="truncate">{{ toastError }}</span>
      </div>
      <div class="flex shrink-0 items-center gap-2.5">
        <button
          v-if="
            toastErrorTarget &&
            (toastErrorTarget.projectId !== selectedProjectId ||
              toastErrorTarget.environmentId !== selectedEnvironmentId)
          "
          type="button"
          class="rounded bg-red-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-red-700 cursor-pointer"
          @click="
            () => {
              const t = toastErrorTarget
              dismissErrorToast()
              if (t) void handleJumpToEnv(t)
            }
          "
        >
          去查看 →
        </button>
        <button
          type="button"
          class="text-xs font-medium underline cursor-pointer"
          @click="dismissErrorToast"
        >
          关闭
        </button>
      </div>
    </div>

    <!-- Success Toast Banner -->
    <div
      v-if="toastSuccess"
      class="flex items-center justify-between gap-3 border-b border-emerald-200 bg-emerald-50 px-4 py-2 text-xs text-emerald-800"
    >
      <div class="flex items-center gap-2 min-w-0">
        <CheckCircle2 class="h-4 w-4 shrink-0 text-emerald-600" />
        <span class="truncate">{{ toastSuccess }}</span>
      </div>
      <div class="flex shrink-0 items-center gap-2.5">
        <button
          v-if="
            toastSuccessTarget &&
            (toastSuccessTarget.projectId !== selectedProjectId ||
              toastSuccessTarget.environmentId !== selectedEnvironmentId)
          "
          type="button"
          class="rounded bg-emerald-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-emerald-700 cursor-pointer"
          @click="
            () => {
              const t = toastSuccessTarget
              dismissSuccessToast()
              if (t) void handleJumpToEnv(t)
            }
          "
        >
          去查看 →
        </button>
        <button
          type="button"
          class="text-xs font-medium underline cursor-pointer"
          @click="dismissSuccessToast"
        >
          关闭
        </button>
      </div>
    </div>

    <!-- Main 3-Pane Workbench Body -->
    <div class="flex min-h-0 flex-1 overflow-hidden">
      <ProjectRail
        :projects="projects"
        :selected-project-id="selectedProjectId"
        :running-by-project="runningByProject"
        :dev-status-by-project="devStatusByProject"
        @select-project="(id) => selectProject(id)"
        @open-add-project="openAddProject"
        @toggle-pin="handleTogglePinProject"
        @delete-projects="handleDeleteProjectsBatch"
      />

      <DevWorkbench
        v-if="workMode === 'dev'"
        :projects="projects"
        :selected-project-id="selectedProjectId"
        :dev-summaries="devSummaries"
        :dev-logs="devLogs"
        :dev-groups="devGroups"
        :refreshing="refreshingDevProjects"
        @select-project="(id) => selectProject(id)"
        @refresh="refreshDevData"
        @start="handleStartDevServer"
        @stop="handleStopDevServer"
        @restart="handleRestartDevServer"
        @stop-all="handleStopAllDevServers"
        @clear-logs="handleClearDevLogs"
        @ensure-logs-loaded="handleEnsureDevLogsLoaded"
        @start-group="handleStartDevGroup"
        @stop-group="handleStopDevGroup"
        @save-group="handleSaveDevGroup"
        @delete-group="handleDeleteDevGroup"
      />

      <template v-else>
        <EnvironmentRail
        :project="selectedProject"
        :environments="currentEnvironments"
        :selected-environment-id="selectedEnvironmentId"
        :servers="servers"
        :running-by-env="runningByEnv"
        @select-env="selectEnvironment"
        @edit-env="openEditEnv"
        @rescan-project="openRescanProject"
        @rebind-project="handleRebindProject"
        @clean-project-worktree="handleCleanProjectWorktree"
        @delete-project="handleDeleteProject"
      />

      <ReleaseStage
        :project="selectedProject"
        :environment="selectedEnvironment"
        :branches="currentBranches"
        :selected-branch-name="selectedBranchName"
        :branch="selectedBranch"
        :branch-online="branchOnline"
        :branch-fetch-error="branchFetchError"
        :refreshing-branches="refreshingBranches"
        :pulling-branch="pullingBranch"
        :servers="servers"
        :artifacts="artifacts"
        :selected-artifact-id="selectedArtifactId"
        :tasks="tasks"
        :busy="currentEnvBusy"
        :active-task-type="currentEnvActiveTaskType"
        :stopping-build="currentEnvStoppingBuild"
        :same-project-busy-for-build="sameProjectBusyForBuild"
        :same-project-busy-for-deploy="sameProjectBusyForDeploy"
        :inspecting-remote="inspectingRemote"
        :comparing-diff="comparingDiff"
        :logs="terminalLogs"
        :active-task-label="terminalTaskLabel"
        :terminal-running="terminalRunning"
        :terminal-can-stop="terminalCanStop"
        :terminal-stopping="terminalStopping"
        :terminal-tabs="terminalTabs"
        :active-terminal-env-id="activeTerminalEnvId"
        :terminal-jump-target="terminalJumpTarget"
        :last-task-status="terminalLastStatus"
        :last-task-exit-code="terminalLastExitCode"
        :build-node-memory-mb="appSettings?.build_node_memory_mb ?? 0"
        :detected-node-memory-mb="appSettings?.detected_node_memory_mb ?? null"
        :detected-node-memory-source="appSettings?.detected_node_memory_source ?? ''"
        :strict-lockfile-blocked-reason="currentEnvSession?.strictLockfileBlockedReason ?? null"
        @select-branch="(name) => (selectedBranchName = name)"
        @refresh-branches="handleRefreshBranches"
        @pull-branch="handleSyncBranchRequest"
        @start-build="() => handleStartBuild()"
        @retry-build-with-fallback="() => handleStartBuild(true)"
        @toggle-lockfile-fallback="handleToggleLockfileFallback"
        @rescan-project="openRescanProject"
        @cancel-build="handleCancelCurrentEnvBuild"
        @cancel-terminal-build="handleCancelTerminalBuild"
        @select-terminal-tab="handleSelectTerminalTab"
        @dismiss-terminal-tab="handleDismissTerminalTab"
        @jump-to-env="handleJumpToEnv"
        @select-artifact="(id) => (selectedArtifactId = id)"
        @inspect-remote="handleInspectRemote"
        @request-deploy="requestDeploy"
        @request-rollback="requestRollback"
        @edit-env="openEditEnv"
        @view-task-log="handleViewTaskLog"
        @clear-logs="handleClearTerminalLogs"
        @open-output-dir="handleOpenOutputDir"
        @compare-remote-diff="handleCompareRemoteDiff"
        @delete-artifact="handleDeleteArtifact"
        @rebind-project="handleRebindProject"
        @auto-bind-projects="handleAutoBindProjects"
        @open-storage="storageDialogOpen = true"
      />
      </template>
    </div>

    <!-- Dialogs -->
    <AddProjectDialog
      v-model:open="addProjectOpen"
      :existing-project="rescanTargetProject"
      :existing-environments="rescanTargetProject ? currentEnvironments : []"
      :existing-repo-paths="projects.filter((p) => !isUnboundRepoPath(p.repo_path)).map((p) => p.repo_path)"
      @saved="handleProjectSaved"
    />

    <EditEnvironmentDialog
      v-model:open="editEnvOpen"
      :environment="editingEnv"
      :servers="servers"
      :branches="currentBranches"
      :project-default-branch="selectedProject?.default_branch ?? 'master'"
      @saved="
        async (updated) => {
          await refreshCurrentEnvData()
          if (updated.id === selectedEnvironmentId) {
            syncBranchForEnvironment(selectedProject, updated)
          }
        }
      "
      @open-servers="serverManagerOpen = true"
      @servers-changed="loadAllData"
    />

    <ServerManagerDialog
      v-model:open="serverManagerOpen"
      :servers="servers"
      @changed="loadAllData"
    />

    <ConfigImportExportDialog
      v-model:open="importExportOpen"
      @imported="loadAllData"
    />

    <StorageDialog
      v-model:open="storageDialogOpen"
      @cleaned="refreshCurrentEnvData"
      @settings-saved="(s) => (appSettings = s)"
    />

    <NotificationSettingsDialog
      v-model:open="notificationSettingsOpen"
      :settings="appSettings"
      @saved="
        (s) => {
          appSettings = s
          showSuccessToast('通知配置已保存', 3000)
        }
      "
    />

    <UpdateDialog
      v-model:open="updateDialogOpen"
      :version-info="versionInfo"
      :settings="appSettings"
      :initial-result="updateCheckResult"
      @checked="(res) => (updateCheckResult = res)"
      @settings-saved="
        (s) => {
          appSettings = s
          if (versionInfo) {
            versionInfo = {
              ...versionInfo,
              github_repo: s.github_repo,
              github_proxy_url: s.github_proxy_url,
              auto_check_updates: s.auto_check_updates,
            }
          }
          showSuccessToast('更新源配置已保存', 2500)
        }
      "
    />

    <DeployConfirmDialog
      v-model:open="deployConfirmOpen"
      :mode="deployConfirmMode"
      :project="selectedProject"
      :environment="selectedEnvironment"
      :server="boundServer"
      :artifact="pendingDeployArtifact"
      @confirm="executeConfirmedAction"
    />

    <QuickSearchDialog
      v-model:open="quickSearchOpen"
      :projects="projects"
      :environments-by-project="environmentsMap"
      @jump="({ projectId, environmentId }) => selectProject(projectId, environmentId)"
    />

    <!-- Sync (Pull + Push) Confirmation Dialog when local commits will be pushed -->
    <Dialog
      v-model:open="syncConfirmOpen"
      title="确认拉取并推送到远端"
      description="检测到本地有未推送提交，同步过程将检查工作区干净并先合并远端提交，无冲突后再推送到远端仓库"
      max-width-class="max-w-md"
    >
      <div v-if="selectedProject && selectedBranch" class="space-y-2 text-xs">
        <div class="rounded border border-border bg-muted/40 p-3 space-y-1">
          <div>项目：<strong>{{ selectedProject.name }}</strong></div>
          <div>
            目标分支：<code class="font-mono">{{ selectedProject.remote_name }}/{{ selectedBranch.name }}</code>
          </div>
          <div>
            变更摘要：
            <span v-if="selectedBranch.behind_count > 0" class="text-amber-700 font-medium">
              拉取合并 {{ selectedBranch.behind_count }} 个远端提交；
            </span>
            <span class="text-primary font-medium">
              {{
                selectedBranch.has_remote
                  ? `推送 ${selectedBranch.ahead_count} 个本地提交`
                  : '首次推送当前本地分支到远端'
              }}
            </span>
          </div>
        </div>
        <p class="text-[11px] text-muted-foreground">
          若合并期间发生冲突，将自动中止并还原工作区，不会推送任何内容。
        </p>
      </div>
      <template #footer>
        <Button variant="outline" @click="syncConfirmOpen = false">取消</Button>
        <Button variant="default" @click="executeSyncBranch">确认拉取并推送</Button>
      </template>
    </Dialog>

    <!-- Remote File Diff Dialog -->
    <Dialog
      v-model:open="diffDialogOpen"
      title="待部署产物与线上目录文件差异"
      :description="`比对本地归档产物 (${diffArtifactLabel}) 与远端正式目录的实时 SHA256 指纹`"
      max-width-class="max-w-2xl"
    >
      <div v-if="diffResult" class="space-y-3 text-xs">
        <div
          class="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2.5"
          :class="
            diffResult.identical
              ? 'border-emerald-200 bg-emerald-50 text-emerald-800'
              : 'border-amber-200 bg-amber-50 text-amber-900'
          "
        >
          <div class="flex items-center gap-2 font-medium">
            <CheckCircle2 v-if="diffResult.identical" class="h-4 w-4 text-emerald-600 shrink-0" />
            <AlertTriangle v-else class="h-4 w-4 text-amber-600 shrink-0" />
            <span>
              {{
                diffResult.identical
                  ? '线上目录与当前产物 100% 一致（0 个差异文件）'
                  : `发现差异：新增 ${diffResult.added.length} · 修改 ${diffResult.modified.length} · 线上多余 ${diffResult.removed.length}`
              }}
            </span>
          </div>
          <span class="font-mono text-[11px]">
            本地 {{ diffResult.local_file_count }} 文件 / 线上 {{ diffResult.remote_file_count }} 文件
          </span>
        </div>

        <div class="rounded-md border border-border bg-muted/30 p-2.5 font-mono text-[11px] space-y-1">
          <div>
            本地 index.html: {{ diffResult.local_index_sha256 ? diffResult.local_index_sha256.slice(0, 16) : '-' }}
          </div>
          <div>
            线上 index.html: {{ diffResult.remote_index_sha256 ? diffResult.remote_index_sha256.slice(0, 16) : '不存在' }}
            <span
              class="ml-2 font-sans font-medium"
              :class="diffResult.index_html_matched ? 'text-emerald-700' : 'text-amber-700'"
            >
              ({{ diffResult.index_html_matched ? '一致' : '不一致' }})
            </span>
          </div>
        </div>

        <div v-if="!diffResult.identical" class="max-h-72 space-y-2.5 overflow-y-auto pr-1">
          <div v-if="diffResult.modified.length > 0" class="space-y-1">
            <div class="font-semibold text-amber-800">内容变更文件 ({{ diffResult.modified.length }})</div>
            <div class="rounded border border-border bg-card p-2 font-mono text-[11px] space-y-0.5 text-amber-800">
              <div v-for="f in diffResult.modified" :key="`m-${f}`">~ {{ f }}</div>
            </div>
          </div>

          <div v-if="diffResult.added.length > 0" class="space-y-1">
            <div class="font-semibold text-emerald-800">本地新增文件 ({{ diffResult.added.length }})</div>
            <div class="rounded border border-border bg-card p-2 font-mono text-[11px] space-y-0.5 text-emerald-700">
              <div v-for="f in diffResult.added" :key="`a-${f}`">+ {{ f }}</div>
            </div>
          </div>

          <div v-if="diffResult.removed.length > 0" class="space-y-1">
            <div class="font-semibold text-red-700">线上多余 / 将被移除文件 ({{ diffResult.removed.length }})</div>
            <div class="rounded border border-border bg-card p-2 font-mono text-[11px] space-y-0.5 text-red-700">
              <div v-for="f in diffResult.removed" :key="`r-${f}`">- {{ f }}</div>
            </div>
          </div>
        </div>
      </div>
      <template #footer>
        <Button variant="outline" @click="diffDialogOpen = false">关闭</Button>
      </template>
    </Dialog>

    <!-- First-time SSH Fingerprint Trust Dialog -->
    <Dialog
      v-model:open="trustPromptOpen"
      title="首次连接：确认 SSH 服务器主机指纹"
      description="为防止中间人攻击，请核对目标服务器的 Host Key 指纹并确认信任"
      max-width-class="max-w-md"
    >
      <div v-if="trustPromptInfo" class="space-y-2.5 text-xs">
        <div class="rounded border border-border bg-muted/40 p-3 space-y-1">
          <div>服务器：<strong>{{ trustPromptInfo.serverName }}</strong></div>
          <div>密钥类型：<code class="font-mono">{{ trustPromptInfo.keyType }}</code></div>
          <div class="break-all">
            指纹：<code class="font-mono text-primary">{{ trustPromptInfo.fingerprint }}</code>
          </div>
        </div>
        <p class="text-[11px] text-muted-foreground">
          信任后该指纹将保存在本地 SQLite 中，后续若服务器指纹发生变化将立即拦截并告警。
        </p>
      </div>
      <template #footer>
        <Button variant="outline" @click="trustPromptOpen = false">取消</Button>
        <Button variant="default" @click="confirmTrustAndRetry">
          <ShieldCheck class="h-3.5 w-3.5" />
          <span>信任指纹并继续</span>
        </Button>
      </template>
    </Dialog>
  </div>
</template>
