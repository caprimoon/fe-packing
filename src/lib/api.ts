import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  AppPathsInfo,
  AppSettings,
  AppVersionInfo,
  ArtifactManifest,
  ArtifactRecord,
  AutoBindResult,
  BranchInfo,
  BranchPullResult,
  BranchRefreshResult,
  ConnectionTestResult,
  DevGroup,
  DevLogEvent,
  DevLogLine,
  DevProjectSummary,
  DevServerStatus,
  EnvironmentRecord,
  ImportSummary,
  NginxRootCandidate,
  ProjectRecord,
  ProjectScanResult,
  RemoteDiffResult,
  RemoteInspectResult,
  SaveAppSettingsInput,
  SaveProjectWithEnvsInput,
  SaveServerInput,
  ServerProfile,
  SingleWorktreeCleanupResult,
  StorageCleanupResult,
  StorageStats,
  TaskLogEvent,
  TaskRecord,
  UpdateCheckResult,
  UpdateProgressEvent,
  WecomCaptureResult,
  WecomNotifyResult,
  WecomTestResult,
  WorktreeMigrationResult,
} from '@/types/ipc'

export const api = {
  getAppPaths: () => invoke<AppPathsInfo>('get_app_paths'),
  scanProjectDirectory: (dirPath: string) =>
    invoke<ProjectScanResult>('scan_project_directory', { dirPath }),
  scanProjectsBatch: (paths: string[]) =>
    invoke<ProjectScanResult[]>('scan_projects_batch_command', { paths }),
  listProjects: () => invoke<ProjectRecord[]>('list_projects'),
  saveProjectWithEnvs: (input: SaveProjectWithEnvsInput) =>
    invoke<ProjectRecord>('save_project_with_envs', { input }),
  updateProjectSettings: (params: {
    projectId: string
    name: string
    remoteName: string
    packageManager: string
    defaultBranch: string
  }) => invoke<ProjectRecord>('update_project_settings', params),
  deleteProject: (projectId: string) => invoke<void>('delete_project', { projectId }),
  deleteProjectsBatch: (projectIds: string[]) =>
    invoke<number>('delete_projects_batch', { projectIds }),
  rebindProjectRepoPath: (projectId: string, repoPath: string) =>
    invoke<ProjectRecord>('rebind_project_repo_path', { projectId, repoPath }),
  autoBindUnboundProjects: (parentDir: string) =>
    invoke<AutoBindResult>('auto_bind_unbound_projects', { parentDir }),
  setProjectPinned: (projectId: string, pinned: boolean) =>
    invoke<ProjectRecord>('set_project_pinned', { projectId, pinned }),
  setProjectLockfileFallback: (projectId: string, allow: boolean) =>
    invoke<ProjectRecord>('set_project_lockfile_fallback', { projectId, allow }),
  refreshProjectBranches: (projectId: string) =>
    invoke<BranchRefreshResult>('refresh_project_branches', { projectId }),
  readProjectBranches: (projectId: string) =>
    invoke<BranchInfo[]>('read_project_branches', { projectId }),
  pullProjectBranch: (projectId: string, branchName: string) =>
    invoke<BranchPullResult>('pull_project_branch', { projectId, branchName }),
  syncProjectBranch: (projectId: string, branchName: string) =>
    invoke<BranchPullResult>('sync_project_branch', { projectId, branchName }),

  listEnvironments: (projectId: string) =>
    invoke<EnvironmentRecord[]>('list_environments', { projectId }),
  saveEnvironmentConfig: (params: {
    environmentId: string
    displayName: string
    isProd: boolean
    outDir: string
    defaultBranch: string | null
    serverId: string | null
    remoteDir: string | null
    healthCheckUrl: string | null
  }) => invoke<EnvironmentRecord>('save_environment_config', params),

  listServers: () => invoke<ServerProfile[]>('list_servers'),
  saveServer: (input: SaveServerInput) => invoke<ServerProfile>('save_server', { input }),
  deleteServer: (serverId: string) => invoke<void>('delete_server', { serverId }),
  trustServerFingerprint: (serverId: string, fingerprint: string) =>
    invoke<void>('trust_server_fingerprint', { serverId, fingerprint }),
  testServerConnection: (serverId: string) =>
    invoke<ConnectionTestResult>('test_server_connection', { serverId }),
  scanServerNginxDirectories: (serverId: string) =>
    invoke<NginxRootCandidate[]>('scan_server_nginx_directories', { serverId }),

  exportConfigJson: (
    mode: 'masked' | 'encrypted' | 'plaintext',
    passphrase: string | null,
    includeRepoPaths = false,
  ) => invoke<string>('export_config_json', { mode, passphrase, includeRepoPaths }),
  importConfigJson: (
    jsonContent: string,
    passphrase: string | null,
    mergeStrategy: 'upsert' | 'skip_existing',
  ) => invoke<ImportSummary>('import_config_json', { jsonContent, passphrase, mergeStrategy }),
  saveExportJsonFile: (filePath: string, content: string) =>
    invoke<void>('save_export_json_file', { filePath, content }),

  getAppSettings: () => invoke<AppSettings>('get_app_settings'),
  saveAppSettings: (input: SaveAppSettingsInput) =>
    invoke<AppSettings>('save_app_settings', { input }),
  sendSystemNotification: (title: string, body: string) =>
    invoke<void>('send_system_notification', { title, body }),
  testWecomNotification: (input: SaveAppSettingsInput) =>
    invoke<WecomTestResult>('test_wecom_notification', { input }),
  captureWecomChatId: (input: SaveAppSettingsInput) =>
    invoke<WecomCaptureResult>('capture_wecom_chat_id', { input }),
  cancelWecomChatCapture: () => invoke<void>('cancel_wecom_chat_capture'),
  notifyWecomTaskResult: (params: {
    taskType: 'deploy' | 'rollback'
    projectId: string
    environmentId: string
    artifactId?: string | null
    durationMs?: number | null
  }) =>
    invoke<WecomNotifyResult>('notify_wecom_task_result', {
      taskType: params.taskType,
      projectId: params.projectId,
      environmentId: params.environmentId,
      artifactId: params.artifactId ?? null,
      durationMs: params.durationMs ?? null,
    }),

  startBuild: (
    projectId: string,
    environmentId: string,
    branchName: string,
    commitSha: string,
    allowLockfileFallbackOverride?: boolean | null,
  ) =>
    invoke<[TaskRecord, ArtifactRecord]>('start_build', {
      projectId,
      environmentId,
      branchName,
      commitSha,
      allowLockfileFallbackOverride: allowLockfileFallbackOverride ?? null,
    }),
  cancelBuild: (projectId: string) => invoke<boolean>('cancel_build', { projectId }),
  listArtifacts: (projectId: string, environmentId?: string | null) =>
    invoke<ArtifactRecord[]>('list_artifacts', {
      projectId,
      environmentId: environmentId ?? null,
    }),
  readArtifactManifest: (artifactId: string) =>
    invoke<ArtifactManifest>('read_artifact_manifest', { artifactId }),

  inspectRemoteState: (environmentId: string) =>
    invoke<RemoteInspectResult>('inspect_remote_state', { environmentId }),
  startDeploy: (environmentId: string, artifactId: string) =>
    invoke<TaskRecord>('start_deploy', { environmentId, artifactId }),
  startRollback: (environmentId: string) =>
    invoke<TaskRecord>('start_rollback', { environmentId }),

  listTasks: (projectId?: string | null, environmentId?: string | null) =>
    invoke<TaskRecord[]>('list_tasks', {
      projectId: projectId ?? null,
      environmentId: environmentId ?? null,
    }),
  readTaskLog: (taskId: string) => invoke<string>('read_task_log', { taskId }),

  onTaskLog: (cb: (event: TaskLogEvent) => void): Promise<UnlistenFn> =>
    listen<TaskLogEvent>('task-log', (e) => cb(e.payload)),

  getAppVersionInfo: () => invoke<AppVersionInfo>('get_app_version_info'),
  saveUpdateSettings: (params: {
    githubRepo: string
    githubProxyUrl: string
    autoCheckUpdates: boolean
  }) => invoke<AppSettings>('save_update_settings', params),
  checkForUpdates: (githubRepo?: string | null) =>
    invoke<UpdateCheckResult>('check_for_updates', { githubRepo: githubRepo ?? null }),
  downloadAndInstallUpdate: (params: {
    assetName: string
    downloadUrl: string
    checksumUrl?: string | null
    githubProxyUrl?: string | null
  }) =>
    invoke<string>('download_and_install_update', {
      assetName: params.assetName,
      downloadUrl: params.downloadUrl,
      checksumUrl: params.checksumUrl ?? null,
      githubProxyUrl: params.githubProxyUrl ?? null,
    }),
  openExternalUrl: (url: string) => invoke<void>('open_external_url', { url }),
  openArtifactOutputFolder: (params: {
    projectId: string
    environmentId: string
    artifactId?: string | null
  }) =>
    invoke<string>('open_artifact_output_folder', {
      projectId: params.projectId,
      environmentId: params.environmentId,
      artifactId: params.artifactId ?? null,
    }),
  compareArtifactWithRemote: (environmentId: string, artifactId: string) =>
    invoke<RemoteDiffResult>('compare_artifact_with_remote', {
      environmentId,
      artifactId,
    }),
  onUpdateProgress: (cb: (event: UpdateProgressEvent) => void): Promise<UnlistenFn> =>
    listen<UpdateProgressEvent>('update-progress', (e) => cb(e.payload)),

  getStorageStats: () => invoke<StorageStats>('get_storage_stats'),
  saveStorageSettings: (
    artifactRetentionCount: number,
    taskLogRetentionCount: number,
    buildNodeMemoryMb?: number | null,
  ) =>
    invoke<AppSettings>('save_storage_settings', {
      artifactRetentionCount,
      taskLogRetentionCount,
      buildNodeMemoryMb: buildNodeMemoryMb ?? null,
    }),
  runStorageCleanup: (params: {
    cleanArtifacts?: boolean
    cleanLogs?: boolean
    clearAllLogs?: boolean
    cleanUpdates?: boolean
    cleanWorktrees?: boolean
  }) =>
    invoke<StorageCleanupResult>('run_storage_cleanup', {
      cleanArtifacts: params.cleanArtifacts ?? false,
      cleanLogs: params.cleanLogs ?? false,
      clearAllLogs: params.clearAllLogs ?? false,
      cleanUpdates: params.cleanUpdates ?? false,
      cleanWorktrees: params.cleanWorktrees ?? false,
    }),
  deleteArtifactItem: (artifactId: string) =>
    invoke<void>('delete_artifact_item', { artifactId }),
  deleteWorktreeItem: (dirName: string) =>
    invoke<SingleWorktreeCleanupResult>('delete_worktree_item', { dirName }),
  migrateWorktreesDirectory: (params: { targetDir: string; migrateExisting: boolean }) =>
    invoke<WorktreeMigrationResult>('migrate_worktrees_directory', {
      targetDir: params.targetDir,
      migrateExisting: params.migrateExisting,
    }),

  listDevProjects: () => invoke<DevProjectSummary[]>('list_dev_projects'),
  startDevServer: (projectId: string, scriptName: string) =>
    invoke<DevServerStatus>('start_dev_server', { projectId, scriptName }),
  stopDevServer: (projectId: string) =>
    invoke<DevServerStatus>('stop_dev_server', { projectId }),
  restartDevServer: (projectId: string, scriptName: string) =>
    invoke<DevServerStatus>('restart_dev_server', { projectId, scriptName }),
  stopAllDevServers: () => invoke<number>('stop_all_dev_servers'),
  getDevServerLogs: (projectId: string) =>
    invoke<DevLogLine[]>('get_dev_server_logs', { projectId }),
  clearDevServerLogs: (projectId: string) =>
    invoke<void>('clear_dev_server_logs', { projectId }),
  listDevGroups: () => invoke<DevGroup[]>('list_dev_groups'),
  saveDevGroup: (group: DevGroup) => invoke<DevGroup[]>('save_dev_group', { group }),
  deleteDevGroup: (groupId: string, stopRunning = true) =>
    invoke<DevGroup[]>('delete_dev_group', { groupId, stopRunning }),
  startDevGroup: (groupId: string) => invoke<DevServerStatus[]>('start_dev_group', { groupId }),
  stopDevGroup: (groupId: string) => invoke<number>('stop_dev_group', { groupId }),
  onDevStatusChanged: (cb: (status: DevServerStatus) => void): Promise<UnlistenFn> =>
    listen<DevServerStatus>('dev-status-changed', (e) => cb(e.payload)),
  onDevLog: (cb: (event: DevLogEvent) => void): Promise<UnlistenFn> =>
    listen<DevLogEvent>('dev-log', (e) => cb(e.payload)),
}
