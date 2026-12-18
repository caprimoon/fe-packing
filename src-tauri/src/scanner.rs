use crate::error::{AppError, AppResult};
use crate::git_ops::{is_git_repo, list_branches, list_remotes};
use crate::models::{DevScriptInfo, ProjectScanResult, ScannedScript};
use crate::validators::{derive_default_env_label, suggest_is_prod};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn load_project_favicon_data_url(dir: &Path) -> Option<String> {
    const CANDIDATES: &[(&str, &str)] = &[
        ("public/favicon.png", "image/png"),
        ("favicon.png", "image/png"),
        ("src/assets/favicon.png", "image/png"),
        ("public/favicon.ico", "image/x-icon"),
        ("public/favicon.svg", "image/svg+xml"),
        ("favicon.ico", "image/x-icon"),
        ("favicon.svg", "image/svg+xml"),
    ];
    for (rel, mime) in CANDIDATES {
        let candidate = dir.join(rel);
        if candidate.is_file() {
            if let Ok(bytes) = std::fs::read(&candidate) {
                if !bytes.is_empty() && bytes.len() <= 512 * 1024 {
                    return Some(format!("data:{mime};base64,{}", B64.encode(&bytes)));
                }
            }
        }
    }
    None
}

pub fn scan_dev_scripts(dir: &Path) -> Vec<DevScriptInfo> {
    let pkg_path = dir.join("package.json");
    let Ok(raw) = std::fs::read_to_string(&pkg_path) else {
        return Vec::new();
    };
    let Ok(pkg) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(script_obj) = pkg.get("scripts").and_then(|v| v.as_object()) else {
        return Vec::new();
    };

    let mut ordered: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in script_obj {
        let lower = k.to_ascii_lowercase();
        let is_dev = lower == "dev"
            || lower.starts_with("dev:")
            || lower == "serve"
            || lower.starts_with("serve:")
            || lower == "start"
            || lower.starts_with("start:");
        if is_dev {
            if let Some(cmd) = v.as_str() {
                ordered.insert(k.clone(), cmd.to_string());
            }
        }
    }

    let mut result = Vec::new();
    for preferred in ["dev", "serve", "start"] {
        if let Some(cmd) = ordered.remove(preferred) {
            result.push(DevScriptInfo {
                script_name: preferred.to_string(),
                command: cmd,
            });
        }
    }
    for (k, cmd) in ordered {
        result.push(DevScriptInfo {
            script_name: k,
            command: cmd,
        });
    }
    result
}

pub fn scan_project_dir(dir: &Path) -> AppResult<ProjectScanResult> {
    if !dir.exists() || !dir.is_dir() {
        return Err(AppError::NotFound(format!(
            "项目目录不存在或不是文件夹: {}",
            dir.display()
        )));
    }

    let pkg_path = dir.join("package.json");
    if !pkg_path.exists() {
        return Err(AppError::Validation(format!(
            "所选目录未找到 package.json: {}",
            dir.display()
        )));
    }

    let pkg_raw = std::fs::read_to_string(&pkg_path)?;
    let pkg: Value = serde_json::from_str(&pkg_raw)
        .map_err(|e| AppError::Validation(format!("package.json 解析失败: {e}")))?;

    // Prefer folder name over package.json#name (copied templates often keep stale package.json names)
    let dir_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty());
    let pkg_json_name = pkg
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let package_name = dir_name
        .or(pkg_json_name)
        .unwrap_or_else(|| "unnamed-project".to_string());
    let icon_data_url = load_project_favicon_data_url(dir);

    let package_manager_field = pkg
        .get("packageManager")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut lockfiles = Vec::new();
    if dir.join("pnpm-lock.yaml").exists() {
        lockfiles.push("pnpm-lock.yaml".to_string());
    }
    if dir.join("package-lock.json").exists() {
        lockfiles.push("package-lock.json".to_string());
    }
    if dir.join("yarn.lock").exists() {
        lockfiles.push("yarn.lock".to_string());
    }

    let has_multiple_lockfiles = lockfiles.len() > 1;
    let (detected_package_manager, detection_reason) =
        detect_package_manager(dir, package_manager_field.as_deref(), &lockfiles);

    // Extract build and build:* scripts in deterministic order
    let mut scripts = Vec::new();
    if let Some(script_obj) = pkg.get("scripts").and_then(|v| v.as_object()) {
        let mut ordered: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in script_obj {
            if k == "build" || k.starts_with("build:") {
                if let Some(cmd) = v.as_str() {
                    ordered.insert(k.clone(), cmd.to_string());
                }
            }
        }
        // Put build:* first or keep build first? Keeping `build` first then alphabetical `build:*`
        if let Some(cmd) = ordered.remove("build") {
            scripts.push(ScannedScript {
                script_name: "build".to_string(),
                command: cmd,
                default_label: derive_default_env_label("build"),
                suggested_prod: false,
            });
        }
        for (k, cmd) in ordered {
            let default_label = derive_default_env_label(&k);
            let suggested_prod = suggest_is_prod(&k);
            scripts.push(ScannedScript {
                script_name: k,
                command: cmd,
                default_label,
                suggested_prod,
            });
        }
    }

    let is_git = is_git_repo(dir);
    let remotes = if is_git {
        list_remotes(dir)
    } else {
        Vec::new()
    };
    let default_remote = if remotes.iter().any(|r| r == "origin") {
        "origin".to_string()
    } else {
        remotes
            .first()
            .cloned()
            .unwrap_or_else(|| "origin".to_string())
    };

    let branches = if is_git {
        list_branches(dir, &default_remote)
    } else {
        Vec::new()
    };
    let default_branch = branches
        .iter()
        .find(|b| b.name == "master")
        .or_else(|| branches.iter().find(|b| b.name == "main"))
        .or_else(|| branches.iter().find(|b| b.name == "develop"))
        .or_else(|| branches.first())
        .map(|b| b.name.clone())
        .unwrap_or_else(|| "master".to_string());

    Ok(ProjectScanResult {
        repo_path: dir.to_string_lossy().to_string(),
        package_name,
        icon_data_url,
        package_manager_field,
        detected_package_manager,
        detection_reason,
        lockfiles,
        has_multiple_lockfiles,
        is_git_repo: is_git,
        remotes,
        default_remote,
        branches,
        default_branch,
        scripts,
        out_dir_hint: "dist".to_string(),
    })
}

pub fn scan_projects_batch(paths: &[PathBuf]) -> AppResult<Vec<ProjectScanResult>> {
    if paths.is_empty() {
        return Err(AppError::Validation("请至少选择一个目录".into()));
    }

    if paths.len() == 1 {
        let single = &paths[0];
        if !single.exists() || !single.is_dir() {
            return Err(AppError::NotFound(format!(
                "目录不存在或不是文件夹: {}",
                single.display()
            )));
        }
        if single.join("package.json").is_file() {
            return Ok(vec![scan_project_dir(single)?]);
        }

        // Single directory without package.json -> scan direct child subdirectories
        let mut results = Vec::new();
        for entry in std::fs::read_dir(single)?.filter_map(Result::ok) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" || name == "worktrees" {
                continue;
            }
            if sub.join("package.json").is_file() {
                if let Ok(scanned) = scan_project_dir(&sub) {
                    results.push(scanned);
                }
            }
        }
        results.sort_by(|a, b| a.package_name.to_lowercase().cmp(&b.package_name.to_lowercase()));
        if results.is_empty() {
            return Err(AppError::Validation(format!(
                "所选目录及其一级子目录中未找到包含 package.json 的前端项目: {}",
                single.display()
            )));
        }
        return Ok(results);
    }

    let mut results = Vec::new();
    for p in paths {
        if p.is_dir() && p.join("package.json").is_file() {
            if let Ok(scanned) = scan_project_dir(p) {
                results.push(scanned);
            }
        }
    }
    results.sort_by(|a, b| a.package_name.to_lowercase().cmp(&b.package_name.to_lowercase()));
    if results.is_empty() {
        return Err(AppError::Validation(
            "所选多个目录中均未找到包含 package.json 的前端项目".into(),
        ));
    }
    Ok(results)
}

fn detect_package_manager(
    dir: &Path,
    pkg_mgr_field: Option<&str>,
    lockfiles: &[String],
) -> (String, String) {
    if let Some(field) = pkg_mgr_field {
        let lower = field.trim().to_lowercase();
        if lower.starts_with("pnpm") {
            return (
                "pnpm".to_string(),
                format!("package.json packageManager 字段指定为 `{field}`"),
            );
        }
        if lower.starts_with("npm") {
            return (
                "npm".to_string(),
                format!("package.json packageManager 字段指定为 `{field}`"),
            );
        }
    }

    if dir.join("node_modules").join(".pnpm").exists() {
        return (
            "pnpm".to_string(),
            "检测到本地 node_modules/.pnpm 目录（当前依赖由 pnpm 安装）".to_string(),
        );
    }
    if dir.join("node_modules").join(".package-lock.json").exists() {
        return (
            "npm".to_string(),
            "检测到本地 node_modules/.package-lock.json（当前依赖由 npm 安装）".to_string(),
        );
    }

    if lockfiles.iter().any(|l| l == "pnpm-lock.yaml") {
        let reason = if lockfiles.len() > 1 {
            "同时存在多个锁文件，优先匹配 pnpm-lock.yaml（可在项目中手动切换）"
        } else {
            "检测到 pnpm-lock.yaml"
        };
        return ("pnpm".to_string(), reason.to_string());
    }
    if lockfiles.iter().any(|l| l == "package-lock.json") {
        return ("npm".to_string(), "检测到 package-lock.json".to_string());
    }

    ("pnpm".to_string(), "未检测到锁文件，默认使用 pnpm".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn scans_package_json_and_prefers_node_modules_pnpm_over_dual_lockfile() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("demo-web-app");
        std::fs::create_dir_all(root.join("public")).unwrap();
        std::fs::write(root.join("public").join("favicon.png"), b"fakepng").unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{
                "name": "legacy-template-name",
                "scripts": {
                    "dev": "vite",
                    "build": "vite build",
                    "build:207": "vite build --mode 207",
                    "build:93": "vite build --mode 93"
                }
            }"#,
        )
        .unwrap();
        std::fs::write(root.join("package-lock.json"), "{}").unwrap();
        std::fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'").unwrap();
        std::fs::create_dir_all(root.join("node_modules").join(".pnpm")).unwrap();

        let res = scan_project_dir(&root).unwrap();
        assert_eq!(res.package_name, "demo-web-app");
        assert!(res
            .icon_data_url
            .as_deref()
            .unwrap_or("")
            .starts_with("data:image/png;base64,"));
        assert_eq!(res.detected_package_manager, "pnpm");
        assert!(res.has_multiple_lockfiles);
        assert_eq!(res.scripts.len(), 3);
        assert_eq!(res.scripts[0].script_name, "build");
        assert_eq!(res.scripts[1].script_name, "build:207");
        assert_eq!(res.scripts[1].default_label, "207");
        assert!(!res.scripts[1].suggested_prod);
        assert_eq!(res.scripts[2].script_name, "build:93");
        assert!(res.scripts[2].suggested_prod);
    }

    #[test]
    fn scans_parent_directory_children_and_skips_non_frontend_dirs() {
        let tmp = TempDir::new().unwrap();
        let parent = tmp.path();

        let app_a = parent.join("app-alpha");
        let app_b = parent.join("app-beta");
        let non_fe = parent.join("docs");
        let hidden = parent.join(".hidden-app");
        std::fs::create_dir_all(&app_a).unwrap();
        std::fs::create_dir_all(&app_b).unwrap();
        std::fs::create_dir_all(&non_fe).unwrap();
        std::fs::create_dir_all(&hidden).unwrap();

        std::fs::write(
            app_a.join("package.json"),
            r#"{"name":"old-name","scripts":{"build:207":"vite build --mode 207"}}"#,
        )
        .unwrap();
        std::fs::write(
            app_b.join("package.json"),
            r#"{"name":"b","scripts":{"build":"vite build"}}"#,
        )
        .unwrap();
        std::fs::write(
            hidden.join("package.json"),
            r#"{"name":"hidden","scripts":{"build":"vite build"}}"#,
        )
        .unwrap();

        let found = scan_projects_batch(&[parent.to_path_buf()]).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].package_name, "app-alpha");
        assert_eq!(found[1].package_name, "app-beta");
    }
}
