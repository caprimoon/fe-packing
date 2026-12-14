use crate::db::{is_unbound_repo_path, Database};
use crate::error::{AppError, AppResult};
use crate::git_ops::prune_worktrees;
use crate::locks::TaskLocks;
use crate::models::{ProjectRecord, SingleWorktreeCleanupResult, StorageStats, WorktreeCacheEntry};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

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

    Ok(StorageStats {
        data_dir: data_dir.to_string_lossy().to_string(),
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
}
