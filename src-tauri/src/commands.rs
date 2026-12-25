use crate::builder::{
    run_build_task, BuildCancelRegistry, BuildPaths, FileAndCallbackLogSink, LogSink,
};
use crate::db::{is_unbound_repo_path, Database};
use crate::dev_server::DevServerManager;
use crate::deployer::{
    diff_artifact_with_remote, inspect_remote_environment, run_deploy_task, run_rollback_task,
    scan_server_nginx_roots, test_ssh_connection, unpack_tar_gz_to_dir,
};
use crate::error::{AppError, AppResult};
use crate::git_ops::{list_branches, pull_branch, refresh_branches, sync_branch};
use crate::locks::TaskLocks;
use crate::models::{
    AppPathsInfo, AppSettings, AppVersionInfo, ArtifactManifest, ArtifactRecord, AutoBindResult,
    BranchInfo, BranchPullResult, BranchRefreshResult, ConnectionTestResult, DevGroup,
    DevLogLine, DevProjectSummary, DevServerStatus, EnvironmentRecord,
    ImportSummary, NginxRootCandidate, ProjectRecord, ProjectScanResult, RemoteDiffResult,
    RemoteInspectResult, SaveAppSettingsInput, SaveProjectWithEnvsInput, SaveServerInput,
    ServerProfile, SingleWorktreeCleanupResult, StorageCleanupResult, StorageStats, TaskLogEvent,
    TaskRecord, UpdateCheckResult, UpdateProgressEvent, WecomCaptureResult, WecomConfigSecret,
    WecomNotifyResult, WecomTestResult, WorktreeMigrationResult,
};
use crate::notify::{
    capture_wecom_aibot_chat_id, format_deploy_markdown, format_rollback_markdown,
    send_wecom_markdown, send_windows_toast,
};
use crate::scanner::{scan_dev_scripts, scan_project_dir, scan_projects_batch};
use crate::storage::{
    cleanup_project_disk_data, cleanup_updates_cache, cleanup_worktrees,
    clear_finished_task_logs, compute_storage_stats, delete_single_artifact,
    delete_single_worktree, migrate_worktrees_dir, prune_all_artifacts, prune_task_logs,
    resolve_worktrees_dir,
};
use crate::updater::{
    current_exe_path_string, current_version, detect_install_mode, download_and_apply_update,
    fetch_github_releases, open_url_in_browser,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

pub struct AppState {
    pub db: Arc<Database>,
    pub locks: TaskLocks,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub artifacts_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub operator: String,
    pub wecom_capture_cancel: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    pub build_cancels: BuildCancelRegistry,
    pub dev_servers: DevServerManager,
}

impl AppState {
    pub fn current_worktrees_dir(&self) -> PathBuf {
        resolve_worktrees_dir(&self.data_dir, &self.db.get_custom_worktrees_dir())
    }
}

#[tauri::command]
pub fn get_app_paths(state: State<'_, AppState>) -> AppPathsInfo {
    AppPathsInfo {
        data_dir: state.data_dir.to_string_lossy().to_string(),
        db_path: state.db_path.to_string_lossy().to_string(),
        artifacts_dir: state.artifacts_dir.to_string_lossy().to_string(),
        worktrees_dir: state.current_worktrees_dir().to_string_lossy().to_string(),
        logs_dir: state.logs_dir.to_string_lossy().to_string(),
        current_user: state.operator.clone(),
    }
}

#[tauri::command]
pub fn scan_project_directory(dir_path: String) -> AppResult<ProjectScanResult> {
    scan_project_dir(&PathBuf::from(dir_path))
}

#[tauri::command]
pub async fn scan_projects_batch_command(paths: Vec<String>) -> AppResult<Vec<ProjectScanResult>> {
    tokio::task::spawn_blocking(move || {
        let pbufs: Vec<PathBuf> = paths
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        scan_projects_batch(&pbufs)
    })
    .await
    .map_err(|e| AppError::Validation(format!("批量扫描目录异常: {e}")))?
}

#[tauri::command]
pub fn list_projects(state: State<'_, AppState>) -> AppResult<Vec<ProjectRecord>> {
    state.db.list_projects()
}

#[tauri::command]
pub fn save_project_with_envs(
    state: State<'_, AppState>,
    input: SaveProjectWithEnvsInput,
) -> AppResult<ProjectRecord> {
    state.db.save_project_with_envs(input)
}

#[tauri::command]
pub fn update_project_settings(
    state: State<'_, AppState>,
    project_id: String,
    name: String,
    remote_name: String,
    package_manager: String,
    default_branch: String,
) -> AppResult<ProjectRecord> {
    state.db.update_project_settings(
        &project_id,
        &name,
        &remote_name,
        &package_manager,
        &default_branch,
    )
}

#[tauri::command]
pub fn set_project_lockfile_fallback(
    state: State<'_, AppState>,
    project_id: String,
    allow: bool,
) -> AppResult<ProjectRecord> {
    state.db.set_project_lockfile_fallback(&project_id, allow)
}

#[tauri::command]
pub fn delete_project(state: State<'_, AppState>, project_id: String) -> AppResult<()> {
    if state.locks.is_project_busy(&project_id) {
        return Err(AppError::Validation(
            "该项目当前有任务正在执行，请等待任务完成后再移除".into(),
        ));
    }
    if let Ok(proj) = state.db.get_project(&project_id) {
        state.dev_servers.stop_project(&proj, None, |_| {}, |_| {});
    }
    let worktrees_dir = state.current_worktrees_dir();
    cleanup_project_disk_data(&state.db, &worktrees_dir, &project_id);
    state.db.delete_project(&project_id)
}

#[tauri::command]
pub fn delete_projects_batch(
    state: State<'_, AppState>,
    project_ids: Vec<String>,
) -> AppResult<usize> {
    let mut unique_ids = Vec::new();
    for raw in project_ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !unique_ids.iter().any(|x| x == trimmed) {
            unique_ids.push(trimmed.to_string());
        }
    }
    if unique_ids.is_empty() {
        return Ok(0);
    }

    for pid in &unique_ids {
        if state.locks.is_project_busy(pid) {
            return Err(AppError::Validation(
                "所选项目中存在正在执行任务的项目，请等待任务完成后再批量删除".into(),
            ));
        }
    }

    let worktrees_dir = state.current_worktrees_dir();
    let mut deleted = 0usize;
    for pid in unique_ids {
        if let Ok(proj) = state.db.get_project(&pid) {
            state.dev_servers.stop_project(&proj, None, |_| {}, |_| {});
        }
        cleanup_project_disk_data(&state.db, &worktrees_dir, &pid);
        match state.db.delete_project(&pid) {
            Ok(()) => deleted += 1,
            Err(AppError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn rebind_project_repo_path(
    state: State<'_, AppState>,
    project_id: String,
    repo_path: String,
) -> AppResult<ProjectRecord> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let trimmed = repo_path.trim().to_string();
        let path = PathBuf::from(&trimmed);
        if !path.exists() || !path.is_dir() {
            return Err(AppError::Validation(format!(
                "所选目录不存在或不是文件夹: {trimmed}"
            )));
        }
        if !path.join("package.json").exists() && !path.join(".git").exists() {
            return Err(AppError::Validation(
                "所选文件夹中未检测到 package.json 或 .git 仓库，请确认选择了正确的项目根目录"
                    .into(),
            ));
        }
        let proj = db.get_project(&project_id)?;
        let branches = list_branches(&path, &proj.remote_name);
        db.rebind_project_repo_path(&project_id, &trimmed, &branches)
    })
    .await
    .map_err(|e| AppError::Validation(format!("绑定项目目录线程异常: {e}")))?
}

#[tauri::command]
pub async fn auto_bind_unbound_projects(
    state: State<'_, AppState>,
    parent_dir: String,
) -> AppResult<AutoBindResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let parent = PathBuf::from(parent_dir.trim());
        if !parent.exists() || !parent.is_dir() {
            return Err(AppError::Validation("所选父目录不存在或不是文件夹".into()));
        }

        let mut dir_candidates: std::collections::HashMap<String, PathBuf> =
            std::collections::HashMap::new();
        if let Some(parent_name) = parent.file_name().map(|s| s.to_string_lossy().to_lowercase()) {
            if parent.join("package.json").exists() || parent.join(".git").exists() {
                dir_candidates.insert(parent_name, parent.clone());
            }
        }
        if let Ok(entries) = std::fs::read_dir(&parent) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && (path.join("package.json").exists() || path.join(".git").exists()) {
                    if let Some(name) = path.file_name().map(|s| s.to_string_lossy().to_lowercase()) {
                        dir_candidates.entry(name).or_insert(path);
                    }
                }
            }
        }

        let all_projects = db.list_projects()?;
        let bound_paths: std::collections::HashSet<String> = all_projects
            .iter()
            .filter(|p| !is_unbound_repo_path(&p.repo_path))
            .map(|p| p.repo_path.to_lowercase())
            .collect();

        let mut bound_projects = Vec::new();
        let mut remaining_unbound = 0usize;

        for p in all_projects {
            if !is_unbound_repo_path(&p.repo_path) {
                continue;
            }
            let key = p.name.trim().to_lowercase();
            if let Some(candidate) = dir_candidates.get(&key) {
                let candidate_str = candidate.to_string_lossy().to_string();
                if !bound_paths.contains(&candidate_str.to_lowercase()) {
                    let branches = list_branches(candidate, &p.remote_name);
                    if db.rebind_project_repo_path(&p.id, &candidate_str, &branches).is_ok() {
                        bound_projects.push(p.name);
                        continue;
                    }
                }
            }
            remaining_unbound += 1;
        }

        Ok(AutoBindResult {
            bound_count: bound_projects.len(),
            remaining_unbound,
            bound_projects,
        })
    })
    .await
    .map_err(|e| AppError::Validation(format!("批量绑定项目目录异常: {e}")))?
}

#[tauri::command]
pub fn set_project_pinned(
    state: State<'_, AppState>,
    project_id: String,
    pinned: bool,
) -> AppResult<ProjectRecord> {
    state.db.set_project_pinned(&project_id, pinned)
}

#[tauri::command]
pub async fn refresh_project_branches(
    state: State<'_, AppState>,
    project_id: String,
) -> AppResult<BranchRefreshResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let project = db.get_project(&project_id)?;
        if is_unbound_repo_path(&project.repo_path) {
            return Err(AppError::Validation(
                "该项目尚未绑定本机源码目录，请先点击「绑定本地目录」选择对应的前端仓库".into(),
            ));
        }
        let res = refresh_branches(
            &project.id,
            &PathBuf::from(&project.repo_path),
            &project.remote_name,
        )?;
        let fetched_at = if res.online {
            Some(res.fetched_at.as_str())
        } else {
            None
        };
        db.update_project_branches(&project.id, &res.branches, fetched_at)?;
        Ok(res)
    })
    .await
    .map_err(|e| AppError::Git(format!("刷新分支任务异常: {e}")))?
}

#[tauri::command]
pub async fn read_project_branches(
    state: State<'_, AppState>,
    project_id: String,
) -> AppResult<Vec<BranchInfo>> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let project = db.get_project(&project_id)?;
        if is_unbound_repo_path(&project.repo_path) {
            return Ok(Vec::new());
        }
        let branches = list_branches(&PathBuf::from(&project.repo_path), &project.remote_name);
        db.update_project_branches(&project.id, &branches, None)?;
        Ok(branches)
    })
    .await
    .map_err(|e| AppError::Git(format!("读取本地分支状态异常: {e}")))?
}

#[tauri::command]
pub async fn pull_project_branch(
    state: State<'_, AppState>,
    project_id: String,
    branch_name: String,
) -> AppResult<BranchPullResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let project = db.get_project(&project_id)?;
        if is_unbound_repo_path(&project.repo_path) {
            return Err(AppError::Validation(
                "该项目尚未绑定本机源码目录，请先绑定后再拉取或构建".into(),
            ));
        }
        let res = pull_branch(
            &project.id,
            &PathBuf::from(&project.repo_path),
            &project.remote_name,
            &branch_name,
        )?;
        db.update_project_branches(&project.id, &res.branches, Some(&res.fetched_at))?;
        Ok(res)
    })
    .await
    .map_err(|e| AppError::Git(format!("拉取合并任务异常: {e}")))?
}

#[tauri::command]
pub async fn sync_project_branch(
    state: State<'_, AppState>,
    project_id: String,
    branch_name: String,
) -> AppResult<BranchPullResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let project = db.get_project(&project_id)?;
        if is_unbound_repo_path(&project.repo_path) {
            return Err(AppError::Validation(
                "该项目尚未绑定本机源码目录，请先绑定后再同步分支".into(),
            ));
        }
        let res = sync_branch(
            &project.id,
            &PathBuf::from(&project.repo_path),
            &project.remote_name,
            &branch_name,
        )?;
        db.update_project_branches(&project.id, &res.branches, Some(&res.fetched_at))?;
        Ok(res)
    })
    .await
    .map_err(|e| AppError::Git(format!("拉取/推送同步任务异常: {e}")))?
}

#[tauri::command]
pub fn list_environments(
    state: State<'_, AppState>,
    project_id: String,
) -> AppResult<Vec<EnvironmentRecord>> {
    state.db.list_environments(&project_id)
}

#[tauri::command]
pub fn save_environment_config(
    state: State<'_, AppState>,
    environment_id: String,
    display_name: String,
    is_prod: bool,
    out_dir: String,
    default_branch: Option<String>,
    server_id: Option<String>,
    remote_dir: Option<String>,
    health_check_url: Option<String>,
) -> AppResult<EnvironmentRecord> {
    state.db.update_environment_config(
        &environment_id,
        &display_name,
        is_prod,
        &out_dir,
        default_branch,
        server_id,
        remote_dir,
        health_check_url,
    )
}

#[tauri::command]
pub fn list_servers(state: State<'_, AppState>) -> AppResult<Vec<ServerProfile>> {
    state.db.list_servers()
}

#[tauri::command]
pub fn save_server(
    state: State<'_, AppState>,
    input: SaveServerInput,
) -> AppResult<ServerProfile> {
    state.db.save_server(input)
}

#[tauri::command]
pub fn delete_server(state: State<'_, AppState>, server_id: String) -> AppResult<()> {
    state.db.delete_server(&server_id)
}

#[tauri::command]
pub fn trust_server_fingerprint(
    state: State<'_, AppState>,
    server_id: String,
    fingerprint: String,
) -> AppResult<()> {
    state.db.set_server_fingerprint(&server_id, &fingerprint)
}

#[tauri::command]
pub async fn test_server_connection(
    state: State<'_, AppState>,
    server_id: String,
) -> AppResult<ConnectionTestResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let srv = db.get_server_with_secret(&server_id)?;
        Ok(test_ssh_connection(&srv))
    })
    .await
    .map_err(|e| AppError::Deploy(format!("测试连接异常: {e}")))?
}

#[tauri::command]
pub async fn scan_server_nginx_directories(
    state: State<'_, AppState>,
    server_id: String,
) -> AppResult<Vec<NginxRootCandidate>> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || scan_server_nginx_roots(&db, &server_id))
        .await
        .map_err(|e| AppError::Deploy(format!("扫描 Nginx 目录线程异常: {e}")))?
}

#[tauri::command]
pub async fn export_config_json(
    state: State<'_, AppState>,
    mode: String,
    passphrase: Option<String>,
    include_repo_paths: Option<bool>,
) -> AppResult<String> {
    let db = Arc::clone(&state.db);
    let include_paths = include_repo_paths.unwrap_or(false);
    tokio::task::spawn_blocking(move || db.export_config(&mode, passphrase.as_deref(), include_paths))
        .await
        .map_err(|e| AppError::Crypto(format!("导出配置线程异常: {e}")))?
}

#[tauri::command]
pub async fn import_config_json(
    state: State<'_, AppState>,
    json_content: String,
    passphrase: Option<String>,
    merge_strategy: String,
) -> AppResult<ImportSummary> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        db.import_config(&json_content, passphrase.as_deref(), &merge_strategy)
    })
    .await
    .map_err(|e| AppError::Crypto(format!("导入配置线程异常: {e}")))?
}

#[tauri::command]
pub fn save_export_json_file(file_path: String, content: String) -> AppResult<()> {
    let trimmed = file_path.trim();
    if trimmed.is_empty() || !trimmed.to_lowercase().ends_with(".json") {
        return Err(AppError::Validation("保存路径必须为 .json 文件".into()));
    }
    let path = PathBuf::from(trimmed);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, content.as_bytes())?;
    Ok(())
}

#[tauri::command]
pub fn get_app_settings(state: State<'_, AppState>) -> AppResult<AppSettings> {
    state.db.get_app_settings()
}

#[tauri::command]
pub fn save_app_settings(
    state: State<'_, AppState>,
    input: SaveAppSettingsInput,
) -> AppResult<AppSettings> {
    state.db.save_app_settings(&input)
}

fn resolve_wecom_config_from_input(
    db: &Database,
    input: &SaveAppSettingsInput,
) -> AppResult<WecomConfigSecret> {
    let existing = db.get_wecom_config_secret()?;
    let mode = match input.wecom_mode.trim() {
        "webhook" => "webhook".to_string(),
        _ => "aibot_ws".to_string(),
    };
    let ws_url = Database::validate_wecom_ws_url(&input.wecom_ws_url)?;
    let secret = match input.wecom_secret.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ if input.keep_existing_wecom_secret.unwrap_or(true) => existing.secret,
        _ => None,
    };
    let webhook_url = match input.wecom_webhook_url.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(Database::validate_wecom_webhook_url(s)?),
        _ if input.keep_existing_wecom_webhook.unwrap_or(true) => existing.webhook_url,
        _ => None,
    };
    let chat_type = if input.wecom_chat_type == 2 { 2 } else { 1 };
    Ok(WecomConfigSecret {
        enabled: input.wecom_enabled,
        mode,
        ws_url,
        bot_id: input.wecom_bot_id.trim().to_string(),
        secret,
        chat_type,
        chat_id: input.wecom_chat_id.trim().to_string(),
        webhook_url,
        notify_on_deploy: input.wecom_notify_on_deploy,
        notify_on_rollback: input.wecom_notify_on_rollback,
    })
}

#[tauri::command]
pub async fn test_wecom_notification(
    state: State<'_, AppState>,
    input: SaveAppSettingsInput,
) -> AppResult<WecomTestResult> {
    let cfg = match resolve_wecom_config_from_input(&state.db, &input) {
        Ok(c) => c,
        Err(e) => {
            return Ok(WecomTestResult {
                ok: false,
                message: e.to_string(),
            })
        }
    };
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mode_label = if cfg.mode == "webhook" {
        "群机器人 Webhook"
    } else {
        "智能机器人（长连接 API）"
    };
    let md = format!(
        "### ✅ FE Packing 企微通知测试\n\
         - **通知方式**：{mode_label}\n\
         - **操作人**：{}\n\
         - **发送时间**：{now}\n\
         - **说明**：当前测试配置工作正常，后续前端部署完成后将自动向此会话推送上线详情。",
        state.operator
    );
    match send_wecom_markdown(&cfg, &md).await {
        Ok(message) => Ok(WecomTestResult { ok: true, message }),
        Err(e) => Ok(WecomTestResult {
            ok: false,
            message: e.to_string(),
        }),
    }
}

#[tauri::command]
pub async fn capture_wecom_chat_id(
    state: State<'_, AppState>,
    input: SaveAppSettingsInput,
) -> AppResult<WecomCaptureResult> {
    let cfg = resolve_wecom_config_from_input(&state.db, &input)?;
    let secret = cfg
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation("请先填写企微智能机器人 Secret（或使用已保存密钥）".into()))?
        .to_string();

    let (tx, rx) = oneshot::channel();
    {
        let mut slot = state.wecom_capture_cancel.lock().unwrap();
        if let Some(prev) = slot.take() {
            let _ = prev.send(());
        }
        *slot = Some(tx);
    }

    let res = capture_wecom_aibot_chat_id(&cfg.ws_url, &cfg.bot_id, &secret, rx).await;
    {
        let mut slot = state.wecom_capture_cancel.lock().unwrap();
        *slot = None;
    }
    res
}

#[tauri::command]
pub fn cancel_wecom_chat_capture(state: State<'_, AppState>) -> AppResult<()> {
    let mut slot = state.wecom_capture_cancel.lock().unwrap();
    if let Some(tx) = slot.take() {
        let _ = tx.send(());
    }
    Ok(())
}

#[tauri::command]
pub async fn notify_wecom_task_result(
    state: State<'_, AppState>,
    task_type: String,
    project_id: String,
    environment_id: String,
    artifact_id: Option<String>,
    duration_ms: Option<i64>,
) -> AppResult<WecomNotifyResult> {
    let cfg = state.db.get_wecom_config_secret()?;
    let has_creds = if cfg.mode == "webhook" {
        cfg.webhook_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    } else {
        !cfg.bot_id.trim().is_empty()
            && cfg.secret.as_deref().is_some_and(|s| !s.trim().is_empty())
            && !cfg.chat_id.trim().is_empty()
    };
    let should_send = cfg.enabled
        && match task_type.as_str() {
            "deploy" => cfg.notify_on_deploy,
            "rollback" => cfg.notify_on_rollback,
            _ => false,
        };
    if !should_send {
        let skip_msg = if !cfg.enabled && has_creds {
            "已跳过：检测到已配置企微机器人，但未开启「启用企微通知」开关".to_string()
        } else if cfg.enabled {
            match task_type.as_str() {
                "deploy" => "已跳过：未勾选「部署成功后通知」".to_string(),
                "rollback" => "已跳过：未勾选「回滚成功后通知」".to_string(),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        return Ok(WecomNotifyResult {
            sent: false,
            skipped: true,
            message: skip_msg,
        });
    }

    let project = state.db.get_project(&project_id)?;
    let env = state.db.get_environment(&environment_id)?;
    let server_label = match env.server_id.as_deref() {
        Some(sid) if !sid.trim().is_empty() => match state.db.get_server_with_secret(sid) {
            Ok(s) => format!("{} ({})", s.profile.name, s.profile.host),
            Err(_) => sid.to_string(),
        },
        _ => "未绑定服务器".to_string(),
    };
    let remote_dir = env.remote_dir.as_deref().unwrap_or("-").to_string();

    let markdown = if task_type == "rollback" {
        format_rollback_markdown(
            &project.name,
            &env.display_name,
            &env.script_name,
            env.is_prod,
            &server_label,
            &remote_dir,
            &state.operator,
            duration_ms,
        )
    } else {
        let art = match artifact_id.as_deref() {
            Some(aid) if !aid.trim().is_empty() => state.db.get_artifact(aid).ok(),
            _ => None,
        };
        let (branch, short_sha, commit_msg, commit_author) = match art {
            Some(a) => (
                a.branch,
                a.commit_short_sha,
                a.commit_message,
                a.commit_author,
            ),
            None => (
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
            ),
        };
        format_deploy_markdown(
            &project.name,
            &env.display_name,
            &env.script_name,
            env.is_prod,
            &branch,
            &short_sha,
            &commit_msg,
            &commit_author,
            &server_label,
            &remote_dir,
            env.health_check_url.as_deref(),
            &state.operator,
            duration_ms,
        )
    };

    let msg = send_wecom_markdown(&cfg, &markdown).await?;
    Ok(WecomNotifyResult {
        sent: true,
        skipped: false,
        message: msg,
    })
}

#[tauri::command]
pub fn send_system_notification(
    state: State<'_, AppState>,
    title: String,
    body: String,
) -> AppResult<()> {
    let settings = state.db.get_app_settings()?;
    if settings.system_notifications_enabled {
        send_windows_toast(&title, &body);
    }
    Ok(())
}

#[tauri::command]
pub async fn start_build(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    environment_id: String,
    branch_name: String,
    commit_sha: String,
    allow_lockfile_fallback_override: Option<bool>,
) -> AppResult<(TaskRecord, ArtifactRecord)> {
    let project = state.db.get_project(&project_id)?;
    if is_unbound_repo_path(&project.repo_path) {
        return Err(AppError::Validation(
            "该项目尚未绑定本机源码目录，请先点击「绑定本地目录」选择对应的前端仓库".into(),
        ));
    }

    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let build_cancels = state.build_cancels.clone();
    let paths = BuildPaths {
        worktrees_dir: state.current_worktrees_dir(),
        artifacts_dir: state.artifacts_dir.clone(),
        logs_dir: state.logs_dir.clone(),
    };
    let operator = state.operator.clone();

    tokio::task::spawn_blocking(move || {
        let env_id_for_sink = environment_id.clone();
        run_build_task(
            &db,
            &locks,
            &paths,
            &project_id,
            &environment_id,
            &branch_name,
            &commit_sha,
            &operator,
            allow_lockfile_fallback_override,
            Some(&build_cancels),
            move |task_id, log_path| {
                let app_handle = app.clone();
                let sink = FileAndCallbackLogSink::new(
                    task_id.to_string(),
                    env_id_for_sink,
                    log_path,
                    move |evt: TaskLogEvent| {
                        let _ = app_handle.emit("task-log", evt);
                    },
                )?;
                Ok(Arc::new(sink))
            },
        )
    })
    .await
    .map_err(|e| AppError::Build(format!("构建任务线程异常: {e}")))?
}

#[tauri::command]
pub fn cancel_build(state: State<'_, AppState>, project_id: String) -> AppResult<bool> {
    Ok(state.build_cancels.cancel(&project_id))
}

#[tauri::command]
pub fn list_artifacts(
    state: State<'_, AppState>,
    project_id: String,
    environment_id: Option<String>,
) -> AppResult<Vec<ArtifactRecord>> {
    state
        .db
        .list_artifacts(&project_id, environment_id.as_deref())
}

#[tauri::command]
pub fn read_artifact_manifest(
    state: State<'_, AppState>,
    artifact_id: String,
) -> AppResult<ArtifactManifest> {
    let art = state.db.get_artifact(&artifact_id)?;
    let raw = std::fs::read_to_string(&art.manifest_path)?;
    Ok(serde_json::from_str(&raw)?)
}

#[tauri::command]
pub async fn inspect_remote_state(
    state: State<'_, AppState>,
    environment_id: String,
) -> AppResult<RemoteInspectResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || inspect_remote_environment(&db, &environment_id))
        .await
        .map_err(|e| AppError::Deploy(format!("远端检查线程异常: {e}")))?
}

#[tauri::command]
pub async fn start_deploy(
    app: AppHandle,
    state: State<'_, AppState>,
    environment_id: String,
    artifact_id: String,
) -> AppResult<TaskRecord> {
    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let logs_dir = state.logs_dir.clone();
    let operator = state.operator.clone();

    tokio::task::spawn_blocking(move || {
        let env_id_for_sink = environment_id.clone();
        run_deploy_task(
            &db,
            &locks,
            &logs_dir,
            &environment_id,
            &artifact_id,
            &operator,
            move |task_id, log_path| {
                let app_handle = app.clone();
                let sink = FileAndCallbackLogSink::new(
                    task_id.to_string(),
                    env_id_for_sink,
                    log_path,
                    move |evt: TaskLogEvent| {
                        let _ = app_handle.emit("task-log", evt);
                    },
                )?;
                let dyn_sink: Arc<dyn LogSink> = Arc::new(sink);
                Ok(dyn_sink)
            },
        )
    })
    .await
    .map_err(|e| AppError::Deploy(format!("部署任务线程异常: {e}")))?
}

#[tauri::command]
pub async fn start_rollback(
    app: AppHandle,
    state: State<'_, AppState>,
    environment_id: String,
) -> AppResult<TaskRecord> {
    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let logs_dir = state.logs_dir.clone();
    let operator = state.operator.clone();

    tokio::task::spawn_blocking(move || {
        let env_id_for_sink = environment_id.clone();
        run_rollback_task(
            &db,
            &locks,
            &logs_dir,
            &environment_id,
            &operator,
            move |task_id, log_path| {
                let app_handle = app.clone();
                let sink = FileAndCallbackLogSink::new(
                    task_id.to_string(),
                    env_id_for_sink,
                    log_path,
                    move |evt: TaskLogEvent| {
                        let _ = app_handle.emit("task-log", evt);
                    },
                )?;
                let dyn_sink: Arc<dyn LogSink> = Arc::new(sink);
                Ok(dyn_sink)
            },
        )
    })
    .await
    .map_err(|e| AppError::Deploy(format!("回滚任务线程异常: {e}")))?
}

#[tauri::command]
pub fn list_tasks(
    state: State<'_, AppState>,
    project_id: Option<String>,
    environment_id: Option<String>,
) -> AppResult<Vec<TaskRecord>> {
    state
        .db
        .list_tasks(project_id.as_deref(), environment_id.as_deref())
}

#[tauri::command]
pub fn read_task_log(state: State<'_, AppState>, task_id: String) -> AppResult<String> {
    use std::io::{Read, Seek, SeekFrom};
    const MAX_LOG_READ_BYTES: u64 = 2 * 1024 * 1024;

    let task = state.db.get_task(&task_id)?;
    let log_path = PathBuf::from(&task.log_path);
    if !log_path.exists() {
        return Ok(String::new());
    }
    let meta = std::fs::metadata(&log_path)?;
    if meta.len() <= MAX_LOG_READ_BYTES {
        return Ok(std::fs::read_to_string(&log_path)?);
    }

    let mut file = std::fs::File::open(&log_path)?;
    let offset = meta.len().saturating_sub(MAX_LOG_READ_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::with_capacity(MAX_LOG_READ_BYTES as usize);
    file.read_to_end(&mut buf)?;
    let tail = String::from_utf8_lossy(&buf);
    // Align to first newline after offset so we don't show a partial first line
    let aligned = tail
        .find('\n')
        .map(|i| &tail[i + 1..])
        .unwrap_or(&tail);
    Ok(format!(
        "[系统提示] 日志文件较大（{:.2} MB），已自动截取末尾 2 MB 内容展示。\n{aligned}",
        meta.len() as f64 / (1024.0 * 1024.0)
    ))
}

#[tauri::command]
pub fn get_app_version_info(state: State<'_, AppState>) -> AppResult<AppVersionInfo> {
    let settings = state.db.get_app_settings()?;
    Ok(AppVersionInfo {
        version: current_version().to_string(),
        install_mode: detect_install_mode(),
        exe_path: current_exe_path_string(),
        github_repo: settings.github_repo,
        github_proxy_url: settings.github_proxy_url,
        auto_check_updates: settings.auto_check_updates,
    })
}

#[tauri::command]
pub fn save_update_settings(
    state: State<'_, AppState>,
    github_repo: String,
    github_proxy_url: String,
    auto_check_updates: bool,
) -> AppResult<AppSettings> {
    state
        .db
        .save_update_settings(&github_repo, &github_proxy_url, auto_check_updates)
}

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, AppState>,
    github_repo: Option<String>,
) -> AppResult<UpdateCheckResult> {
    let settings = state.db.get_app_settings()?;
    let target_repo = match github_repo.as_deref().map(str::trim) {
        Some(r) if !r.is_empty() => {
            Database::validate_update_settings(r, &settings.github_proxy_url)?.0
        }
        _ => settings.github_repo,
    };
    fetch_github_releases(
        &target_repo,
        current_version(),
        &detect_install_mode(),
        &settings.github_proxy_url,
    )
    .await
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    state: State<'_, AppState>,
    asset_name: String,
    download_url: String,
    checksum_url: Option<String>,
    github_proxy_url: Option<String>,
) -> AppResult<String> {
    let settings = state.db.get_app_settings()?;
    let proxy = match github_proxy_url {
        Some(raw) => raw.trim().to_string(),
        None => settings.github_proxy_url,
    };
    let data_dir = state.data_dir.clone();
    let install_mode = detect_install_mode();

    let installed_name = download_and_apply_update(
        &data_dir,
        &settings.github_repo,
        &asset_name,
        &download_url,
        checksum_url.as_deref(),
        &proxy,
        &install_mode,
        move |evt: UpdateProgressEvent| {
            let _ = app.emit("update-progress", evt);
        },
    )
    .await?;

    let dev_servers = state.dev_servers.clone();
    let build_cancels = state.build_cancels.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        build_cancels.cancel_all();
        dev_servers.stop_all_silent();
        std::thread::sleep(std::time::Duration::from_millis(150));
        std::process::exit(0);
    });
    Ok(installed_name)
}

#[tauri::command]
pub fn open_external_url(url: String) -> AppResult<()> {
    open_url_in_browser(&url)
}

#[tauri::command]
pub async fn open_artifact_output_folder(
    state: State<'_, AppState>,
    project_id: String,
    environment_id: String,
    artifact_id: Option<String>,
) -> AppResult<String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let env = db.get_environment(&environment_id)?;
        let target_dir =
            if let Some(aid) = artifact_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let art = db.get_artifact(aid)?;
                let archive_path = PathBuf::from(&art.archive_path);
                if !archive_path.exists() {
                    return Err(AppError::NotFound(format!(
                        "产物压缩包不存在: {}",
                        archive_path.display()
                    )));
                }
                let archive_parent = archive_path
                    .parent()
                    .ok_or_else(|| AppError::NotFound("无法解析产物归档目录".into()))?;
                let out_folder_name = PathBuf::from(&env.out_dir)
                    .file_name()
                    .map(|n| n.to_os_string())
                    .unwrap_or_else(|| std::ffi::OsString::from("dist"));
                let unpacked_dir = archive_parent.join(out_folder_name);
                if !unpacked_dir.join("index.html").exists() {
                    std::fs::create_dir_all(&unpacked_dir)?;
                    unpack_tar_gz_to_dir(&archive_path, &unpacked_dir)?;
                }
                unpacked_dir
            } else {
                let project = db.get_project(&project_id)?;
                if is_unbound_repo_path(&project.repo_path) {
                    return Err(AppError::Validation(
                        "该项目尚未绑定本机源码目录，请先点击「绑定本地目录」选择对应的前端仓库"
                            .into(),
                    ));
                }
                let repo_root = PathBuf::from(&project.repo_path);
                let repo_out = repo_root.join(&env.out_dir);
                if repo_out.exists() && repo_out.is_dir() {
                    repo_out
                } else if repo_root.exists() && repo_root.is_dir() {
                    repo_root
                } else {
                    return Err(AppError::NotFound(format!(
                        "项目本地目录不存在: {}",
                        repo_root.display()
                    )));
                }
            };

        #[cfg(windows)]
        {
            std::process::Command::new("explorer.exe")
                .arg(&target_dir)
                .spawn()
                .map_err(AppError::Io)?;
        }
        Ok(target_dir.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| AppError::Io(std::io::Error::other(format!("打开产物目录线程异常: {e}"))))?
}

#[tauri::command]
pub async fn compare_artifact_with_remote(
    state: State<'_, AppState>,
    environment_id: String,
    artifact_id: String,
) -> AppResult<RemoteDiffResult> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || diff_artifact_with_remote(&db, &environment_id, &artifact_id))
        .await
        .map_err(|e| AppError::Deploy(format!("远端文件差异比对线程异常: {e}")))?
}

#[tauri::command]
pub async fn get_storage_stats(state: State<'_, AppState>) -> AppResult<StorageStats> {
    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let data_dir = state.data_dir.clone();
    let artifacts_dir = state.artifacts_dir.clone();
    let worktrees_dir = state.current_worktrees_dir();
    let logs_dir = state.logs_dir.clone();
    tokio::task::spawn_blocking(move || {
        compute_storage_stats(
            &db,
            &data_dir,
            &artifacts_dir,
            &worktrees_dir,
            &logs_dir,
            &locks,
        )
    })
    .await
    .map_err(|e| AppError::Io(std::io::Error::other(format!("统计存储空间异常: {e}"))))?
}

#[tauri::command]
pub fn save_storage_settings(
    state: State<'_, AppState>,
    artifact_retention_count: u32,
    task_log_retention_count: u32,
    build_node_memory_mb: Option<u32>,
) -> AppResult<AppSettings> {
    state.db.save_storage_settings(
        artifact_retention_count,
        task_log_retention_count,
        build_node_memory_mb,
    )
}

#[tauri::command]
pub async fn run_storage_cleanup(
    state: State<'_, AppState>,
    clean_artifacts: bool,
    clean_logs: bool,
    clear_all_logs: bool,
    clean_updates: bool,
    clean_worktrees: bool,
) -> AppResult<StorageCleanupResult> {
    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let data_dir = state.data_dir.clone();
    let worktrees_dir = state.current_worktrees_dir();
    let logs_dir = state.logs_dir.clone();

    tokio::task::spawn_blocking(move || {
        let settings = db.get_app_settings()?;
        let mut artifacts_removed = 0usize;
        let mut logs_removed = 0usize;
        let mut updates_removed = 0usize;
        let mut worktrees_removed = 0usize;
        let mut freed_bytes = 0u64;

        if clean_artifacts {
            let (r, f) = prune_all_artifacts(&db, settings.artifact_retention_count)?;
            artifacts_removed += r;
            freed_bytes += f;
        }
        if clear_all_logs {
            let (r, f) = clear_finished_task_logs(&db, &logs_dir)?;
            logs_removed += r;
            freed_bytes += f;
        } else if clean_logs {
            let (r, f) = prune_task_logs(&db, &logs_dir, settings.task_log_retention_count)?;
            logs_removed += r;
            freed_bytes += f;
        }
        if clean_updates {
            let (r, f) = cleanup_updates_cache(&data_dir);
            updates_removed += r;
            freed_bytes += f;
        }
        if clean_worktrees {
            let (r, f) = cleanup_worktrees(&db, &worktrees_dir, &locks, true)?;
            worktrees_removed += r;
            freed_bytes += f;
        }

        Ok(StorageCleanupResult {
            artifacts_removed,
            logs_removed,
            updates_removed,
            worktrees_removed,
            freed_bytes,
        })
    })
    .await
    .map_err(|e| AppError::Io(std::io::Error::other(format!("存储清理线程异常: {e}"))))?
}

#[tauri::command]
pub fn delete_artifact_item(state: State<'_, AppState>, artifact_id: String) -> AppResult<()> {
    delete_single_artifact(&state.db, &artifact_id)?;
    Ok(())
}

#[tauri::command]
pub async fn delete_worktree_item(
    state: State<'_, AppState>,
    dir_name: String,
) -> AppResult<SingleWorktreeCleanupResult> {
    let db = Arc::clone(&state.db);
    let worktrees_dir = state.current_worktrees_dir();
    let locks = state.locks.clone();
    tokio::task::spawn_blocking(move || {
        delete_single_worktree(&db, &worktrees_dir, &locks, &dir_name)
    })
    .await
    .map_err(|e| AppError::Build(format!("清理 Worktree 线程异常: {e}")))?
}

#[tauri::command]
pub async fn migrate_worktrees_directory(
    state: State<'_, AppState>,
    target_dir: String,
    migrate_existing: bool,
) -> AppResult<WorktreeMigrationResult> {
    let db = Arc::clone(&state.db);
    let locks = state.locks.clone();
    let data_dir = state.data_dir.clone();
    let artifacts_dir = state.artifacts_dir.clone();
    let logs_dir = state.logs_dir.clone();
    tokio::task::spawn_blocking(move || {
        migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            &target_dir,
            migrate_existing,
        )
    })
    .await
    .map_err(|e| AppError::Build(format!("迁移 Worktree 目录线程异常: {e}")))?
}

#[tauri::command]
pub fn list_dev_projects(state: State<'_, AppState>) -> AppResult<Vec<DevProjectSummary>> {
    let projects = state.db.list_projects()?;
    let defaults = state.db.get_dev_default_scripts();
    let mut out = Vec::with_capacity(projects.len());
    for proj in projects {
        let scripts = if is_unbound_repo_path(&proj.repo_path) {
            Vec::new()
        } else {
            scan_dev_scripts(std::path::Path::new(&proj.repo_path))
        };
        let saved_default = defaults.get(&proj.id).cloned();
        let effective_default = saved_default
            .filter(|s| scripts.iter().any(|item| item.script_name == *s))
            .or_else(|| scripts.first().map(|s| s.script_name.clone()));
        let status = state
            .dev_servers
            .get_status(&proj, effective_default.as_deref());
        out.push(DevProjectSummary {
            project_id: proj.id,
            scripts,
            default_script: effective_default,
            status,
        });
    }
    Ok(out)
}

#[tauri::command]
pub fn start_dev_server(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    script_name: String,
) -> AppResult<DevServerStatus> {
    let app_for_status = app.clone();
    let app_for_log = app;
    state.dev_servers.start_project(
        &state.db,
        &project_id,
        &script_name,
        move |st| {
            let _ = app_for_status.emit("dev-status-changed", st);
        },
        move |evt| {
            let _ = app_for_log.emit("dev-log", evt);
        },
    )
}

#[tauri::command]
pub fn stop_dev_server(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
) -> AppResult<DevServerStatus> {
    let proj = state.db.get_project(&project_id)?;
    let defaults = state.db.get_dev_default_scripts();
    let default_script = defaults.get(&project_id).map(String::as_str);
    let app_for_status = app.clone();
    let app_for_log = app;
    Ok(state.dev_servers.stop_project(
        &proj,
        default_script,
        move |st| {
            let _ = app_for_status.emit("dev-status-changed", st);
        },
        move |evt| {
            let _ = app_for_log.emit("dev-log", evt);
        },
    ))
}

#[tauri::command]
pub fn restart_dev_server(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    script_name: String,
) -> AppResult<DevServerStatus> {
    let proj = state.db.get_project(&project_id)?;
    let app_stop_s = app.clone();
    let app_stop_l = app.clone();
    state.dev_servers.stop_project(
        &proj,
        Some(&script_name),
        move |st| {
            let _ = app_stop_s.emit("dev-status-changed", st);
        },
        move |evt| {
            let _ = app_stop_l.emit("dev-log", evt);
        },
    );
    std::thread::sleep(std::time::Duration::from_millis(220));
    let app_for_status = app.clone();
    let app_for_log = app;
    state.dev_servers.start_project(
        &state.db,
        &project_id,
        &script_name,
        move |st| {
            let _ = app_for_status.emit("dev-status-changed", st);
        },
        move |evt| {
            let _ = app_for_log.emit("dev-log", evt);
        },
    )
}

#[tauri::command]
pub fn stop_all_dev_servers(app: AppHandle, state: State<'_, AppState>) -> AppResult<usize> {
    let count = state.dev_servers.stop_all(move |st| {
        let _ = app.emit("dev-status-changed", st);
    });
    Ok(count)
}

#[tauri::command]
pub fn get_dev_server_logs(
    state: State<'_, AppState>,
    project_id: String,
) -> AppResult<Vec<DevLogLine>> {
    Ok(state.dev_servers.get_logs(&project_id))
}

#[tauri::command]
pub fn clear_dev_server_logs(state: State<'_, AppState>, project_id: String) -> AppResult<()> {
    state.dev_servers.clear_logs(&project_id);
    Ok(())
}

#[tauri::command]
pub fn list_dev_groups(state: State<'_, AppState>) -> AppResult<Vec<DevGroup>> {
    state.db.list_dev_groups()
}

#[tauri::command]
pub fn save_dev_group(state: State<'_, AppState>, group: DevGroup) -> AppResult<Vec<DevGroup>> {
    state.db.save_dev_group(group)
}

#[tauri::command]
pub fn delete_dev_group(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
    stop_running: Option<bool>,
) -> AppResult<Vec<DevGroup>> {
    let should_stop = stop_running.unwrap_or(true);
    if should_stop {
        let groups = state.db.list_dev_groups()?;
        if let Some(group) = groups.into_iter().find(|g| g.id == group_id.trim()) {
            let defaults = state.db.get_dev_default_scripts();
            for item in group.items {
                let Ok(proj) = state.db.get_project(&item.project_id) else {
                    continue;
                };
                let default_script = defaults.get(&proj.id).map(String::as_str);
                let st = state.dev_servers.get_status(&proj, default_script);
                if st.status == "running" || st.status == "starting" {
                    let app_s = app.clone();
                    let app_l = app.clone();
                    state.dev_servers.stop_project(
                        &proj,
                        default_script,
                        move |next| {
                            let _ = app_s.emit("dev-status-changed", next);
                        },
                        move |evt| {
                            let _ = app_l.emit("dev-log", evt);
                        },
                    );
                }
            }
        }
    }
    state.db.delete_dev_group(&group_id)
}

#[tauri::command]
pub fn stop_dev_group(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
) -> AppResult<usize> {
    let groups = state.db.list_dev_groups()?;
    let group = groups
        .into_iter()
        .find(|g| g.id == group_id.trim())
        .ok_or_else(|| AppError::NotFound(format!("未找到联调组合 `{group_id}`")))?;
    let defaults = state.db.get_dev_default_scripts();
    let mut stopped = 0usize;

    for item in group.items {
        let Ok(proj) = state.db.get_project(&item.project_id) else {
            continue;
        };
        let default_script = defaults.get(&proj.id).map(String::as_str);
        let st = state.dev_servers.get_status(&proj, default_script);
        if st.status == "running" || st.status == "starting" {
            let app_s = app.clone();
            let app_l = app.clone();
            state.dev_servers.stop_project(
                &proj,
                default_script,
                move |next| {
                    let _ = app_s.emit("dev-status-changed", next);
                },
                move |evt| {
                    let _ = app_l.emit("dev-log", evt);
                },
            );
            stopped += 1;
        }
    }
    Ok(stopped)
}

#[tauri::command]
pub fn start_dev_group(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
) -> AppResult<Vec<DevServerStatus>> {
    let groups = state.db.list_dev_groups()?;
    let group = groups
        .into_iter()
        .find(|g| g.id == group_id.trim())
        .ok_or_else(|| AppError::NotFound(format!("未找到联调组合 `{group_id}`")))?;
    let defaults = state.db.get_dev_default_scripts();
    let mut started = Vec::new();
    let mut errors = Vec::new();

    for item in group.items {
        let Ok(proj) = state.db.get_project(&item.project_id) else {
            continue;
        };
        if is_unbound_repo_path(&proj.repo_path) {
            errors.push(format!("「{}」未绑定本地目录", proj.name));
            continue;
        }
        let scripts = scan_dev_scripts(std::path::Path::new(&proj.repo_path));
        let script = item
            .script_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| defaults.get(&proj.id).cloned())
            .or_else(|| scripts.first().map(|s| s.script_name.clone()));
        let Some(script_name) = script else {
            errors.push(format!("「{}」未检测到 dev/serve/start 脚本", proj.name));
            continue;
        };
        let app_s = app.clone();
        let app_l = app.clone();
        match state.dev_servers.start_project(
            &state.db,
            &proj.id,
            &script_name,
            move |st| {
                let _ = app_s.emit("dev-status-changed", st);
            },
            move |evt| {
                let _ = app_l.emit("dev-log", evt);
            },
        ) {
            Ok(st) => started.push(st),
            Err(e) => errors.push(format!("「{}」{e}", proj.name)),
        }
    }

    if started.is_empty() && !errors.is_empty() {
        return Err(AppError::Build(format!(
            "联调组合启动失败：{}",
            errors.join("；")
        )));
    }
    Ok(started)
}
