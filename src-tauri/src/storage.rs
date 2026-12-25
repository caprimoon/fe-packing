use crate::db::{is_unbound_repo_path, Database};
use crate::error::{AppError, AppResult};
use crate::git_ops::{prune_worktrees, repair_worktree};
use crate::locks::TaskLocks;
use crate::models::{
    ProjectRecord, SingleWorktreeCleanupResult, StorageStats, WorktreeCacheEntry,
    WorktreeMigrationResult,
};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

pub const WORKTREES_MARKER_FILE: &str = ".fe-packing-worktrees";

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn default_worktrees_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("worktrees")
}

pub fn resolve_worktrees_dir(data_dir: &Path, custom_dir: &str) -> PathBuf {
    let trimmed = custom_dir.trim();
    if trimmed.is_empty() {
        default_worktrees_dir(data_dir)
    } else {
        PathBuf::from(trimmed)
    }
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let base = if path.exists() {
        std::fs::canonicalize(path)
            .map(strip_windows_verbatim_prefix)
            .unwrap_or_else(|_| normalize_path_lexical(path))
    } else {
        // Canonicalize the nearest existing ancestor so drive/symlink casing matches on Windows
        let mut tail = Vec::new();
        let mut cur = path;
        while !cur.exists() {
            let Some(name) = cur.file_name() else {
                break;
            };
            tail.push(name.to_os_string());
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent;
        }
        if cur.exists() {
            let mut resolved = std::fs::canonicalize(cur)
                .map(strip_windows_verbatim_prefix)
                .unwrap_or_else(|_| normalize_path_lexical(cur));
            for seg in tail.into_iter().rev() {
                resolved.push(seg);
            }
            resolved
        } else {
            normalize_path_lexical(path)
        }
    };
    normalize_path_lexical(&base)
}

fn path_compare_parts(path: &Path) -> Vec<String> {
    normalize_path_for_compare(path)
        .components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy().to_string();
            #[cfg(windows)]
            {
                s.to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                s
            }
        })
        .collect()
}

pub fn paths_equal(a: &Path, b: &Path) -> bool {
    path_compare_parts(a) == path_compare_parts(b)
}

fn is_same_or_ancestor(ancestor: &Path, candidate: &Path) -> bool {
    let anc = path_compare_parts(ancestor);
    let cand = path_compare_parts(candidate);
    !anc.is_empty() && cand.len() >= anc.len() && cand[..anc.len()] == anc[..]
}

fn is_reparse_point(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        return (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn node_modules_has_reparse_or_pnpm(wt_dir: &Path) -> bool {
    let nm = wt_dir.join("node_modules");
    if !nm.exists() {
        return false;
    }
    if is_reparse_point(&nm) || nm.join(".pnpm").exists() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(&nm) else {
        return false;
    };
    for entry in entries.filter_map(Result::ok) {
        let p = entry.path();
        if is_reparse_point(&p) {
            return true;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('@') && p.is_dir() {
            if let Ok(scoped_entries) = std::fs::read_dir(&p) {
                for scoped in scoped_entries.filter_map(Result::ok) {
                    if is_reparse_point(&scoped.path()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn ensure_dir_writable_probe(dir: &Path) -> AppResult<()> {
    let probe = dir.join(format!(".fe-packing-write-test-{}.tmp", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|e| {
        AppError::Validation(format!(
            "目标目录 `{}` 不可写，请更换有写入权限的目录：{e}",
            dir.display()
        ))
    })?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn write_worktrees_marker(dir: &Path) -> AppResult<()> {
    let marker = dir.join(WORKTREES_MARKER_FILE);
    std::fs::write(
        &marker,
        b"Managed by FE Packing as isolated git worktrees cache directory.\n",
    )
    .map_err(|e| {
        AppError::Validation(format!(
            "无法在目标目录 `{}` 写入目录标记：{e}",
            dir.display()
        ))
    })
}

fn copy_dir_recursive(src: &Path, dst: &Path, skip_top_level: &[&str]) -> AppResult<()> {
    std::fs::create_dir_all(dst)?;
    let entries = std::fs::read_dir(src)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if skip_top_level
            .iter()
            .any(|s| name_str.eq_ignore_ascii_case(s))
        {
            continue;
        }
        let src_path = entry.path();
        if is_reparse_point(&src_path) {
            continue;
        }
        let dst_path = dst.join(&name);
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, &[])?;
        } else if ft.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn copy_full_worktree_dir(src: &Path, dst: &Path) -> AppResult<()> {
    #[cfg(windows)]
    {
        std::fs::create_dir_all(dst)?;
        let mut cmd = std::process::Command::new("robocopy");
        cmd.arg(src)
            .arg(dst)
            .args([
                "/E", "/MT:16", "/R:1", "/W:1", "/NFL", "/NDL", "/NJH", "/NJS", "/NP", "/XJ",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        match cmd.status() {
            Ok(status) => {
                // Robocopy exit codes 0..=7 indicate success; >= 8 indicate failure
                if let Some(code) = status.code() {
                    if code < 8 {
                        return Ok(());
                    }
                    return Err(AppError::Build(format!(
                        "复制 Worktree 目录失败（robocopy 退出码 {code}，请检查目标盘空间或文件是否被占用）"
                    )));
                }
            }
            Err(_) => {
                // Fallback to Rust copy if robocopy is unavailable
            }
        }
    }
    copy_dir_recursive(src, dst, &[])
}

pub fn dir_stats(dir: &Path) -> (usize, u64) {
    if !dir.exists() {
        return (0, 0);
    }
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in WalkDir::new(dir).into_iter().filter_map(Result::ok) {
        if entry.file_type().is_file() {
            count += 1;
            if let Ok(meta) = entry.metadata() {
                bytes += meta.len();
            }
        }
    }
    (count, bytes)
}

fn remove_file_and_measure(path: &Path) -> (usize, u64) {
    if !path.is_file() {
        return (0, 0);
    }
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if std::fs::remove_file(path).is_ok() {
        (1, len)
    } else {
        (0, 0)
    }
}

fn clear_readonly_recursive(dir: &Path) {
    for entry in WalkDir::new(dir).contents_first(true).into_iter().filter_map(Result::ok) {
        if let Ok(meta) = entry.metadata() {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), perms);
            }
        }
    }
}

fn force_remove_dir_all(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(_) => {
            clear_readonly_recursive(dir);
            std::fs::remove_dir_all(dir)
        }
    }
}

fn remove_dir_and_measure(dir: &Path) -> (usize, u64) {
    if !dir.exists() {
        return (0, 0);
    }
    let (count, bytes) = dir_stats(dir);
    if force_remove_dir_all(dir).is_ok() {
        (count, bytes)
    } else {
        (0, 0)
    }
}

fn remove_empty_dir_if_empty(dir: &Path) {
    if let Ok(mut rd) = std::fs::read_dir(dir) {
        if rd.next().is_none() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

pub fn cleanup_updates_cache(data_dir: &Path) -> (usize, u64) {
    let updates_dir = data_dir.join("updates");
    if !updates_dir.exists() {
        return (0, 0);
    }
    let mut removed_files = 0usize;
    let mut freed = 0u64;
    if let Ok(entries) = std::fs::read_dir(&updates_dir) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_dir() {
                let (c, b) = remove_dir_and_measure(&p);
                removed_files += c;
                freed += b;
            } else {
                let (c, b) = remove_file_and_measure(&p);
                removed_files += c;
                freed += b;
            }
        }
    }
    (removed_files, freed)
}

pub fn delete_single_artifact(db: &Database, artifact_id: &str) -> AppResult<u64> {
    let art = db.get_artifact(artifact_id)?;
    let archive_path = PathBuf::from(&art.archive_path);
    let manifest_path = PathBuf::from(&art.manifest_path);
    let mut freed = 0u64;

    if let Some(bundle_dir) = archive_path.parent() {
        if bundle_dir.exists() {
            let (_, bytes) = remove_dir_and_measure(bundle_dir);
            freed += bytes;
            if let Some(env_dir) = bundle_dir.parent() {
                remove_empty_dir_if_empty(env_dir);
                if let Some(proj_dir) = env_dir.parent() {
                    remove_empty_dir_if_empty(proj_dir);
                }
            }
        }
    } else {
        freed += remove_file_and_measure(&archive_path).1;
        freed += remove_file_and_measure(&manifest_path).1;
    }

    db.delete_artifact(artifact_id)?;
    Ok(freed)
}

pub fn prune_artifacts_for_environment(
    db: &Database,
    environment_id: &str,
    keep_count: u32,
) -> AppResult<(usize, u64)> {
    if keep_count == 0 {
        return Ok((0, 0));
    }
    let env = db.get_environment(environment_id)?;
    let mut protected_ids = HashSet::new();
    if let Some(status) = env.last_remote_status {
        if let Some(rel) = status.current.release {
            if !rel.artifact_id.trim().is_empty() {
                protected_ids.insert(rel.artifact_id);
            }
        }
        if let Some(matched) = status.current.matched_artifact_id {
            if !matched.trim().is_empty() {
                protected_ids.insert(matched);
            }
        }
    }

    let artifacts = db.list_all_artifacts_for_env(environment_id)?;
    let mut removed = 0usize;
    let mut freed = 0u64;

    for (idx, art) in artifacts.into_iter().enumerate() {
        if idx < keep_count as usize || protected_ids.contains(&art.id) {
            continue;
        }
        if let Ok(b) = delete_single_artifact(db, &art.id) {
            removed += 1;
            freed += b;
        }
    }

    Ok((removed, freed))
}

pub fn prune_all_artifacts(db: &Database, keep_count: u32) -> AppResult<(usize, u64)> {
    if keep_count == 0 {
        return Ok((0, 0));
    }
    let mut total_removed = 0usize;
    let mut total_freed = 0u64;
    for proj in db.list_projects()? {
        for env in db.list_environments(&proj.id)? {
            let (r, f) = prune_artifacts_for_environment(db, &env.id, keep_count)?;
            total_removed += r;
            total_freed += f;
        }
    }
    Ok((total_removed, total_freed))
}

fn remove_orphan_log_files(logs_dir: &Path, active_paths: &HashSet<PathBuf>) -> (usize, u64) {
    if !logs_dir.exists() {
        return (0, 0);
    }
    let mut removed = 0usize;
    let mut freed = 0u64;
    if let Ok(entries) = std::fs::read_dir(logs_dir) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("log") {
                if !active_paths.contains(&p) {
                    let (c, b) = remove_file_and_measure(&p);
                    removed += c;
                    freed += b;
                }
            }
        }
    }
    (removed, freed)
}

pub fn prune_task_logs(
    db: &Database,
    logs_dir: &Path,
    keep_count: u32,
) -> AppResult<(usize, u64)> {
    if keep_count == 0 {
        return Ok((0, 0));
    }
    let tasks = db.list_all_tasks_desc()?;
    let mut kept_finished = 0usize;
    let mut removed = 0usize;
    let mut freed = 0u64;
    let mut kept_paths = HashSet::new();

    for task in tasks {
        if task.status == "running" {
            kept_paths.insert(PathBuf::from(&task.log_path));
            continue;
        }
        if kept_finished < keep_count as usize {
            kept_finished += 1;
            kept_paths.insert(PathBuf::from(&task.log_path));
            continue;
        }
        let log_path = PathBuf::from(&task.log_path);
        freed += remove_file_and_measure(&log_path).1;
        db.delete_task(&task.id)?;
        removed += 1;
    }

    let (orphan_count, orphan_bytes) = remove_orphan_log_files(logs_dir, &kept_paths);
    removed += orphan_count;
    freed += orphan_bytes;

    Ok((removed, freed))
}

pub fn clear_finished_task_logs(db: &Database, logs_dir: &Path) -> AppResult<(usize, u64)> {
    let tasks = db.list_all_tasks_desc()?;
    let mut removed = 0usize;
    let mut freed = 0u64;
    let mut kept_paths = HashSet::new();

    for task in tasks {
        if task.status == "running" {
            kept_paths.insert(PathBuf::from(&task.log_path));
            continue;
        }
        let log_path = PathBuf::from(&task.log_path);
        freed += remove_file_and_measure(&log_path).1;
        db.delete_task(&task.id)?;
        removed += 1;
    }

    let (orphan_count, orphan_bytes) = remove_orphan_log_files(logs_dir, &kept_paths);
    removed += orphan_count;
    freed += orphan_bytes;

    Ok((removed, freed))
}

pub fn cleanup_worktrees(
    db: &Database,
    worktrees_dir: &Path,
    locks: &TaskLocks,
    remove_all_idle: bool,
) -> AppResult<(usize, u64)> {
    if !worktrees_dir.exists() {
        return Ok((0, 0));
    }
    let projects = db.list_projects()?;
    let project_map: HashMap<String, ProjectRecord> =
        projects.into_iter().map(|p| (p.id.clone(), p)).collect();
    let mut removed = 0usize;
    let mut freed = 0u64;

    if let Ok(entries) = std::fs::read_dir(worktrees_dir) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let dir_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let proj_opt = project_map.get(&dir_name);
            let is_orphan = proj_opt.is_none();
            let is_busy = locks.is_project_busy(&dir_name);

            if is_orphan || (remove_all_idle && !is_busy) {
                let (c, b) = remove_dir_and_measure(&p);
                if c > 0 || !p.exists() {
                    removed += 1;
                    freed += b;
                    if let Some(proj) = proj_opt {
                        if !is_unbound_repo_path(&proj.repo_path) {
                            prune_worktrees(Path::new(&proj.repo_path));
                        }
                    }
                }
            }
        }
    }
    Ok((removed, freed))
}

pub fn delete_single_worktree(
    db: &Database,
    worktrees_dir: &Path,
    locks: &TaskLocks,
    dir_name: &str,
) -> AppResult<SingleWorktreeCleanupResult> {
    let trimmed = dir_name.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("Worktree 目录名不能为空".into()));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => {
            return Err(AppError::Validation(format!(
                "非法的 Worktree 目录名: {trimmed}"
            )));
        }
    }

    if locks.is_project_busy(trimmed) {
        return Err(AppError::Validation(
            "该项目正在执行构建或部署任务，请等待任务完成后再清理 Worktree".into(),
        ));
    }

    let proj_opt = db.get_project(trimmed).ok();
    let project_name = proj_opt
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| format!("已移除项目 ({trimmed})"));

    let target_dir = worktrees_dir.join(trimmed);
    if !target_dir.exists() {
        if let Some(ref proj) = proj_opt {
            if !is_unbound_repo_path(&proj.repo_path) {
                prune_worktrees(Path::new(&proj.repo_path));
            }
        }
        return Ok(SingleWorktreeCleanupResult {
            dir_name: trimmed.to_string(),
            project_name,
            removed: false,
            freed_bytes: 0,
        });
    }

    let (_, bytes) = dir_stats(&target_dir);
    force_remove_dir_all(&target_dir).map_err(|e| {
        AppError::Build(format!(
            "清理项目 `{project_name}` 的 Worktree 失败（请确认没有终端或编辑器占用目录内文件）: {e}"
        ))
    })?;

    if let Some(ref proj) = proj_opt {
        if !is_unbound_repo_path(&proj.repo_path) {
            prune_worktrees(Path::new(&proj.repo_path));
        }
    }

    Ok(SingleWorktreeCleanupResult {
        dir_name: trimmed.to_string(),
        project_name,
        removed: true,
        freed_bytes: bytes,
    })
}

pub fn cleanup_project_disk_data(db: &Database, worktrees_dir: &Path, project_id: &str) {
    if let Ok(envs) = db.list_environments(project_id) {
        for env in envs {
            if let Ok(arts) = db.list_all_artifacts_for_env(&env.id) {
                for art in arts {
                    let _ = delete_single_artifact(db, &art.id);
                }
            }
        }
    }
    if let Ok(tasks) = db.list_all_tasks_desc() {
        for t in tasks {
            if t.project_id == project_id {
                let _ = remove_file_and_measure(Path::new(&t.log_path));
            }
        }
    }
    let mut comps = Path::new(project_id.trim()).components();
    if matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None)) {
        let wt_dir = worktrees_dir.join(project_id.trim());
        if wt_dir.exists() {
            let _ = remove_dir_and_measure(&wt_dir);
        }
    }
}

pub fn compute_storage_stats(
    db: &Database,
    data_dir: &Path,
    artifacts_dir: &Path,
    worktrees_dir: &Path,
    logs_dir: &Path,
    locks: &TaskLocks,
) -> AppResult<StorageStats> {
    let settings = db.get_app_settings()?;
    let (_, artifacts_bytes) = dir_stats(artifacts_dir);
    let projects = db.list_projects()?;
    let mut artifacts_count = 0usize;
    let mut project_map: HashMap<String, ProjectRecord> = HashMap::new();
    for proj in projects {
        for env in db.list_environments(&proj.id)? {
            artifacts_count += db.list_all_artifacts_for_env(&env.id)?.len();
        }
        project_map.insert(proj.id.clone(), proj);
    }

    let mut worktrees = Vec::new();
    let mut worktrees_bytes = 0u64;
    if worktrees_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(worktrees_dir) {
            for entry in entries.filter_map(Result::ok) {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let dir_name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                let (file_count, bytes) = dir_stats(&p);
                worktrees_bytes += bytes;

                let proj_opt = project_map.get(&dir_name);
                let is_orphan = proj_opt.is_none();
                let project_name = proj_opt
                    .map(|pr| pr.name.clone())
                    .unwrap_or_else(|| format!("已移除项目 ({dir_name})"));
                let package_manager = proj_opt.map(|pr| pr.package_manager.clone());
                let project_id = proj_opt.map(|pr| pr.id.clone());

                worktrees.push(WorktreeCacheEntry {
                    dir_name: dir_name.clone(),
                    project_id,
                    project_name,
                    package_manager,
                    path: p.to_string_lossy().to_string(),
                    bytes,
                    file_count,
                    has_node_modules: p.join("node_modules").exists(),
                    is_orphan,
                    is_busy: locks.is_project_busy(&dir_name),
                });
            }
        }
    }
    worktrees.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.project_name.cmp(&b.project_name))
    });
    let worktrees_count = worktrees.len();

    let (logs_file_count, logs_bytes) = dir_stats(logs_dir);
    let task_rows = db.list_all_tasks_desc()?.len();
    let logs_count = logs_file_count.max(task_rows);

    let updates_dir = data_dir.join("updates");
    let (updates_count, updates_bytes) = dir_stats(&updates_dir);

    let default_wt_dir = default_worktrees_dir(data_dir);
    Ok(StorageStats {
        data_dir: data_dir.to_string_lossy().to_string(),
        worktrees_dir: worktrees_dir.to_string_lossy().to_string(),
        default_worktrees_dir: default_wt_dir.to_string_lossy().to_string(),
        custom_worktrees_dir: settings.custom_worktrees_dir,
        artifacts_bytes,
        artifacts_count,
        worktrees_bytes,
        worktrees_count,
        logs_bytes,
        logs_count,
        updates_bytes,
        updates_count,
        artifact_retention_count: settings.artifact_retention_count,
        task_log_retention_count: settings.task_log_retention_count,
        build_node_memory_mb: settings.build_node_memory_mb,
        detected_node_memory_mb: settings.detected_node_memory_mb,
        detected_node_memory_source: settings.detected_node_memory_source,
        detected_node_options: settings.detected_node_options,
        worktrees,
    })
}

enum StagedWorktreeMove {
    Renamed {
        src: PathBuf,
        dst: PathBuf,
        repo_path: Option<PathBuf>,
        bytes: u64,
    },
    Copied {
        src: PathBuf,
        dst: PathBuf,
        repo_path: Option<PathBuf>,
        src_bytes: u64,
        skipped_pnpm_nm: bool,
    },
}

fn rollback_staged_moves(staged: Vec<StagedWorktreeMove>) {
    for item in staged.into_iter().rev() {
        match item {
            StagedWorktreeMove::Renamed { src, dst, .. } => {
                if dst.exists() && !src.exists() {
                    let _ = std::fs::rename(&dst, &src);
                }
            }
            StagedWorktreeMove::Copied { dst, .. } => {
                if dst.exists() {
                    let _ = force_remove_dir_all(&dst);
                }
            }
        }
    }
}

pub fn migrate_worktrees_dir(
    db: &Database,
    data_dir: &Path,
    artifacts_dir: &Path,
    logs_dir: &Path,
    locks: &TaskLocks,
    raw_target_dir: &str,
    migrate_existing: bool,
) -> AppResult<WorktreeMigrationResult> {
    let _global_guard = locks.acquire_global()?;

    let default_dir = default_worktrees_dir(data_dir);
    let current_custom = db.get_custom_worktrees_dir();
    let old_dir = resolve_worktrees_dir(data_dir, &current_custom);

    let trimmed_target = raw_target_dir.trim();
    let (new_dir, setting_value, is_default) = if trimmed_target.is_empty() {
        (default_dir.clone(), String::new(), true)
    } else {
        let candidate = PathBuf::from(trimmed_target);
        if !candidate.is_absolute() {
            return Err(AppError::Validation(
                "Worktree 目录必须是绝对路径（例如 D:\\fe-packing-worktrees）".into(),
            ));
        }
        let cleaned = normalize_path_lexical(&candidate);
        if paths_equal(&cleaned, &default_dir) {
            (default_dir.clone(), String::new(), true)
        } else {
            let saved = cleaned.to_string_lossy().to_string();
            (cleaned, saved, false)
        }
    };

    if paths_equal(&old_dir, &new_dir) {
        if is_default && !current_custom.is_empty() {
            db.set_custom_worktrees_dir("")?;
            return Ok(WorktreeMigrationResult {
                old_worktrees_dir: old_dir.to_string_lossy().to_string(),
                new_worktrees_dir: new_dir.to_string_lossy().to_string(),
                is_default: true,
                migrated_count: 0,
                cleaned_count: 0,
                skipped_pnpm_node_modules_count: 0,
                migrated_bytes: 0,
                freed_old_bytes: 0,
            });
        }
        return Err(AppError::Validation(
            "目标目录与当前 Worktree 目录相同，无需迁移".into(),
        ));
    }

    // Safety validations for target directory
    if new_dir.parent().is_none() {
        return Err(AppError::Validation(
            "不能直接将磁盘根目录设为 Worktree 目录，请在盘符下新建子目录（例如 D:\\fe-packing-worktrees）".into(),
        ));
    }

    let updates_dir = data_dir.join("updates");
    if !is_default {
        if paths_equal(&new_dir, data_dir)
            || is_same_or_ancestor(&new_dir, data_dir)
            || is_same_or_ancestor(artifacts_dir, &new_dir)
            || is_same_or_ancestor(logs_dir, &new_dir)
            || is_same_or_ancestor(&updates_dir, &new_dir)
        {
            return Err(AppError::Validation(
                "不能使用应用数据根目录或其归档/日志/更新子目录作为 Worktree 目录".into(),
            ));
        }
    }

    if is_same_or_ancestor(&old_dir, &new_dir) || is_same_or_ancestor(&new_dir, &old_dir) {
        return Err(AppError::Validation(
            "新旧 Worktree 目录不能存在父子嵌套关系，请选择独立的目录路径".into(),
        ));
    }

    let projects = db.list_projects()?;
    let project_map: HashMap<String, ProjectRecord> = projects
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();

    for proj in project_map.values() {
        if is_unbound_repo_path(&proj.repo_path) {
            continue;
        }
        let repo = Path::new(&proj.repo_path);
        if is_same_or_ancestor(repo, &new_dir) || is_same_or_ancestor(&new_dir, repo) {
            return Err(AppError::Validation(format!(
                "目标目录不能与项目「{}」的源码仓库目录重叠（{}），请选择独立缓存目录",
                proj.name, proj.repo_path
            )));
        }
    }

    let target_existed_before = new_dir.exists();
    if target_existed_before {
        if !new_dir.is_dir() {
            return Err(AppError::Validation(format!(
                "目标路径 `{}` 已存在且不是文件夹",
                new_dir.display()
            )));
        }
        let has_marker = new_dir.join(WORKTREES_MARKER_FILE).is_file();
        if !has_marker && !is_default {
            let mut has_unrelated = false;
            if let Ok(entries) = std::fs::read_dir(&new_dir) {
                for entry in entries.filter_map(Result::ok) {
                    let fname = entry.file_name().to_string_lossy().to_string();
                    if fname == WORKTREES_MARKER_FILE {
                        continue;
                    }
                    if !entry.path().is_dir() || !project_map.contains_key(&fname) {
                        has_unrelated = true;
                        break;
                    }
                }
            }
            if has_unrelated {
                return Err(AppError::Validation(format!(
                    "目标目录 `{}` 非空且包含其他文件或文件夹，为防止误删数据，请选择空目录或新建子目录（例如 {}\\fe-packing-worktrees）",
                    new_dir.display(),
                    new_dir.display().to_string().trim_end_matches(['\\', '/'])
                )));
            }
        }
    } else {
        std::fs::create_dir_all(&new_dir).map_err(|e| {
            AppError::Validation(format!(
                "无法创建目标目录 `{}`：{e}",
                new_dir.display()
            ))
        })?;
    }

    if let Err(err) = ensure_dir_writable_probe(&new_dir) {
        if !target_existed_before {
            remove_empty_dir_if_empty(&new_dir);
        }
        return Err(err);
    }

    // Collect existing subdirectories in old_dir
    let mut project_dirs: Vec<(String, PathBuf, Option<PathBuf>)> = Vec::new();
    let mut orphan_dirs: Vec<PathBuf> = Vec::new();
    if old_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&old_dir) {
            for entry in entries.filter_map(Result::ok) {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let dir_name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                if let Some(proj) = project_map.get(&dir_name) {
                    let repo = if is_unbound_repo_path(&proj.repo_path) {
                        None
                    } else {
                        Some(PathBuf::from(&proj.repo_path))
                    };
                    project_dirs.push((dir_name, p, repo));
                } else {
                    orphan_dirs.push(p);
                }
            }
        }
    }

    // Phase 1: Stage migration into new_dir (rollback everything if any item fails)
    let mut staged: Vec<StagedWorktreeMove> = Vec::new();
    if migrate_existing {
        for (dir_name, src_wt, repo_path) in &project_dirs {
            let dst_wt = new_dir.join(dir_name);
            if dst_wt.exists() {
                if let Err(e) = force_remove_dir_all(&dst_wt) {
                    rollback_staged_moves(staged);
                    if !target_existed_before {
                        remove_empty_dir_if_empty(&new_dir);
                    }
                    return Err(AppError::Build(format!(
                        "清理目标目录已有缓存 `{}` 失败：{e}",
                        dst_wt.display()
                    )));
                }
            }

            let (_, src_bytes) = dir_stats(src_wt);
            let has_pnpm_or_reparse = node_modules_has_reparse_or_pnpm(src_wt);

            if has_pnpm_or_reparse {
                // Windows pnpm junctions hardcode absolute paths inside node_modules;
                // copy source + .git cleanly and let next build relink node_modules from store.
                if let Err(err) =
                    copy_dir_recursive(src_wt, &dst_wt, &["node_modules", ".fe-packing-lockhash"])
                {
                    let _ = force_remove_dir_all(&dst_wt);
                    rollback_staged_moves(staged);
                    if !target_existed_before {
                        remove_empty_dir_if_empty(&new_dir);
                    }
                    return Err(AppError::Build(format!(
                        "迁移项目 `{dir_name}` Worktree 失败：{err}"
                    )));
                }
                staged.push(StagedWorktreeMove::Copied {
                    src: src_wt.clone(),
                    dst: dst_wt,
                    repo_path: repo_path.clone(),
                    src_bytes,
                    skipped_pnpm_nm: true,
                });
            } else {
                // Fast O(1) rename on same drive; multi-threaded copy across drives.
                match std::fs::rename(src_wt, &dst_wt) {
                    Ok(()) => {
                        staged.push(StagedWorktreeMove::Renamed {
                            src: src_wt.clone(),
                            dst: dst_wt,
                            repo_path: repo_path.clone(),
                            bytes: src_bytes,
                        });
                    }
                    Err(_) => {
                        if let Err(err) = copy_full_worktree_dir(src_wt, &dst_wt) {
                            let _ = force_remove_dir_all(&dst_wt);
                            rollback_staged_moves(staged);
                            if !target_existed_before {
                                remove_empty_dir_if_empty(&new_dir);
                            }
                            return Err(AppError::Build(format!(
                                "跨盘复制项目 `{dir_name}` Worktree 失败：{err}"
                            )));
                        }
                        staged.push(StagedWorktreeMove::Copied {
                            src: src_wt.clone(),
                            dst: dst_wt,
                            repo_path: repo_path.clone(),
                            src_bytes,
                            skipped_pnpm_nm: false,
                        });
                    }
                }
            }
        }
    }

    // Phase 2: Commit setting, write marker, repair git worktree links, and clean up old_dir
    if let Err(err) = write_worktrees_marker(&new_dir) {
        rollback_staged_moves(staged);
        return Err(err);
    }
    if let Err(err) = db.set_custom_worktrees_dir(&setting_value) {
        rollback_staged_moves(staged);
        return Err(err);
    }

    let mut migrated_count = 0usize;
    let mut cleaned_count = 0usize;
    let mut skipped_pnpm_node_modules_count = 0usize;
    let mut migrated_bytes = 0u64;
    let mut freed_old_bytes = 0u64;
    let mut repos_to_prune: Vec<PathBuf> = Vec::new();

    if migrate_existing {
        for item in staged {
            match item {
                StagedWorktreeMove::Renamed {
                    dst,
                    repo_path,
                    bytes,
                    ..
                } => {
                    migrated_count += 1;
                    migrated_bytes += bytes;
                    freed_old_bytes += bytes;
                    if let Some(repo) = repo_path {
                        repair_worktree(&repo, &dst);
                        repos_to_prune.push(repo);
                    }
                }
                StagedWorktreeMove::Copied {
                    src,
                    dst,
                    repo_path,
                    src_bytes,
                    skipped_pnpm_nm,
                } => {
                    migrated_count += 1;
                    let (_, dst_bytes) = dir_stats(&dst);
                    migrated_bytes += dst_bytes;
                    if skipped_pnpm_nm {
                        skipped_pnpm_node_modules_count += 1;
                    }
                    if let Some(repo) = repo_path {
                        repair_worktree(&repo, &dst);
                        repos_to_prune.push(repo);
                    }
                    if force_remove_dir_all(&src).is_ok() {
                        freed_old_bytes += src_bytes;
                    }
                }
            }
        }
    } else {
        for (_, src_wt, repo_path) in project_dirs {
            let (_, bytes) = dir_stats(&src_wt);
            if force_remove_dir_all(&src_wt).is_ok() {
                cleaned_count += 1;
                freed_old_bytes += bytes;
                if let Some(repo) = repo_path {
                    repos_to_prune.push(repo);
                }
            }
        }
    }

    // Clean any orphan dirs left in old_dir so old space is freed
    for orphan in orphan_dirs {
        let (_, bytes) = remove_dir_and_measure(&orphan);
        if !orphan.exists() {
            cleaned_count += 1;
            freed_old_bytes += bytes;
        }
    }

    for repo in repos_to_prune {
        prune_worktrees(&repo);
    }

    // Remove marker & empty old custom directory if it's no longer active
    let old_marker = old_dir.join(WORKTREES_MARKER_FILE);
    if old_marker.is_file() {
        let _ = std::fs::remove_file(&old_marker);
    }
    if !paths_equal(&old_dir, &default_dir) {
        remove_empty_dir_if_empty(&old_dir);
    }

    Ok(WorktreeMigrationResult {
        old_worktrees_dir: old_dir.to_string_lossy().to_string(),
        new_worktrees_dir: new_dir.to_string_lossy().to_string(),
        is_default,
        migrated_count,
        cleaned_count,
        skipped_pnpm_node_modules_count,
        migrated_bytes,
        freed_old_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        ArtifactRecord, EnvironmentInput, ReleaseMetadata, RemoteDirState, RemoteInspectResult,
        SaveProjectWithEnvsInput, TaskRecord,
    };
    use tempfile::TempDir;

    fn make_dummy_artifact(
        dir: &Path,
        proj_id: &str,
        env_id: &str,
        idx: usize,
        built_at: &str,
    ) -> ArtifactRecord {
        let bundle = dir.join("artifacts").join(format!("b{idx}"));
        std::fs::create_dir_all(&bundle).unwrap();
        let archive_path = bundle.join("payload.tar.gz");
        let manifest_path = bundle.join("manifest.json");
        std::fs::write(&archive_path, vec![b'a'; 128]).unwrap();
        std::fs::write(&manifest_path, b"{}").unwrap();
        ArtifactRecord {
            id: format!("art-{idx}"),
            project_id: proj_id.to_string(),
            environment_id: env_id.to_string(),
            branch: "master".into(),
            commit_sha: format!("{idx:040x}"),
            commit_short_sha: format!("{idx:07x}"),
            commit_message: format!("msg {idx}"),
            commit_author: "alice".into(),
            script_name: "build".into(),
            package_manager: "pnpm".into(),
            archive_path: archive_path.to_string_lossy().to_string(),
            manifest_path: manifest_path.to_string_lossy().to_string(),
            archive_sha256: "abc".into(),
            file_count: 1,
            total_bytes: 128,
            built_at: built_at.to_string(),
        }
    }

    #[test]
    fn prune_artifacts_keeps_latest_three_and_protects_live_artifact() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("test.db")).unwrap();
        let proj = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "demo".into(),
                repo_path: r"D:\demo".into(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build".into(),
                    display_name: "default".into(),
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

        for i in 1..=5 {
            let art = make_dummy_artifact(
                tmp.path(),
                &proj.id,
                &env.id,
                i,
                &format!("2026-12-0{i}T00:00:00Z"),
            );
            db.insert_artifact(&art).unwrap();
        }

        // Protect oldest artifact art-1 as the live remote version
        let remote_status = RemoteInspectResult {
            environment_id: env.id.clone(),
            checked_at: "2026-12-10T00:00:00Z".into(),
            reachable: true,
            error: None,
            parent_writable: true,
            current: RemoteDirState {
                exists: true,
                has_index_html: true,
                release: Some(ReleaseMetadata {
                    project_id: proj.id.clone(),
                    project_name: proj.name.clone(),
                    environment_id: env.id.clone(),
                    environment_name: env.display_name.clone(),
                    branch: "master".into(),
                    commit_sha: "111".into(),
                    commit_short_sha: "111".into(),
                    script_name: "build".into(),
                    artifact_id: "art-1".into(),
                    archive_sha256: "abc".into(),
                    deployed_at: "2026-12-01T01:00:00Z".into(),
                    operator: "alice".into(),
                    index_html_sha256: None,
                    file_count: None,
                }),
                ..Default::default()
            },
            staging: RemoteDirState::default(),
            previous: RemoteDirState::default(),
            health_http_ok: None,
            health_http_status: None,
        };
        db.update_environment_remote_status(&env.id, &remote_status)
            .unwrap();

        let (removed, freed) = prune_artifacts_for_environment(&db, &env.id, 3).unwrap();
        // Should remove art-2 only (keep art-5, art-4, art-3 + protected art-1)
        assert_eq!(removed, 1);
        assert!(freed > 0);
        let remaining_ids: Vec<String> = db
            .list_all_artifacts_for_env(&env.id)
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(remaining_ids, vec!["art-5", "art-4", "art-3", "art-1"]);
        assert!(!tmp.path().join("artifacts").join("b2").exists());
        assert!(tmp.path().join("artifacts").join("b1").exists());
    }

    #[test]
    fn prune_task_logs_removes_excess_and_orphan_log_files() {
        let tmp = TempDir::new().unwrap();
        let logs_dir = tmp.path().join("logs");
        std::fs::create_dir_all(&logs_dir).unwrap();
        let db = Database::open(&tmp.path().join("test.db")).unwrap();
        let proj = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "demo".into(),
                repo_path: r"D:\demo".into(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build".into(),
                    display_name: "default".into(),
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

        for i in 1..=5 {
            let lp = logs_dir.join(format!("task-{i}.log"));
            std::fs::write(&lp, b"log line").unwrap();
            db.insert_task(&TaskRecord {
                id: format!("t-{i}"),
                project_id: proj.id.clone(),
                environment_id: env.id.clone(),
                task_type: "build".into(),
                status: if i == 1 { "running" } else { "success" }.into(),
                branch: None,
                commit_sha: None,
                artifact_id: None,
                operator: "alice".into(),
                command_summary: "build".into(),
                exit_code: Some(0),
                log_path: lp.to_string_lossy().to_string(),
                remote_version_before: None,
                remote_version_after: None,
                error_message: None,
                started_at: format!("2026-12-0{i}T00:00:00Z"),
                finished_at: None,
                duration_ms: None,
            })
            .unwrap();
        }
        std::fs::write(logs_dir.join("orphan.log"), b"orphan").unwrap();

        let (removed, _) = prune_task_logs(&db, &logs_dir, 2).unwrap();
        // t-2 & t-3 pruned + orphan.log removed; running t-1 and newest finished t-5, t-4 kept
        assert_eq!(removed, 3);
        let remaining: Vec<String> = db
            .list_all_tasks_desc()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(remaining, vec!["t-5", "t-4", "t-1"]);
        assert!(!logs_dir.join("orphan.log").exists());
        assert!(!logs_dir.join("task-2.log").exists());
        assert!(logs_dir.join("task-1.log").exists());
    }

    #[test]
    fn cleanup_updates_cache_deletes_cached_installers() {
        let tmp = TempDir::new().unwrap();
        let updates_dir = tmp.path().join("updates");
        std::fs::create_dir_all(&updates_dir).unwrap();
        std::fs::write(updates_dir.join("FE-Packing-v1.0.1-x64-setup.exe"), vec![1u8; 512]).unwrap();
        std::fs::write(updates_dir.join("apply-portable-update.ps1"), b"echo ok").unwrap();

        let (count, bytes) = cleanup_updates_cache(tmp.path());
        assert_eq!(count, 2);
        assert!(bytes >= 512);
        assert_eq!(dir_stats(&updates_dir), (0, 0));
    }

    #[test]
    fn compute_storage_stats_lists_worktrees_and_deletes_single_item() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();
        let artifacts_dir = data_dir.join("artifacts");
        let worktrees_dir = data_dir.join("worktrees");
        let logs_dir = data_dir.join("logs");
        std::fs::create_dir_all(&artifacts_dir).unwrap();
        std::fs::create_dir_all(&worktrees_dir).unwrap();
        std::fs::create_dir_all(&logs_dir).unwrap();

        let db = Database::open(&data_dir.join("test.db")).unwrap();
        let make_proj = |name: &str, repo: &str| {
            db.save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: name.into(),
                repo_path: repo.into(),
                remote_name: "origin".into(),
                package_manager: "npm".into(),
                detected_package_manager: "npm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![],
            })
            .unwrap()
        };
        let proj_a = make_proj("app-alpha", r"D:\repos\app-alpha");
        let proj_b = make_proj("app-beta", r"D:\repos\app-beta");

        let wt_a = worktrees_dir.join(&proj_a.id);
        std::fs::create_dir_all(wt_a.join("node_modules").join("pkg")).unwrap();
        std::fs::write(wt_a.join("node_modules").join("pkg").join("index.js"), vec![b'x'; 256]).unwrap();

        let wt_b = worktrees_dir.join(&proj_b.id);
        std::fs::create_dir_all(&wt_b).unwrap();
        std::fs::write(wt_b.join("package.json"), b"{}").unwrap();

        let wt_orphan = worktrees_dir.join("orphan-proj");
        std::fs::create_dir_all(&wt_orphan).unwrap();
        std::fs::write(wt_orphan.join("junk.txt"), b"123").unwrap();

        let locks = TaskLocks::default();
        let stats = compute_storage_stats(
            &db,
            data_dir,
            &artifacts_dir,
            &worktrees_dir,
            &logs_dir,
            &locks,
        )
        .unwrap();
        assert_eq!(stats.worktrees_count, 3);
        assert_eq!(stats.worktrees.len(), 3);
        let alpha_entry = stats
            .worktrees
            .iter()
            .find(|w| w.dir_name == proj_a.id)
            .unwrap();
        assert_eq!(alpha_entry.project_name, "app-alpha");
        assert!(alpha_entry.has_node_modules);
        assert!(!alpha_entry.is_orphan);

        let orphan_entry = stats
            .worktrees
            .iter()
            .find(|w| w.dir_name == "orphan-proj")
            .unwrap();
        assert!(orphan_entry.is_orphan);

        // Reject path traversal
        assert!(delete_single_worktree(&db, &worktrees_dir, &locks, "../evil").is_err());

        // Block when project is busy
        let guard = locks.acquire(&proj_b.id, "env-b").unwrap();
        assert!(delete_single_worktree(&db, &worktrees_dir, &locks, &proj_b.id).is_err());
        drop(guard);

        // Delete only proj_a worktree
        let res = delete_single_worktree(&db, &worktrees_dir, &locks, &proj_a.id).unwrap();
        assert!(res.removed);
        assert!(res.freed_bytes >= 256);
        assert!(!wt_a.exists());
        assert!(wt_b.exists());
        assert!(wt_orphan.exists());
    }

    #[test]
    fn migrate_worktrees_validates_paths_and_migrates_real_git_worktree() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().join("app-data");
        let artifacts_dir = data_dir.join("artifacts");
        let logs_dir = data_dir.join("logs");
        let default_wt_dir = default_worktrees_dir(&data_dir);
        std::fs::create_dir_all(&artifacts_dir).unwrap();
        std::fs::create_dir_all(&logs_dir).unwrap();
        std::fs::create_dir_all(&default_wt_dir).unwrap();

        // Create a real local git repository
        let repo_dir = tmp.path().join("sample-repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let git_ok = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(&repo_dir)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git_ok(&["init", "-b", "master"]);
        git_ok(&["config", "user.email", "test@example.com"]);
        git_ok(&["config", "user.name", "Test User"]);
        std::fs::write(repo_dir.join("package.json"), r#"{"name":"sample"}"#).unwrap();
        git_ok(&["add", "."]);
        git_ok(&["commit", "-m", "init"]);
        let sha_out = std::process::Command::new("git")
            .current_dir(&repo_dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let commit_sha = String::from_utf8_lossy(&sha_out.stdout).trim().to_string();

        let db = Database::open(&data_dir.join("test.db")).unwrap();
        let proj_npm = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "sample-npm".into(),
                repo_path: repo_dir.to_string_lossy().to_string(),
                remote_name: "origin".into(),
                package_manager: "npm".into(),
                detected_package_manager: "npm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![],
            })
            .unwrap();
        let proj_pnpm = db
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "sample-pnpm".into(),
                repo_path: tmp.path().join("other-repo").to_string_lossy().to_string(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![],
            })
            .unwrap();

        // Create real git worktree for proj_npm with regular node_modules
        let wt_npm = crate::git_ops::prepare_isolated_worktree(
            &repo_dir,
            &proj_npm.id,
            &commit_sha,
            &default_wt_dir,
        )
        .unwrap();
        std::fs::create_dir_all(wt_npm.join("node_modules").join("dep-a")).unwrap();
        std::fs::write(
            wt_npm.join("node_modules").join("dep-a").join("index.js"),
            b"module.exports = 1;",
        )
        .unwrap();
        std::fs::write(wt_npm.join(".fe-packing-lockhash"), b"hash-npm").unwrap();

        // Create simulated pnpm worktree with .pnpm directory
        let wt_pnpm = default_wt_dir.join(&proj_pnpm.id);
        std::fs::create_dir_all(wt_pnpm.join("node_modules").join(".pnpm").join("pkg@1")).unwrap();
        std::fs::write(wt_pnpm.join("package.json"), b"{}").unwrap();
        std::fs::write(wt_pnpm.join(".fe-packing-lockhash"), b"hash-pnpm").unwrap();

        // Also create an orphan dir in default_wt_dir
        let wt_orphan = default_wt_dir.join("stale-orphan");
        std::fs::create_dir_all(&wt_orphan).unwrap();
        std::fs::write(wt_orphan.join("old.txt"), b"old").unwrap();

        let locks = TaskLocks::default();

        // Validation: reject relative path
        assert!(migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            "relative/worktrees",
            true
        )
        .is_err());

        // Validation: reject overlapping repo directory
        assert!(migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            &repo_dir.to_string_lossy(),
            true
        )
        .is_err());

        // Validation: reject non-empty unrelated directory
        let non_empty_dir = tmp.path().join("personal-docs");
        std::fs::create_dir_all(&non_empty_dir).unwrap();
        std::fs::write(non_empty_dir.join("important.docx"), b"data").unwrap();
        assert!(migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            &non_empty_dir.to_string_lossy(),
            true
        )
        .is_err());

        // Validation: block while any project lock is held
        let busy_guard = locks.acquire_project(&proj_npm.id).unwrap();
        let target_dir = tmp.path().join("custom-worktrees");
        assert!(migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            &target_dir.to_string_lossy(),
            true
        )
        .is_err());
        drop(busy_guard);

        // Execute one-click migration
        let res = migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            &target_dir.to_string_lossy(),
            true,
        )
        .unwrap();
        assert!(!res.is_default);
        assert_eq!(res.migrated_count, 2);
        assert_eq!(res.cleaned_count, 1); // orphan cleaned
        assert_eq!(res.skipped_pnpm_node_modules_count, 1);
        assert_eq!(
            db.get_custom_worktrees_dir(),
            target_dir.to_string_lossy().to_string()
        );
        assert!(target_dir.join(WORKTREES_MARKER_FILE).is_file());
        assert!(!default_wt_dir.join(&proj_npm.id).exists());
        assert!(!default_wt_dir.join(&proj_pnpm.id).exists());
        assert!(!wt_orphan.exists());

        // Verify npm node_modules and lockhash were preserved
        let migrated_npm = target_dir.join(&proj_npm.id);
        assert!(migrated_npm
            .join("node_modules")
            .join("dep-a")
            .join("index.js")
            .is_file());
        assert!(migrated_npm.join(".fe-packing-lockhash").is_file());

        // Verify pnpm node_modules and lockhash were omitted so next build cleanly relinks
        let migrated_pnpm = target_dir.join(&proj_pnpm.id);
        assert!(migrated_pnpm.join("package.json").is_file());
        assert!(!migrated_pnpm.join("node_modules").exists());
        assert!(!migrated_pnpm.join(".fe-packing-lockhash").exists());

        // Verify git worktree is valid and reusable at the migrated location
        let reused = crate::git_ops::prepare_isolated_worktree(
            &repo_dir,
            &proj_npm.id,
            &commit_sha,
            &target_dir,
        )
        .unwrap();
        assert_eq!(reused, migrated_npm);
        assert!(reused
            .join("node_modules")
            .join("dep-a")
            .join("index.js")
            .is_file());

        // Switch back to default directory with migrate_existing = false (clean & reset)
        let reset = migrate_worktrees_dir(
            &db,
            &data_dir,
            &artifacts_dir,
            &logs_dir,
            &locks,
            "",
            false,
        )
        .unwrap();
        assert!(reset.is_default);
        assert_eq!(reset.migrated_count, 0);
        assert_eq!(reset.cleaned_count, 2);
        assert_eq!(db.get_custom_worktrees_dir(), "");
        assert!(!target_dir.exists());
    }
}
