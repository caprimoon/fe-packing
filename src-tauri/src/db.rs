use crate::crypto::{
    decrypt_with_passphrase, encrypt_with_passphrase, protect_local, unprotect_local,
};
use crate::error::{AppError, AppResult};
use crate::models::{
    AppSettings, ArtifactRecord, BranchInfo, ConfigExportBundle, DevGroup, EnvironmentRecord,
    ExportEnvironmentEntry, ExportProjectEntry, ExportServerEntry, ImportSummary, ProjectRecord,
    RemoteInspectResult, SaveAppSettingsInput, SaveProjectWithEnvsInput, SaveServerInput,
    ServerProfile, ServerProfileSecret, TaskRecord, WecomConfigSecret,
};
use crate::scanner::load_project_favicon_data_url;
use crate::validators::{
    derive_default_env_label, is_safe_id, validate_branch_or_sha, validate_out_dir,
    validate_remote_dir, validate_script_name, validate_ssh_host, validate_ssh_username,
};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

pub const UNBOUND_REPO_PREFIX: &str = "__unbound__:";

pub fn is_unbound_repo_path(repo_path: &str) -> bool {
    let trimmed = repo_path.trim();
    trimmed.is_empty() || trimmed.starts_with(UNBOUND_REPO_PREFIX)
}

pub fn make_unbound_repo_path(project_id: &str) -> String {
    format!("{UNBOUND_REPO_PREFIX}{project_id}")
}

#[derive(Debug, Deserialize)]
struct FinalShellConnectionEntry {
    name: String,
    host: String,
    #[serde(default = "default_ssh_port")]
    port: u16,
    username: String,
    #[serde(default, alias = "auth_type")]
    auth: String,
    #[serde(default, alias = "secret")]
    password: Option<String>,
    #[serde(default)]
    private_key_path: Option<String>,
    #[serde(default)]
    remark: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

fn parse_import_bundle(json_content: &str) -> AppResult<ConfigExportBundle> {
    let val: serde_json::Value = serde_json::from_str(json_content)
        .map_err(|e| AppError::Validation(format!("配置 JSON 格式无效: {e}")))?;

    if val.is_array() {
        let entries: Vec<FinalShellConnectionEntry> = serde_json::from_value(val)
            .map_err(|e| AppError::Validation(format!("FinalShell 连接数组解析失败: {e}")))?;
        if entries.is_empty() {
            return Err(AppError::Validation("导入的服务器数组为空".into()));
        }
        let mut servers = Vec::with_capacity(entries.len());
        for entry in entries {
            let name = entry.name.trim().to_string();
            let host = entry.host.trim().to_string();
            let username = entry.username.trim().to_string();
            let port = if entry.port == 0 { 22 } else { entry.port };
            if name.is_empty() || host.is_empty() || username.is_empty() {
                return Err(AppError::Validation(format!(
                    "服务器条目缺少必要字段 (name/host/username): name=`{name}`, host=`{host}`"
                )));
            }
            let digest = hex::encode(Sha256::digest(
                format!("finalshell:{name}|{host}|{port}|{username}").as_bytes(),
            ));
            let id = format!("fs-{}", &digest[..16]);
            let auth_type = match entry.auth.trim().to_lowercase().as_str() {
                "private_key" | "key" | "publickey" => "private_key".to_string(),
                "agent" => "agent".to_string(),
                _ => "password".to_string(),
            };
            let remark = entry
                .remark
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    entry
                        .format
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|_| "Imported from FinalShell".to_string())
                });

            servers.push(ExportServerEntry {
                id,
                name,
                host,
                port,
                username,
                auth_type,
                secret: entry.password.filter(|s| !s.is_empty()),
                private_key_path: entry
                    .private_key_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                host_fingerprint: None,
                remark,
            });
        }
        return Ok(ConfigExportBundle {
            schema_version: 1,
            exported_at: Utc::now().to_rfc3339(),
            secret_mode: "plaintext".to_string(),
            servers,
            projects: Vec::new(),
            environments: Vec::new(),
        });
    }

    let bundle: ConfigExportBundle = serde_json::from_value(val)
        .map_err(|e| AppError::Validation(format!("配置 JSON 结构无效: {e}")))?;
    if bundle.schema_version != 1 {
        return Err(AppError::Validation(format!(
            "不支持的配置版本: {}",
            bundle.schema_version
        )));
    }
    Ok(bundle)
}

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(db_path: &Path) -> AppResult<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.migrate()?;
        Ok(db)
    }

    fn lock_conn(&self) -> AppResult<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| AppError::Locked("数据库连接锁内部状态异常，请重启应用".into()))
    }

    fn migrate(&self) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                repo_path TEXT NOT NULL UNIQUE,
                remote_name TEXT NOT NULL DEFAULT 'origin',
                package_manager TEXT NOT NULL DEFAULT 'pnpm',
                detected_package_manager TEXT NOT NULL DEFAULT 'pnpm',
                allow_lockfile_fallback INTEGER NOT NULL DEFAULT 0,
                default_branch TEXT NOT NULL DEFAULT 'master',
                last_branches_json TEXT NOT NULL DEFAULT '[]',
                last_fetched_at TEXT,
                pinned INTEGER NOT NULL DEFAULT 0,
                pinned_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS server_profiles (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                host TEXT NOT NULL,
                port INTEGER NOT NULL DEFAULT 22,
                username TEXT NOT NULL,
                auth_type TEXT NOT NULL DEFAULT 'password',
                encrypted_secret TEXT NOT NULL DEFAULT '',
                private_key_path TEXT,
                host_fingerprint TEXT,
                remark TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS environments (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                script_name TEXT NOT NULL,
                display_name TEXT NOT NULL,
                is_prod INTEGER NOT NULL DEFAULT 0,
                out_dir TEXT NOT NULL DEFAULT 'dist',
                default_branch TEXT,
                server_id TEXT REFERENCES server_profiles(id) ON DELETE SET NULL,
                remote_dir TEXT,
                health_check_url TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                sort_order INTEGER NOT NULL DEFAULT 0,
                last_remote_status_json TEXT,
                last_checked_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(project_id, script_name)
            );

            CREATE TABLE IF NOT EXISTS artifacts (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
                branch TEXT NOT NULL,
                commit_sha TEXT NOT NULL,
                commit_short_sha TEXT NOT NULL,
                commit_message TEXT NOT NULL,
                commit_author TEXT NOT NULL,
                script_name TEXT NOT NULL,
                package_manager TEXT NOT NULL,
                archive_path TEXT NOT NULL,
                manifest_path TEXT NOT NULL,
                archive_sha256 TEXT NOT NULL,
                file_count INTEGER NOT NULL,
                total_bytes INTEGER NOT NULL,
                built_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
                task_type TEXT NOT NULL,
                status TEXT NOT NULL,
                branch TEXT,
                commit_sha TEXT,
                artifact_id TEXT,
                operator TEXT NOT NULL,
                command_summary TEXT NOT NULL,
                exit_code INTEGER,
                log_path TEXT NOT NULL,
                remote_version_before TEXT,
                remote_version_after TEXT,
                error_message TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                duration_ms INTEGER
            );

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
        let has_env_default_branch = {
            let mut stmt = conn.prepare("PRAGMA table_info(environments)")?;
            let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
            let mut found = false;
            for c in cols {
                if c? == "default_branch" {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_env_default_branch {
            conn.execute("ALTER TABLE environments ADD COLUMN default_branch TEXT", [])?;
        }
        let (has_proj_pinned, has_proj_pinned_at, has_proj_allow_lockfile_fallback) = {
            let mut stmt = conn.prepare("PRAGMA table_info(projects)")?;
            let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
            let mut pinned = false;
            let mut pinned_at = false;
            let mut allow_lockfile_fallback = false;
            for c in cols {
                match c?.as_str() {
                    "pinned" => pinned = true,
                    "pinned_at" => pinned_at = true,
                    "allow_lockfile_fallback" => allow_lockfile_fallback = true,
                    _ => {}
                }
            }
            (pinned, pinned_at, allow_lockfile_fallback)
        };
        if !has_proj_pinned {
            conn.execute(
                "ALTER TABLE projects ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !has_proj_pinned_at {
            conn.execute("ALTER TABLE projects ADD COLUMN pinned_at TEXT", [])?;
        }
        if !has_proj_allow_lockfile_fallback {
            conn.execute(
                "ALTER TABLE projects ADD COLUMN allow_lockfile_fallback INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        Ok(())
    }

    fn get_setting_raw(conn: &Connection, key: &str) -> AppResult<Option<String>> {
        Ok(conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn set_setting_raw(conn: &Connection, key: &str, value: &str) -> AppResult<()> {
        conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn mask_webhook_url(url: &str) -> String {
        if let Some(pos) = url.find("key=") {
            let prefix = &url[..pos + 4];
            let key_part = &url[pos + 4..];
            let tail: String = key_part
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return format!("{prefix}****{tail}");
        }
        if url.len() <= 24 {
            return "****".to_string();
        }
        let head: String = url.chars().take(24).collect();
        let tail: String = url
            .chars()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{head}...{tail}")
    }

    pub fn validate_update_settings(
        github_repo: &str,
        github_proxy_url: &str,
    ) -> AppResult<(String, String)> {
        let trimmed_repo = github_repo.trim();
        let repo = if trimmed_repo.is_empty() {
            "caprimoon/fe-packing".to_string()
        } else {
            let valid = regex::Regex::new(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$")
                .unwrap()
                .is_match(trimmed_repo);
            if !valid {
                return Err(AppError::Validation(
                    "GitHub 仓库格式无效，请使用 owner/repo 格式（如 caprimoon/fe-packing）".into(),
                ));
            }
            trimmed_repo.to_string()
        };

        let proxy = github_proxy_url.trim().to_string();
        if !proxy.is_empty() && !proxy.starts_with("https://") && !proxy.starts_with("http://") {
            return Err(AppError::Validation(
                "GitHub 下载加速代理地址必须以 https:// 或 http:// 开头".into(),
            ));
        }
        Ok((repo, proxy))
    }

    pub fn get_app_settings(&self) -> AppResult<AppSettings> {
        let cfg = self.get_wecom_config_secret()?;
        let conn = self.lock_conn()?;
        let sys_val = Self::get_setting_raw(&conn, "system_notifications_enabled")?;
        let system_notifications_enabled = match sys_val.as_deref() {
            Some("false") | Some("0") => false,
            _ => true,
        };
        let github_repo = Self::get_setting_raw(&conn, "github_repo")?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "caprimoon/fe-packing".to_string());
        let github_proxy_url = Self::get_setting_raw(&conn, "github_proxy_url")?
            .unwrap_or_default()
            .trim()
            .to_string();
        let auto_check_updates = !matches!(
            Self::get_setting_raw(&conn, "auto_check_updates")?.as_deref(),
            Some("false") | Some("0")
        );
        let artifact_retention_count = Self::get_setting_raw(&conn, "artifact_retention_count")?
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(2);
        let task_log_retention_count = Self::get_setting_raw(&conn, "task_log_retention_count")?
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(50);
        let build_node_memory_mb = Self::get_setting_raw(&conn, "build_node_memory_mb")?
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let custom_worktrees_dir = Self::get_setting_raw(&conn, "worktrees_dir")?
            .unwrap_or_default()
            .trim()
            .to_string();
        drop(conn);
        let detected_node = crate::builder::detect_system_node_memory();
        let wecom_has_secret = cfg
            .secret
            .as_deref()
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let wecom_has_webhook_url = cfg
            .webhook_url
            .as_deref()
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let wecom_webhook_preview = cfg
            .webhook_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(Self::mask_webhook_url);

        Ok(AppSettings {
            system_notifications_enabled,
            wecom_enabled: cfg.enabled,
            wecom_mode: cfg.mode,
            wecom_ws_url: cfg.ws_url,
            wecom_bot_id: cfg.bot_id,
            wecom_has_secret,
            wecom_chat_type: cfg.chat_type,
            wecom_chat_id: cfg.chat_id,
            wecom_has_webhook_url,
            wecom_webhook_preview,
            wecom_notify_on_deploy: cfg.notify_on_deploy,
            wecom_notify_on_rollback: cfg.notify_on_rollback,
            github_repo,
            github_proxy_url,
            auto_check_updates,
            artifact_retention_count,
            task_log_retention_count,
            build_node_memory_mb,
            custom_worktrees_dir,
            detected_node_memory_mb: detected_node.memory_mb,
            detected_node_memory_source: detected_node.source,
            detected_node_options: detected_node.node_options,
        })
    }

    pub fn get_wecom_config_secret(&self) -> AppResult<WecomConfigSecret> {
        let conn = self.lock_conn()?;
        let enabled = matches!(
            Self::get_setting_raw(&conn, "wecom_enabled")?.as_deref(),
            Some("true") | Some("1")
        );
        let mode = match Self::get_setting_raw(&conn, "wecom_mode")?.as_deref() {
            Some("webhook") => "webhook".to_string(),
            _ => "aibot_ws".to_string(),
        };
        let ws_url = Self::get_setting_raw(&conn, "wecom_ws_url")?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "wss://openws.work.weixin.qq.com".to_string());
        let bot_id = Self::get_setting_raw(&conn, "wecom_bot_id")?
            .unwrap_or_default()
            .trim()
            .to_string();
        let secret_enc = Self::get_setting_raw(&conn, "wecom_secret_enc")?.unwrap_or_default();
        let secret = if secret_enc.is_empty() {
            None
        } else {
            // M15: Degrade cleanly if DPAPI secret came from another Windows profile/PC
            unprotect_local(&secret_enc).ok().filter(|s| !s.is_empty())
        };
        let chat_type = match Self::get_setting_raw(&conn, "wecom_chat_type")?.as_deref() {
            Some("2") => 2,
            _ => 1,
        };
        let chat_id = Self::get_setting_raw(&conn, "wecom_chat_id")?
            .unwrap_or_default()
            .trim()
            .to_string();
        let webhook_enc =
            Self::get_setting_raw(&conn, "wecom_webhook_url_enc")?.unwrap_or_default();
        let webhook_url = if webhook_enc.is_empty() {
            None
        } else {
            unprotect_local(&webhook_enc).ok().filter(|s| !s.is_empty())
        };
        let notify_on_deploy = !matches!(
            Self::get_setting_raw(&conn, "wecom_notify_on_deploy")?.as_deref(),
            Some("false") | Some("0")
        );
        let notify_on_rollback = !matches!(
            Self::get_setting_raw(&conn, "wecom_notify_on_rollback")?.as_deref(),
            Some("false") | Some("0")
        );

        Ok(WecomConfigSecret {
            enabled,
            mode,
            ws_url,
            bot_id,
            secret,
            chat_type,
            chat_id,
            webhook_url,
            notify_on_deploy,
            notify_on_rollback,
        })
    }

    pub fn validate_wecom_ws_url(raw: &str) -> AppResult<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok("wss://openws.work.weixin.qq.com".to_string());
        }
        if let Some(rest) = trimmed.strip_prefix("wss://") {
            let host = rest
                .split(['/', ':', '?'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if host == "openws.work.weixin.qq.com" || host.ends_with(".weixin.qq.com") {
                return Ok(trimmed.to_string());
            }
            return Err(AppError::Validation(
                "企微长连接地址仅允许企业微信官方域名（*.weixin.qq.com）".into(),
            ));
        }
        Err(AppError::Validation(
            "企微长连接地址必须使用安全加密的 wss:// 协议".into(),
        ))
    }

    pub fn validate_wecom_webhook_url(raw: &str) -> AppResult<String> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("https://")
            .ok_or_else(|| AppError::Validation("企微 Webhook 地址必须使用 https:// 协议".into()))?;
        let host = rest
            .split(['/', ':', '?'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if host != "qyapi.weixin.qq.com" && !host.ends_with(".weixin.qq.com") {
            return Err(AppError::Validation(
                "企微 Webhook 地址仅允许企业微信官方域名（qyapi.weixin.qq.com）".into(),
            ));
        }
        Ok(trimmed.to_string())
    }

    pub fn save_app_settings(&self, input: &SaveAppSettingsInput) -> AppResult<AppSettings> {
        let mode = match input.wecom_mode.trim() {
            "aibot_ws" => "aibot_ws".to_string(),
            "webhook" => "webhook".to_string(),
            other => {
                return Err(AppError::Validation(format!(
                    "不支持的企微通知模式 `{other}`，仅支持 aibot_ws 或 webhook"
                )))
            }
        };
        let chat_type = match input.wecom_chat_type {
            1 | 2 => input.wecom_chat_type,
            other => {
                return Err(AppError::Validation(format!(
                    "企微会话类型 `{other}` 无效，仅支持 1（单聊）或 2（群聊）"
                )))
            }
        };
        let ws_url = Self::validate_wecom_ws_url(&input.wecom_ws_url)?;

        let bot_id = input.wecom_bot_id.trim().to_string();
        let chat_id = input.wecom_chat_id.trim().to_string();

        {
            let conn = self.lock_conn()?;
            let existing_secret_enc =
                Self::get_setting_raw(&conn, "wecom_secret_enc")?.unwrap_or_default();
            let next_secret_enc = match input.wecom_secret.as_deref().map(str::trim) {
                Some(plain) if !plain.is_empty() => protect_local(plain)?,
                _ if input.keep_existing_wecom_secret.unwrap_or(true) => existing_secret_enc,
                _ => String::new(),
            };

            let existing_webhook_enc =
                Self::get_setting_raw(&conn, "wecom_webhook_url_enc")?.unwrap_or_default();
            let next_webhook_enc = match input.wecom_webhook_url.as_deref().map(str::trim) {
                Some(url) if !url.is_empty() => {
                    let valid = Self::validate_wecom_webhook_url(url)?;
                    protect_local(&valid)?
                }
                _ if input.keep_existing_wecom_webhook.unwrap_or(true) => existing_webhook_enc,
                _ => String::new(),
            };

            Self::set_setting_raw(
                &conn,
                "system_notifications_enabled",
                if input.system_notifications_enabled {
                    "true"
                } else {
                    "false"
                },
            )?;
            Self::set_setting_raw(
                &conn,
                "wecom_enabled",
                if input.wecom_enabled { "true" } else { "false" },
            )?;
            Self::set_setting_raw(&conn, "wecom_mode", &mode)?;
            Self::set_setting_raw(&conn, "wecom_ws_url", &ws_url)?;
            Self::set_setting_raw(&conn, "wecom_bot_id", &bot_id)?;
            Self::set_setting_raw(&conn, "wecom_secret_enc", &next_secret_enc)?;
            Self::set_setting_raw(&conn, "wecom_chat_type", &chat_type.to_string())?;
            Self::set_setting_raw(&conn, "wecom_chat_id", &chat_id)?;
            Self::set_setting_raw(&conn, "wecom_webhook_url_enc", &next_webhook_enc)?;
            Self::set_setting_raw(
                &conn,
                "wecom_notify_on_deploy",
                if input.wecom_notify_on_deploy {
                    "true"
                } else {
                    "false"
                },
            )?;
            Self::set_setting_raw(
                &conn,
                "wecom_notify_on_rollback",
                if input.wecom_notify_on_rollback {
                    "true"
                } else {
                    "false"
                },
            )?;
            if let Some(ref repo_in) = input.github_repo {
                let (repo, proxy) = Self::validate_update_settings(
                    repo_in,
                    input.github_proxy_url.as_deref().unwrap_or(""),
                )?;
                Self::set_setting_raw(&conn, "github_repo", &repo)?;
                Self::set_setting_raw(&conn, "github_proxy_url", &proxy)?;
            }
            if let Some(auto_chk) = input.auto_check_updates {
                Self::set_setting_raw(
                    &conn,
                    "auto_check_updates",
                    if auto_chk { "true" } else { "false" },
                )?;
            }
            if let Some(art_keep) = input.artifact_retention_count {
                Self::set_setting_raw(&conn, "artifact_retention_count", &art_keep.to_string())?;
            }
            if let Some(log_keep) = input.task_log_retention_count {
                Self::set_setting_raw(&conn, "task_log_retention_count", &log_keep.to_string())?;
            }
            if let Some(mem_mb) = input.build_node_memory_mb {
                let valid_mem = Self::validate_build_node_memory_mb(mem_mb)?;
                Self::set_setting_raw(&conn, "build_node_memory_mb", &valid_mem.to_string())?;
            }
            if let Some(ref wt_dir) = input.custom_worktrees_dir {
                Self::set_setting_raw(&conn, "worktrees_dir", wt_dir.trim())?;
            }
        }

        self.get_app_settings()
    }

    pub fn get_custom_worktrees_dir(&self) -> String {
        let Ok(conn) = self.conn.lock() else {
            return String::new();
        };
        Self::get_setting_raw(&conn, "worktrees_dir")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    pub fn set_custom_worktrees_dir(&self, path: &str) -> AppResult<()> {
        let conn = self.lock_conn()?;
        Self::set_setting_raw(&conn, "worktrees_dir", path.trim())?;
        Ok(())
    }

    pub fn validate_build_node_memory_mb(mem_mb: u32) -> AppResult<u32> {
        if mem_mb == 0 || (512..=65536).contains(&mem_mb) {
            Ok(mem_mb)
        } else {
            Err(AppError::Validation(
                "全局构建内存上限必须为 0（跟随系统）或 512 ~ 65536 MB 之间的整数".into(),
            ))
        }
    }

    pub fn save_storage_settings(
        &self,
        artifact_retention_count: u32,
        task_log_retention_count: u32,
        build_node_memory_mb: Option<u32>,
    ) -> AppResult<AppSettings> {
        let valid_mem = match build_node_memory_mb {
            Some(m) => Some(Self::validate_build_node_memory_mb(m)?),
            None => None,
        };
        {
            let conn = self.lock_conn()?;
            Self::set_setting_raw(
                &conn,
                "artifact_retention_count",
                &artifact_retention_count.to_string(),
            )?;
            Self::set_setting_raw(
                &conn,
                "task_log_retention_count",
                &task_log_retention_count.to_string(),
            )?;
            if let Some(m) = valid_mem {
                Self::set_setting_raw(&conn, "build_node_memory_mb", &m.to_string())?;
            }
        }
        self.get_app_settings()
    }

    pub fn mark_stale_running_tasks_interrupted(&self) -> AppResult<usize> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE tasks
             SET status = 'failed',
                 error_message = COALESCE(error_message, '上次应用异常退出导致任务中断'),
                 finished_at = COALESCE(finished_at, ?1)
             WHERE status = 'running'",
            params![now],
        )?;
        Ok(updated)
    }

    pub fn save_update_settings(
        &self,
        github_repo: &str,
        github_proxy_url: &str,
        auto_check_updates: bool,
    ) -> AppResult<AppSettings> {
        let (repo, proxy) = Self::validate_update_settings(github_repo, github_proxy_url)?;
        {
            let conn = self.lock_conn()?;
            Self::set_setting_raw(&conn, "github_repo", &repo)?;
            Self::set_setting_raw(&conn, "github_proxy_url", &proxy)?;
            Self::set_setting_raw(
                &conn,
                "auto_check_updates",
                if auto_check_updates { "true" } else { "false" },
            )?;
        }
        self.get_app_settings()
    }

    pub fn list_projects(&self) -> AppResult<Vec<ProjectRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, repo_path, remote_name, package_manager, detected_package_manager,
                    default_branch, last_branches_json, last_fetched_at, created_at, updated_at,
                    pinned, pinned_at, allow_lockfile_fallback
             FROM projects ORDER BY pinned DESC, pinned_at DESC, updated_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let repo_path: String = row.get(2)?;
            let branches_json: String = row.get(7)?;
            let last_branches: Vec<BranchInfo> =
                serde_json::from_str(&branches_json).unwrap_or_default();
            let icon_data_url = if is_unbound_repo_path(&repo_path) {
                None
            } else {
                load_project_favicon_data_url(Path::new(&repo_path))
            };
            Ok(ProjectRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                repo_path,
                icon_data_url,
                remote_name: row.get(3)?,
                package_manager: row.get(4)?,
                detected_package_manager: row.get(5)?,
                allow_lockfile_fallback: row.get::<_, i64>(13)? != 0,
                default_branch: row.get(6)?,
                last_branches,
                last_fetched_at: row.get(8)?,
                pinned: row.get::<_, i64>(11)? != 0,
                pinned_at: row.get(12)?,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_project(&self, project_id: &str) -> AppResult<ProjectRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, repo_path, remote_name, package_manager, detected_package_manager,
                    default_branch, last_branches_json, last_fetched_at, created_at, updated_at,
                    pinned, pinned_at, allow_lockfile_fallback
             FROM projects WHERE id = ?1",
            params![project_id],
            |row| {
                let repo_path: String = row.get(2)?;
                let branches_json: String = row.get(7)?;
                let last_branches: Vec<BranchInfo> =
                    serde_json::from_str(&branches_json).unwrap_or_default();
                let icon_data_url = if is_unbound_repo_path(&repo_path) {
                    None
                } else {
                    load_project_favicon_data_url(Path::new(&repo_path))
                };
                Ok(ProjectRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    repo_path,
                    icon_data_url,
                    remote_name: row.get(3)?,
                    package_manager: row.get(4)?,
                    detected_package_manager: row.get(5)?,
                    allow_lockfile_fallback: row.get::<_, i64>(13)? != 0,
                    default_branch: row.get(6)?,
                    last_branches,
                    last_fetched_at: row.get(8)?,
                    pinned: row.get::<_, i64>(11)? != 0,
                    pinned_at: row.get(12)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("未找到项目 `{project_id}`")))
    }

    pub fn set_project_pinned(&self, project_id: &str, pinned: bool) -> AppResult<ProjectRecord> {
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn()?;
            if pinned {
                conn.execute(
                    "UPDATE projects SET pinned = 1, pinned_at = ?1 WHERE id = ?2",
                    params![now, project_id],
                )?
            } else {
                conn.execute(
                    "UPDATE projects SET pinned = 0, pinned_at = NULL WHERE id = ?1",
                    params![project_id],
                )?
            }
        };
        if affected == 0 {
            return Err(AppError::NotFound(format!("未找到项目 `{project_id}`")));
        }
        self.get_project(project_id)
    }

    pub fn set_project_lockfile_fallback(
        &self,
        project_id: &str,
        allow: bool,
    ) -> AppResult<ProjectRecord> {
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn()?;
            conn.execute(
                "UPDATE projects SET allow_lockfile_fallback = ?1, updated_at = ?2 WHERE id = ?3",
                params![if allow { 1 } else { 0 }, now, project_id],
            )?
        };
        if affected == 0 {
            return Err(AppError::NotFound(format!("未找到项目 `{project_id}`")));
        }
        self.get_project(project_id)
    }

    pub fn save_project_with_envs(
        &self,
        input: SaveProjectWithEnvsInput,
    ) -> AppResult<ProjectRecord> {
        let now = Utc::now().to_rfc3339();
        let pkg_mgr = if input.package_manager == "npm" {
            "npm".to_string()
        } else {
            "pnpm".to_string()
        };
        let detected_pkg_mgr = if input.detected_package_manager == "npm" {
            "npm".to_string()
        } else {
            "pnpm".to_string()
        };

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let existing_id: Option<String> = if let Some(ref id) = input.id {
            let trimmed_id = id.trim();
            if !is_safe_id(trimmed_id) {
                return Err(AppError::Validation(format!(
                    "非法的项目 ID：`{trimmed_id}`"
                )));
            }
            Some(trimmed_id.to_string())
        } else {
            tx.query_row(
                "SELECT id FROM projects WHERE repo_path = ?1",
                params![input.repo_path],
                |r| r.get(0),
            )
            .optional()?
        };

        let project_id = existing_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let branches_json = serde_json::to_string(&input.branches)?;

        tx.execute(
            "INSERT INTO projects (
                id, name, repo_path, remote_name, package_manager, detected_package_manager,
                allow_lockfile_fallback, default_branch, last_branches_json, last_fetched_at,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, ?10, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                repo_path = excluded.repo_path,
                remote_name = excluded.remote_name,
                package_manager = excluded.package_manager,
                detected_package_manager = excluded.detected_package_manager,
                allow_lockfile_fallback = excluded.allow_lockfile_fallback,
                default_branch = excluded.default_branch,
                last_branches_json = CASE
                    WHEN json_array_length(excluded.last_branches_json) > 0 THEN excluded.last_branches_json
                    ELSE projects.last_branches_json
                END,
                updated_at = excluded.updated_at",
            params![
                project_id,
                input.name.trim(),
                input.repo_path.trim(),
                input.remote_name.trim(),
                pkg_mgr,
                detected_pkg_mgr,
                if input.allow_lockfile_fallback { 1 } else { 0 },
                input.default_branch.trim(),
                branches_json,
                now
            ],
        )?;

        // Sync environments: keep existing IDs by script_name, upsert checked ones, delete unchecked if requested
        let mut keep_scripts = Vec::new();
        for (idx, env) in input.environments.iter().enumerate() {
            let script_name = validate_script_name(&env.script_name)?;
            let display_name = if env.display_name.trim().is_empty() {
                derive_default_env_label(&script_name)
            } else {
                env.display_name.trim().to_string()
            };
            let out_dir = validate_out_dir(&env.out_dir)?;
            let env_default_branch = match env.default_branch.as_deref().map(str::trim) {
                Some(b) if !b.is_empty() => Some(validate_branch_or_sha(b)?),
                _ => None,
            };
            let remote_dir = match env.remote_dir.as_deref().map(str::trim) {
                Some(r) if !r.is_empty() => Some(validate_remote_dir(r)?.current),
                _ => None,
            };
            let health_url = env
                .health_check_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            let existing_env_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM environments WHERE project_id = ?1 AND script_name = ?2",
                    params![project_id, script_name],
                    |r| r.get(0),
                )
                .optional()?;
            let env_id = env
                .id
                .clone()
                .or(existing_env_id)
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            tx.execute(
                "INSERT INTO environments (
                    id, project_id, script_name, display_name, is_prod, out_dir, default_branch,
                    server_id, remote_dir, health_check_url, enabled, sort_order,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
                 ON CONFLICT(project_id, script_name) DO UPDATE SET
                    display_name = excluded.display_name,
                    is_prod = excluded.is_prod,
                    out_dir = excluded.out_dir,
                    default_branch = excluded.default_branch,
                    server_id = COALESCE(excluded.server_id, environments.server_id),
                    remote_dir = COALESCE(excluded.remote_dir, environments.remote_dir),
                    health_check_url = COALESCE(excluded.health_check_url, environments.health_check_url),
                    enabled = excluded.enabled,
                    sort_order = excluded.sort_order,
                    updated_at = excluded.updated_at",
                params![
                    env_id,
                    project_id,
                    script_name,
                    display_name,
                    if env.is_prod { 1 } else { 0 },
                    out_dir,
                    env_default_branch,
                    env.server_id,
                    remote_dir,
                    health_url,
                    if env.enabled { 1 } else { 0 },
                    idx as i64,
                    now
                ],
            )?;
            keep_scripts.push(script_name);
        }

        // Remove scripts that the user explicitly unchecked from the project
        let mut all_existing = Vec::new();
        {
            let mut stmt =
                tx.prepare("SELECT script_name FROM environments WHERE project_id = ?1")?;
            let rows = stmt.query_map(params![project_id], |r| r.get::<_, String>(0))?;
            for r in rows {
                all_existing.push(r?);
            }
        }
        for existing_script in all_existing {
            if !keep_scripts.iter().any(|s| s == &existing_script) {
                tx.execute(
                    "DELETE FROM environments WHERE project_id = ?1 AND script_name = ?2",
                    params![project_id, existing_script],
                )?;
            }
        }

        tx.commit()?;
        drop(conn);
        self.get_project(&project_id)
    }

    pub fn update_project_branches(
        &self,
        project_id: &str,
        branches: &[BranchInfo],
        fetched_at: Option<&str>,
    ) -> AppResult<()> {
        let conn = self.lock_conn()?;
        let json = serde_json::to_string(branches)?;
        let now = Utc::now().to_rfc3339();
        if let Some(ft) = fetched_at {
            conn.execute(
                "UPDATE projects SET last_branches_json = ?1, last_fetched_at = ?2, updated_at = ?3 WHERE id = ?4",
                params![json, ft, now, project_id],
            )?;
        } else {
            conn.execute(
                "UPDATE projects SET last_branches_json = ?1, updated_at = ?2 WHERE id = ?3",
                params![json, now, project_id],
            )?;
        }
        Ok(())
    }

    pub fn update_project_settings(
        &self,
        project_id: &str,
        name: &str,
        remote_name: &str,
        package_manager: &str,
        default_branch: &str,
    ) -> AppResult<ProjectRecord> {
        let pkg_mgr = if package_manager == "npm" {
            "npm"
        } else {
            "pnpm"
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE projects SET name = ?1, remote_name = ?2, package_manager = ?3, default_branch = ?4, updated_at = ?5 WHERE id = ?6",
            params![name.trim(), remote_name.trim(), pkg_mgr, default_branch.trim(), now, project_id],
        )?;
        drop(conn);
        self.get_project(project_id)
    }

    pub fn delete_project(&self, project_id: &str) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
        Ok(())
    }

    pub fn list_environments(&self, project_id: &str) -> AppResult<Vec<EnvironmentRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, script_name, display_name, is_prod, out_dir, default_branch,
                    server_id, remote_dir, health_check_url, enabled, sort_order,
                    last_remote_status_json, last_checked_at, created_at, updated_at
             FROM environments
             WHERE project_id = ?1
             ORDER BY sort_order ASC, script_name ASC",
        )?;
        let rows = stmt.query_map(params![project_id], |row| {
            let status_json: Option<String> = row.get(12)?;
            let last_remote_status: Option<RemoteInspectResult> =
                status_json.and_then(|s| serde_json::from_str(&s).ok());
            Ok(EnvironmentRecord {
                id: row.get(0)?,
                project_id: row.get(1)?,
                script_name: row.get(2)?,
                display_name: row.get(3)?,
                is_prod: row.get::<_, i64>(4)? != 0,
                out_dir: row.get(5)?,
                default_branch: row.get(6)?,
                server_id: row.get(7)?,
                remote_dir: row.get(8)?,
                health_check_url: row.get(9)?,
                enabled: row.get::<_, i64>(10)? != 0,
                sort_order: row.get(11)?,
                last_remote_status,
                last_checked_at: row.get(13)?,
                created_at: row.get(14)?,
                updated_at: row.get(15)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_environment(&self, environment_id: &str) -> AppResult<EnvironmentRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, project_id, script_name, display_name, is_prod, out_dir, default_branch,
                    server_id, remote_dir, health_check_url, enabled, sort_order,
                    last_remote_status_json, last_checked_at, created_at, updated_at
             FROM environments WHERE id = ?1",
            params![environment_id],
            |row| {
                let status_json: Option<String> = row.get(12)?;
                let last_remote_status: Option<RemoteInspectResult> =
                    status_json.and_then(|s| serde_json::from_str(&s).ok());
                Ok(EnvironmentRecord {
                    id: row.get(0)?,
                    project_id: row.get(1)?,
                    script_name: row.get(2)?,
                    display_name: row.get(3)?,
                    is_prod: row.get::<_, i64>(4)? != 0,
                    out_dir: row.get(5)?,
                    default_branch: row.get(6)?,
                    server_id: row.get(7)?,
                    remote_dir: row.get(8)?,
                    health_check_url: row.get(9)?,
                    enabled: row.get::<_, i64>(10)? != 0,
                    sort_order: row.get(11)?,
                    last_remote_status,
                    last_checked_at: row.get(13)?,
                    created_at: row.get(14)?,
                    updated_at: row.get(15)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("未找到环境 `{environment_id}`")))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_environment_config(
        &self,
        environment_id: &str,
        display_name: &str,
        is_prod: bool,
        out_dir: &str,
        default_branch: Option<String>,
        server_id: Option<String>,
        remote_dir: Option<String>,
        health_check_url: Option<String>,
    ) -> AppResult<EnvironmentRecord> {
        let existing = self.get_environment(environment_id)?;
        let clean_display = if display_name.trim().is_empty() {
            derive_default_env_label(&existing.script_name)
        } else {
            display_name.trim().to_string()
        };
        let clean_out = validate_out_dir(out_dir)?;
        let clean_branch = match default_branch.as_deref().map(str::trim) {
            Some(b) if !b.is_empty() => Some(validate_branch_or_sha(b)?),
            _ => None,
        };
        let clean_remote = match remote_dir.as_deref().map(str::trim) {
            Some(r) if !r.is_empty() => Some(validate_remote_dir(r)?.current),
            _ => None,
        };
        let clean_health = health_check_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE environments
             SET display_name = ?1, is_prod = ?2, out_dir = ?3, default_branch = ?4,
                 server_id = ?5, remote_dir = ?6, health_check_url = ?7, updated_at = ?8
             WHERE id = ?9",
            params![
                clean_display,
                if is_prod { 1 } else { 0 },
                clean_out,
                clean_branch,
                server_id,
                clean_remote,
                clean_health,
                now,
                environment_id
            ],
        )?;
        drop(conn);
        self.get_environment(environment_id)
    }

    pub fn update_environment_remote_status(
        &self,
        environment_id: &str,
        status: &RemoteInspectResult,
    ) -> AppResult<()> {
        let json = serde_json::to_string(status)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE environments SET last_remote_status_json = ?1, last_checked_at = ?2 WHERE id = ?3",
            params![json, status.checked_at, environment_id],
        )?;
        Ok(())
    }

    pub fn list_servers(&self) -> AppResult<Vec<ServerProfile>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, host, port, username, auth_type, encrypted_secret,
                    private_key_path, host_fingerprint, remark, created_at, updated_at
             FROM server_profiles ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let enc: String = row.get(6)?;
            Ok(ServerProfile {
                id: row.get(0)?,
                name: row.get(1)?,
                host: row.get(2)?,
                port: row.get::<_, i64>(3)? as u16,
                username: row.get(4)?,
                auth_type: row.get(5)?,
                has_secret: !enc.is_empty(),
                private_key_path: row.get(7)?,
                host_fingerprint: row.get(8)?,
                remark: row.get(9)?,
                created_at: row.get(10)?,
                updated_at: row.get(11)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_server_with_secret(&self, server_id: &str) -> AppResult<ServerProfileSecret> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT id, name, host, port, username, auth_type, encrypted_secret,
                        private_key_path, host_fingerprint, remark, created_at, updated_at
                 FROM server_profiles WHERE id = ?1",
                params![server_id],
                |row| {
                    let enc: String = row.get(6)?;
                    Ok((
                        ServerProfile {
                            id: row.get(0)?,
                            name: row.get(1)?,
                            host: row.get(2)?,
                            port: row.get::<_, i64>(3)? as u16,
                            username: row.get(4)?,
                            auth_type: row.get(5)?,
                            has_secret: !enc.is_empty(),
                            private_key_path: row.get(7)?,
                            host_fingerprint: row.get(8)?,
                            remark: row.get(9)?,
                            created_at: row.get(10)?,
                            updated_at: row.get(11)?,
                        },
                        enc,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| AppError::NotFound(format!("未找到服务器配置 `{server_id}`")))?;

        let secret_plaintext = if row.1.is_empty() {
            None
        } else {
            Some(unprotect_local(&row.1)?)
        };
        Ok(ServerProfileSecret {
            profile: row.0,
            secret_plaintext,
        })
    }

    pub fn save_server(&self, input: SaveServerInput) -> AppResult<ServerProfile> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::Validation("服务器名称不能为空".into()));
        }
        let host = validate_ssh_host(&input.host)?;
        let username = validate_ssh_username(&input.username)?;
        let port = if input.port == 0 { 22 } else { input.port };
        let auth_type = match input.auth_type.as_str() {
            "private_key" | "agent" => input.auth_type.clone(),
            _ => "password".to_string(),
        };

        let id = input
            .id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let now = Utc::now().to_rfc3339();

        let conn = self.lock_conn()?;
        let existing_enc: Option<String> = conn
            .query_row(
                "SELECT encrypted_secret FROM server_profiles WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;

        let encrypted_secret = if let Some(ref plain) = input.secret {
            if plain.is_empty() {
                if input.keep_existing_secret.unwrap_or(true) {
                    existing_enc.unwrap_or_default()
                } else {
                    String::new()
                }
            } else {
                protect_local(plain)?
            }
        } else if input.keep_existing_secret.unwrap_or(true) {
            existing_enc.unwrap_or_default()
        } else {
            String::new()
        };

        let key_path = input
            .private_key_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let fingerprint = input
            .host_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let remark = input
            .remark
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        conn.execute(
            "INSERT INTO server_profiles (
                id, name, host, port, username, auth_type, encrypted_secret,
                private_key_path, host_fingerprint, remark, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                host = excluded.host,
                port = excluded.port,
                username = excluded.username,
                auth_type = excluded.auth_type,
                encrypted_secret = excluded.encrypted_secret,
                private_key_path = excluded.private_key_path,
                host_fingerprint = COALESCE(excluded.host_fingerprint, server_profiles.host_fingerprint),
                remark = excluded.remark,
                updated_at = excluded.updated_at",
            params![
                id,
                name,
                host,
                port as i64,
                username,
                auth_type,
                encrypted_secret,
                key_path,
                fingerprint,
                remark,
                now
            ],
        )?;
        drop(conn);
        Ok(self.get_server_with_secret(&id)?.profile)
    }

    pub fn set_server_fingerprint(&self, server_id: &str, fingerprint: &str) -> AppResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE server_profiles SET host_fingerprint = ?1, updated_at = ?2 WHERE id = ?3",
            params![fingerprint.trim(), now, server_id],
        )?;
        Ok(())
    }

    pub fn delete_server(&self, server_id: &str) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM server_profiles WHERE id = ?1",
            params![server_id],
        )?;
        Ok(())
    }

    pub fn insert_artifact(&self, art: &ArtifactRecord) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO artifacts (
                id, project_id, environment_id, branch, commit_sha, commit_short_sha,
                commit_message, commit_author, script_name, package_manager,
                archive_path, manifest_path, archive_sha256, file_count, total_bytes, built_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                art.id,
                art.project_id,
                art.environment_id,
                art.branch,
                art.commit_sha,
                art.commit_short_sha,
                art.commit_message,
                art.commit_author,
                art.script_name,
                art.package_manager,
                art.archive_path,
                art.manifest_path,
                art.archive_sha256,
                art.file_count,
                art.total_bytes,
                art.built_at
            ],
        )?;
        Ok(())
    }

    pub fn list_artifacts(
        &self,
        project_id: &str,
        environment_id: Option<&str>,
    ) -> AppResult<Vec<ArtifactRecord>> {
        let conn = self.lock_conn()?;
        let sql = if environment_id.is_some() {
            "SELECT id, project_id, environment_id, branch, commit_sha, commit_short_sha,
                    commit_message, commit_author, script_name, package_manager,
                    archive_path, manifest_path, archive_sha256, file_count, total_bytes, built_at
             FROM artifacts WHERE project_id = ?1 AND environment_id = ?2
             ORDER BY built_at DESC LIMIT 50"
        } else {
            "SELECT id, project_id, environment_id, branch, commit_sha, commit_short_sha,
                    commit_message, commit_author, script_name, package_manager,
                    archive_path, manifest_path, archive_sha256, file_count, total_bytes, built_at
             FROM artifacts WHERE project_id = ?1
             ORDER BY built_at DESC LIMIT 50"
        };
        let mut stmt = conn.prepare(sql)?;
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ArtifactRecord> {
            Ok(ArtifactRecord {
                id: row.get(0)?,
                project_id: row.get(1)?,
                environment_id: row.get(2)?,
                branch: row.get(3)?,
                commit_sha: row.get(4)?,
                commit_short_sha: row.get(5)?,
                commit_message: row.get(6)?,
                commit_author: row.get(7)?,
                script_name: row.get(8)?,
                package_manager: row.get(9)?,
                archive_path: row.get(10)?,
                manifest_path: row.get(11)?,
                archive_sha256: row.get(12)?,
                file_count: row.get(13)?,
                total_bytes: row.get(14)?,
                built_at: row.get(15)?,
            })
        };
        let mut out = Vec::new();
        if let Some(eid) = environment_id {
            let rows = stmt.query_map(params![project_id, eid], map_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let rows = stmt.query_map(params![project_id], map_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn get_artifact(&self, artifact_id: &str) -> AppResult<ArtifactRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, project_id, environment_id, branch, commit_sha, commit_short_sha,
                    commit_message, commit_author, script_name, package_manager,
                    archive_path, manifest_path, archive_sha256, file_count, total_bytes, built_at
             FROM artifacts WHERE id = ?1",
            params![artifact_id],
            |row| {
                Ok(ArtifactRecord {
                    id: row.get(0)?,
                    project_id: row.get(1)?,
                    environment_id: row.get(2)?,
                    branch: row.get(3)?,
                    commit_sha: row.get(4)?,
                    commit_short_sha: row.get(5)?,
                    commit_message: row.get(6)?,
                    commit_author: row.get(7)?,
                    script_name: row.get(8)?,
                    package_manager: row.get(9)?,
                    archive_path: row.get(10)?,
                    manifest_path: row.get(11)?,
                    archive_sha256: row.get(12)?,
                    file_count: row.get(13)?,
                    total_bytes: row.get(14)?,
                    built_at: row.get(15)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("未找到构建产物 `{artifact_id}`")))
    }

    pub fn list_all_artifacts_for_env(&self, environment_id: &str) -> AppResult<Vec<ArtifactRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, environment_id, branch, commit_sha, commit_short_sha,
                    commit_message, commit_author, script_name, package_manager,
                    archive_path, manifest_path, archive_sha256, file_count, total_bytes, built_at
             FROM artifacts WHERE environment_id = ?1
             ORDER BY built_at DESC",
        )?;
        let rows = stmt.query_map(params![environment_id], |row| {
            Ok(ArtifactRecord {
                id: row.get(0)?,
                project_id: row.get(1)?,
                environment_id: row.get(2)?,
                branch: row.get(3)?,
                commit_sha: row.get(4)?,
                commit_short_sha: row.get(5)?,
                commit_message: row.get(6)?,
                commit_author: row.get(7)?,
                script_name: row.get(8)?,
                package_manager: row.get(9)?,
                archive_path: row.get(10)?,
                manifest_path: row.get(11)?,
                archive_sha256: row.get(12)?,
                file_count: row.get(13)?,
                total_bytes: row.get(14)?,
                built_at: row.get(15)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_artifact(&self, artifact_id: &str) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM artifacts WHERE id = ?1", params![artifact_id])?;
        Ok(())
    }

    pub fn list_all_tasks_desc(&self) -> AppResult<Vec<TaskRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, environment_id, task_type, status, branch, commit_sha,
                    artifact_id, operator, command_summary, exit_code, log_path,
                    remote_version_before, remote_version_after, error_message,
                    started_at, finished_at, duration_ms
             FROM tasks ORDER BY started_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(TaskRecord {
                id: row.get(0)?,
                project_id: row.get(1)?,
                environment_id: row.get(2)?,
                task_type: row.get(3)?,
                status: row.get(4)?,
                branch: row.get(5)?,
                commit_sha: row.get(6)?,
                artifact_id: row.get(7)?,
                operator: row.get(8)?,
                command_summary: row.get(9)?,
                exit_code: row.get(10)?,
                log_path: row.get(11)?,
                remote_version_before: row.get(12)?,
                remote_version_after: row.get(13)?,
                error_message: row.get(14)?,
                started_at: row.get(15)?,
                finished_at: row.get(16)?,
                duration_ms: row.get(17)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_task(&self, task_id: &str) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![task_id])?;
        Ok(())
    }

    pub fn list_project_artifacts_and_tasks(
        &self,
        project_id: &str,
    ) -> AppResult<(Vec<ArtifactRecord>, Vec<TaskRecord>)> {
        let arts = self.list_artifacts(project_id, None)?;
        let tasks = self.list_tasks(Some(project_id), None)?;
        Ok((arts, tasks))
    }

    pub fn insert_task(&self, task: &TaskRecord) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO tasks (
                id, project_id, environment_id, task_type, status, branch, commit_sha,
                artifact_id, operator, command_summary, exit_code, log_path,
                remote_version_before, remote_version_after, error_message,
                started_at, finished_at, duration_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                task.id,
                task.project_id,
                task.environment_id,
                task.task_type,
                task.status,
                task.branch,
                task.commit_sha,
                task.artifact_id,
                task.operator,
                task.command_summary,
                task.exit_code,
                task.log_path,
                task.remote_version_before,
                task.remote_version_after,
                task.error_message,
                task.started_at,
                task.finished_at,
                task.duration_ms
            ],
        )?;
        Ok(())
    }

    pub fn finish_task(
        &self,
        task_id: &str,
        status: &str,
        exit_code: Option<i32>,
        artifact_id: Option<&str>,
        remote_version_before: Option<&str>,
        remote_version_after: Option<&str>,
        error_message: Option<&str>,
        duration_ms: i64,
    ) -> AppResult<()> {
        let finished_at = Utc::now().to_rfc3339();
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE tasks
             SET status = ?1,
                 exit_code = ?2,
                 artifact_id = COALESCE(?3, artifact_id),
                 remote_version_before = COALESCE(?4, remote_version_before),
                 remote_version_after = COALESCE(?5, remote_version_after),
                 error_message = ?6,
                 finished_at = ?7,
                 duration_ms = ?8
             WHERE id = ?9",
            params![
                status,
                exit_code,
                artifact_id,
                remote_version_before,
                remote_version_after,
                error_message,
                finished_at,
                duration_ms,
                task_id
            ],
        )?;
        Ok(())
    }

    pub fn list_tasks(
        &self,
        project_id: Option<&str>,
        environment_id: Option<&str>,
    ) -> AppResult<Vec<TaskRecord>> {
        let conn = self.lock_conn()?;
        let mut out = Vec::new();
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<TaskRecord> {
            Ok(TaskRecord {
                id: row.get(0)?,
                project_id: row.get(1)?,
                environment_id: row.get(2)?,
                task_type: row.get(3)?,
                status: row.get(4)?,
                branch: row.get(5)?,
                commit_sha: row.get(6)?,
                artifact_id: row.get(7)?,
                operator: row.get(8)?,
                command_summary: row.get(9)?,
                exit_code: row.get(10)?,
                log_path: row.get(11)?,
                remote_version_before: row.get(12)?,
                remote_version_after: row.get(13)?,
                error_message: row.get(14)?,
                started_at: row.get(15)?,
                finished_at: row.get(16)?,
                duration_ms: row.get(17)?,
            })
        };

        if let (Some(pid), Some(eid)) = (project_id, environment_id) {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, environment_id, task_type, status, branch, commit_sha,
                        artifact_id, operator, command_summary, exit_code, log_path,
                        remote_version_before, remote_version_after, error_message,
                        started_at, finished_at, duration_ms
                 FROM tasks WHERE project_id = ?1 AND environment_id = ?2
                 ORDER BY started_at DESC LIMIT 80",
            )?;
            let rows = stmt.query_map(params![pid, eid], map_row)?;
            for r in rows {
                out.push(r?);
            }
        } else if let Some(pid) = project_id {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, environment_id, task_type, status, branch, commit_sha,
                        artifact_id, operator, command_summary, exit_code, log_path,
                        remote_version_before, remote_version_after, error_message,
                        started_at, finished_at, duration_ms
                 FROM tasks WHERE project_id = ?1
                 ORDER BY started_at DESC LIMIT 80",
            )?;
            let rows = stmt.query_map(params![pid], map_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, environment_id, task_type, status, branch, commit_sha,
                        artifact_id, operator, command_summary, exit_code, log_path,
                        remote_version_before, remote_version_after, error_message,
                        started_at, finished_at, duration_ms
                 FROM tasks ORDER BY started_at DESC LIMIT 80",
            )?;
            let rows = stmt.query_map([], map_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn get_task(&self, task_id: &str) -> AppResult<TaskRecord> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, project_id, environment_id, task_type, status, branch, commit_sha,
                    artifact_id, operator, command_summary, exit_code, log_path,
                    remote_version_before, remote_version_after, error_message,
                    started_at, finished_at, duration_ms
             FROM tasks WHERE id = ?1",
            params![task_id],
            |row| {
                Ok(TaskRecord {
                    id: row.get(0)?,
                    project_id: row.get(1)?,
                    environment_id: row.get(2)?,
                    task_type: row.get(3)?,
                    status: row.get(4)?,
                    branch: row.get(5)?,
                    commit_sha: row.get(6)?,
                    artifact_id: row.get(7)?,
                    operator: row.get(8)?,
                    command_summary: row.get(9)?,
                    exit_code: row.get(10)?,
                    log_path: row.get(11)?,
                    remote_version_before: row.get(12)?,
                    remote_version_after: row.get(13)?,
                    error_message: row.get(14)?,
                    started_at: row.get(15)?,
                    finished_at: row.get(16)?,
                    duration_ms: row.get(17)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("未找到任务 `{task_id}`")))
    }

    pub fn list_dev_groups(&self) -> AppResult<Vec<DevGroup>> {
        let conn = self.lock_conn()?;
        let raw = Self::get_setting_raw(&conn, "dev_groups_json")?.unwrap_or_default();
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_str::<Vec<DevGroup>>(&raw).unwrap_or_default())
    }

    pub fn save_dev_group(&self, mut group: DevGroup) -> AppResult<Vec<DevGroup>> {
        group.name = group.name.trim().to_string();
        if group.name.is_empty() {
            return Err(AppError::Validation("联调组合名称不能为空".into()));
        }
        if group.items.is_empty() {
            return Err(AppError::Validation("请至少选择一个项目加入联调组合".into()));
        }
        if group.id.trim().is_empty() {
            group.id = Uuid::new_v4().to_string();
        } else if !is_safe_id(group.id.trim()) {
            return Err(AppError::Validation("非法的联调组合 ID".into()));
        } else {
            group.id = group.id.trim().to_string();
        }
        for item in &mut group.items {
            item.project_id = item.project_id.trim().to_string();
            if !is_safe_id(&item.project_id) {
                return Err(AppError::Validation("联调组合包含非法的项目 ID".into()));
            }
            if let Some(ref s) = item.script_name {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    item.script_name = None;
                } else {
                    item.script_name = Some(validate_script_name(trimmed)?);
                }
            }
        }
        let mut groups = self.list_dev_groups()?;
        if let Some(existing) = groups.iter_mut().find(|g| g.id == group.id) {
            *existing = group;
        } else {
            groups.push(group);
        }
        let json = serde_json::to_string(&groups)?;
        let conn = self.lock_conn()?;
        Self::set_setting_raw(&conn, "dev_groups_json", &json)?;
        Ok(groups)
    }

    pub fn delete_dev_group(&self, group_id: &str) -> AppResult<Vec<DevGroup>> {
        let mut groups = self.list_dev_groups()?;
        groups.retain(|g| g.id != group_id.trim());
        let json = serde_json::to_string(&groups)?;
        let conn = self.lock_conn()?;
        Self::set_setting_raw(&conn, "dev_groups_json", &json)?;
        Ok(groups)
    }

    pub fn get_dev_default_scripts(&self) -> HashMap<String, String> {
        let Ok(conn) = self.lock_conn() else {
            return HashMap::new();
        };
        let raw = Self::get_setting_raw(&conn, "dev_default_scripts_json")
            .ok()
            .flatten()
            .unwrap_or_default();
        if raw.trim().is_empty() {
            return HashMap::new();
        }
        serde_json::from_str::<HashMap<String, String>>(&raw).unwrap_or_default()
    }

    pub fn set_dev_default_script(&self, project_id: &str, script_name: &str) -> AppResult<()> {
        let safe_script = validate_script_name(script_name)?;
        let mut map = self.get_dev_default_scripts();
        map.insert(project_id.to_string(), safe_script);
        let json = serde_json::to_string(&map)?;
        let conn = self.lock_conn()?;
        Self::set_setting_raw(&conn, "dev_default_scripts_json", &json)?;
        Ok(())
    }

    pub fn rebind_project_repo_path(
        &self,
        project_id: &str,
        repo_path: &str,
        branches: &[BranchInfo],
    ) -> AppResult<ProjectRecord> {
        let trimmed = repo_path.trim();
        if is_unbound_repo_path(trimmed) {
            return Err(AppError::Validation("项目本地目录路径不能为空".into()));
        }
        let path_obj = Path::new(trimmed);
        if !path_obj.exists() || !path_obj.is_dir() {
            return Err(AppError::NotFound(format!(
                "所选项目目录不存在或不是文件夹: {trimmed}"
            )));
        }

        let now = Utc::now().to_rfc3339();
        let branches_json = serde_json::to_string(branches)?;
        {
            let conn = self.lock_conn()?;
            let dup_name: Option<String> = conn
                .query_row(
                    "SELECT name FROM projects WHERE id != ?1 AND LOWER(repo_path) = LOWER(?2) LIMIT 1",
                    params![project_id, trimmed],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(name) = dup_name {
                return Err(AppError::Validation(format!(
                    "该本地目录已绑定到项目 `{name}`，请勿重复绑定"
                )));
            }

            let affected = conn.execute(
                "UPDATE projects SET repo_path = ?1, last_branches_json = ?2, updated_at = ?3 WHERE id = ?4",
                params![trimmed, branches_json, now, project_id],
            )?;
            if affected == 0 {
                return Err(AppError::NotFound(format!("未找到项目 `{project_id}`")));
            }
        }
        self.get_project(project_id)
    }

    pub fn export_config(
        &self,
        mode: &str,
        passphrase: Option<&str>,
        include_repo_paths: bool,
    ) -> AppResult<String> {
        let secret_mode = match mode {
            "encrypted" => "encrypted",
            "plaintext" => "plaintext",
            _ => "masked",
        };

        let server_list = self.list_servers()?;
        let mut servers = Vec::with_capacity(server_list.len());
        for s in server_list {
            let full = self.get_server_with_secret(&s.id)?;
            let exported_secret = match (secret_mode, full.secret_plaintext) {
                ("masked", _) => None,
                ("plaintext", Some(plain)) if !plain.is_empty() => Some(plain),
                ("encrypted", Some(plain)) if !plain.is_empty() => {
                    let pass = passphrase.unwrap_or("");
                    Some(encrypt_with_passphrase(&plain, pass)?)
                }
                _ => None,
            };
            servers.push(ExportServerEntry {
                id: s.id,
                name: s.name,
                host: s.host,
                port: s.port,
                username: s.username,
                auth_type: s.auth_type,
                secret: exported_secret,
                private_key_path: s.private_key_path,
                host_fingerprint: s.host_fingerprint,
                remark: s.remark,
            });
        }

        let project_list = self.list_projects()?;
        let mut projects = Vec::with_capacity(project_list.len());
        let mut environments = Vec::new();
        for p in project_list {
            let envs = self.list_environments(&p.id)?;
            for e in envs {
                environments.push(ExportEnvironmentEntry {
                    id: e.id,
                    project_id: e.project_id,
                    project_name: Some(p.name.clone()),
                    script_name: e.script_name,
                    display_name: e.display_name,
                    is_prod: e.is_prod,
                    out_dir: e.out_dir,
                    default_branch: e.default_branch,
                    server_id: e.server_id,
                    remote_dir: e.remote_dir,
                    health_check_url: e.health_check_url,
                    enabled: e.enabled,
                    sort_order: e.sort_order,
                });
            }
            let exported_repo_path = if include_repo_paths && !is_unbound_repo_path(&p.repo_path) {
                p.repo_path
            } else {
                String::new()
            };
            projects.push(ExportProjectEntry {
                id: p.id,
                name: p.name,
                repo_path: exported_repo_path,
                remote_name: p.remote_name,
                package_manager: p.package_manager,
                detected_package_manager: p.detected_package_manager,
                allow_lockfile_fallback: p.allow_lockfile_fallback,
                default_branch: p.default_branch,
            });
        }

        let bundle = ConfigExportBundle {
            schema_version: 1,
            exported_at: Utc::now().to_rfc3339(),
            secret_mode: secret_mode.to_string(),
            servers,
            projects,
            environments,
        };
        Ok(serde_json::to_string_pretty(&bundle)?)
    }

    pub fn import_config(
        &self,
        json_content: &str,
        passphrase: Option<&str>,
        merge_strategy: &str,
    ) -> AppResult<ImportSummary> {
        let bundle = parse_import_bundle(json_content)?;

        let upsert = merge_strategy != "skip_existing";
        let now = Utc::now().to_rfc3339();
        let mut summary = ImportSummary {
            servers_added: 0,
            servers_updated: 0,
            servers_skipped: 0,
            projects_added: 0,
            projects_updated: 0,
            projects_skipped: 0,
            projects_unbound: 0,
            environments_added: 0,
            environments_updated: 0,
            environments_skipped: 0,
        };

        // Pre-validate and decrypt secrets before starting SQLite transaction
        let mut prepared_servers = Vec::new();
        for s in bundle.servers {
            let host = validate_ssh_host(&s.host)?;
            let username = validate_ssh_username(&s.username)?;
            let plain_secret = match (bundle.secret_mode.as_str(), s.secret) {
                ("encrypted", Some(enc)) if !enc.is_empty() => {
                    Some(decrypt_with_passphrase(&enc, passphrase.unwrap_or(""))?)
                }
                ("plaintext", Some(plain)) if !plain.is_empty() => Some(plain),
                (_, Some(val)) if val.starts_with("enc:v1:") || val.starts_with("enc:v2:") => {
                    Some(decrypt_with_passphrase(&val, passphrase.unwrap_or(""))?)
                }
                ("plaintext", None) | ("masked", _) => None,
                (_, Some(plain)) if !plain.is_empty() => Some(plain),
                _ => None,
            };
            let enc_local = match plain_secret {
                Some(ref p) => protect_local(p)?,
                None => String::new(),
            };
            prepared_servers.push((s.id, s.name, host, s.port, username, s.auth_type, enc_local, s.private_key_path, s.host_fingerprint, s.remark));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        // Remap imported IDs -> local matched IDs so cross-machine shares stay consistent
        let mut server_id_map: HashMap<String, String> = HashMap::new();
        for (id, name, host, port, username, auth_type, enc_local, key_path, _fp, remark) in prepared_servers {
            let safe_import_id = if is_safe_id(&id) {
                id.trim().to_string()
            } else {
                Uuid::new_v4().to_string()
            };
            let existing_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM server_profiles WHERE id = ?1",
                    params![safe_import_id],
                    |r| r.get(0),
                )
                .optional()?
                .or(tx
                    .query_row(
                        "SELECT id FROM server_profiles
                         WHERE LOWER(host) = LOWER(?1) AND port = ?2 AND username = ?3
                         LIMIT 1",
                        params![host, port as i64, username],
                        |r| r.get(0),
                    )
                    .optional()?);

            let target_server_id = existing_id.clone().unwrap_or_else(|| safe_import_id.clone());
            server_id_map.insert(id, target_server_id.clone());

            if existing_id.is_some() && !upsert {
                summary.servers_skipped += 1;
                continue;
            }
            // M3: Never import or overwrite TOFU host_fingerprint from shared config files
            tx.execute(
                "INSERT INTO server_profiles (
                    id, name, host, port, username, auth_type, encrypted_secret,
                    private_key_path, host_fingerprint, remark, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    host = excluded.host,
                    port = excluded.port,
                    username = excluded.username,
                    auth_type = excluded.auth_type,
                    encrypted_secret = CASE
                        WHEN excluded.encrypted_secret != '' THEN excluded.encrypted_secret
                        ELSE server_profiles.encrypted_secret
                    END,
                    private_key_path = excluded.private_key_path,
                    remark = excluded.remark,
                    updated_at = excluded.updated_at",
                params![target_server_id, name, host, port as i64, username, auth_type, enc_local, key_path, remark, now],
            )?;
            if existing_id.is_some() {
                summary.servers_updated += 1;
            } else {
                summary.servers_added += 1;
            }
        }

        let mut project_id_map: HashMap<String, String> = HashMap::new();
        let mut project_name_map: HashMap<String, String> = HashMap::new();
        let mut unbound_counted_projects: HashSet<String> = HashSet::new();

        for p in bundle.projects {
            let safe_project_id = if is_safe_id(&p.id) {
                p.id.trim().to_string()
            } else {
                Uuid::new_v4().to_string()
            };
            let trimmed_name = p.name.trim().to_string();
            let raw_path = p.repo_path.trim().to_string();
            let has_explicit_path = !is_unbound_repo_path(&raw_path);
            let imported_path_valid = has_explicit_path && Path::new(&raw_path).is_dir();

            let matched: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, repo_path FROM projects WHERE id = ?1",
                    params![safe_project_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .or(if has_explicit_path {
                    tx.query_row(
                        "SELECT id, repo_path FROM projects WHERE LOWER(repo_path) = LOWER(?1) LIMIT 1",
                        params![raw_path],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
                } else {
                    None
                })
                .or(if !trimmed_name.is_empty() {
                    tx.query_row(
                        "SELECT id, repo_path FROM projects WHERE LOWER(name) = LOWER(?1) LIMIT 1",
                        params![trimmed_name],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
                } else {
                    None
                });

            if let Some((existing_id, existing_repo_path)) = matched {
                project_id_map.insert(p.id.clone(), existing_id.clone());
                if !trimmed_name.is_empty() {
                    project_name_map.insert(trimmed_name.to_lowercase(), existing_id.clone());
                }

                if !upsert {
                    summary.projects_skipped += 1;
                    if is_unbound_repo_path(&existing_repo_path)
                        && unbound_counted_projects.insert(existing_id)
                    {
                        summary.projects_unbound += 1;
                    }
                    continue;
                }

                // Preserve existing local repo_path; only bind when currently unbound and imported path exists locally
                let mut next_repo_path = existing_repo_path.clone();
                if is_unbound_repo_path(&existing_repo_path) && imported_path_valid {
                    let path_taken: bool = tx
                        .query_row(
                            "SELECT COUNT(1) FROM projects WHERE id != ?1 AND LOWER(repo_path) = LOWER(?2)",
                            params![existing_id, raw_path],
                            |r| r.get::<_, i64>(0),
                        )? > 0;
                    if !path_taken {
                        next_repo_path = raw_path.clone();
                    }
                }

                tx.execute(
                    "UPDATE projects SET
                        name = ?1,
                        repo_path = ?2,
                        remote_name = ?3,
                        package_manager = ?4,
                        detected_package_manager = ?5,
                        allow_lockfile_fallback = ?6,
                        default_branch = ?7,
                        updated_at = ?8
                     WHERE id = ?9",
                    params![
                        trimmed_name,
                        next_repo_path,
                        p.remote_name,
                        p.package_manager,
                        p.detected_package_manager,
                        if p.allow_lockfile_fallback { 1 } else { 0 },
                        p.default_branch,
                        now,
                        existing_id
                    ],
                )?;

                if is_unbound_repo_path(&next_repo_path)
                    && unbound_counted_projects.insert(existing_id)
                {
                    summary.projects_unbound += 1;
                }
                summary.projects_updated += 1;
            } else {
                let target_project_id = safe_project_id;
                let mut target_repo_path = make_unbound_repo_path(&target_project_id);
                if imported_path_valid {
                    let path_taken: bool = tx
                        .query_row(
                            "SELECT COUNT(1) FROM projects WHERE LOWER(repo_path) = LOWER(?1)",
                            params![raw_path],
                            |r| r.get::<_, i64>(0),
                        )? > 0;
                    if !path_taken {
                        target_repo_path = raw_path;
                    }
                }

                tx.execute(
                    "INSERT INTO projects (
                        id, name, repo_path, remote_name, package_manager, detected_package_manager,
                        allow_lockfile_fallback, default_branch, last_branches_json, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '[]', ?9, ?9)",
                    params![
                        target_project_id,
                        trimmed_name,
                        target_repo_path,
                        p.remote_name,
                        p.package_manager,
                        p.detected_package_manager,
                        if p.allow_lockfile_fallback { 1 } else { 0 },
                        p.default_branch,
                        now
                    ],
                )?;

                project_id_map.insert(p.id.clone(), target_project_id.clone());
                if !trimmed_name.is_empty() {
                    project_name_map.insert(trimmed_name.to_lowercase(), target_project_id.clone());
                }
                if is_unbound_repo_path(&target_repo_path)
                    && unbound_counted_projects.insert(target_project_id)
                {
                    summary.projects_unbound += 1;
                }
                summary.projects_added += 1;
            }
        }

        for e in bundle.environments {
            let script_name = validate_script_name(&e.script_name)?;
            let out_dir = validate_out_dir(&e.out_dir)?;
            let env_default_branch = match e.default_branch.as_deref().map(str::trim) {
                Some(b) if !b.is_empty() => Some(validate_branch_or_sha(b)?),
                _ => None,
            };
            let remote_dir = match e.remote_dir.as_deref().map(str::trim) {
                Some(r) if !r.is_empty() => Some(validate_remote_dir(r)?.current),
                _ => None,
            };

            let mapped_project_id = project_id_map
                .get(&e.project_id)
                .cloned()
                .or_else(|| {
                    e.project_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .and_then(|n| project_name_map.get(&n.to_lowercase()).cloned())
                })
                .unwrap_or_else(|| e.project_id.clone());

            let project_exists: bool = tx
                .query_row(
                    "SELECT COUNT(1) FROM projects WHERE id = ?1",
                    params![mapped_project_id],
                    |r| r.get::<_, i64>(0),
                )? > 0;
            if !project_exists {
                summary.environments_skipped += 1;
                continue;
            }

            let mapped_server_id = match e.server_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw_sid) => {
                    let candidate = server_id_map
                        .get(raw_sid)
                        .cloned()
                        .unwrap_or_else(|| raw_sid.to_string());
                    let srv_exists: bool = tx
                        .query_row(
                            "SELECT COUNT(1) FROM server_profiles WHERE id = ?1",
                            params![candidate],
                            |r| r.get::<_, i64>(0),
                        )? > 0;
                    if srv_exists { Some(candidate) } else { None }
                }
                None => None,
            };

            let existing_env_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM environments WHERE project_id = ?1 AND script_name = ?2",
                    params![mapped_project_id, script_name],
                    |r| r.get(0),
                )
                .optional()?
                .or(tx
                    .query_row(
                        "SELECT id FROM environments WHERE id = ?1 AND project_id = ?2",
                        params![e.id, mapped_project_id],
                        |r| r.get(0),
                    )
                    .optional()?);

            if let Some(existing_id) = existing_env_id {
                if !upsert {
                    summary.environments_skipped += 1;
                    continue;
                }
                tx.execute(
                    "UPDATE environments SET
                        display_name = ?1,
                        is_prod = ?2,
                        out_dir = ?3,
                        default_branch = ?4,
                        server_id = ?5,
                        remote_dir = ?6,
                        health_check_url = ?7,
                        enabled = ?8,
                        sort_order = ?9,
                        updated_at = ?10
                     WHERE id = ?11",
                    params![
                        e.display_name,
                        if e.is_prod { 1 } else { 0 },
                        out_dir,
                        env_default_branch,
                        mapped_server_id,
                        remote_dir,
                        e.health_check_url,
                        if e.enabled { 1 } else { 0 },
                        e.sort_order,
                        now,
                        existing_id
                    ],
                )?;
                summary.environments_updated += 1;
            } else {
                let candidate_env_id = if is_safe_id(&e.id) {
                    e.id.trim().to_string()
                } else {
                    Uuid::new_v4().to_string()
                };
                let id_taken: bool = tx
                    .query_row(
                        "SELECT COUNT(1) FROM environments WHERE id = ?1",
                        params![candidate_env_id],
                        |r| r.get::<_, i64>(0),
                    )? > 0;
                let insert_env_id = if id_taken {
                    Uuid::new_v4().to_string()
                } else {
                    candidate_env_id
                };

                tx.execute(
                    "INSERT INTO environments (
                        id, project_id, script_name, display_name, is_prod, out_dir, default_branch,
                        server_id, remote_dir, health_check_url, enabled, sort_order,
                        created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                    params![
                        insert_env_id,
                        mapped_project_id,
                        script_name,
                        e.display_name,
                        if e.is_prod { 1 } else { 0 },
                        out_dir,
                        env_default_branch,
                        mapped_server_id,
                        remote_dir,
                        e.health_check_url,
                        if e.enabled { 1 } else { 0 },
                        e.sort_order,
                        now
                    ],
                )?;
                summary.environments_added += 1;
            }
        }

        tx.commit()?;
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::EnvironmentInput;
    use tempfile::TempDir;

    #[test]
    fn sqlite_crud_and_export_import_roundtrip() {
        let tmp1 = TempDir::new().unwrap();
        let db1 = Database::open(&tmp1.path().join("test1.db")).unwrap();

        let srv = db1
            .save_server(SaveServerInput {
                id: None,
                name: "207-测试".into(),
                host: "10.0.0.207".into(),
                port: 22,
                username: "deploy".into(),
                auth_type: "password".into(),
                secret: Some("pass207!".into()),
                keep_existing_secret: None,
                private_key_path: None,
                host_fingerprint: None,
                remark: Some("内部测试机".into()),
            })
            .unwrap();
        assert!(srv.has_secret);

        let proj = db1
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "demo-web".into(),
                repo_path: r"D:\workspace\demo-web".into(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build:207".into(),
                    display_name: "207 开发".into(),
                    is_prod: false,
                    out_dir: "dist".into(),
                    default_branch: Some("develop".into()),
                    server_id: Some(srv.id.clone()),
                    remote_dir: Some("/var/www/demo-web".into()),
                    health_check_url: None,
                    enabled: true,
                    sort_order: 0,
                }],
            })
            .unwrap();
        assert_eq!(proj.name, "demo-web");

        let masked = db1.export_config("masked", None, false).unwrap();
        assert!(!masked.contains("pass207!"));
        assert!(!masked.contains("workspace"));

        let encrypted = db1.export_config("encrypted", Some("export-key"), false).unwrap();
        assert!(!encrypted.contains("pass207!"));

        let tmp2 = TempDir::new().unwrap();
        let db2 = Database::open(&tmp2.path().join("test2.db")).unwrap();
        let summary = db2
            .import_config(&encrypted, Some("export-key"), "upsert")
            .unwrap();
        assert_eq!(summary.servers_added, 1);
        assert_eq!(summary.projects_added, 1);
        assert_eq!(summary.projects_unbound, 1);
        assert_eq!(summary.environments_added, 1);

        let imported_srv = db2.get_server_with_secret(&srv.id).unwrap();
        assert_eq!(imported_srv.secret_plaintext.as_deref(), Some("pass207!"));
        let imported_envs = db2.list_environments(&proj.id).unwrap();
        assert_eq!(imported_envs[0].default_branch.as_deref(), Some("develop"));
    }

    #[test]
    fn export_omits_repo_path_and_cross_machine_import_preserves_local_path() {
        let tmp1 = TempDir::new().unwrap();
        let db1 = Database::open(&tmp1.path().join("db1.db")).unwrap();

        let srv1 = db1
            .save_server(SaveServerInput {
                id: None,
                name: "prod-ssh".into(),
                host: "10.1.2.3".into(),
                port: 22,
                username: "deploy".into(),
                auth_type: "password".into(),
                secret: Some("secret-123".into()),
                keep_existing_secret: None,
                private_key_path: None,
                host_fingerprint: None,
                remark: None,
            })
            .unwrap();

        db1.save_project_with_envs(SaveProjectWithEnvsInput {
            id: None,
            name: "portal-web".into(),
            repo_path: r"E:\alice-pc\portal-web".into(),
            remote_name: "origin".into(),
            package_manager: "pnpm".into(),
            detected_package_manager: "pnpm".into(),
            allow_lockfile_fallback: false,
            default_branch: "master".into(),
            branches: vec![],
            environments: vec![EnvironmentInput {
                id: None,
                script_name: "build:prod".into(),
                display_name: "生产发布".into(),
                is_prod: true,
                out_dir: "dist".into(),
                default_branch: None,
                server_id: Some(srv1.id.clone()),
                remote_dir: Some("/data/www/portal-web".into()),
                health_check_url: Some("https://example.com/health".into()),
                enabled: true,
                sort_order: 0,
            }],
        })
        .unwrap();

        let bundle_json = db1.export_config("encrypted", Some("team-key"), false).unwrap();
        assert!(!bundle_json.contains("alice-pc"));

        // Bob already added his own local folder with a different project/server ID
        let tmp2 = TempDir::new().unwrap();
        let db2 = Database::open(&tmp2.path().join("db2.db")).unwrap();
        let bob_repo = tmp2.path().join("portal-web");
        std::fs::create_dir_all(&bob_repo).unwrap();
        let bob_repo_str = bob_repo.to_string_lossy().to_string();

        let bob_srv = db2
            .save_server(SaveServerInput {
                id: None,
                name: "Bob老名称".into(),
                host: "10.1.2.3".into(),
                port: 22,
                username: "deploy".into(),
                auth_type: "password".into(),
                secret: Some("bob-pass".into()),
                keep_existing_secret: None,
                private_key_path: None,
                host_fingerprint: None,
                remark: None,
            })
            .unwrap();

        let bob_proj = db2
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "portal-web".into(),
                repo_path: bob_repo_str.clone(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![],
            })
            .unwrap();

        let summary = db2
            .import_config(&bundle_json, Some("team-key"), "upsert")
            .unwrap();
        assert_eq!(summary.servers_updated, 1);
        assert_eq!(summary.projects_updated, 1);
        assert_eq!(summary.projects_unbound, 0);
        assert_eq!(summary.environments_added, 1);

        let merged_proj = db2.get_project(&bob_proj.id).unwrap();
        assert_eq!(merged_proj.repo_path, bob_repo_str);

        let merged_envs = db2.list_environments(&bob_proj.id).unwrap();
        assert_eq!(merged_envs.len(), 1);
        assert_eq!(merged_envs[0].script_name, "build:prod");
        assert_eq!(merged_envs[0].server_id.as_deref(), Some(bob_srv.id.as_str()));
        assert_eq!(merged_envs[0].remote_dir.as_deref(), Some("/data/www/portal-web"));
    }

    #[test]
    fn import_unbound_projects_and_rebind_preserves_environments() {
        let tmp1 = TempDir::new().unwrap();
        let db1 = Database::open(&tmp1.path().join("db1.db")).unwrap();

        let proj1 = db1
            .save_project_with_envs(SaveProjectWithEnvsInput {
                id: None,
                name: "admin-web".into(),
                repo_path: r"D:\someone\admin-web".into(),
                remote_name: "origin".into(),
                package_manager: "pnpm".into(),
                detected_package_manager: "pnpm".into(),
                allow_lockfile_fallback: false,
                default_branch: "master".into(),
                branches: vec![],
                environments: vec![EnvironmentInput {
                    id: None,
                    script_name: "build:test".into(),
                    display_name: "测试环境".into(),
                    is_prod: false,
                    out_dir: "dist".into(),
                    default_branch: Some("develop".into()),
                    server_id: None,
                    remote_dir: Some("/data/www/admin".into()),
                    health_check_url: None,
                    enabled: true,
                    sort_order: 0,
                }],
            })
            .unwrap();

        let exported = db1.export_config("masked", None, false).unwrap();

        let tmp2 = TempDir::new().unwrap();
        let db2 = Database::open(&tmp2.path().join("db2.db")).unwrap();
        let summary = db2.import_config(&exported, None, "upsert").unwrap();
        assert_eq!(summary.projects_added, 1);
        assert_eq!(summary.projects_unbound, 1);
        assert_eq!(summary.environments_added, 1);

        let imported = db2.get_project(&proj1.id).unwrap();
        assert!(is_unbound_repo_path(&imported.repo_path));

        let local_repo = tmp2.path().join("admin-web");
        std::fs::create_dir_all(&local_repo).unwrap();
        let local_str = local_repo.to_string_lossy().to_string();
        let rebound = db2
            .rebind_project_repo_path(&imported.id, &local_str, &[])
            .unwrap();
        assert_eq!(rebound.repo_path, local_str);

        let envs = db2.list_environments(&rebound.id).unwrap();
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].remote_dir.as_deref(), Some("/data/www/admin"));
    }

    #[test]
    fn migrates_legacy_environments_table_adding_default_branch() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("legacy.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE projects (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    repo_path TEXT NOT NULL UNIQUE,
                    remote_name TEXT NOT NULL DEFAULT 'origin',
                    package_manager TEXT NOT NULL DEFAULT 'pnpm',
                    detected_package_manager TEXT NOT NULL DEFAULT 'pnpm',
                    default_branch TEXT NOT NULL DEFAULT 'master',
                    last_branches_json TEXT NOT NULL DEFAULT '[]',
                    last_fetched_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE server_profiles (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    host TEXT NOT NULL,
                    port INTEGER NOT NULL DEFAULT 22,
                    username TEXT NOT NULL,
                    auth_type TEXT NOT NULL DEFAULT 'password',
                    encrypted_secret TEXT NOT NULL DEFAULT '',
                    private_key_path TEXT,
                    host_fingerprint TEXT,
                    remark TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE environments (
                    id TEXT PRIMARY KEY,
                    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    script_name TEXT NOT NULL,
                    display_name TEXT NOT NULL,
                    is_prod INTEGER NOT NULL DEFAULT 0,
                    out_dir TEXT NOT NULL DEFAULT 'dist',
                    server_id TEXT REFERENCES server_profiles(id) ON DELETE SET NULL,
                    remote_dir TEXT,
                    health_check_url TEXT,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    sort_order INTEGER NOT NULL DEFAULT 0,
                    last_remote_status_json TEXT,
                    last_checked_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    UNIQUE(project_id, script_name)
                );
                ",
            )
            .unwrap();
        }
        let db = Database::open(&db_path).unwrap();
        assert!(db.list_projects().unwrap().is_empty());
    }

    #[test]
    fn imports_finalshell_array_json_and_deduplicates() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("fs.db")).unwrap();

        let fs_json = r#"[
          {
            "name": "测试环境服务器-A",
            "host": "10.0.0.10",
            "port": 22,
            "username": "deploy",
            "auth": "password",
            "password": "demo-password-a",
            "format": "3.x"
          },
          {
            "name": "正式环境服务器-B",
            "host": "10.0.0.20",
            "port": 2222,
            "username": "prod",
            "auth": "password",
            "password": "demo-password-b",
            "format": "3.x"
          }
        ]"#;

        let s1 = db.import_config(fs_json, None, "upsert").unwrap();
        assert_eq!(s1.servers_added, 2);
        assert_eq!(s1.servers_updated, 0);

        let servers = db.list_servers().unwrap();
        assert_eq!(servers.len(), 2);
        let srv_a = servers.iter().find(|s| s.name == "测试环境服务器-A").unwrap();
        assert!(srv_a.has_secret);
        let full_a = db.get_server_with_secret(&srv_a.id).unwrap();
        assert_eq!(full_a.secret_plaintext.as_deref(), Some("demo-password-a"));

        // Second import updates in place without duplicating
        let s2 = db.import_config(fs_json, None, "upsert").unwrap();
        assert_eq!(s2.servers_added, 0);
        assert_eq!(s2.servers_updated, 2);
        assert_eq!(db.list_servers().unwrap().len(), 2);

        // App settings default true & persist toggle + WeCom DPAPI secret roundtrip
        let initial_settings = db.get_app_settings().unwrap();
        assert!(initial_settings.system_notifications_enabled);
        assert!(!initial_settings.wecom_enabled);
        assert_eq!(initial_settings.wecom_mode, "aibot_ws");
        assert_eq!(
            initial_settings.wecom_ws_url,
            "wss://openws.work.weixin.qq.com"
        );

        let saved = db
            .save_app_settings(&SaveAppSettingsInput {
                system_notifications_enabled: false,
                wecom_enabled: true,
                wecom_mode: "aibot_ws".into(),
                wecom_ws_url: "wss://openws.work.weixin.qq.com".into(),
                wecom_bot_id: "aib_test_bot".into(),
                wecom_secret: Some("super_secret_token".into()),
                keep_existing_wecom_secret: Some(true),
                wecom_chat_type: 1,
                wecom_chat_id: "alice".into(),
                wecom_webhook_url: Some(
                    "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=12345678abcd".into(),
                ),
                keep_existing_wecom_webhook: Some(true),
                wecom_notify_on_deploy: true,
                wecom_notify_on_rollback: false,
                github_repo: None,
                github_proxy_url: None,
                auto_check_updates: None,
                artifact_retention_count: None,
                task_log_retention_count: None,
                build_node_memory_mb: None,
                custom_worktrees_dir: None,
            })
            .unwrap();
        assert!(!saved.system_notifications_enabled);
        assert!(saved.wecom_enabled);
        assert!(saved.wecom_has_secret);
        assert!(saved.wecom_has_webhook_url);
        assert_eq!(
            saved.wecom_webhook_preview.as_deref(),
            Some("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=****abcd")
        );

        // Saving again with empty secret keeps existing DPAPI secret when keep_existing_wecom_secret=true
        let updated = db
            .save_app_settings(&SaveAppSettingsInput {
                system_notifications_enabled: true,
                wecom_enabled: true,
                wecom_mode: "aibot_ws".into(),
                wecom_ws_url: "".into(),
                wecom_bot_id: "aib_test_bot".into(),
                wecom_secret: None,
                keep_existing_wecom_secret: Some(true),
                wecom_chat_type: 2,
                wecom_chat_id: "wr_group_123".into(),
                wecom_webhook_url: None,
                keep_existing_wecom_webhook: Some(true),
                wecom_notify_on_deploy: true,
                wecom_notify_on_rollback: true,
                github_repo: Some("caprimoon/fe-packing".into()),
                github_proxy_url: Some("https://gh-proxy.com/".into()),
                auto_check_updates: Some(false),
                artifact_retention_count: Some(3),
                task_log_retention_count: Some(40),
                build_node_memory_mb: Some(8192),
                custom_worktrees_dir: None,
            })
            .unwrap();
        assert!(updated.system_notifications_enabled);
        assert!(updated.wecom_has_secret);
        assert_eq!(updated.wecom_chat_type, 2);
        assert_eq!(updated.github_repo, "caprimoon/fe-packing");
        assert_eq!(updated.github_proxy_url, "https://gh-proxy.com/");
        assert!(!updated.auto_check_updates);

        let full_secret = db.get_wecom_config_secret().unwrap();
        assert_eq!(full_secret.secret.as_deref(), Some("super_secret_token"));
        assert_eq!(
            full_secret.webhook_url.as_deref(),
            Some("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=12345678abcd")
        );
    }

    #[test]
    fn project_pinning_moves_to_top_and_migrates_legacy_table() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("pin.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE projects (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    repo_path TEXT NOT NULL UNIQUE,
                    remote_name TEXT NOT NULL DEFAULT 'origin',
                    package_manager TEXT NOT NULL DEFAULT 'pnpm',
                    detected_package_manager TEXT NOT NULL DEFAULT 'pnpm',
                    default_branch TEXT NOT NULL DEFAULT 'master',
                    last_branches_json TEXT NOT NULL DEFAULT '[]',
                    last_fetched_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO projects (id, name, repo_path, created_at, updated_at) VALUES
                    ('p1', 'alpha-web', 'E:/repo/alpha', '2026-01-01T00:00:00Z', '2026-01-03T00:00:00Z'),
                    ('p2', 'beta-web', 'E:/repo/beta', '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z'),
                    ('p3', 'gamma-web', 'E:/repo/gamma', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                ",
            )
            .unwrap();
        }
        let db = Database::open(&db_path).unwrap();
        let initial = db.list_projects().unwrap();
        assert_eq!(
            initial.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["p1", "p2", "p3"]
        );
        assert!(!initial[0].pinned);

        // Pin p3 first, then pin p2 -> p2 should be first (latest pinned_at), then p3, then p1
        let pinned3 = db.set_project_pinned("p3", true).unwrap();
        assert!(pinned3.pinned);
        assert!(pinned3.pinned_at.is_some());
        std::thread::sleep(std::time::Duration::from_millis(5));
        db.set_project_pinned("p2", true).unwrap();

        let after_pin = db.list_projects().unwrap();
        assert_eq!(
            after_pin.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["p2", "p3", "p1"]
        );

        // Unpin p2 -> p3 stays on top, then p1, then p2
        let unpinned2 = db.set_project_pinned("p2", false).unwrap();
        assert!(!unpinned2.pinned);
        assert!(unpinned2.pinned_at.is_none());

        let after_unpin = db.list_projects().unwrap();
        assert_eq!(
            after_unpin.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["p3", "p1", "p2"]
        );

        // Verify allow_lockfile_fallback defaults to false after migrating legacy DB and toggles cleanly
        assert!(!after_unpin[0].allow_lockfile_fallback);
        let enabled = db.set_project_lockfile_fallback("p1", true).unwrap();
        assert!(enabled.allow_lockfile_fallback);
        assert!(db.get_project("p1").unwrap().allow_lockfile_fallback);
        let disabled = db.set_project_lockfile_fallback("p1", false).unwrap();
        assert!(!disabled.allow_lockfile_fallback);
    }
}
