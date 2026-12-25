use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub full_ref: String,
    pub commit_sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    pub committed_at: String,
    pub is_remote: bool,
    #[serde(default)]
    pub ahead_count: u32,
    #[serde(default)]
    pub behind_count: u32,
    #[serde(default)]
    pub has_local: bool,
    #[serde(default)]
    pub has_remote: bool,
    #[serde(default)]
    pub local_sha: Option<String>,
    #[serde(default)]
    pub remote_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchRefreshResult {
    pub project_id: String,
    pub remote_name: String,
    pub online: bool,
    pub fetched_at: String,
    pub fetch_error: Option<String>,
    pub branches: Vec<BranchInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchPullResult {
    pub project_id: String,
    pub branch_name: String,
    pub message: String,
    pub fetched_at: String,
    pub branches: Vec<BranchInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedScript {
    pub script_name: String,
    pub command: String,
    pub default_label: String,
    pub suggested_prod: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectScanResult {
    pub repo_path: String,
    pub package_name: String,
    #[serde(default)]
    pub icon_data_url: Option<String>,
    pub package_manager_field: Option<String>,
    pub detected_package_manager: String,
    pub detection_reason: String,
    pub lockfiles: Vec<String>,
    pub has_multiple_lockfiles: bool,
    #[serde(default)]
    pub tracked_lockfiles: Vec<String>,
    #[serde(default)]
    pub lockfile_mismatch_warning: Option<String>,
    pub is_git_repo: bool,
    pub remotes: Vec<String>,
    pub default_remote: String,
    pub branches: Vec<BranchInfo>,
    pub default_branch: String,
    pub scripts: Vec<ScannedScript>,
    pub out_dir_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    pub repo_path: String,
    #[serde(default)]
    pub icon_data_url: Option<String>,
    pub remote_name: String,
    pub package_manager: String,
    pub detected_package_manager: String,
    #[serde(default)]
    pub allow_lockfile_fallback: bool,
    pub default_branch: String,
    pub last_branches: Vec<BranchInfo>,
    pub last_fetched_at: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pinned_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NginxRootCandidate {
    pub path: String,
    pub port: String,
    pub server_name: Option<String>,
    pub location: Option<String>,
    pub directive: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerProfile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub has_secret: bool,
    pub private_key_path: Option<String>,
    pub host_fingerprint: Option<String>,
    pub remark: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct ServerProfileSecret {
    pub profile: ServerProfile,
    pub secret_plaintext: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveServerInput {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub secret: Option<String>,
    pub keep_existing_secret: Option<bool>,
    pub private_key_path: Option<String>,
    pub host_fingerprint: Option<String>,
    pub remark: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RemoteDirState {
    pub exists: bool,
    pub has_index_html: bool,
    pub release: Option<ReleaseMetadata>,
    #[serde(default)]
    pub index_html_sha256: Option<String>,
    #[serde(default)]
    pub index_html_mtime: Option<String>,
    #[serde(default)]
    pub file_count: Option<usize>,
    #[serde(default)]
    pub detected_commit_sha: Option<String>,
    #[serde(default)]
    pub detected_branch: Option<String>,
    #[serde(default)]
    pub metadata_tampered: bool,
    #[serde(default)]
    pub matched_artifact_id: Option<String>,
    #[serde(default)]
    pub matched_commit_short_sha: Option<String>,
    #[serde(default)]
    pub matched_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseMetadata {
    pub project_id: String,
    pub project_name: String,
    pub environment_id: String,
    pub environment_name: String,
    pub branch: String,
    pub commit_sha: String,
    pub commit_short_sha: String,
    pub script_name: String,
    pub artifact_id: String,
    pub archive_sha256: String,
    pub deployed_at: String,
    pub operator: String,
    #[serde(default)]
    pub index_html_sha256: Option<String>,
    #[serde(default)]
    pub file_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteInspectResult {
    pub environment_id: String,
    pub checked_at: String,
    pub reachable: bool,
    pub error: Option<String>,
    pub parent_writable: bool,
    pub current: RemoteDirState,
    pub staging: RemoteDirState,
    pub previous: RemoteDirState,
    pub health_http_ok: Option<bool>,
    pub health_http_status: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDiffResult {
    pub identical: bool,
    pub index_html_matched: bool,
    pub local_file_count: usize,
    pub remote_file_count: usize,
    pub local_index_sha256: Option<String>,
    pub remote_index_sha256: Option<String>,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentRecord {
    pub id: String,
    pub project_id: String,
    pub script_name: String,
    pub display_name: String,
    pub is_prod: bool,
    pub out_dir: String,
    pub default_branch: Option<String>,
    pub server_id: Option<String>,
    pub remote_dir: Option<String>,
    pub health_check_url: Option<String>,
    pub enabled: bool,
    pub sort_order: i64,
    pub last_remote_status: Option<RemoteInspectResult>,
    pub last_checked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentInput {
    pub id: Option<String>,
    pub script_name: String,
    pub display_name: String,
    pub is_prod: bool,
    pub out_dir: String,
    pub default_branch: Option<String>,
    pub server_id: Option<String>,
    pub remote_dir: Option<String>,
    pub health_check_url: Option<String>,
    pub enabled: bool,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveProjectWithEnvsInput {
    pub id: Option<String>,
    pub name: String,
    pub repo_path: String,
    pub remote_name: String,
    pub package_manager: String,
    pub detected_package_manager: String,
    #[serde(default)]
    pub allow_lockfile_fallback: bool,
    pub default_branch: String,
    pub branches: Vec<BranchInfo>,
    pub environments: Vec<EnvironmentInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactFileEntry {
    pub rel_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactManifest {
    pub artifact_id: String,
    pub project_id: String,
    pub project_name: String,
    pub environment_id: String,
    pub environment_name: String,
    pub branch: String,
    pub commit_sha: String,
    pub commit_short_sha: String,
    pub commit_message: String,
    pub commit_author: String,
    pub script_name: String,
    pub package_manager: String,
    pub out_dir: String,
    pub built_at: String,
    pub archive_sha256: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<ArtifactFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub id: String,
    pub project_id: String,
    pub environment_id: String,
    pub branch: String,
    pub commit_sha: String,
    pub commit_short_sha: String,
    pub commit_message: String,
    pub commit_author: String,
    pub script_name: String,
    pub package_manager: String,
    pub archive_path: String,
    pub manifest_path: String,
    pub archive_sha256: String,
    pub file_count: i64,
    pub total_bytes: i64,
    pub built_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub project_id: String,
    pub environment_id: String,
    pub task_type: String,
    pub status: String,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub artifact_id: Option<String>,
    pub operator: String,
    pub command_summary: String,
    pub exit_code: Option<i32>,
    pub log_path: String,
    pub remote_version_before: Option<String>,
    pub remote_version_after: Option<String>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskLogEvent {
    pub task_id: String,
    pub environment_id: String,
    pub stream: String,
    pub line: String,
    pub timestamp: String,
    pub done: bool,
    pub status: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
    pub host_fingerprint: Option<String>,
    pub key_type: Option<String>,
    pub requires_fingerprint_trust: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportServerEntry {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub secret: Option<String>,
    pub private_key_path: Option<String>,
    pub host_fingerprint: Option<String>,
    pub remark: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportEnvironmentEntry {
    pub id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub script_name: String,
    pub display_name: String,
    pub is_prod: bool,
    pub out_dir: String,
    #[serde(default)]
    pub default_branch: Option<String>,
    pub server_id: Option<String>,
    pub remote_dir: Option<String>,
    pub health_check_url: Option<String>,
    pub enabled: bool,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportProjectEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_path: String,
    pub remote_name: String,
    pub package_manager: String,
    pub detected_package_manager: String,
    #[serde(default)]
    pub allow_lockfile_fallback: bool,
    pub default_branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigExportBundle {
    pub schema_version: u32,
    pub exported_at: String,
    pub secret_mode: String,
    pub servers: Vec<ExportServerEntry>,
    pub projects: Vec<ExportProjectEntry>,
    pub environments: Vec<ExportEnvironmentEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSummary {
    pub servers_added: usize,
    pub servers_updated: usize,
    pub servers_skipped: usize,
    pub projects_added: usize,
    pub projects_updated: usize,
    pub projects_skipped: usize,
    #[serde(default)]
    pub projects_unbound: usize,
    pub environments_added: usize,
    pub environments_updated: usize,
    pub environments_skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoBindResult {
    pub bound_count: usize,
    pub remaining_unbound: usize,
    pub bound_projects: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppPathsInfo {
    pub data_dir: String,
    pub db_path: String,
    pub artifacts_dir: String,
    pub worktrees_dir: String,
    pub logs_dir: String,
    pub current_user: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub system_notifications_enabled: bool,
    pub wecom_enabled: bool,
    pub wecom_mode: String,
    pub wecom_ws_url: String,
    pub wecom_bot_id: String,
    pub wecom_has_secret: bool,
    pub wecom_chat_type: u32,
    pub wecom_chat_id: String,
    pub wecom_has_webhook_url: bool,
    pub wecom_webhook_preview: Option<String>,
    pub wecom_notify_on_deploy: bool,
    pub wecom_notify_on_rollback: bool,
    #[serde(default)]
    pub github_repo: String,
    #[serde(default)]
    pub github_proxy_url: String,
    #[serde(default)]
    pub auto_check_updates: bool,
    #[serde(default = "default_artifact_retention_count")]
    pub artifact_retention_count: u32,
    #[serde(default = "default_task_log_retention_count")]
    pub task_log_retention_count: u32,
    #[serde(default)]
    pub build_node_memory_mb: u32,
    #[serde(default)]
    pub custom_worktrees_dir: String,
    #[serde(default)]
    pub detected_node_memory_mb: Option<u32>,
    #[serde(default)]
    pub detected_node_memory_source: String,
    #[serde(default)]
    pub detected_node_options: Option<String>,
}

fn default_artifact_retention_count() -> u32 {
    2
}

fn default_task_log_retention_count() -> u32 {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveAppSettingsInput {
    pub system_notifications_enabled: bool,
    pub wecom_enabled: bool,
    pub wecom_mode: String,
    pub wecom_ws_url: String,
    pub wecom_bot_id: String,
    pub wecom_secret: Option<String>,
    pub keep_existing_wecom_secret: Option<bool>,
    pub wecom_chat_type: u32,
    pub wecom_chat_id: String,
    pub wecom_webhook_url: Option<String>,
    pub keep_existing_wecom_webhook: Option<bool>,
    pub wecom_notify_on_deploy: bool,
    pub wecom_notify_on_rollback: bool,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub github_proxy_url: Option<String>,
    #[serde(default)]
    pub auto_check_updates: Option<bool>,
    #[serde(default)]
    pub artifact_retention_count: Option<u32>,
    #[serde(default)]
    pub task_log_retention_count: Option<u32>,
    #[serde(default)]
    pub build_node_memory_mb: Option<u32>,
    #[serde(default)]
    pub custom_worktrees_dir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WecomConfigSecret {
    pub enabled: bool,
    pub mode: String,
    pub ws_url: String,
    pub bot_id: String,
    pub secret: Option<String>,
    pub chat_type: u32,
    pub chat_id: String,
    pub webhook_url: Option<String>,
    pub notify_on_deploy: bool,
    pub notify_on_rollback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WecomTestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WecomCaptureResult {
    pub chat_id: String,
    pub chat_type: u32,
    pub sender_userid: Option<String>,
    pub event_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WecomNotifyResult {
    pub sent: bool,
    pub skipped: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppVersionInfo {
    pub version: String,
    pub install_mode: String,
    pub exe_path: String,
    pub github_repo: String,
    pub github_proxy_url: String,
    pub auto_check_updates: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    pub size: u64,
    pub download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubReleaseEntry {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub is_current: bool,
    pub is_newer: bool,
    pub recommended_asset: Option<GitHubReleaseAsset>,
    pub checksum_asset: Option<GitHubReleaseAsset>,
    pub assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub install_mode: String,
    pub github_repo: String,
    pub has_update: bool,
    pub latest_release: Option<GitHubReleaseEntry>,
    pub releases: Vec<GitHubReleaseEntry>,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: f64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeCacheEntry {
    pub dir_name: String,
    pub project_id: Option<String>,
    pub project_name: String,
    pub package_manager: Option<String>,
    pub path: String,
    pub bytes: u64,
    pub file_count: usize,
    pub has_node_modules: bool,
    pub is_orphan: bool,
    pub is_busy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageStats {
    pub data_dir: String,
    #[serde(default)]
    pub worktrees_dir: String,
    #[serde(default)]
    pub default_worktrees_dir: String,
    #[serde(default)]
    pub custom_worktrees_dir: String,
    pub artifacts_bytes: u64,
    pub artifacts_count: usize,
    pub worktrees_bytes: u64,
    pub worktrees_count: usize,
    pub logs_bytes: u64,
    pub logs_count: usize,
    pub updates_bytes: u64,
    pub updates_count: usize,
    pub artifact_retention_count: u32,
    pub task_log_retention_count: u32,
    #[serde(default)]
    pub build_node_memory_mb: u32,
    #[serde(default)]
    pub detected_node_memory_mb: Option<u32>,
    #[serde(default)]
    pub detected_node_memory_source: String,
    #[serde(default)]
    pub detected_node_options: Option<String>,
    #[serde(default)]
    pub worktrees: Vec<WorktreeCacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageCleanupResult {
    pub artifacts_removed: usize,
    pub logs_removed: usize,
    pub updates_removed: usize,
    pub worktrees_removed: usize,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SingleWorktreeCleanupResult {
    pub dir_name: String,
    pub project_name: String,
    pub removed: bool,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeMigrationResult {
    pub old_worktrees_dir: String,
    pub new_worktrees_dir: String,
    pub is_default: bool,
    pub migrated_count: usize,
    pub cleaned_count: usize,
    pub skipped_pnpm_node_modules_count: usize,
    pub migrated_bytes: u64,
    pub freed_old_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevScriptInfo {
    pub script_name: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevServerStatus {
    pub project_id: String,
    pub project_name: String,
    pub script_name: String,
    pub package_manager: String,
    /// "starting" | "running" | "stopped" | "error"
    pub status: String,
    pub pid: Option<u32>,
    pub local_url: Option<String>,
    pub network_url: Option<String>,
    pub port: Option<u16>,
    pub started_at: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevLogLine {
    pub timestamp: String,
    pub stream: String,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevLogEvent {
    pub project_id: String,
    pub timestamp: String,
    pub stream: String,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevGroupItem {
    pub project_id: String,
    #[serde(default)]
    pub script_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<DevGroupItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevProjectSummary {
    pub project_id: String,
    pub scripts: Vec<DevScriptInfo>,
    pub default_script: Option<String>,
    pub status: DevServerStatus,
}
