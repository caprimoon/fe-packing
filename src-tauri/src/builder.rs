use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::git_ops::{prepare_isolated_worktree, resolve_commit_meta};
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
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use uuid::Uuid;
use walkdir::WalkDir;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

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
        (self.callback)(TaskLogEvent {
            task_id: self.task_id.clone(),
            environment_id: self.environment_id.clone(),
            stream: "system".to_string(),
            line: format!("任务结束: status={status}, exit_code={exit_code:?}"),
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

pub fn run_build_task<S: LogSink + 'static>(
    db: &Database,
    locks: &TaskLocks,
    paths: &BuildPaths,
    project_id: &str,
    environment_id: &str,
    branch_name: &str,
    commit_sha: &str,
    operator: &str,
    sink_factory: impl FnOnce(&str, &Path) -> AppResult<Arc<S>>,
) -> AppResult<(TaskRecord, ArtifactRecord)> {
    let _guard = locks.acquire_project(project_id)?;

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

    let result = execute_build_steps(
        db,
        paths,
        &project.id,
        &project.name,
        &repo_path,
        &project.package_manager,
        &env.id,
        &env.display_name,
        &script_name,
        &out_dir_rel,
        &safe_branch,
        &commit_meta,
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

#[allow(clippy::too_many_arguments)]
fn execute_build_steps<S: LogSink>(
    db: &Database,
    paths: &BuildPaths,
    project_id: &str,
    project_name: &str,
    repo_path: &Path,
    package_manager: &str,
    environment_id: &str,
    environment_name: &str,
    script_name: &str,
    out_dir_rel: &str,
    branch_name: &str,
    commit_meta: &crate::models::BranchInfo,
    sink: &S,
) -> Result<ArtifactRecord, (Option<i32>, AppError)> {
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

    // Strict dependency check: install only when node_modules is missing or lockfile hash changed
    let lockfile_name = if package_manager == "npm" {
        "package-lock.json"
    } else {
        "pnpm-lock.yaml"
    };
    let lock_path = wt_dir.join(lockfile_name);
    let current_lock_hash = if lock_path.exists() {
        sha256_file(&lock_path).map_err(|e| (None, e))?
    } else {
        "no-lockfile".to_string()
    };

    let marker_path = wt_dir.join(".fe-packing-lockhash");
    let prev_marker = std::fs::read_to_string(&marker_path).ok();
    let node_modules_exists = wt_dir.join("node_modules").exists();
    let expected_marker = format!("{package_manager}:{current_lock_hash}");

    if !node_modules_exists || prev_marker.as_deref() != Some(expected_marker.as_str()) {
        let install_args: Vec<&str> = if package_manager == "npm" {
            if lock_path.exists() {
                vec!["ci"]
            } else {
                vec!["install", "--no-audit", "--no-fund"]
            }
        } else if lock_path.exists() {
            vec!["install", "--frozen-lockfile"]
        } else {
            vec!["install"]
        };
        sink.log(
            "system",
            &format!(
                "需要安装依赖（node_modules 存在={node_modules_exists}），执行 `{} {}`...",
                package_manager,
                install_args.join(" ")
            ),
        );
        let code = run_pkg_command(
            &wt_dir,
            package_manager,
            &install_args,
            effective_node_opts.as_deref(),
            sink,
        )
        .map_err(|e| (None, e))?;
        if code != 0 {
            return Err((
                Some(code),
                AppError::Build(format!("依赖安装失败，退出码 {code}")),
            ));
        }
        std::fs::write(&marker_path, &expected_marker)
            .map_err(|e| (None, AppError::Io(e)))?;
    } else {
        sink.log("system", "依赖与锁文件校验一致，跳过依赖安装");
    }

    sink.log(
        "system",
        &format!("执行构建命令: {package_manager} run {script_name}"),
    );
    let build_code = run_pkg_command(
        &wt_dir,
        package_manager,
        &["run", script_name],
        effective_node_opts.as_deref(),
        sink,
    )
    .map_err(|e| (None, e))?;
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
    )
    .map_err(|e| (Some(build_code), e))?;

    db.insert_artifact(&artifact)
        .map_err(|e| (Some(build_code), e))?;

    sink.log(
        "system",
        &format!(
            "产物归档完成: {} 文件，总计 {} 字节 | SHA256={} | {}",
            artifact.file_count,
            artifact.total_bytes,
            &artifact.archive_sha256[..12],
            artifact.archive_path
        ),
    );
    Ok(artifact)
}

fn resolve_pkg_executable(pkg_mgr: &str) -> &'static str {
    #[cfg(windows)]
    {
        if pkg_mgr == "npm" {
            "npm.cmd"
        } else {
            "pnpm.cmd"
        }
    }
    #[cfg(not(windows))]
    {
        if pkg_mgr == "npm" {
            "npm"
        } else {
            "pnpm"
        }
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

fn run_pkg_command<S: LogSink>(
    cwd: &Path,
    pkg_mgr: &str,
    args: &[&str],
    effective_node_options: Option<&str>,
    sink: &S,
) -> AppResult<i32> {
    let bin = resolve_pkg_executable(pkg_mgr);
    let mut cmd = Command::new(bin);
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

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    std::thread::scope(|scope| {
        if let Some(out) = stdout {
            scope.spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    sink.log("stdout", &line);
                }
            });
        }
        if let Some(err) = stderr {
            scope.spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    sink.log("stderr", &line);
                }
            });
        }
    });

    let status = child
        .wait()
        .map_err(|e| AppError::Build(format!("等待 `{bin}` 进程失败: {e}")))?;
    Ok(status.code().unwrap_or(-1))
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
        std::fs::write(repo_dir.join("package-lock.json"), "{}").unwrap();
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
}
