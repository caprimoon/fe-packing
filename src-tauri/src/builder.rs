use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::git_ops::{
    clean_untracked_lockfiles, list_tracked_lockfiles, prepare_isolated_worktree,
    resolve_commit_meta,
};
use crate::locks::TaskLocks;
use crate::models::{
    ArtifactFileEntry, ArtifactManifest, ArtifactRecord, TaskLogEvent, TaskRecord,
};
use crate::storage::{prune_artifacts_for_environment, prune_task_logs};
use crate::validators::{validate_branch_or_sha, validate_out_dir, validate_script_name};
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;
use walkdir::WalkDir;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const BUILD_CANCELLED_CODE: &str = "BUILD_CANCELLED";
pub const LOCKFILE_STRICT_BLOCKED_CODE: &str = "LOCKFILE_STRICT_BLOCKED";

#[derive(Clone, Default)]
pub struct BuildCancelToken {
    cancelled: Arc<AtomicBool>,
    active_pid: Arc<Mutex<Option<u32>>>,
}

impl BuildCancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn set_active_pid(&self, pid: Option<u32>) {
        if let Ok(mut guard) = self.active_pid.lock() {
            *guard = pid;
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let pid = self.active_pid.lock().ok().and_then(|g| *g);
        if let Some(pid) = pid {
            kill_process_tree(pid);
        }
    }
}

#[derive(Clone, Default)]
pub struct BuildCancelRegistry {
    tokens: Arc<Mutex<HashMap<String, BuildCancelToken>>>,
}

impl BuildCancelRegistry {
    pub fn register(&self, project_id: &str) -> BuildCancelToken {
        let token = BuildCancelToken::default();
        if let Ok(mut map) = self.tokens.lock() {
            map.insert(project_id.to_string(), token.clone());
        }
        token
    }

    pub fn unregister(&self, project_id: &str) {
        if let Ok(mut map) = self.tokens.lock() {
            map.remove(project_id);
        }
    }

    pub fn unregister_if_same(&self, project_id: &str, token: &BuildCancelToken) {
        if let Ok(mut map) = self.tokens.lock() {
            let matches = map
                .get(project_id)
                .is_some_and(|cur| Arc::ptr_eq(&cur.cancelled, &token.cancelled));
            if matches {
                map.remove(project_id);
            }
        }
    }

    pub fn cancel(&self, project_id: &str) -> bool {
        let token = self
            .tokens
            .lock()
            .ok()
            .and_then(|map| map.get(project_id).cloned());
        if let Some(t) = token {
            t.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_all(&self) {
        let all: Vec<BuildCancelToken> = self
            .tokens
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        for t in all {
            t.cancel();
        }
    }
}

pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

struct ActivePidGuard<'a> {
    token: &'a BuildCancelToken,
}

impl Drop for ActivePidGuard<'_> {
    fn drop(&mut self) {
        self.token.set_active_pid(None);
    }
}

#[derive(Default)]
struct BuildCleanupState {
    wt_dir: Option<PathBuf>,
    out_dir_rel: String,
    installing_deps: bool,
    partial_bundle_dir: Option<PathBuf>,
}

fn remove_dir_all_with_retry(path: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..4 {
        if !path.exists() {
            return Ok(());
        }
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(180));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("remove_dir_all failed")))
}

fn cleanup_cancelled_build<S: LogSink>(state: &BuildCleanupState, sink: &S) {
    if let Some(ref bundle_dir) = state.partial_bundle_dir {
        if bundle_dir.exists() {
            match remove_dir_all_with_retry(bundle_dir) {
                Ok(()) => sink.log(
                    "warn",
                    &format!("已清理未完成的产物归档目录: {}", bundle_dir.display()),
                ),
                Err(e) => sink.log(
                    "stderr",
                    &format!("清理产物归档目录失败 ({}): {e}", bundle_dir.display()),
                ),
            }
        }
    }

    if let Some(ref wt_dir) = state.wt_dir {
        if !state.out_dir_rel.is_empty() {
            let out_path = wt_dir.join(&state.out_dir_rel);
            if out_path.exists() {
                match remove_dir_all_with_retry(&out_path) {
                    Ok(()) => sink.log(
                        "warn",
                        &format!("已清理本次构建输出目录: {}/", state.out_dir_rel),
                    ),
                    Err(e) => sink.log(
                        "stderr",
                        &format!("清理输出目录 `{}` 失败: {e}", out_path.display()),
                    ),
                }
            }
        }

        if state.installing_deps {
            let marker = wt_dir.join(".fe-packing-lockhash");
            if marker.exists() {
                let _ = std::fs::remove_file(&marker);
                sink.log("warn", "已清除依赖校验标记，下次构建将重新校验并安装依赖");
            }
        }

        // Revert any dirty tracked files (e.g. fallback-modified lockfile) and remove untracked build temp files
        let run_clean_git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.current_dir(wt_dir)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.status();
        };
        run_clean_git(&["checkout", "--", "."]);
        run_clean_git(&[
            "clean",
            "-fd",
            "-e",
            "node_modules",
            "-e",
            ".fe-packing-lockhash",
        ]);
        let _ = clean_untracked_lockfiles(wt_dir);
        sink.log("warn", "已清理隔离工作树中的临时构建文件");
    }
}

pub trait LogSink: Send + Sync {
    fn log(&self, stream: &str, line: &str);
    fn finish(&self, status: &str, exit_code: Option<i32>);
}

pub struct FileAndCallbackLogSink<F: Fn(TaskLogEvent) + Send + Sync> {
    task_id: String,
    environment_id: String,
    file: Mutex<File>,
    callback: F,
}

impl<F: Fn(TaskLogEvent) + Send + Sync> FileAndCallbackLogSink<F> {
    pub fn new(
        task_id: String,
        environment_id: String,
        log_path: &Path,
        callback: F,
    ) -> AppResult<Self> {
        if let Some(parent) = log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(log_path)?;
        Ok(Self {
            task_id,
            environment_id,
            file: Mutex::new(file),
            callback,
        })
    }
}

impl<F: Fn(TaskLogEvent) + Send + Sync> LogSink for FileAndCallbackLogSink<F> {
    fn log(&self, stream: &str, line: &str) {
        let ts = Utc::now().to_rfc3339();
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "[{ts}] [{stream}] {line}");
        }
        (self.callback)(TaskLogEvent {
            task_id: self.task_id.clone(),
            environment_id: self.environment_id.clone(),
            stream: stream.to_string(),
            line: line.to_string(),
            timestamp: ts,
            done: false,
            status: None,
            exit_code: None,
        });
    }

    fn finish(&self, status: &str, exit_code: Option<i32>) {
        let ts = Utc::now().to_rfc3339();
        let (stream, line) = match status {
            "success" => (
                "success",
                format!("✓ 任务成功结束: status={status}, exit_code={exit_code:?}"),
            ),
            "failed" => (
                "stderr",
                format!("✗ 任务失败结束: status={status}, exit_code={exit_code:?}"),
            ),
            "cancelled" => (
                "warn",
                "⊘ 构建已手动停止并完成清理 (status=cancelled)".to_string(),
            ),
            _ => (
                "system",
                format!("任务结束: status={status}, exit_code={exit_code:?}"),
            ),
        };
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "[{ts}] [{stream}] {line}");
        }
        (self.callback)(TaskLogEvent {
            task_id: self.task_id.clone(),
            environment_id: self.environment_id.clone(),
            stream: stream.to_string(),
            line,
            timestamp: ts,
            done: true,
            status: Some(status.to_string()),
            exit_code,
        });
    }
}

pub struct BuildPaths {
    pub worktrees_dir: PathBuf,
    pub artifacts_dir: PathBuf,
    pub logs_dir: PathBuf,
}

#[allow(clippy::too_many_arguments)]
pub fn run_build_task<S: LogSink + 'static>(
    db: &Database,
    locks: &TaskLocks,
    paths: &BuildPaths,
    project_id: &str,
    environment_id: &str,
    branch_name: &str,
    commit_sha: &str,
    operator: &str,
    allow_lockfile_fallback_override: Option<bool>,
    cancel_registry: Option<&BuildCancelRegistry>,
    sink_factory: impl FnOnce(&str, &Path) -> AppResult<Arc<S>>,
) -> AppResult<(TaskRecord, ArtifactRecord)> {
    let _guard = locks.acquire_project(project_id)?;

    struct CancelRegistrationGuard<'a> {
        registry: Option<&'a BuildCancelRegistry>,
        project_id: String,
        token: BuildCancelToken,
    }
    impl Drop for CancelRegistrationGuard<'_> {
        fn drop(&mut self) {
            if let Some(reg) = self.registry {
                reg.unregister_if_same(&self.project_id, &self.token);
            }
        }
    }

    // Register cancel token ONLY after acquiring the exclusive project lock,
    // so concurrent clicks on another environment cannot overwrite or clear an active build's token.
    let cancel = match cancel_registry {
        Some(reg) => reg.register(project_id),
        None => BuildCancelToken::default(),
    };
    let _cancel_guard = CancelRegistrationGuard {
        registry: cancel_registry,
        project_id: project_id.to_string(),
        token: cancel.clone(),
    };

    let project = db.get_project(project_id)?;
    let env = db.get_environment(environment_id)?;
    if env.project_id != project.id {
        return Err(AppError::Validation("环境与项目不匹配".into()));
    }

    let script_name = validate_script_name(&env.script_name)?;
    let out_dir_rel = validate_out_dir(&env.out_dir)?;
    let safe_branch = validate_branch_or_sha(branch_name)?;
    let safe_commit = validate_branch_or_sha(commit_sha)?;

    let repo_path = PathBuf::from(&project.repo_path);
    if !repo_path.exists() {
        return Err(AppError::NotFound(format!(
            "本地仓库路径不存在: {}",
            repo_path.display()
        )));
    }

    let commit_meta = resolve_commit_meta(&repo_path, &safe_commit)?;
    let task_id = Uuid::new_v4().to_string();
    let log_path = paths.logs_dir.join(format!("{task_id}.log"));
    let cmd_summary = format!("{} run {}", project.package_manager, script_name);

    let task = TaskRecord {
        id: task_id.clone(),
        project_id: project.id.clone(),
        environment_id: env.id.clone(),
        task_type: "build".to_string(),
        status: "running".to_string(),
        branch: Some(safe_branch.clone()),
        commit_sha: Some(commit_meta.commit_sha.clone()),
        artifact_id: None,
        operator: operator.to_string(),
        command_summary: cmd_summary.clone(),
        exit_code: None,
        log_path: log_path.to_string_lossy().to_string(),
        remote_version_before: None,
        remote_version_after: None,
        error_message: None,
        started_at: Utc::now().to_rfc3339(),
        finished_at: None,
        duration_ms: None,
    };
    db.insert_task(&task)?;

    let sink = sink_factory(&task_id, &log_path)?;
    let started = Instant::now();

    let mut cleanup_state = BuildCleanupState {
        wt_dir: None,
        out_dir_rel: out_dir_rel.clone(),
        installing_deps: false,
        partial_bundle_dir: None,
    };

    let (allow_lockfile_fallback, fallback_source) = match allow_lockfile_fallback_override {
        Some(true) => (true, "本次构建临时允许非严格降级"),
        Some(false) => (false, "本次构建强制严格锁文件"),
        None if project.allow_lockfile_fallback => (true, "项目已显式开启非严格锁文件降级"),
        None => (false, "默认严格锁文件模式"),
    };

    let result = execute_build_steps(
        db,
        paths,
        &project.id,
        &project.name,
        &repo_path,
        &project.package_manager,
        allow_lockfile_fallback,
        fallback_source,
        &env.id,
        &env.display_name,
        &script_name,
        &out_dir_rel,
        &safe_branch,
        &commit_meta,
        &cancel,
        &mut cleanup_state,
        sink.as_ref(),
    );

    let elapsed_ms = started.elapsed().as_millis() as i64;
    match result {
        Ok(artifact) => {
            db.finish_task(
                &task_id,
                "success",
                Some(0),
                Some(&artifact.id),
                None,
                None,
                None,
                elapsed_ms,
            )?;
            sink.finish("success", Some(0));
            if let Ok(settings) = db.get_app_settings() {
                if let Ok((pruned, _)) = prune_artifacts_for_environment(
                    db,
                    environment_id,
                    settings.artifact_retention_count,
                ) {
                    if pruned > 0 {
                        sink.log(
                            "system",
                            &format!(
                                "已按保留策略清理 {pruned} 份早期归档产物（当前每环境保留最近 {} 份）",
                                settings.artifact_retention_count
                            ),
                        );
                    }
                }
                let _ = prune_task_logs(db, &paths.logs_dir, settings.task_log_retention_count);
            }
            let updated_task = db
                .list_tasks(Some(project_id), Some(environment_id))?
                .into_iter()
                .find(|t| t.id == task_id)
                .unwrap_or(task);
            Ok((updated_task, artifact))
        }
        Err((exit_code, err)) => {
            if cancel.is_cancelled() {
                sink.log(
                    "warn",
                    "收到停止构建指令，正在自动清理本次构建产生的临时文件与半成品...",
                );
                cleanup_cancelled_build(&cleanup_state, sink.as_ref());
                let cancel_msg = "用户手动停止构建，已自动清理本次构建产物".to_string();
                db.finish_task(
                    &task_id,
                    "cancelled",
                    None,
                    None,
                    None,
                    None,
                    Some(&cancel_msg),
                    elapsed_ms,
                )?;
                sink.finish("cancelled", None);
                if let Ok(settings) = db.get_app_settings() {
                    let _ = prune_task_logs(db, &paths.logs_dir, settings.task_log_retention_count);
                }
                return Err(AppError::Build(format!(
                    "{BUILD_CANCELLED_CODE}: {cancel_msg}"
                )));
            }

            let msg = err.to_string();
            sink.log("stderr", &format!("构建中断: {msg}"));
            db.finish_task(
                &task_id,
                "failed",
                exit_code,
                None,
                None,
                None,
                Some(&msg),
                elapsed_ms,
            )?;
            sink.finish("failed", exit_code);
            if let Ok(settings) = db.get_app_settings() {
                let _ = prune_task_logs(db, &paths.logs_dir, settings.task_log_retention_count);
            }
            Err(err)
        }
    }
}

fn check_cancelled(cancel: &BuildCancelToken) -> Result<(), (Option<i32>, AppError)> {
    if cancel.is_cancelled() {
        Err((
            None,
            AppError::Build(format!("{BUILD_CANCELLED_CODE}: 用户已手动停止构建")),
        ))
    } else {
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_build_steps<S: LogSink>(
    db: &Database,
    paths: &BuildPaths,
    project_id: &str,
    project_name: &str,
    repo_path: &Path,
    package_manager: &str,
    allow_lockfile_fallback: bool,
    fallback_source: &str,
    environment_id: &str,
    environment_name: &str,
    script_name: &str,
    out_dir_rel: &str,
    branch_name: &str,
    commit_meta: &crate::models::BranchInfo,
    cancel: &BuildCancelToken,
    cleanup_state: &mut BuildCleanupState,
    sink: &S,
) -> Result<ArtifactRecord, (Option<i32>, AppError)> {
    check_cancelled(cancel)?;
    sink.log(
        "system",
        &format!(
            "开始构建项目 `{project_name}` | 环境 `{environment_name}` ({script_name}) | 分支 `{branch_name}` @ {}",
            commit_meta.short_sha
        ),
    );
    sink.log("system", &format!("Commit 信息: {}", commit_meta.subject));

    sink.log("system", "正在准备隔离构建工作树 (git worktree)...");
    let wt_dir = prepare_isolated_worktree(
        repo_path,
        project_id,
        &commit_meta.commit_sha,
        &paths.worktrees_dir,
    )
    .map_err(|e| (None, e))?;
    cleanup_state.wt_dir = Some(wt_dir.clone());
    check_cancelled(cancel)?;
    sink.log(
        "system",
        &format!("隔离工作树就绪: {}", wt_dir.display()),
    );

    // Verify script exists in the checked-out commit's package.json
    let pkg_json_path = wt_dir.join("package.json");
    let pkg_raw = std::fs::read_to_string(&pkg_json_path)
        .map_err(|e| (None, AppError::Build(format!("读取 package.json 失败: {e}"))))?;
    let pkg: Value = serde_json::from_str(&pkg_raw)
        .map_err(|e| (None, AppError::Build(format!("解析 package.json 失败: {e}"))))?;

    let script_cmd = pkg
        .get("scripts")
        .and_then(|s| s.get(script_name))
        .and_then(|v| v.as_str());
    let Some(script_cmd) = script_cmd else {
        return Err((
            None,
            AppError::Build(format!(
                "所选 commit ({}) 的 package.json 中不存在脚本 `{script_name}`，已中止（不会退回通用 build）",
                commit_meta.short_sha
            )),
        ));
    };
    sink.log(
        "system",
        &format!("已核验脚本 `{script_name}` => `{script_cmd}`"),
    );

    let configured_mem_mb = db
        .get_app_settings()
        .map(|s| s.build_node_memory_mb)
        .unwrap_or(0);
    let process_node_opts = std::env::var("NODE_OPTIONS").ok();
    let registry_node_opts = if process_node_opts
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        read_windows_registry_node_options()
    } else {
        None
    };
    let (effective_node_opts, node_opts_source) = resolve_effective_node_options(
        process_node_opts.as_deref(),
        registry_node_opts.as_deref(),
        configured_mem_mb,
    );
    match effective_node_opts.as_deref() {
        Some(opts) => sink.log(
            "system",
            &format!("构建环境变量 NODE_OPTIONS={opts}（来源：{node_opts_source}）"),
        ),
        None => sink.log(
            "system",
            "构建环境变量 NODE_OPTIONS: 未设置（使用 Node.js 默认堆内存上限）",
        ),
    }

    // Dependency check: enforce strict lockfile install (`pnpm install --frozen-lockfile` / `npm ci`)
    // by default. Non-strict fallback (outdated or missing lockfile) runs ONLY when explicitly opted in.
    if allow_lockfile_fallback {
        sink.log(
            "warn",
            &format!("⚠ 锁文件策略：允许非严格降级（来源：{fallback_source}，存在依赖漂移风险）"),
        );
    } else {
        sink.log(
            "system",
            &format!("锁文件策略：严格模式（来源：{fallback_source}）"),
        );
    }

    // Remove any untracked/gitignored leftover lockfiles in the worktree so lockfile detection
    // reflects strictly what is committed in the target commit.
    let cleaned_untracked = clean_untracked_lockfiles(&wt_dir);
    if !cleaned_untracked.is_empty() {
        sink.log(
            "warn",
            &format!(
                "已清理隔离工作树中未被 Git 跟踪的遗留锁文件：{}",
                cleaned_untracked.join(", ")
            ),
        );
    }
    let tracked_lockfiles = list_tracked_lockfiles(&wt_dir);

    let lockfile_name = if package_manager == "npm" {
        "package-lock.json"
    } else {
        "pnpm-lock.yaml"
    };
    let lock_path = wt_dir.join(lockfile_name);
    let strict_lockfile_install = lock_path.exists();

    if !strict_lockfile_install && !allow_lockfile_fallback {
        let reason = if !tracked_lockfiles.is_empty() {
            format!(
                "严格锁文件校验失败：当前项目配置为 `{package_manager}`，但该 commit 中未提交 `{lockfile_name}`（检测到 Git 已跟踪：{}）。建议点击「重扫」切换包管理器，或将 `{lockfile_name}` 提交到 Git；如确需临时兼容，可显式开启「允许非严格锁文件降级」后重试",
                tracked_lockfiles.join("、")
            )
        } else {
            format!(
                "严格锁文件校验失败：该 commit 中未提交 `{lockfile_name}`（Git 仓库未跟踪任何锁文件），已中止构建以防依赖版本漂移。建议在仓库生成并提交 `{lockfile_name}`；如确需临时兼容，可显式开启「允许非严格锁文件降级」后重试"
            )
        };
        sink.log("warn", &format!("⚠ {reason}"));
        return Err((
            None,
            AppError::Build(format!("{LOCKFILE_STRICT_BLOCKED_CODE}: {reason}")),
        ));
    }

    let current_lock_hash = if strict_lockfile_install {
        sha256_file(&lock_path).map_err(|e| (None, e))?
    } else {
        "no-lockfile".to_string()
    };
    let current_pkg_hash = sha256_file(&pkg_json_path).map_err(|e| (None, e))?;

    let marker_path = wt_dir.join(".fe-packing-lockhash");
    let prev_marker = std::fs::read_to_string(&marker_path).ok();
    let node_modules_exists = wt_dir.join("node_modules").exists();
    let (strict_marker, fallback_marker) =
        compute_dependency_markers(package_manager, &current_lock_hash, &current_pkg_hash);

    if strict_lockfile_install
        && node_modules_exists
        && prev_marker.as_deref() == Some(strict_marker.as_str())
    {
        sink.log("system", "依赖与锁文件校验一致，跳过依赖安装");
    } else if allow_lockfile_fallback
        && node_modules_exists
        && prev_marker.as_deref() == Some(fallback_marker.as_str())
    {
        sink.log(
            "warn",
            &format!(
                "⚠ 依赖与清单校验一致，跳过依赖安装（当前依赖由非严格锁文件降级安装生成，建议尽快在项目中同步更新并提交 `{lockfile_name}` 并恢复严格模式）"
            ),
        );
    } else {
        check_cancelled(cancel)?;
        cleanup_state.installing_deps = true;
        let mut used_fallback = false;

        if strict_lockfile_install {
            let install_args: Vec<&str> = if package_manager == "npm" {
                vec!["ci"]
            } else {
                vec!["install", "--frozen-lockfile"]
            };
            sink.log(
                "system",
                &format!(
                    "需要安装依赖（node_modules 存在={node_modules_exists}），执行严格安装 `{} {}`...",
                    package_manager,
                    install_args.join(" ")
                ),
            );
            let (code, install_output) = run_pkg_command_with_capture(
                &wt_dir,
                package_manager,
                &install_args,
                effective_node_opts.as_deref(),
                cancel,
                sink,
            )
            .map_err(|e| (None, e))?;
            check_cancelled(cancel)?;

            if code != 0 {
                if is_lockfile_outdated_error(package_manager, &install_output) {
                    if allow_lockfile_fallback {
                        let fb_args = fallback_install_args(package_manager);
                        sink.log(
                            "warn",
                            &format!(
                                "⚠ 检测到 `{lockfile_name}` 与 `package.json` 不同步，严格安装失败（退出码 {code}），已按显式开启的非严格降级模式执行 `{} {}`（改动仅限隔离工作树，不影响本地仓库；建议后续在项目中重新安装并提交 `{lockfile_name}`）",
                                package_manager,
                                fb_args.join(" ")
                            ),
                        );
                        let fb_code = run_pkg_command(
                            &wt_dir,
                            package_manager,
                            &fb_args,
                            effective_node_opts.as_deref(),
                            cancel,
                            sink,
                        )
                        .map_err(|e| (None, e))?;
                        check_cancelled(cancel)?;
                        if fb_code != 0 {
                            return Err((
                                Some(fb_code),
                                AppError::Build(format!("降级依赖安装失败，退出码 {fb_code}")),
                            ));
                        }
                        used_fallback = true;
                        sink.log(
                            "warn",
                            &format!(
                                "⚠ 降级依赖安装已完成，将继续执行构建；请尽快同步提交 `{lockfile_name}` 以恢复严格锁定"
                            ),
                        );
                    } else {
                        let reason = format!(
                            "严格锁文件校验失败：检测到 `{lockfile_name}` 与 `package.json` 不同步或配置不匹配（退出码 {code}）。请在仓库重新安装并提交最新 `{lockfile_name}`；如确需临时兼容，可显式开启「允许非严格锁文件降级」后重试"
                        );
                        sink.log("warn", &format!("⚠ {reason}"));
                        return Err((
                            Some(code),
                            AppError::Build(format!("{LOCKFILE_STRICT_BLOCKED_CODE}: {reason}")),
                        ));
                    }
                } else {
                    return Err((
                        Some(code),
                        AppError::Build(format!("依赖安装失败，退出码 {code}")),
                    ));
                }
            }
        } else {
            // Only reachable when `allow_lockfile_fallback` is explicitly true and commit has no lockfile
            let fb_args = fallback_install_args(package_manager);
            sink.log(
                "warn",
                &format!(
                    "⚠ 当前 commit 未提交 `{lockfile_name}`，按显式开启的非严格降级模式执行 `{} {}`（改动仅限隔离工作树，存在依赖版本漂移风险；建议尽快在仓库提交 `{lockfile_name}`）",
                    package_manager,
                    fb_args.join(" ")
                ),
            );
            let fb_code = run_pkg_command(
                &wt_dir,
                package_manager,
                &fb_args,
                effective_node_opts.as_deref(),
                cancel,
                sink,
            )
            .map_err(|e| (None, e))?;
            check_cancelled(cancel)?;
            if fb_code != 0 {
                return Err((
                    Some(fb_code),
                    AppError::Build(format!("非严格依赖安装失败，退出码 {fb_code}")),
                ));
            }
            // Remove any untracked lockfile generated during non-strict install so future builds stay deterministic
            let _ = clean_untracked_lockfiles(&wt_dir);
            used_fallback = true;
            sink.log(
                "warn",
                &format!(
                    "⚠ 非严格依赖安装已完成，将继续执行构建；请尽快在项目中生成并提交 `{lockfile_name}` 以恢复严格锁定"
                ),
            );
        }

        let marker_to_write = if used_fallback {
            &fallback_marker
        } else {
            &strict_marker
        };
        std::fs::write(&marker_path, marker_to_write)
            .map_err(|e| (None, AppError::Io(e)))?;
        cleanup_state.installing_deps = false;
    }

    check_cancelled(cancel)?;
    sink.log(
        "system",
        &format!("执行构建命令: {package_manager} run {script_name}"),
    );
    let build_code = run_pkg_command(
        &wt_dir,
        package_manager,
        &["run", script_name],
        effective_node_opts.as_deref(),
        cancel,
        sink,
    )
    .map_err(|e| (None, e))?;
    check_cancelled(cancel)?;
    if build_code != 0 {
        return Err((
            Some(build_code),
            AppError::Build(format!(
                "构建脚本 `{script_name}` 失败，退出码 {build_code}"
            )),
        ));
    }

    let out_path = wt_dir.join(out_dir_rel);
    if !out_path.exists() || !out_path.is_dir() {
        return Err((
            Some(build_code),
            AppError::Build(format!(
                "构建完成但未找到输出目录 `{out_dir_rel}` ({})",
                out_path.display()
            )),
        ));
    }
    if !out_path.join("index.html").exists() {
        return Err((
            Some(build_code),
            AppError::Build(format!(
                "输出目录 `{out_dir_rel}` 缺少入口文件 `index.html`，拒绝归档"
            )),
        ));
    }

    check_cancelled(cancel)?;
    sink.log("system", "正在归档构建产物并计算 SHA-256 校验清单...");
    let artifact = archive_build_output(
        paths,
        project_id,
        project_name,
        environment_id,
        environment_name,
        branch_name,
        commit_meta,
        script_name,
        package_manager,
        out_dir_rel,
        &out_path,
        cancel,
        cleanup_state,
    )
    .map_err(|e| (Some(build_code), e))?;

    check_cancelled(cancel)?;
    db.insert_artifact(&artifact)
        .map_err(|e| (Some(build_code), e))?;
    cleanup_state.partial_bundle_dir = None;

    sink.log(
        "success",
        &format!(
            "✓ 构建成功 · 产物归档完成: {} 文件，总计 {} 字节 | SHA256={} | {}",
            artifact.file_count,
            artifact.total_bytes,
            &artifact.archive_sha256[..12],
            artifact.archive_path
        ),
    );
    Ok(artifact)
}

pub fn resolve_pkg_executable(pkg_mgr: &str) -> String {
    let base = if pkg_mgr == "npm" { "npm" } else { "pnpm" };
    #[cfg(windows)]
    {
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                for ext in ["exe", "cmd", "bat"] {
                    let candidate = dir.join(format!("{base}.{ext}"));
                    if candidate.is_file() {
                        return candidate.to_string_lossy().to_string();
                    }
                }
            }
        }
        format!("{base}.cmd")
    }
    #[cfg(not(windows))]
    {
        base.to_string()
    }
}

#[cfg(windows)]
fn read_registry_env_string(root: windows_sys::Win32::System::Registry::HKEY, subkey: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut bytes_len: u32 = 0;

    let status = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            name_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes_len,
        )
    };
    if status != 0 || bytes_len < 2 {
        return None;
    }

    let mut buf: Vec<u16> = vec![0; (bytes_len as usize).div_ceil(2)];
    let status2 = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            name_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut bytes_len,
        )
    };
    if status2 != 0 {
        return None;
    }
    let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let val = String::from_utf16_lossy(&buf[..nul_pos]).trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn read_windows_registry_node_options_with_source() -> Option<(String, &'static str)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        if let Some(user_val) = read_registry_env_string(HKEY_CURRENT_USER, "Environment", "NODE_OPTIONS") {
            return Some((user_val, "Windows 用户注册表"));
        }
        if let Some(sys_val) = read_registry_env_string(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            "NODE_OPTIONS",
        ) {
            return Some((sys_val, "Windows 系统注册表"));
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn read_windows_registry_node_options() -> Option<String> {
    read_windows_registry_node_options_with_source().map(|(v, _)| v)
}

pub fn parse_max_old_space_size_mb(opts: &str) -> Option<u32> {
    let tokens: Vec<&str> = opts.split_whitespace().collect();
    let mut found = None;
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = tokens[idx];
        if let Some(val) = tok.strip_prefix("--max-old-space-size=") {
            if let Ok(n) = val.trim().parse::<u32>() {
                if n > 0 {
                    found = Some(n);
                }
            }
        } else if tok == "--max-old-space-size" && idx + 1 < tokens.len() {
            if let Ok(n) = tokens[idx + 1].trim().parse::<u32>() {
                if n > 0 {
                    found = Some(n);
                }
            }
            idx += 1;
        }
        idx += 1;
    }
    found
}

fn probe_default_node_v8_heap_limit_mb() -> Option<u32> {
    static CACHED_LIMIT: OnceLock<Option<u32>> = OnceLock::new();
    *CACHED_LIMIT.get_or_init(|| {
        let mut cmd = Command::new("node");
        cmd.args([
            "-e",
            "console.log(Math.round(require('v8').getHeapStatistics().heap_size_limit / 1024 / 1024))",
        ])
        .env_remove("NODE_OPTIONS")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
    })
}

#[derive(Debug, Clone)]
pub struct DetectedSystemNodeMemory {
    pub memory_mb: Option<u32>,
    pub source: String,
    pub node_options: Option<String>,
}

pub fn detect_system_node_memory() -> DetectedSystemNodeMemory {
    let proc_opts = std::env::var("NODE_OPTIONS")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (opts, source_label) = match proc_opts {
        Some(v) => (Some(v), "当前进程环境变量"),
        None => match read_windows_registry_node_options_with_source() {
            Some((v, src)) => (Some(v), src),
            None => (None, "Node.js 默认上限"),
        },
    };

    if let Some(ref raw_opts) = opts {
        if let Some(mb) = parse_max_old_space_size_mb(raw_opts) {
            return DetectedSystemNodeMemory {
                memory_mb: Some(mb),
                source: source_label.to_string(),
                node_options: Some(raw_opts.clone()),
            };
        }
    }

    let default_mb = probe_default_node_v8_heap_limit_mb();
    DetectedSystemNodeMemory {
        memory_mb: default_mb,
        source: "Node.js 默认上限".to_string(),
        node_options: opts,
    }
}

pub fn resolve_node_options_from_db(db: &Database) -> Option<String> {
    let configured_mem_mb = db
        .get_app_settings()
        .map(|s| s.build_node_memory_mb)
        .unwrap_or(0);
    let process_node_opts = std::env::var("NODE_OPTIONS").ok();
    let registry_node_opts = if process_node_opts
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        read_windows_registry_node_options()
    } else {
        None
    };
    let (opts, _) = resolve_effective_node_options(
        process_node_opts.as_deref(),
        registry_node_opts.as_deref(),
        configured_mem_mb,
    );
    opts
}

pub fn resolve_effective_node_options(
    process_val: Option<&str>,
    registry_val: Option<&str>,
    configured_mb: u32,
) -> (Option<String>, &'static str) {
    let proc_clean = process_val.map(str::trim).filter(|s| !s.is_empty());
    let reg_clean = registry_val.map(str::trim).filter(|s| !s.is_empty());

    let (base, mut source) = match (proc_clean, reg_clean) {
        (Some(p), _) => (Some(p.to_string()), "当前进程继承"),
        (None, Some(r)) => (Some(r.to_string()), "Windows 注册表回读"),
        (None, None) => (None, "默认"),
    };

    if configured_mb > 0 {
        let mem_flag = format!("--max-old-space-size={configured_mb}");
        let merged = match base {
            Some(existing) => {
                let mut tokens: Vec<String> = existing
                    .split_whitespace()
                    .filter(|t| !t.starts_with("--max-old-space-size="))
                    .map(ToString::to_string)
                    .collect();
                tokens.push(mem_flag);
                tokens.join(" ")
            }
            None => mem_flag,
        };
        source = "FE Packing 全局构建内存配置";
        return (Some(merged), source);
    }

    (base, source)
}

fn compute_dependency_markers(
    package_manager: &str,
    lock_hash: &str,
    pkg_hash: &str,
) -> (String, String) {
    let base = format!("{package_manager}:{lock_hash}:{pkg_hash}");
    (format!("{base}|strict"), format!("{base}|fallback"))
}

fn fallback_install_args(pkg_mgr: &str) -> Vec<&'static str> {
    if pkg_mgr == "npm" {
        vec!["install", "--no-audit", "--no-fund"]
    } else {
        vec!["install", "--no-frozen-lockfile"]
    }
}

fn is_lockfile_outdated_error(pkg_mgr: &str, output: &str) -> bool {
    if pkg_mgr == "npm" {
        let lower = output.to_ascii_lowercase();
        (lower.contains("package.json")
            && lower.contains("package-lock.json")
            && lower.contains("in sync"))
            || (lower.contains("update your lock file") && lower.contains("npm install"))
            || lower.contains("invalid: lock file's")
            || (lower.contains("npm ci") && lower.contains("from lock file"))
    } else {
        if output.contains("ERR_PNPM_OUTDATED_LOCKFILE")
            || output.contains("ERR_PNPM_LOCKFILE_CONFIG_MISMATCH")
        {
            return true;
        }
        let lower = output.to_ascii_lowercase();
        lower.contains("frozen-lockfile")
            && (lower.contains("not up to date")
                || lower.contains("outdated")
                || lower.contains("doesn't match")
                || lower.contains("does not match"))
    }
}

struct BoundedOutputCapture {
    head: Vec<String>,
    tail: VecDeque<String>,
}

impl BoundedOutputCapture {
    const MAX_HEAD_LINES: usize = 100;
    const MAX_TAIL_LINES: usize = 100;
    const MAX_LINE_BYTES: usize = 512;

    fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
        }
    }

    fn push(&mut self, line: &str) {
        let clipped = if line.len() > Self::MAX_LINE_BYTES {
            let mut end = Self::MAX_LINE_BYTES;
            while end > 0 && !line.is_char_boundary(end) {
                end -= 1;
            }
            &line[..end]
        } else {
            line
        };
        let owned = clipped.to_string();
        if self.head.len() < Self::MAX_HEAD_LINES {
            self.head.push(owned);
        } else {
            if self.tail.len() >= Self::MAX_TAIL_LINES {
                self.tail.pop_front();
            }
            self.tail.push_back(owned);
        }
    }

    fn combined(&self) -> String {
        let mut out = String::new();
        for l in &self.head {
            out.push_str(l);
            out.push('\n');
        }
        for l in &self.tail {
            out.push_str(l);
            out.push('\n');
        }
        out
    }
}

fn run_pkg_command<S: LogSink>(
    cwd: &Path,
    pkg_mgr: &str,
    args: &[&str],
    effective_node_options: Option<&str>,
    cancel: &BuildCancelToken,
    sink: &S,
) -> AppResult<i32> {
    let (code, _) = run_pkg_command_internal(
        cwd,
        pkg_mgr,
        args,
        effective_node_options,
        cancel,
        sink,
        false,
    )?;
    Ok(code)
}

fn run_pkg_command_with_capture<S: LogSink>(
    cwd: &Path,
    pkg_mgr: &str,
    args: &[&str],
    effective_node_options: Option<&str>,
    cancel: &BuildCancelToken,
    sink: &S,
) -> AppResult<(i32, String)> {
    run_pkg_command_internal(
        cwd,
        pkg_mgr,
        args,
        effective_node_options,
        cancel,
        sink,
        true,
    )
}

fn run_pkg_command_internal<S: LogSink>(
    cwd: &Path,
    pkg_mgr: &str,
    args: &[&str],
    effective_node_options: Option<&str>,
    cancel: &BuildCancelToken,
    sink: &S,
    capture_output: bool,
) -> AppResult<(i32, String)> {
    if cancel.is_cancelled() {
        return Err(AppError::Build(format!(
            "{BUILD_CANCELLED_CODE}: 用户已手动停止构建"
        )));
    }

    let bin = resolve_pkg_executable(pkg_mgr);
    let mut cmd = Command::new(&bin);
    cmd.current_dir(cwd)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(opts) = effective_node_options.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.env("NODE_OPTIONS", opts);
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| AppError::Build(format!("无法启动 `{bin}`: {e}")))?;
    let pid = child.id();
    cancel.set_active_pid(Some(pid));
    let _pid_guard = ActivePidGuard { token: cancel };

    if cancel.is_cancelled() {
        kill_process_tree(pid);
        let _ = child.wait();
        return Err(AppError::Build(format!(
            "{BUILD_CANCELLED_CODE}: 用户已手动停止构建"
        )));
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let captured = capture_output.then(|| Mutex::new(BoundedOutputCapture::new()));

    std::thread::scope(|scope| {
        if let Some(out) = stdout {
            let cap_ref = captured.as_ref();
            scope.spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(m) = cap_ref {
                        if let Ok(mut buf) = m.lock() {
                            buf.push(&line);
                        }
                    }
                    sink.log("stdout", &line);
                }
            });
        }
        if let Some(err) = stderr {
            let cap_ref = captured.as_ref();
            scope.spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(m) = cap_ref {
                        if let Ok(mut buf) = m.lock() {
                            buf.push(&line);
                        }
                    }
                    sink.log("stderr", &line);
                }
            });
        }
    });

    let status = child
        .wait()
        .map_err(|e| AppError::Build(format!("等待 `{bin}` 进程失败: {e}")))?;
    let text = captured
        .and_then(|m| m.into_inner().ok())
        .map(|b| b.combined())
        .unwrap_or_default();
    Ok((status.code().unwrap_or(-1), text))
}

#[allow(clippy::too_many_arguments)]
fn archive_build_output(
    paths: &BuildPaths,
    project_id: &str,
    project_name: &str,
    environment_id: &str,
    environment_name: &str,
    branch: &str,
    commit_meta: &crate::models::BranchInfo,
    script_name: &str,
    package_manager: &str,
    out_dir_rel: &str,
    out_dir: &Path,
    cancel: &BuildCancelToken,
    cleanup_state: &mut BuildCleanupState,
) -> AppResult<ArtifactRecord> {
    let artifact_id = Uuid::new_v4().to_string();
    let built_at = Utc::now();
    let ts_folder = built_at.format("%Y%m%d-%H%M%S").to_string();

    let proj_slug = sanitize_slug(project_name);
    let env_slug = sanitize_slug(script_name);
    let bundle_dir = paths
        .artifacts_dir
        .join(proj_slug)
        .join(env_slug)
        .join(format!("{}_{}_{}", ts_folder, commit_meta.short_sha, &artifact_id[..8]));
    cleanup_state.partial_bundle_dir = Some(bundle_dir.clone());
    std::fs::create_dir_all(&bundle_dir)?;

    let archive_path = bundle_dir.join("payload.tar.gz");
    let manifest_path = bundle_dir.join("manifest.json");

    let mut files = Vec::new();
    let mut total_bytes: u64 = 0;

    {
        let tar_gz = File::create(&archive_path)?;
        let enc = GzEncoder::new(tar_gz, Compression::default());
        let mut tar = tar::Builder::new(enc);

        let mut entries: Vec<PathBuf> = WalkDir::new(out_dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect();
        entries.sort();

        for file_path in entries {
            if cancel.is_cancelled() {
                return Err(AppError::Build(format!(
                    "{BUILD_CANCELLED_CODE}: 用户已手动停止构建"
                )));
            }
            let rel = file_path
                .strip_prefix(out_dir)
                .map_err(|e| AppError::Build(format!("计算产物相对路径失败: {e}")))?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");

            let meta = std::fs::metadata(&file_path)?;
            let bytes = meta.len();
            total_bytes += bytes;
            let sha = sha256_file(&file_path)?;

            tar.append_path_with_name(&file_path, &rel_posix)?;
            files.push(ArtifactFileEntry {
                rel_path: rel_posix,
                bytes,
                sha256: sha,
            });
        }
        let enc = tar.into_inner()?;
        enc.finish()?;
    }

    if files.is_empty() {
        return Err(AppError::Build("构建输出目录为空，未归档任何文件".into()));
    }

    let archive_sha256 = sha256_file(&archive_path)?;
    let built_at_iso = built_at.to_rfc3339();

    let manifest = ArtifactManifest {
        artifact_id: artifact_id.clone(),
        project_id: project_id.to_string(),
        project_name: project_name.to_string(),
        environment_id: environment_id.to_string(),
        environment_name: environment_name.to_string(),
        branch: branch.to_string(),
        commit_sha: commit_meta.commit_sha.clone(),
        commit_short_sha: commit_meta.short_sha.clone(),
        commit_message: commit_meta.subject.clone(),
        commit_author: commit_meta.author.clone(),
        script_name: script_name.to_string(),
        package_manager: package_manager.to_string(),
        out_dir: out_dir_rel.to_string(),
        built_at: built_at_iso.clone(),
        archive_sha256: archive_sha256.clone(),
        file_count: files.len(),
        total_bytes,
        files,
    };

    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;

    Ok(ArtifactRecord {
        id: artifact_id,
        project_id: project_id.to_string(),
        environment_id: environment_id.to_string(),
        branch: branch.to_string(),
        commit_sha: commit_meta.commit_sha.clone(),
        commit_short_sha: commit_meta.short_sha.clone(),
        commit_message: commit_meta.subject.clone(),
        commit_author: commit_meta.author.clone(),
        script_name: script_name.to_string(),
        package_manager: package_manager.to_string(),
        archive_path: archive_path.to_string_lossy().to_string(),
        manifest_path: manifest_path.to_string_lossy().to_string(),
        archive_sha256,
        file_count: manifest.file_count as i64,
        total_bytes: total_bytes as i64,
        built_at: built_at_iso,
    })
}

pub fn sha256_file(path: &Path) -> AppResult<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn sanitize_slug(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{EnvironmentInput, SaveProjectWithEnvsInput};
    use tempfile::TempDir;

    struct VecSink {
        logs: Mutex<Vec<String>>,
    }
    impl VecSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                logs: Mutex::new(Vec::new()),
            })
        }
    }
    impl LogSink for VecSink {
        fn log(&self, _stream: &str, line: &str) {
            self.logs.lock().unwrap().push(line.to_string());
        }
        fn finish(&self, _status: &str, _exit_code: Option<i32>) {}
    }

    fn init_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "master"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Tester"]);
        run(&["add", "."]);
        run(&["commit", "-m", "initial commit"]);
    }

    #[test]
    fn builds_isolated_worktree_and_fails_when_script_missing() {
        let tmp = TempDir::new().unwrap();
        let repo_dir = tmp.path().join("demo-repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::write(
            repo_dir.join("package.json"),
            r#"{
                "name": "demo-repo",
                "scripts": {
                    "build": "node -e \"console.log('generic')\"",
                    "build:207": "node -e \"const fs=require('fs');fs.mkdirSync('dist',{recursive:true});fs.writeFileSync('dist/index.html','<h1>207</h1>');\""
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            repo_dir.join("package-lock.json"),
            r#"{"name":"demo-repo","lockfileVersion":3,"requires":true,"packages":{"":{"name":"demo-repo"}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(repo_dir.join("node_modules")).unwrap();
        init_git_repo(&repo_dir);

        let data_dir = tmp.path().join("app-data");
        let db = Database::open(&data_dir.join("fe.db")).unwrap();
        let locks = TaskLocks::default();
        let paths = BuildPaths {
            worktrees_dir: data_dir.join("worktrees"),
            artifacts_dir: data_dir.join("artifacts"),
            logs_dir: data_dir.join("logs"),
        };

        let proj = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "demo-repo".into(),
                repo_path: repo_dir.to_string_lossy().to_string(),
                remote_name: "origin".into(),
                package_manager: "npm".into(),
                detected_package_manager: "npm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![
                    EnvironmentInput {
                        id: None,
                        script_name: "build:207".into(),
                        display_name: "207".into(),
                        is_prod: false,
                        out_dir: "dist".into(),
                        default_branch: None,
                        server_id: None,
                        remote_dir: None,
                        health_check_url: None,
                        enabled: true,
                        sort_order: 0,
                    },
                    EnvironmentInput {
                        id: None,
                        script_name: "build:missing".into(),
                        display_name: "missing".into(),
                        is_prod: false,
                        out_dir: "dist".into(),
                        default_branch: None,
                        server_id: None,
                        remote_dir: None,
                        health_check_url: None,
                        enabled: true,
                        sort_order: 1,
                    },
                ],
            })
            .unwrap();

        let envs = db.list_environments(&proj.id).unwrap();
        let env207 = envs.iter().find(|e| e.script_name == "build:207").unwrap();
        let env_missing = envs
            .iter()
            .find(|e| e.script_name == "build:missing")
            .unwrap();

        // 1. Valid script builds & archives
        let (_task, art) = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env207.id,
            "master",
            "master",
            "tester",
            None,
            None,
            |_, _| Ok(VecSink::new()),
        )
        .unwrap();
        assert!(Path::new(&art.archive_path).exists());
        assert!(Path::new(&art.manifest_path).exists());
        assert_eq!(art.branch, "master");
        assert_eq!(art.file_count, 1);
        // Ensure original repo has NO dist/ created
        assert!(!repo_dir.join("dist").exists());

        // 2. Missing script errors without falling back to `build`
        let res = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env_missing.id,
            "master",
            "master",
            "tester",
            None,
            None,
            |_, _| Ok(VecSink::new()),
        );
        assert!(res.is_err());
    }

    #[test]
    fn merges_and_overrides_node_options_memory_limit() {
        let (v, src) = resolve_effective_node_options(Some(""), Some("--max-old-space-size=8192"), 0);
        assert_eq!(v.as_deref(), Some("--max-old-space-size=8192"));
        assert_eq!(src, "Windows 注册表回读");

        let (v2, src2) = resolve_effective_node_options(
            Some("--dns-result-order=ipv4first --max-old-space-size=4096"),
            None,
            12288,
        );
        assert_eq!(
            v2.as_deref(),
            Some("--dns-result-order=ipv4first --max-old-space-size=12288")
        );
        assert_eq!(src2, "FE Packing 全局构建内存配置");

        let (v3, _) = resolve_effective_node_options(None, None, 0);
        assert_eq!(v3, None);

        assert_eq!(parse_max_old_space_size_mb("--max-old-space-size=8192"), Some(8192));
        assert_eq!(
            parse_max_old_space_size_mb("--dns-result-order=ipv4first --max-old-space-size 12288"),
            Some(12288)
        );
        assert_eq!(parse_max_old_space_size_mb("--max-old-space-size=4096 --max-old-space-size=8192"), Some(8192));
        assert_eq!(parse_max_old_space_size_mb("--trace-warnings"), None);
    }

    #[test]
    fn detects_lockfile_outdated_errors_precisely() {
        let pnpm_real_err = concat!(
            "\u{2009}ERR_PNPM_OUTDATED_LOCKFILE\u{2009} Cannot install with \"frozen-lockfile\" because pnpm-lock.yaml is not up to date with <ROOT>\\package.json\n",
            "Failure reason:\n",
            "* 2 dependencies are mismatched:\n",
            "  - @vitejs/plugin-vue (lockfile: ^5.0.5, manifest: ^6.0.3)\n"
        );
        assert!(is_lockfile_outdated_error("pnpm", pnpm_real_err));
        assert!(is_lockfile_outdated_error(
            "pnpm",
            "ERR_PNPM_LOCKFILE_CONFIG_MISMATCH overrides changed"
        ));
        assert!(!is_lockfile_outdated_error(
            "pnpm",
            "ERR_PNPM_FETCH_404 GET https://registry.npmjs.org/nonexistent: Not Found - 404"
        ));
        assert!(!is_lockfile_outdated_error(
            "pnpm",
            "ERR_PNPM_META_FETCH_FAIL request failed, reason: getaddrinfo ENOTFOUND"
        ));

        let npm_real_err = "\
npm error code EUSAGE\n\
npm error `npm ci` can only install packages when your package.json and package-lock.json or npm-shrinkwrap.json are in sync. Please update your lock file with `npm install` before continuing.\n";
        assert!(is_lockfile_outdated_error("npm", npm_real_err));
        assert!(is_lockfile_outdated_error(
            "npm",
            "npm error Invalid: lock file's vite@5.0.0 does not satisfy vite@6.0.0"
        ));
        assert!(!is_lockfile_outdated_error(
            "npm",
            "npm error code ENOTFOUND\nnpm error network request failed"
        ));

        assert_eq!(
            fallback_install_args("pnpm"),
            vec!["install", "--no-frozen-lockfile"]
        );
        assert_eq!(
            fallback_install_args("npm"),
            vec!["install", "--no-audit", "--no-fund"]
        );
    }

    #[test]
    fn bounded_output_capture_preserves_head_and_tail_and_utf8() {
        let mut cap = BoundedOutputCapture::new();
        cap.push("ERR_PNPM_OUTDATED_LOCKFILE header error");
        for i in 0..300 {
            cap.push(&format!("  - dep-{i} (lockfile: ^1.0.0, manifest: ^2.0.0)"));
        }
        // Push an oversized multi-byte UTF-8 string to verify safe char-boundary slicing
        let long_cjk = "中文错误日志".repeat(200);
        cap.push(&long_cjk);
        cap.push("final tail line");

        let text = cap.combined();
        assert!(text.contains("ERR_PNPM_OUTDATED_LOCKFILE header error"));
        assert!(text.contains("final tail line"));
        assert!(is_lockfile_outdated_error("pnpm", &text));
    }

    #[test]
    fn dependency_markers_track_lockfile_manifest_and_mode() {
        let (strict1, fb1) = compute_dependency_markers("pnpm", "lockA", "pkgA");
        let (strict2, _) = compute_dependency_markers("pnpm", "lockA", "pkgB");
        assert_ne!(strict1, fb1);
        assert_ne!(strict1, strict2);
        assert!(strict1.ends_with("|strict"));
        assert!(fb1.ends_with("|fallback"));
    }

    #[test]
    fn cancels_running_build_and_cleans_up_partial_output() {
        let tmp = TempDir::new().unwrap();
        let repo_dir = tmp.path().join("cancel-demo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::write(
            repo_dir.join("package.json"),
            r#"{
                "name": "cancel-demo",
                "scripts": {
                    "build:slow": "node -e \"const fs=require('fs');fs.mkdirSync('dist',{recursive:true});fs.writeFileSync('dist/partial.txt','half');console.log('STARTED_SLOW_BUILD');setTimeout(()=>{}, 30000);\""
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            repo_dir.join("package-lock.json"),
            r#"{"name":"cancel-demo","lockfileVersion":3,"requires":true,"packages":{"":{"name":"cancel-demo"}}}"#,
        )
        .unwrap();
        init_git_repo(&repo_dir);

        let data_dir = tmp.path().join("app-data");
        let db = Database::open(&data_dir.join("fe.db")).unwrap();
        let locks = TaskLocks::default();
        let paths = BuildPaths {
            worktrees_dir: data_dir.join("worktrees"),
            artifacts_dir: data_dir.join("artifacts"),
            logs_dir: data_dir.join("logs"),
        };

        let proj = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "cancel-demo".into(),
                repo_path: repo_dir.to_string_lossy().to_string(),
                remote_name: "origin".into(),
                package_manager: "npm".into(),
                detected_package_manager: "npm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build:slow".into(),
                    display_name: "slow".into(),
                    is_prod: false,
                    out_dir: "dist".into(),
                    default_branch: None,
                    server_id: None,
                    remote_dir: None,
                    health_check_url: None,
                    enabled: true,
                    sort_order: 0,
                }],
            })
            .unwrap();
        let env = db.list_environments(&proj.id).unwrap().pop().unwrap();

        let registry = BuildCancelRegistry::default();

        struct CancelOnMarkerSink {
            registry: BuildCancelRegistry,
            project_id: String,
            triggered: AtomicBool,
        }
        impl LogSink for CancelOnMarkerSink {
            fn log(&self, _stream: &str, line: &str) {
                if line.contains("STARTED_SLOW_BUILD")
                    && !self.triggered.swap(true, Ordering::SeqCst)
                {
                    let reg = self.registry.clone();
                    let pid = self.project_id.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(120));
                        reg.cancel(&pid);
                    });
                }
            }
            fn finish(&self, _status: &str, _exit_code: Option<i32>) {}
        }

        let reg_for_sink = registry.clone();
        let proj_id_for_sink = proj.id.clone();
        let res = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env.id,
            "master",
            "master",
            "tester",
            None,
            Some(&registry),
            move |_, _| {
                Ok(Arc::new(CancelOnMarkerSink {
                    registry: reg_for_sink,
                    project_id: proj_id_for_sink,
                    triggered: AtomicBool::new(false),
                }))
            },
        );

        let err = res.expect_err("expected cancelled build error");
        assert!(err.to_string().contains(BUILD_CANCELLED_CODE));
        assert!(!locks.is_project_busy(&proj.id));
        assert!(db.list_artifacts(&proj.id, Some(&env.id)).unwrap().is_empty());

        let tasks = db.list_tasks(Some(&proj.id), Some(&env.id)).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, "cancelled");

        let wt_dir = paths.worktrees_dir.join(&proj.id);
        assert!(!wt_dir.join("dist").exists(), "partial dist/ should be cleaned up");
    }

    #[test]
    fn strict_mode_blocks_missing_lockfile_cleans_untracked_leftover_and_allows_explicit_fallback() {
        let tmp = TempDir::new().unwrap();
        let repo_dir = tmp.path().join("strict-demo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::write(repo_dir.join(".gitignore"), "node_modules\npnpm-lock.yaml\npackage-lock.json\n")
            .unwrap();
        std::fs::write(
            repo_dir.join("package.json"),
            r#"{
                "name": "strict-demo",
                "scripts": {
                    "build:207": "node -e \"const fs=require('fs');fs.mkdirSync('dist',{recursive:true});fs.writeFileSync('dist/index.html','<h1>ok</h1>');\""
                }
            }"#,
        )
        .unwrap();
        init_git_repo(&repo_dir);

        let data_dir = tmp.path().join("app-data");
        let db = Database::open(&data_dir.join("fe.db")).unwrap();
        let locks = TaskLocks::default();
        let paths = BuildPaths {
            worktrees_dir: data_dir.join("worktrees"),
            artifacts_dir: data_dir.join("artifacts"),
            logs_dir: data_dir.join("logs"),
        };

        let proj = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "strict-demo".into(),
                repo_path: repo_dir.to_string_lossy().to_string(),
                remote_name: "origin".into(),
                package_manager: "npm".into(),
                detected_package_manager: "npm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build:207".into(),
                    display_name: "207".into(),
                    is_prod: false,
                    out_dir: "dist".into(),
                    default_branch: None,
                    server_id: None,
                    remote_dir: None,
                    health_check_url: None,
                    enabled: true,
                    sort_order: 0,
                }],
            })
            .unwrap();
        assert!(!proj.allow_lockfile_fallback);
        let env = db.list_environments(&proj.id).unwrap().pop().unwrap();

        // 1. Default strict mode blocks when commit has no tracked lockfile
        let blocked = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env.id,
            "master",
            "master",
            "tester",
            None,
            None,
            |_, _| Ok(VecSink::new()),
        )
        .expect_err("expected strict mode to block missing lockfile");
        assert!(
            blocked.to_string().contains(LOCKFILE_STRICT_BLOCKED_CODE),
            "unexpected error: {blocked}"
        );

        // 2. Even if an ignored/untracked lockfile is left in the worktree, strict mode cleans it and still blocks
        let wt_dir = paths.worktrees_dir.join(&proj.id);
        std::fs::write(
            wt_dir.join("package-lock.json"),
            r#"{"name":"strict-demo","lockfileVersion":3,"requires":true,"packages":{"":{"name":"strict-demo"}}}"#,
        )
        .unwrap();
        let blocked_again = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env.id,
            "master",
            "master",
            "tester",
            None,
            None,
            |_, _| Ok(VecSink::new()),
        )
        .expect_err("expected untracked leftover lockfile to be cleaned and blocked");
        assert!(blocked_again.to_string().contains(LOCKFILE_STRICT_BLOCKED_CODE));
        assert!(
            !wt_dir.join("package-lock.json").exists(),
            "untracked leftover lockfile must be deleted"
        );

        // 3. Explicit one-shot fallback override succeeds, writes |fallback marker, and leaves no untracked lockfile
        let (_task, art) = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env.id,
            "master",
            "master",
            "tester",
            Some(true),
            None,
            |_, _| Ok(VecSink::new()),
        )
        .expect("expected explicit fallback override to build");
        assert_eq!(art.file_count, 1);
        let marker = std::fs::read_to_string(wt_dir.join(".fe-packing-lockhash")).unwrap();
        assert!(
            marker.ends_with("|fallback"),
            "missing-lockfile fallback must write |fallback marker, got: {marker}"
        );
        assert!(
            !wt_dir.join("package-lock.json").exists(),
            "untracked lockfile generated during fallback install must be cleaned"
        );

        // 4. Subsequent build with default strict mode (None) must NOT reuse fallback cache and must block again
        let blocked_after_fallback = run_build_task(
            &db,
            &locks,
            &paths,
            &proj.id,
            &env.id,
            "master",
            "master",
            "tester",
            None,
            None,
            |_, _| Ok(VecSink::new()),
        )
        .expect_err("expected strict mode to refuse fallback-installed node_modules when lockfile is missing");
        assert!(blocked_after_fallback
            .to_string()
            .contains(LOCKFILE_STRICT_BLOCKED_CODE));
    }
}
