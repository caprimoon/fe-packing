export interface BranchInfo {
  name: string
  full_ref: string
  commit_sha: string
  short_sha: string
  subject: string
  author: string
  committed_at: string
  is_remote: boolean
  ahead_count: number
  behind_count: number
  has_local: boolean
  has_remote: boolean
  local_sha: string | null
  remote_sha: string | null
}

export interface BranchRefreshResult {
  project_id: string
  remote_name: string
  online: boolean
  fetched_at: string
  fetch_error: string | null
  branches: BranchInfo[]
}

export interface BranchPullResult {
  project_id: string
  branch_name: string
  message: string
  fetched_at: string
  branches: BranchInfo[]
}

export interface ScannedScript {
  script_name: string
  command: string
  default_label: string
  suggested_prod: boolean
}

export interface ProjectScanResult {
  repo_path: string
  package_name: string
  icon_data_url: string | null
  package_manager_field: string | null
  detected_package_manager: 'pnpm' | 'npm' | string
  detection_reason: string
  lockfiles: string[]
  has_multiple_lockfiles: boolean
  tracked_lockfiles: string[]
  lockfile_mismatch_warning: string | null
  is_git_repo: boolean
  remotes: string[]
  default_remote: string
  branches: BranchInfo[]
  default_branch: string
  scripts: ScannedScript[]
  out_dir_hint: string
}

export interface ProjectRecord {
  id: string
  name: string
  repo_path: string
  icon_data_url: string | null
  remote_name: string
  package_manager: 'pnpm' | 'npm' | string
  detected_package_manager: string
  allow_lockfile_fallback: boolean
  default_branch: string
  last_branches: BranchInfo[]
  last_fetched_at: string | null
  pinned: boolean
  pinned_at: string | null
  created_at: string
  updated_at: string
}

export interface ServerProfile {
  id: string
  name: string
  host: string
  port: number
  username: string
  auth_type: 'password' | 'private_key' | 'agent' | string
  has_secret: boolean
  private_key_path: string | null
  host_fingerprint: string | null
  remark: string | null
  created_at: string
  updated_at: string
}

export interface SaveServerInput {
  id?: string | null
  name: string
  host: string
  port: number
  username: string
  auth_type: string
  secret?: string | null
  keep_existing_secret?: boolean | null
  private_key_path?: string | null
  host_fingerprint?: string | null
  remark?: string | null
}

export interface ReleaseMetadata {
  project_id: string
  project_name: string
  environment_id: string
  environment_name: string
  branch: string
  commit_sha: string
  commit_short_sha: string
  script_name: string
  artifact_id: string
  archive_sha256: string
  deployed_at: string
  operator: string
  index_html_sha256?: string | null
  file_count?: number | null
}

export interface RemoteDirState {
  exists: boolean
  has_index_html: boolean
  release: ReleaseMetadata | null
  index_html_sha256?: string | null
  index_html_mtime?: string | null
  file_count?: number | null
  detected_commit_sha?: string | null
  detected_branch?: string | null
  metadata_tampered?: boolean
  matched_artifact_id?: string | null
  matched_commit_short_sha?: string | null
  matched_branch?: string | null
}

export interface RemoteInspectResult {
  environment_id: string
  checked_at: string
  reachable: boolean
  error: string | null
  parent_writable: boolean
  current: RemoteDirState
  staging: RemoteDirState
  previous: RemoteDirState
  health_http_ok: boolean | null
  health_http_status: number | null
}

export interface RemoteDiffResult {
  identical: boolean
  index_html_matched: boolean
  local_file_count: number
  remote_file_count: number
  local_index_sha256: string | null
  remote_index_sha256: string | null
  added: string[]
  modified: string[]
  removed: string[]
}

export interface EnvironmentRecord {
  id: string
  project_id: string
  script_name: string
  display_name: string
  is_prod: boolean
  out_dir: string
  default_branch: string | null
  server_id: string | null
  remote_dir: string | null
  health_check_url: string | null
  enabled: boolean
  sort_order: number
  last_remote_status: RemoteInspectResult | null
  last_checked_at: string | null
  created_at: string
  updated_at: string
}

export interface EnvironmentInput {
  id?: string | null
  script_name: string
  display_name: string
  is_prod: boolean
  out_dir: string
  default_branch?: string | null
  server_id?: string | null
  remote_dir?: string | null
  health_check_url?: string | null
  enabled: boolean
  sort_order: number
}

export interface SaveProjectWithEnvsInput {
  id?: string | null
  name: string
  repo_path: string
  remote_name: string
  package_manager: string
  detected_package_manager: string
  allow_lockfile_fallback?: boolean
  default_branch: string
  branches: BranchInfo[]
  environments: EnvironmentInput[]
}

export interface ArtifactFileEntry {
  rel_path: string
  bytes: number
  sha256: string
}

export interface ArtifactManifest {
  artifact_id: string
  project_id: string
  project_name: string
  environment_id: string
  environment_name: string
  branch: string
  commit_sha: string
  commit_short_sha: string
  commit_message: string
  commit_author: string
  script_name: string
  package_manager: string
  out_dir: string
  built_at: string
  archive_sha256: string
  file_count: number
  total_bytes: number
  files: ArtifactFileEntry[]
}

export interface ArtifactRecord {
  id: string
  project_id: string
  environment_id: string
  branch: string
  commit_sha: string
  commit_short_sha: string
  commit_message: string
  commit_author: string
  script_name: string
  package_manager: string
  archive_path: string
  manifest_path: string
  archive_sha256: string
  file_count: number
  total_bytes: number
  built_at: string
}

export interface TaskRecord {
  id: string
  project_id: string
  environment_id: string
  task_type: 'build' | 'deploy' | 'rollback' | string
  status: 'running' | 'success' | 'failed' | string
  branch: string | null
  commit_sha: string | null
  artifact_id: string | null
  operator: string
  command_summary: string
  exit_code: number | null
  log_path: string
  remote_version_before: string | null
  remote_version_after: string | null
  error_message: string | null
  started_at: string
  finished_at: string | null
  duration_ms: number | null
}

export interface TaskLogEvent {
  task_id: string
  environment_id: string
  stream: 'system' | 'success' | 'warn' | 'stdout' | 'stderr' | string
  line: string
  timestamp: string
  done: boolean
  status: string | null
  exit_code: number | null
}

export type ActiveTaskKind = 'build' | 'deploy' | 'rollback'

export type TaskResultState = 'running' | 'success' | 'failed' | 'cancelled'

export interface EnvTaskSession {
  environmentId: string
  projectId: string
  projectName: string
  environmentName: string
  taskType: ActiveTaskKind
  label: string
  running: boolean
  stopping: boolean
  status: string | null
  exitCode: number | null
  startedAt: number
  finishedAt?: number | null
  unreadResult: 'success' | 'failed' | 'cancelled' | null
  strictLockfileBlockedReason?: string | null
  logs: TaskLogEvent[]
  isHistoryView?: boolean
}

export interface TerminalTaskTab {
  environmentId: string
  projectId: string
  label: string
  running: boolean
  resultState: TaskResultState | null
  taskType: ActiveTaskKind
  isCurrentEnv: boolean
  dismissible: boolean
}

export interface ProjectRunningSummary {
  state: TaskResultState
  count: number
  label: string
  tooltip: string
  taskType: ActiveTaskKind
}

export interface EnvRunningSummary {
  state: TaskResultState
  taskType: ActiveTaskKind
  stopping: boolean
  label: string
}

export interface ConnectionTestResult {
  ok: boolean
  message: string
  host_fingerprint: string | null
  key_type: string | null
  requires_fingerprint_trust: boolean
}

export interface ImportSummary {
  servers_added: number
  servers_updated: number
  servers_skipped: number
  projects_added: number
  projects_updated: number
  projects_skipped: number
  projects_unbound?: number
  environments_added: number
  environments_updated: number
  environments_skipped: number
}

export interface AutoBindResult {
  bound_count: number
  remaining_unbound: number
  bound_projects: string[]
}

export interface NginxRootCandidate {
  path: string
  port: string
  server_name: string | null
  location: string | null
  directive: string
}

export interface AppPathsInfo {
  data_dir: string
  db_path: string
  artifacts_dir: string
  worktrees_dir: string
  logs_dir: string
  current_user: string
}

export interface AppSettings {
  system_notifications_enabled: boolean
  wecom_enabled: boolean
  wecom_mode: 'aibot_ws' | 'webhook' | string
  wecom_ws_url: string
  wecom_bot_id: string
  wecom_has_secret: boolean
  wecom_chat_type: number
  wecom_chat_id: string
  wecom_has_webhook_url: boolean
  wecom_webhook_preview: string | null
  wecom_notify_on_deploy: boolean
  wecom_notify_on_rollback: boolean
  github_repo: string
  github_proxy_url: string
  auto_check_updates: boolean
  artifact_retention_count: number
  task_log_retention_count: number
  build_node_memory_mb: number
  custom_worktrees_dir?: string
  detected_node_memory_mb?: number | null
  detected_node_memory_source?: string
  detected_node_options?: string | null
}

export interface SaveAppSettingsInput {
  system_notifications_enabled: boolean
  wecom_enabled: boolean
  wecom_mode: 'aibot_ws' | 'webhook' | string
  wecom_ws_url: string
  wecom_bot_id: string
  wecom_secret?: string | null
  keep_existing_wecom_secret?: boolean | null
  wecom_chat_type: number
  wecom_chat_id: string
  wecom_webhook_url?: string | null
  keep_existing_wecom_webhook?: boolean | null
  wecom_notify_on_deploy: boolean
  wecom_notify_on_rollback: boolean
  github_repo?: string | null
  github_proxy_url?: string | null
  auto_check_updates?: boolean | null
  artifact_retention_count?: number | null
  task_log_retention_count?: number | null
  build_node_memory_mb?: number | null
  custom_worktrees_dir?: string | null
}

export interface AppVersionInfo {
  version: string
  install_mode: 'portable' | 'nsis' | string
  exe_path: string
  github_repo: string
  github_proxy_url: string
  auto_check_updates: boolean
}

export interface GitHubReleaseAsset {
  name: string
  size: number
  download_url: string
}

export interface GitHubReleaseEntry {
  tag_name: string
  version: string
  name: string
  body: string
  html_url: string
  published_at: string
  prerelease: boolean
  is_current: boolean
  is_newer: boolean
  recommended_asset: GitHubReleaseAsset | null
  checksum_asset: GitHubReleaseAsset | null
  assets: GitHubReleaseAsset[]
}

export interface UpdateCheckResult {
  current_version: string
  install_mode: 'portable' | 'nsis' | string
  github_repo: string
  has_update: boolean
  latest_release: GitHubReleaseEntry | null
  releases: GitHubReleaseEntry[]
  checked_at: string
}

export interface UpdateProgressEvent {
  stage: 'downloading' | 'verifying' | 'installing' | string
  downloaded_bytes: number
  total_bytes: number | null
  percent: number
  message: string
}

export interface WecomTestResult {
  ok: boolean
  message: string
}

export interface WecomCaptureResult {
  chat_id: string
  chat_type: number
  sender_userid: string | null
  event_summary: string
}

export interface WecomNotifyResult {
  sent: boolean
  skipped: boolean
  message: string
}

export interface WorktreeCacheEntry {
  dir_name: string
  project_id: string | null
  project_name: string
  package_manager: string | null
  path: string
  bytes: number
  file_count: number
  has_node_modules: boolean
  is_orphan: boolean
  is_busy: boolean
}

export interface StorageStats {
  data_dir: string
  worktrees_dir: string
  default_worktrees_dir: string
  custom_worktrees_dir: string
  artifacts_bytes: number
  artifacts_count: number
  worktrees_bytes: number
  worktrees_count: number
  logs_bytes: number
  logs_count: number
  updates_bytes: number
  updates_count: number
  artifact_retention_count: number
  task_log_retention_count: number
  build_node_memory_mb: number
  detected_node_memory_mb?: number | null
  detected_node_memory_source?: string
  detected_node_options?: string | null
  worktrees: WorktreeCacheEntry[]
}

export interface StorageCleanupResult {
  artifacts_removed: number
  logs_removed: number
  updates_removed: number
  worktrees_removed: number
  freed_bytes: number
}

export interface SingleWorktreeCleanupResult {
  dir_name: string
  project_name: string
  removed: boolean
  freed_bytes: number
}

export interface WorktreeMigrationResult {
  old_worktrees_dir: string
  new_worktrees_dir: string
  is_default: boolean
  migrated_count: number
  cleaned_count: number
  skipped_pnpm_node_modules_count: number
  migrated_bytes: number
  freed_old_bytes: number
}

export interface DevScriptInfo {
  script_name: string
  command: string
}

export interface DevServerStatus {
  project_id: string
  project_name: string
  script_name: string
  package_manager: string
  status: 'starting' | 'running' | 'stopped' | 'error' | string
  pid: number | null
  local_url: string | null
  network_url: string | null
  port: number | null
  started_at: string | null
  error_message: string | null
}

export interface DevLogLine {
  timestamp: string
  stream: string
  line: string
}

export interface DevLogEvent {
  project_id: string
  timestamp: string
  stream: string
  line: string
}

export interface DevGroupItem {
  project_id: string
  script_name?: string | null
}

export interface DevGroup {
  id: string
  name: string
  items: DevGroupItem[]
}

export interface DevProjectSummary {
  project_id: string
  scripts: DevScriptInfo[]
  default_script: string | null
  status: DevServerStatus
}
