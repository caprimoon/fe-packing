use crate::error::{AppError, AppResult};
use crate::models::{BranchInfo, BranchPullResult, BranchRefreshResult};
use crate::validators::validate_branch_or_sha;
use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn git_command(repo_path: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn run_git(repo_path: &Path, args: &[&str]) -> AppResult<String> {
    let output = git_command(repo_path)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| AppError::Git(format!("无法执行 git 命令: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(AppError::Git(format!(
            "git {} 失败: {}",
            args.join(" "),
            detail
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn is_git_repo(repo_path: &Path) -> bool {
    git_command(repo_path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

pub const KNOWN_LOCKFILES: &[&str] = &["pnpm-lock.yaml", "package-lock.json", "yarn.lock"];

pub fn list_tracked_lockfiles(repo_path: &Path) -> Vec<String> {
    let Ok(out) = run_git(
        repo_path,
        &["ls-files", "--", "pnpm-lock.yaml", "package-lock.json", "yarn.lock"],
    ) else {
        return Vec::new();
    };
    let tracked_set: std::collections::HashSet<&str> = out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    KNOWN_LOCKFILES
        .iter()
        .filter(|lf| tracked_set.contains(**lf))
        .map(|lf| (*lf).to_string())
        .collect()
}

pub fn clean_untracked_lockfiles(wt_dir: &Path) -> Vec<String> {
    let tracked = list_tracked_lockfiles(wt_dir);
    let mut removed = Vec::new();
    for lf in KNOWN_LOCKFILES {
        if tracked.iter().any(|t| t == lf) {
            continue;
        }
        let path = wt_dir.join(lf);
        if path.is_file() && std::fs::remove_file(&path).is_ok() {
            removed.push((*lf).to_string());
        }
    }
    removed
}

pub fn list_remotes(repo_path: &Path) -> Vec<String> {
    match run_git(repo_path, &["remote"]) {
        Ok(out) => out
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn list_branches(repo_path: &Path, remote_name: &str) -> Vec<BranchInfo> {
    let format = "%(refname)\x1f%(refname:short)\x1f%(objectname)\x1f%(objectname:short)\x1f%(subject)\x1f%(authorname)\x1f%(committerdate:iso-strict)";
    let mut branches: Vec<BranchInfo> = Vec::new();
    let mut seen_names: HashMap<String, usize> = HashMap::new();
    let mut local_refs: HashMap<String, (String, String)> = HashMap::new();
    let mut remote_refs: HashMap<String, (String, String)> = HashMap::new();

    let remote_prefix = format!("refs/remotes/{remote_name}/");
    if let Ok(out) = run_git(
        repo_path,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &format!("--format={format}"),
            &remote_prefix,
            "refs/heads/",
        ],
    ) {
        for line in out.lines() {
            let cols: Vec<&str> = line.split('\x1f').collect();
            if cols.len() < 7 {
                continue;
            }
            let full_ref = cols[0].trim();
            if full_ref.ends_with("/HEAD") {
                continue;
            }
            let is_remote = full_ref.starts_with(&remote_prefix);
            let name = if is_remote {
                full_ref
                    .strip_prefix(&remote_prefix)
                    .unwrap_or(cols[1])
                    .to_string()
            } else {
                cols[1].trim().to_string()
            };
            if name.is_empty() || name == "HEAD" {
                continue;
            }
            let sha = cols[2].trim().to_string();
            let short_sha = cols[3].trim().to_string();

            if is_remote {
                remote_refs.insert(name.clone(), (full_ref.to_string(), short_sha.clone()));
            } else {
                local_refs.insert(name.clone(), (full_ref.to_string(), short_sha.clone()));
            }

            let info = BranchInfo {
                name: name.clone(),
                full_ref: full_ref.to_string(),
                commit_sha: sha,
                short_sha,
                subject: cols[4].trim().to_string(),
                author: cols[5].trim().to_string(),
                committed_at: cols[6].trim().to_string(),
                is_remote,
                ahead_count: 0,
                behind_count: 0,
                has_local: !is_remote,
                has_remote: is_remote,
                local_sha: None,
                remote_sha: None,
            };

            if let Some(&existing_idx) = seen_names.get(&name) {
                // Prefer remote tracking ref as primary commit target when both exist
                if is_remote && !branches[existing_idx].is_remote {
                    branches[existing_idx] = info;
                }
            } else {
                seen_names.insert(name, branches.len());
                branches.push(info);
            }
        }
    }

    // Compute ahead/behind counts when both local and remote tracking refs exist
    for b in &mut branches {
        let local = local_refs.get(&b.name);
        let remote = remote_refs.get(&b.name);
        b.has_local = local.is_some();
        b.has_remote = remote.is_some();
        b.local_sha = local.map(|(_, s)| s.clone());
        b.remote_sha = remote.map(|(_, s)| s.clone());

        if let (Some((local_ref, _)), Some((remote_ref, _))) = (local, remote) {
            let range = format!("{remote_ref}...{local_ref}");
            if let Ok(counts_out) = run_git(repo_path, &["rev-list", "--left-right", "--count", &range]) {
                let parts: Vec<&str> = counts_out.split_whitespace().collect();
                if parts.len() == 2 {
                    b.behind_count = parts[0].parse::<u32>().unwrap_or(0);
                    b.ahead_count = parts[1].parse::<u32>().unwrap_or(0);
                }
            }
        }
    }

    // Prioritize master / develop / main at the top for ergonomics
    branches.sort_by(|a, b| {
        let rank = |name: &str| match name {
            "master" => 0,
            "develop" => 1,
            "main" => 2,
            _ => 3,
        };
        rank(&a.name)
            .cmp(&rank(&b.name))
            .then_with(|| b.committed_at.cmp(&a.committed_at))
    });
    branches
}

pub fn refresh_branches(
    project_id: &str,
    repo_path: &Path,
    remote_name: &str,
) -> AppResult<BranchRefreshResult> {
    if !repo_path.exists() {
        return Err(AppError::NotFound(format!(
            "仓库目录不存在: {}",
            repo_path.display()
        )));
    }
    if !is_git_repo(repo_path) {
        return Err(AppError::Git(format!(
            "目录不是有效的 Git 仓库: {}",
            repo_path.display()
        )));
    }

    let safe_remote = validate_branch_or_sha(remote_name)?;
    let fetch_res = run_git(repo_path, &["fetch", &safe_remote, "--prune"]);
    let (online, fetch_error) = match fetch_res {
        Ok(_) => (true, None),
        Err(err) => (false, Some(err.to_string())),
    };

    let branches = list_branches(repo_path, &safe_remote);
    Ok(BranchRefreshResult {
        project_id: project_id.to_string(),
        remote_name: safe_remote,
        online,
        fetched_at: Utc::now().to_rfc3339(),
        fetch_error,
        branches,
    })
}

pub fn resolve_commit_meta(repo_path: &Path, commit_or_ref: &str) -> AppResult<BranchInfo> {
    let safe_ref = validate_branch_or_sha(commit_or_ref)?;
    let out = run_git(
        repo_path,
        &[
            "show",
            "-s",
            "--format=%H%x1f%h%x1f%s%x1f%an%x1f%cI",
            &safe_ref,
        ],
    )?;
    let line = out.lines().next().unwrap_or("");
    let cols: Vec<&str> = line.split('\x1f').collect();
    if cols.len() < 5 {
        return Err(AppError::Git(format!("无法解析 commit `{safe_ref}` 信息")));
    }
    Ok(BranchInfo {
        name: safe_ref.clone(),
        full_ref: safe_ref,
        commit_sha: cols[0].trim().to_string(),
        short_sha: cols[1].trim().to_string(),
        subject: cols[2].trim().to_string(),
        author: cols[3].trim().to_string(),
        committed_at: cols[4].trim().to_string(),
        is_remote: false,
        ahead_count: 0,
        behind_count: 0,
        has_local: false,
        has_remote: false,
        local_sha: None,
        remote_sha: None,
    })
}

pub fn prune_worktrees(repo_path: &Path) {
    if repo_path.is_dir() && is_git_repo(repo_path) {
        let _ = run_git(repo_path, &["worktree", "prune"]);
    }
}

pub fn repair_worktree(repo_path: &Path, worktree_path: &Path) {
    if repo_path.is_dir() && is_git_repo(repo_path) && worktree_path.is_dir() {
        if let Some(wt_str) = worktree_path.to_str() {
            let _ = run_git(repo_path, &["worktree", "repair", wt_str]);
        }
    }
}

pub fn prepare_isolated_worktree(
    repo_path: &Path,
    project_id: &str,
    commit_sha: &str,
    worktrees_root: &Path,
) -> AppResult<PathBuf> {
    let safe_sha = validate_branch_or_sha(commit_sha)?;
    std::fs::create_dir_all(worktrees_root)?;
    let wt_dir = worktrees_root.join(project_id);

    // Prune stale git worktree records first in case directory was removed externally
    let _ = run_git(repo_path, &["worktree", "prune"]);

    if wt_dir.exists() {
        let valid_wt = wt_dir.join(".git").exists() && is_git_repo(&wt_dir);
        if valid_wt {
            run_git(&wt_dir, &["checkout", "--detach", "--force", &safe_sha])?;
            run_git(&wt_dir, &["reset", "--hard", &safe_sha])?;
            // Clean untracked files while preserving node_modules and lockhash cache
            run_git(
                &wt_dir,
                &["clean", "-fd", "-e", "node_modules", "-e", ".fe-packing-lockhash"],
            )?;
            // Also remove ignored/untracked lockfiles (e.g. leftover pnpm-lock.yaml from an earlier
            // non-strict install) so `lock_path.exists()` reflects only the checked-out commit.
            let _ = clean_untracked_lockfiles(&wt_dir);
            return Ok(wt_dir);
        } else {
            std::fs::remove_dir_all(&wt_dir)?;
        }
    }

    let wt_str = wt_dir
        .to_str()
        .ok_or_else(|| AppError::Git("worktree 路径含无效 UTF-8".into()))?;
    run_git(
        repo_path,
        &["worktree", "add", "--detach", "--force", wt_str, &safe_sha],
    )?;
    Ok(wt_dir)
}

pub fn pull_branch(
    project_id: &str,
    repo_path: &Path,
    remote_name: &str,
    branch_name: &str,
) -> AppResult<BranchPullResult> {
    sync_branch_internal(project_id, repo_path, remote_name, branch_name, false)
}

pub fn sync_branch(
    project_id: &str,
    repo_path: &Path,
    remote_name: &str,
    branch_name: &str,
) -> AppResult<BranchPullResult> {
    sync_branch_internal(project_id, repo_path, remote_name, branch_name, true)
}

fn sync_branch_internal(
    project_id: &str,
    repo_path: &Path,
    remote_name: &str,
    branch_name: &str,
    push_if_ahead: bool,
) -> AppResult<BranchPullResult> {
    if !repo_path.exists() {
        return Err(AppError::NotFound(format!(
            "仓库目录不存在: {}",
            repo_path.display()
        )));
    }
    if !is_git_repo(repo_path) {
        return Err(AppError::Git(format!(
            "目录不是有效的 Git 仓库: {}",
            repo_path.display()
        )));
    }

    let safe_remote = validate_branch_or_sha(remote_name)?;
    let safe_branch = validate_branch_or_sha(branch_name)?;

    // 1. Fetch latest remote state
    run_git(repo_path, &["fetch", &safe_remote, "--prune"])?;

    // 2. Ensure working tree is clean so we never overwrite or pollute uncommitted edits
    let dirty = run_git(repo_path, &["status", "--porcelain"])?;
    if !dirty.trim().is_empty() {
        return Err(AppError::Git(
            "本地工作区存在未提交的修改或未跟踪文件，为保护代码已中止操作。请先在编辑器中提交或暂存 (stash) 后再试。".into(),
        ));
    }

    let remote_ref = format!("refs/remotes/{safe_remote}/{safe_branch}");
    let remote_exists = run_git(repo_path, &["show-ref", "--verify", "--quiet", &remote_ref]).is_ok();
    let local_ref = format!("refs/heads/{safe_branch}");
    let local_exists = run_git(repo_path, &["show-ref", "--verify", "--quiet", &local_ref]).is_ok();

    if !remote_exists && !local_exists {
        return Err(AppError::Git(format!(
            "本地和远端均不存在分支 `{safe_branch}`"
        )));
    }
    if !push_if_ahead && !remote_exists {
        return Err(AppError::Git(format!(
            "远端 `{safe_remote}/{safe_branch}` 不存在，无法拉取合并"
        )));
    }

    // 3. Switch to target branch if needed
    let current_branch = run_git(repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    let remote_tracking = format!("{safe_remote}/{safe_branch}");
    if current_branch != safe_branch {
        if local_exists {
            run_git(repo_path, &["checkout", &safe_branch])?;
        } else {
            run_git(
                repo_path,
                &["checkout", "-b", &safe_branch, "--track", &remote_tracking],
            )?;
        }
    }

    // 4. Merge remote branch safely if remote exists (abort automatically on conflict)
    let mut did_pull = false;
    if remote_exists {
        let merge_out = match run_git(repo_path, &["merge", "--no-edit", &remote_tracking]) {
            Ok(out) => out,
            Err(err) => {
                let _ = run_git(repo_path, &["merge", "--abort"]);
                return Err(AppError::Git(format!(
                    "拉取合并 `{remote_tracking}` 发生冲突，已自动中止合并并还原工作区（未推送任何内容）。请在编辑器中手动解决冲突。详情: {err}"
                )));
            }
        };
        if !merge_out.contains("Already up to date") && !merge_out.contains("Already up-to-date") {
            did_pull = true;
        }
    }

    // 5. Push local ahead commits if requested
    let mut did_push = false;
    if push_if_ahead {
        let ahead_count = if remote_exists {
            run_git(
                repo_path,
                &["rev-list", "--count", &format!("{remote_tracking}..HEAD")],
            )?
            .trim()
            .parse::<u32>()
            .unwrap_or(0)
        } else {
            1
        };
        if ahead_count > 0 {
            run_git(repo_path, &["push", "-u", &safe_remote, &safe_branch])?;
            did_push = true;
        }
    }

    let message = match (did_pull, did_push) {
        (true, true) => format!("已完成拉取合并并推送本地提交到 `{remote_tracking}`"),
        (true, false) => format!("已拉取并合并 `{remote_tracking}` 到本地 `{safe_branch}`"),
        (false, true) => format!("已推送本地 `{safe_branch}` 提交到 `{remote_tracking}`"),
        (false, false) => format!("分支 `{safe_branch}` 已与远端完全同步"),
    };

    let branches = list_branches(repo_path, &safe_remote);
    Ok(BranchPullResult {
        project_id: project_id.to_string(),
        branch_name: safe_branch,
        message,
        fetched_at: Utc::now().to_rfc3339(),
        branches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn pull_branch_blocks_dirty_tree_merges_cleanly_and_aborts_on_conflict() {
        let tmp = TempDir::new().unwrap();
        let bare = tmp.path().join("remote.git");
        let dev_a = tmp.path().join("dev_a");
        let dev_b = tmp.path().join("dev_b");

        std::fs::create_dir_all(&bare).unwrap();
        run(&bare, &["init", "--bare", "-b", "master"]);

        run(tmp.path(), &["clone", bare.to_str().unwrap(), "dev_a"]);
        run(&dev_a, &["checkout", "-B", "master"]);
        run(&dev_a, &["config", "user.email", "a@test.com"]);
        run(&dev_a, &["config", "user.name", "A"]);
        std::fs::write(dev_a.join("app.txt"), "v1\n").unwrap();
        run(&dev_a, &["add", "."]);
        run(&dev_a, &["commit", "-m", "init"]);
        run(&dev_a, &["push", "-u", "origin", "master"]);

        run(tmp.path(), &["clone", bare.to_str().unwrap(), "dev_b"]);
        run(&dev_b, &["config", "user.email", "b@test.com"]);
        run(&dev_b, &["config", "user.name", "B"]);

        // Dev A pushes v2
        std::fs::write(dev_a.join("app.txt"), "v2\n").unwrap();
        run(&dev_a, &["commit", "-am", "v2"]);
        run(&dev_a, &["push", "origin", "master"]);

        // 1. Dirty worktree in dev_b must be blocked
        std::fs::write(dev_b.join("dirty.txt"), "wip").unwrap();
        assert!(pull_branch("p1", &dev_b, "origin", "master").is_err());
        std::fs::remove_file(dev_b.join("dirty.txt")).unwrap();

        // 2. Clean worktree fast-forwards cleanly
        let res = pull_branch("p1", &dev_b, "origin", "master").unwrap();
        assert_eq!(
            std::fs::read_to_string(dev_b.join("app.txt")).unwrap().trim(),
            "v2"
        );
        let master_info = res.branches.iter().find(|b| b.name == "master").unwrap();
        assert_eq!(master_info.behind_count, 0);
        assert_eq!(master_info.ahead_count, 0);

        // 3. Conflict triggers automatic merge --abort and leaves repo clean
        std::fs::write(dev_a.join("app.txt"), "v3-from-a\n").unwrap();
        run(&dev_a, &["commit", "-am", "v3-a"]);
        run(&dev_a, &["push", "origin", "master"]);

        std::fs::write(dev_b.join("app.txt"), "v3-from-b\n").unwrap();
        run(&dev_b, &["commit", "-am", "v3-b"]);

        let err = sync_branch("p1", &dev_b, "origin", "master").unwrap_err();
        assert!(err.to_string().contains("冲突"));
        assert_eq!(
            std::fs::read_to_string(dev_b.join("app.txt")).unwrap().trim(),
            "v3-from-b"
        );
        assert!(run_git(&dev_b, &["status", "--porcelain"]).unwrap().trim().is_empty());

        // 4. Non-conflicting both-side changes pull & push cleanly so ahead=0 and behind=0
        std::fs::write(dev_b.join("b_only.txt"), "from-b\n").unwrap();
        run(&dev_b, &["add", "b_only.txt"]);
        run(&dev_b, &["commit", "-m", "b only"]);
        // Resolve dev_b app.txt to match? No, dev_a had v3-from-a, let's test on a clean branch `develop`
        run(&dev_a, &["checkout", "-b", "develop"]);
        std::fs::write(dev_a.join("dev_a.txt"), "a\n").unwrap();
        run(&dev_a, &["add", "dev_a.txt"]);
        run(&dev_a, &["commit", "-m", "dev_a"]);
        run(&dev_a, &["push", "-u", "origin", "develop"]);

        run(&dev_b, &["fetch", "origin"]);
        run(&dev_b, &["checkout", "-b", "develop", "--track", "origin/develop"]);

        // dev_a pushes a new file, dev_b commits a different new file
        std::fs::write(dev_a.join("remote_new.txt"), "remote\n").unwrap();
        run(&dev_a, &["add", "remote_new.txt"]);
        run(&dev_a, &["commit", "-m", "remote new"]);
        run(&dev_a, &["push", "origin", "develop"]);

        std::fs::write(dev_b.join("local_new.txt"), "local\n").unwrap();
        run(&dev_b, &["add", "local_new.txt"]);
        run(&dev_b, &["commit", "-m", "local new"]);

        let sync_res = sync_branch("p1", &dev_b, "origin", "develop").unwrap();
        assert!(sync_res.message.contains("拉取合并并推送"));
        let dev_info = sync_res
            .branches
            .iter()
            .find(|b| b.name == "develop")
            .unwrap();
        assert_eq!(dev_info.ahead_count, 0);
        assert_eq!(dev_info.behind_count, 0);
    }
}
