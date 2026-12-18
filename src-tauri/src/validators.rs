use crate::error::{AppError, AppResult};
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePaths {
    pub parent: String,
    pub current: String,
    pub staging: String,
    pub previous: String,
}

fn script_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9:._-]+$").unwrap())
}

fn remote_dir_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/[A-Za-z0-9._/-]+$").unwrap())
}

fn ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9._/@-]+$").unwrap())
}

fn out_dir_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9._/-]+$").unwrap())
}

fn safe_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{1,80}$").unwrap())
}

pub fn is_safe_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty() && safe_id_re().is_match(trimmed)
}

pub fn validate_external_http_url(url: &str) -> AppResult<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("链接不能为空".into()));
    }
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| AppError::Validation("仅支持打开 http/https 链接".into()))?;
    if after_scheme.is_empty() || after_scheme.starts_with('/') {
        return Err(AppError::Validation("链接缺少有效主机名".into()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || "\"<>`^|".contains(c))
    {
        return Err(AppError::Validation(
            "链接包含非法空白或危险控制字符，已拒绝打开".into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_script_name(name: &str) -> AppResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || !script_re().is_match(trimmed) {
        return Err(AppError::Validation(format!(
            "非法的 npm script 名称: `{name}`"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_remote_dir(path: &str) -> AppResult<RemotePaths> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("远端部署目录不能为空".into()));
    }
    if !remote_dir_re().is_match(trimmed) {
        return Err(AppError::Validation(format!(
            "远端路径仅允许 POSIX 绝对路径字符 [A-Za-z0-9._/-]: `{trimmed}`"
        )));
    }
    let normalized = trimmed.trim_end_matches('/').to_string();
    if normalized.is_empty() || normalized == "/" {
        return Err(AppError::Validation("禁止部署到根目录 `/`".into()));
    }
    let segments: Vec<&str> = normalized.split('/').collect();
    if segments.iter().any(|s| *s == "." || *s == "..") {
        return Err(AppError::Validation("远端路径不能包含 `.` 或 `..`".into()));
    }
    if normalized.contains("//") {
        return Err(AppError::Validation("远端路径不能包含连续斜杠 `//`".into()));
    }
    let idx = normalized
        .rfind('/')
        .ok_or_else(|| AppError::Validation("无效的远端路径".into()))?;
    let parent = if idx == 0 {
        "/".to_string()
    } else {
        normalized[..idx].to_string()
    };
    if parent == "/" {
        return Err(AppError::Validation(
            "出于安全考虑，不允许直接在 `/` 根目录下轮换部署目录，请使用子目录（如 `/data/apps/...`）".into(),
        ));
    }

    const FORBIDDEN_SYSTEM_PREFIXES: &[&str] = &[
        "/etc",
        "/bin",
        "/sbin",
        "/usr",
        "/boot",
        "/dev",
        "/proc",
        "/sys",
        "/lib",
        "/lib64",
        "/root",
        "/run",
        "/var/lib",
        "/var/run",
        "/var/log",
    ];
    let lower_norm = normalized.to_ascii_lowercase();
    for forbidden in FORBIDDEN_SYSTEM_PREFIXES {
        if lower_norm == *forbidden || lower_norm.starts_with(&format!("{forbidden}/")) {
            return Err(AppError::Validation(format!(
                "禁止将系统高危目录 `{normalized}` 配置为前端部署目标路径，请指定独立的业务站点目录（如 `/www/wwwroot/...` 或 `/data/web/...`）"
            )));
        }
    }

    Ok(RemotePaths {
        parent,
        staging: format!("{normalized}-temp"),
        previous: format!("{normalized}-bak"),
        current: normalized,
    })
}

pub fn validate_branch_or_sha(ref_str: &str) -> AppResult<String> {
    let trimmed = ref_str.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("分支或 commit SHA 不能为空".into()));
    }
    if trimmed.starts_with('-') {
        return Err(AppError::Validation("分支或 SHA 不能以 `-` 开头".into()));
    }
    if trimmed.contains("..") || trimmed.contains("//") || !ref_re().is_match(trimmed) {
        return Err(AppError::Validation(format!(
            "非法的分支或 commit SHA: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_out_dir(out_dir: &str) -> AppResult<String> {
    let trimmed = out_dir.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok("dist".to_string());
    }
    if !out_dir_re().is_match(trimmed) || trimmed.contains("..") {
        return Err(AppError::Validation(format!(
            "非法的输出目录相对路径: `{out_dir}`"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_ssh_host(host: &str) -> AppResult<String> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || ";|&$`\\'\"<>".contains(c))
    {
        return Err(AppError::Validation(format!("非法的主机地址: `{host}`")));
    }
    Ok(trimmed.to_string())
}

pub fn validate_ssh_username(username: &str) -> AppResult<String> {
    let trimmed = username.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || ";|&$`\\'\"<>".contains(c))
    {
        return Err(AppError::Validation(format!("非法的 SSH 用户名: `{username}`")));
    }
    Ok(trimmed.to_string())
}

pub fn derive_default_env_label(script_name: &str) -> String {
    if script_name == "build" {
        return "default".to_string();
    }
    if let Some((_, suffix)) = script_name.split_once(':') {
        if !suffix.trim().is_empty() {
            return suffix.trim().to_string();
        }
    }
    script_name.to_string()
}

pub fn suggest_is_prod(script_name: &str) -> bool {
    let lower = script_name.to_lowercase();
    lower.contains("prod")
        || lower.contains("release")
        || lower.ends_with(":93")
        || lower.contains("251")
        || lower.contains("gateway")
}

pub fn shell_quote_posix(value: &str) -> String {
    let escaped = value.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_dir_validation_and_derivation() {
        let p = validate_remote_dir("/var/www/demo-web/portal/").unwrap();
        assert_eq!(p.parent, "/var/www/demo-web");
        assert_eq!(p.current, "/var/www/demo-web/portal");
        assert_eq!(p.staging, "/var/www/demo-web/portal-temp");
        assert_eq!(p.previous, "/var/www/demo-web/portal-bak");

        assert!(validate_remote_dir("/").is_err());
        assert!(validate_remote_dir("/data/../etc").is_err());
        assert!(validate_remote_dir("/etc/nginx").is_err());
        assert!(validate_remote_dir("/usr/local/bin").is_err());
        assert!(validate_remote_dir("/var/lib/mysql").is_err());
        assert!(validate_remote_dir("/root/site").is_err());
        assert!(validate_remote_dir("/data/app;rm -rf /").is_err());
        assert!(validate_remote_dir("relative/path").is_err());
        assert!(validate_remote_dir("/top-level").is_err());
    }

    #[test]
    fn script_and_ref_validation() {
        assert_eq!(validate_script_name("build:207").unwrap(), "build:207");
        assert_eq!(validate_script_name("build:prod-local").unwrap(), "build:prod-local");
        assert!(validate_script_name("build && whoami").is_err());
        assert!(validate_branch_or_sha("--upload-pack=evil").is_err());
        assert!(validate_branch_or_sha("feature/demo-ui").is_ok());
    }

    #[test]
    fn default_env_labels() {
        assert_eq!(derive_default_env_label("build:207"), "207");
        assert_eq!(derive_default_env_label("build:237"), "237");
        assert_eq!(derive_default_env_label("build:93"), "93");
        assert_eq!(derive_default_env_label("build"), "default");
    }

    #[test]
    fn validates_safe_ids_and_external_urls() {
        assert!(is_safe_id("c67de3ef-0a20-42c9-a7b5-f72dfecf6c3d"));
        assert!(is_safe_id("srv_01"));
        assert!(!is_safe_id("../etc"));
        assert!(!is_safe_id("a/b"));
        assert!(!is_safe_id(""));

        assert!(validate_external_http_url("https://github.com/caprimoon/fe-packing/releases/tag/v1.0.8").is_ok());
        assert!(validate_external_http_url("https://example.com/a?x=1&y=2").is_ok());
        assert!(validate_external_http_url("https://example.com/|calc.exe").is_err());
        assert!(validate_external_http_url("https://example.com/ bad").is_err());
        assert!(validate_external_http_url("file:///C:/Windows/win.ini").is_err());
    }
}
