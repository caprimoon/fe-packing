use crate::error::{AppError, AppResult};
use crate::models::{
    GitHubReleaseAsset, GitHubReleaseEntry, UpdateCheckResult, UpdateProgressEvent,
};
use crate::validators::validate_external_http_url;
use chrono::Utc;
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x00000008;

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn current_exe_path_string() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn detect_install_mode() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("uninstall.exe").exists() {
                return "nsis".to_string();
            }
        }
    }
    "portable".to_string()
}

fn parse_semver_parts(raw: &str) -> (u64, u64, u64, Option<String>) {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (
            c,
            Some(p.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
        ),
        None => (trimmed, None),
    };
    let mut nums = core.split('.');
    let major = nums
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let minor = nums
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = nums
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    (major, minor, patch, pre)
}

pub fn compare_semver(a: &str, b: &str) -> Ordering {
    let (amaj, amin, apat, apre) = parse_semver_parts(a);
    let (bmaj, bmin, bpat, bpre) = parse_semver_parts(b);
    match (amaj, amin, apat).cmp(&(bmaj, bmin, bpat)) {
        Ordering::Equal => match (apre, bpre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(ap), Some(bp)) => ap.cmp(&bp),
        },
        non_eq => non_eq,
    }
}

pub fn select_recommended_asset(
    assets: &[GitHubReleaseAsset],
    install_mode: &str,
) -> Option<GitHubReleaseAsset> {
    let exe_assets: Vec<&GitHubReleaseAsset> = assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
        .collect();
    if exe_assets.is_empty() {
        return None;
    }

    let is_setup = |name: &str| {
        let lower = name.to_ascii_lowercase();
        lower.contains("setup") || lower.contains("installer")
    };

    if install_mode == "nsis" {
        exe_assets
            .iter()
            .find(|a| is_setup(&a.name))
            .or_else(|| exe_assets.first())
            .cloned()
            .cloned()
    } else {
        exe_assets
            .iter()
            .find(|a| !is_setup(&a.name))
            .or_else(|| exe_assets.first())
            .cloned()
            .cloned()
    }
}

pub fn select_checksum_asset(assets: &[GitHubReleaseAsset]) -> Option<GitHubReleaseAsset> {
    assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower == "sha256sums.txt" || lower == "checksums.txt" || lower.ends_with(".sha256")
        })
        .cloned()
}

pub fn parse_sha256_for_file(checksum_text: &str, filename: &str) -> Option<String> {
    let target = filename.trim().to_ascii_lowercase();
    for line in checksum_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash_part = match parts.next() {
            Some(h) => h.trim(),
            None => continue,
        };
        if hash_part.len() != 64 || !hash_part.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(file_part) = parts.next() {
            let normalized = file_part
                .trim_start_matches('*')
                .trim_start_matches("./")
                .trim_start_matches(".\\")
                .to_ascii_lowercase();
            if normalized == target {
                return Some(hash_part.to_ascii_lowercase());
            }
        }
    }
    None
}

pub fn apply_proxy_url(url: &str, proxy: &str) -> String {
    let p = proxy.trim();
    if p.is_empty() {
        return url.to_string();
    }
    format!("{}/{}", p.trim_end_matches('/'), url)
}

#[derive(Debug, Clone, Deserialize)]
struct ApiReleaseAsset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ApiRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    published_at: Option<String>,
    created_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiReleaseAsset>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ReleasesManifestPayload {
    List(Vec<ApiRelease>),
    Wrapped { releases: Vec<ApiRelease> },
    Single(Box<ApiRelease>),
}

static API_ETAG_CACHE: OnceLock<Mutex<HashMap<String, (String, Vec<ApiRelease>)>>> =
    OnceLock::new();

fn api_etag_cache() -> &'static Mutex<HashMap<String, (String, Vec<ApiRelease>)>> {
    API_ETAG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn parse_releases_manifest_json(raw: &str) -> Option<Vec<ApiRelease>> {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}');
    if trimmed.is_empty() {
        return None;
    }
    match serde_json::from_str::<ReleasesManifestPayload>(trimmed).ok()? {
        ReleasesManifestPayload::List(list) if !list.is_empty() => Some(list),
        ReleasesManifestPayload::Wrapped { releases } if !releases.is_empty() => Some(releases),
        ReleasesManifestPayload::Single(single) => Some(vec![*single]),
        _ => None,
    }
}

fn unescape_xml_entities(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn atom_html_to_markdown(raw_html: &str) -> String {
    let unescaped = unescape_xml_entities(raw_html);
    let mut s = unescaped
        .replace("\r\n", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("</li>", "\n")
        .replace("</p>", "\n\n")
        .replace("</h1>", "\n\n")
        .replace("</h2>", "\n\n")
        .replace("</h3>", "\n\n")
        .replace("</h4>", "\n\n")
        .replace("<li>", "- ");

    if let Ok(re_code) = Regex::new(r"(?is)<code[^>]*>(.*?)</code>") {
        s = re_code.replace_all(&s, "`$1`").to_string();
    }
    if let Ok(re_strong) = Regex::new(r"(?is)<(?:strong|b)[^>]*>(.*?)</(?:strong|b)>") {
        s = re_strong.replace_all(&s, "**$1**").to_string();
    }
    if let Ok(re_tags) = Regex::new(r"(?is)<[^>]+>") {
        s = re_tags.replace_all(&s, "").to_string();
    }
    let cleaned = unescape_xml_entities(&s);
    cleaned
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn synthesize_standard_assets(clean_repo: &str, tag: &str) -> Vec<ApiReleaseAsset> {
    let base = format!("https://github.com/{clean_repo}/releases/download/{tag}");
    vec![
        ApiReleaseAsset {
            name: format!("FE-Packing-{tag}-x64-setup.exe"),
            size: 0,
            browser_download_url: format!("{base}/FE-Packing-{tag}-x64-setup.exe"),
        },
        ApiReleaseAsset {
            name: format!("FE-Packing-{tag}-x64-portable.exe"),
            size: 0,
            browser_download_url: format!("{base}/FE-Packing-{tag}-x64-portable.exe"),
        },
        ApiReleaseAsset {
            name: "SHA256SUMS.txt".to_string(),
            size: 0,
            browser_download_url: format!("{base}/SHA256SUMS.txt"),
        },
    ]
}

fn parse_releases_atom_feed(xml: &str, clean_repo: &str) -> Vec<ApiRelease> {
    let Ok(re_entry) = Regex::new(r"(?is)<entry>(.*?)</entry>") else {
        return Vec::new();
    };
    let Ok(re_link) = Regex::new(r#"(?i)<link[^>]+href="([^"]+/releases/tag/([^"/]+))""#) else {
        return Vec::new();
    };
    let Ok(re_title) = Regex::new(r"(?is)<title[^>]*>(.*?)</title>") else {
        return Vec::new();
    };
    let Ok(re_updated) = Regex::new(r"(?is)<updated>(.*?)</updated>") else {
        return Vec::new();
    };
    let Ok(re_content) = Regex::new(r"(?is)<content[^>]*>(.*?)</content>") else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for cap in re_entry.captures_iter(xml) {
        let block = &cap[1];
        let Some(link_cap) = re_link.captures(block) else {
            continue;
        };
        let html_url = link_cap[1].trim().to_string();
        let tag_name = link_cap[2].trim().to_string();
        if tag_name.is_empty() {
            continue;
        }
        let title = re_title
            .captures(block)
            .map(|c| unescape_xml_entities(c[1].trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tag_name.clone());
        let published_at = re_updated
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .filter(|s| !s.is_empty());
        let body = re_content
            .captures(block)
            .map(|c| atom_html_to_markdown(&c[1]))
            .unwrap_or_default();

        out.push(ApiRelease {
            tag_name: tag_name.clone(),
            name: Some(title),
            body: Some(body),
            html_url,
            published_at,
            created_at: None,
            draft: false,
            prerelease: tag_name.contains('-'),
            assets: synthesize_standard_assets(clean_repo, &tag_name),
        });
        if out.len() >= 15 {
            break;
        }
    }
    out
}

fn build_update_check_result(
    clean_repo: &str,
    current_ver: &str,
    install_mode: &str,
    api_releases: Vec<ApiRelease>,
) -> UpdateCheckResult {
    let mut releases = Vec::new();
    for rel in api_releases.into_iter().filter(|r| !r.draft) {
        let version = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
        let cmp = compare_semver(&version, current_ver);
        let is_current = cmp == Ordering::Equal;
        let is_newer = cmp == Ordering::Greater;
        let assets: Vec<GitHubReleaseAsset> = rel
            .assets
            .into_iter()
            .map(|a| GitHubReleaseAsset {
                name: a.name,
                size: a.size,
                download_url: a.browser_download_url,
            })
            .collect();
        let recommended_asset = select_recommended_asset(&assets, install_mode);
        let checksum_asset = select_checksum_asset(&assets);
        let published_at = rel.published_at.or(rel.created_at).unwrap_or_default();
        let name = rel
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&rel.tag_name)
            .to_string();
        let body = rel.body.unwrap_or_default();

        releases.push(GitHubReleaseEntry {
            tag_name: rel.tag_name,
            version,
            name,
            body,
            html_url: rel.html_url,
            published_at,
            prerelease: rel.prerelease,
            is_current,
            is_newer,
            recommended_asset,
            checksum_asset,
            assets,
        });
    }

    let latest_release = releases
        .iter()
        .find(|r| !r.prerelease)
        .or_else(|| releases.first())
        .cloned();
    let has_update = latest_release.as_ref().is_some_and(|r| r.is_newer);

    UpdateCheckResult {
        current_version: current_ver.to_string(),
        install_mode: install_mode.to_string(),
        github_repo: clean_repo.to_string(),
        has_update,
        latest_release,
        releases,
        checked_at: Utc::now().to_rfc3339(),
    }
}

async fn get_text_with_optional_proxy(
    client: &reqwest::Client,
    raw_url: &str,
    proxy_url: &str,
) -> Option<String> {
    let mut urls = Vec::new();
    if !proxy_url.trim().is_empty() {
        urls.push(apply_proxy_url(raw_url, proxy_url));
    }
    urls.push(raw_url.to_string());

    for url in urls {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    return Some(text);
                }
            }
        }
    }
    None
}

async fn fetch_releases_via_manifest(
    client: &reqwest::Client,
    clean_repo: &str,
    proxy_url: &str,
) -> Option<Vec<ApiRelease>> {
    let manifest_url = format!("https://github.com/{clean_repo}/releases/latest/download/releases.json");
    let text = get_text_with_optional_proxy(client, &manifest_url, proxy_url).await?;
    parse_releases_manifest_json(&text)
}

async fn fetch_releases_via_atom_or_latest(
    client: &reqwest::Client,
    clean_repo: &str,
    proxy_url: &str,
) -> Option<Vec<ApiRelease>> {
    let atom_url = format!("https://github.com/{clean_repo}/releases.atom");
    if let Some(xml) = get_text_with_optional_proxy(client, &atom_url, proxy_url).await {
        let parsed = parse_releases_atom_feed(&xml, clean_repo);
        if !parsed.is_empty() {
            return Some(parsed);
        }
    }

    // Last-resort fallback: resolve /releases/latest redirect to discover latest tag
    let latest_url = format!("https://github.com/{clean_repo}/releases/latest");
    let resp = client.get(&latest_url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let final_url = resp.url().as_str().to_string();
    let tag = final_url
        .split("/releases/tag/")
        .nth(1)?
        .split(['?', '#'])
        .next()?
        .trim()
        .to_string();
    if tag.is_empty() {
        return None;
    }
    Some(vec![ApiRelease {
        tag_name: tag.clone(),
        name: Some(format!("FE Packing {tag}")),
        body: Some(String::new()),
        html_url: final_url,
        published_at: None,
        created_at: None,
        draft: false,
        prerelease: tag.contains('-'),
        assets: synthesize_standard_assets(clean_repo, &tag),
    }])
}

async fn fetch_releases_via_api_with_etag(
    client: &reqwest::Client,
    clean_repo: &str,
) -> AppResult<Vec<ApiRelease>> {
    let api_url = format!("https://api.github.com/repos/{clean_repo}/releases?per_page=15");
    let cached = api_etag_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(clean_repo).cloned());

    let mut req = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json");
    if let Some((ref etag, _)) = cached {
        req = req.header("If-None-Match", etag);
    }

    let resp = req.send().await.map_err(|e| {
        AppError::Deploy(format!(
            "请求 GitHub Releases 失败（请检查网络连接或稍后重试）: {e}"
        ))
    })?;

    let status = resp.status();
    if status.as_u16() == 304 {
        if let Some((_, list)) = cached {
            return Ok(list);
        }
    }
    if status.as_u16() == 404 {
        return Err(AppError::NotFound(format!(
            "未找到 GitHub 仓库 `{clean_repo}` 或暂无公开发布记录"
        )));
    }
    if status.as_u16() == 403 || status.as_u16() == 429 {
        return Err(AppError::Deploy(
            "GitHub API 请求频率受限（HTTP 403），请稍后再试".into(),
        ));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(AppError::Deploy(format!(
            "GitHub API 返回异常状态 ({status}): {body}"
        )));
    }

    let next_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let raw_text = resp
        .text()
        .await
        .map_err(|e| AppError::Deploy(format!("读取 GitHub Releases 响应失败: {e}")))?;
    let api_releases: Vec<ApiRelease> = serde_json::from_str(&raw_text)
        .map_err(|e| AppError::Deploy(format!("解析 GitHub Releases JSON 失败: {e}")))?;

    if let Some(etag) = next_etag {
        if let Ok(mut map) = api_etag_cache().lock() {
            map.insert(clean_repo.to_string(), (etag, api_releases.clone()));
        }
    }
    Ok(api_releases)
}

pub async fn fetch_github_releases(
    repo: &str,
    current_ver: &str,
    install_mode: &str,
    proxy_url: &str,
) -> AppResult<UpdateCheckResult> {
    let clean_repo = repo.trim();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("FE-Packing/{current_ver}"))
        .build()
        .map_err(|e| AppError::Deploy(format!("初始化 HTTP 客户端失败: {e}")))?;

    // Tier 1: Static releases.json hosted on github.com CDN (zero api.github.com quota, proxy-friendly)
    if let Some(manifest_releases) =
        fetch_releases_via_manifest(&client, clean_repo, proxy_url).await
    {
        return Ok(build_update_check_result(
            clean_repo,
            current_ver,
            install_mode,
            manifest_releases,
        ));
    }

    // Tier 2: Official GitHub REST API with ETag (304 Not Modified consumes zero quota)
    match fetch_releases_via_api_with_etag(&client, clean_repo).await {
        Ok(api_releases) => Ok(build_update_check_result(
            clean_repo,
            current_ver,
            install_mode,
            api_releases,
        )),
        Err(api_err) => {
            // Tier 3: Zero-quota fallback via github.com/releases.atom & /releases/latest
            if let Some(fallback_releases) =
                fetch_releases_via_atom_or_latest(&client, clean_repo, proxy_url).await
            {
                return Ok(build_update_check_result(
                    clean_repo,
                    current_ver,
                    install_mode,
                    fallback_releases,
                ));
            }
            Err(api_err)
        }
    }
}

fn sanitize_asset_filename(asset_name: &str) -> AppResult<String> {
    let file_only = Path::new(asset_name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation("更新包文件名无效".into()))?;
    if !file_only.to_ascii_lowercase().ends_with(".exe") {
        return Err(AppError::Validation("仅支持下载 .exe 格式更新包".into()));
    }
    Ok(file_only.to_string())
}

fn ensure_dir_writable(dir: &Path) -> AppResult<()> {
    let probe = dir.join(format!(".fe-packing-write-test-{}.tmp", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|e| {
        AppError::Deploy(format!(
            "当前程序所在目录 `{}` 无写入权限，无法原地替换更新：{e}。建议将程序移动到桌面或常用软件目录，或下载安装包更新",
            dir.to_string_lossy()
        ))
    })?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn validate_repo_release_url(url: &str, expected_repo: &str, label: &str) -> AppResult<String> {
    let safe_url = validate_external_http_url(url)?;
    let clean_repo = expected_repo.trim().to_ascii_lowercase();
    let expected_prefix = format!("https://github.com/{clean_repo}/releases/download/");
    if !safe_url.to_ascii_lowercase().starts_with(&expected_prefix) {
        return Err(AppError::Validation(format!(
            "{label} 不属于已配置的 GitHub 仓库 `{expected_repo}`，已拒绝下载"
        )));
    }
    Ok(safe_url)
}

async fn fetch_expected_sha256_for_asset(
    client: &reqwest::Client,
    cs_url: &str,
    proxy_url: &str,
    clean_name: &str,
) -> AppResult<String> {
    // Prefer direct GitHub fetch for SHA256SUMS.txt first so a proxy cannot tamper with both binary and checksum.
    // Fall back to configured proxy only when direct access fails (e.g. restricted networks).
    let mut candidates = vec![(cs_url.to_string(), false)];
    if !proxy_url.trim().is_empty() {
        candidates.push((apply_proxy_url(cs_url, proxy_url), true));
    }

    let mut last_err = String::new();
    for (url, via_proxy) in candidates {
        let resp = match client.get(&url).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!(
                    "{}获取 SHA256 校验文件失败: {e}",
                    if via_proxy { "代理" } else { "直连" }
                );
                continue;
            }
        };
        if !resp.status().is_success() {
            last_err = format!(
                "{}获取 SHA256 校验文件失败 (HTTP {})",
                if via_proxy { "代理" } else { "直连" },
                resp.status()
            );
            continue;
        }
        let cs_text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                last_err = format!("读取 SHA256 校验文件失败: {e}");
                continue;
            }
        };
        if let Some(expected) = parse_sha256_for_file(&cs_text, clean_name) {
            return Ok(expected);
        }
        last_err = format!("SHA256SUMS.txt 中缺少 `{clean_name}` 的校验摘要");
    }

    Err(AppError::Deploy(format!("{last_err}，已拒绝安装！")))
}

async fn download_exe_to_path<F>(
    client: &reqwest::Client,
    url: &str,
    dest_path: &Path,
    clean_name: &str,
    via_proxy: bool,
    on_progress: &mut F,
) -> AppResult<(u64, Option<u64>, String)>
where
    F: FnMut(UpdateProgressEvent),
{
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| AppError::Deploy(format!("下载更新包失败: {e}")))?;

    if !resp.status().is_success() {
        return Err(AppError::Deploy(format!(
            "下载更新包返回 HTTP {}",
            resp.status()
        )));
    }

    if let Some(ct) = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        let lower_ct = ct.to_ascii_lowercase();
        if lower_ct.contains("text/html") || lower_ct.contains("application/xhtml") {
            return Err(AppError::Deploy(format!(
                "{}返回了 HTML 网页而非可执行安装包（Content-Type: {ct}），可能被代理限流或网关拦截",
                if via_proxy { "加速代理" } else { "下载源" }
            )));
        }
    }

    let total_bytes = resp.content_length();
    let mut file = tokio::fs::File::create(dest_path).await?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut header_bytes: Vec<u8> = Vec::with_capacity(2);
    let mut last_emit = Instant::now();

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::Deploy(format!("读取更新包数据流失败: {e}")))?
    {
        if header_bytes.len() < 2 {
            let need = 2 - header_bytes.len();
            header_bytes.extend_from_slice(&chunk[..chunk.len().min(need)]);
        }
        file.write_all(&chunk).await?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(120)
            || total_bytes.is_some_and(|t| downloaded >= t)
        {
            let percent = total_bytes
                .filter(|&t| t > 0)
                .map(|t| ((downloaded as f64 / t as f64) * 100.0).min(100.0))
                .unwrap_or(0.0);
            on_progress(UpdateProgressEvent {
                stage: "downloading".to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                percent,
                message: format!(
                    "正在{}下载 {clean_name}...",
                    if via_proxy { "通过代理" } else { "直连" }
                ),
            });
            last_emit = Instant::now();
        }
    }
    file.flush().await?;
    drop(file);

    if downloaded == 0 {
        let _ = std::fs::remove_file(dest_path);
        return Err(AppError::Deploy("下载的更新包为空（0 字节），请检查网络或代理设置".into()));
    }
    if header_bytes.as_slice() != b"MZ" {
        let _ = std::fs::remove_file(dest_path);
        return Err(AppError::Deploy(format!(
            "{}返回的内容不是有效的 Windows 可执行文件（缺少 PE/MZ 文件头），可能被代理替换或拦截",
            if via_proxy { "加速代理" } else { "下载源" }
        )));
    }
    if let Some(expected_len) = total_bytes {
        if expected_len > 0 && downloaded != expected_len {
            let _ = std::fs::remove_file(dest_path);
            return Err(AppError::Deploy(format!(
                "更新包传输被截断（预期 {expected_len} 字节，实际接收 {downloaded} 字节）"
            )));
        }
    }

    Ok((downloaded, total_bytes, hex::encode(hasher.finalize())))
}

pub async fn download_and_apply_update<F>(
    data_dir: &Path,
    expected_repo: &str,
    asset_name: &str,
    download_url: &str,
    checksum_url: Option<&str>,
    proxy_url: &str,
    install_mode: &str,
    mut on_progress: F,
) -> AppResult<String>
where
    F: FnMut(UpdateProgressEvent),
{
    let clean_name = sanitize_asset_filename(asset_name)?;
    let trimmed_url = validate_repo_release_url(download_url, expected_repo, "更新包下载地址")?;
    let validated_checksum_url = match checksum_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cs) => Some(validate_repo_release_url(cs, expected_repo, "SHA256 校验文件地址")?),
        None => None,
    };

    let Some(cs_url) = validated_checksum_url.as_deref() else {
        return Err(AppError::Deploy(
            "该版本缺少 SHA256SUMS.txt 完整性校验文件，出于安全考虑已拒绝自动安装（请前往 GitHub 页面手动核验下载）".into(),
        ));
    };

    let is_setup_exe = clean_name.to_ascii_lowercase().contains("setup")
        || clean_name.to_ascii_lowercase().contains("installer");

    let current_exe = std::env::current_exe()
        .map_err(|e| AppError::Deploy(format!("无法定位当前程序路径: {e}")))?;
    if !is_setup_exe && install_mode != "nsis" {
        let exe_dir = current_exe
            .parent()
            .ok_or_else(|| AppError::Deploy("无法确定当前程序所在目录".into()))?;
        ensure_dir_writable(exe_dir)?;
    }

    let updates_dir = data_dir.join("updates");
    tokio::fs::create_dir_all(&updates_dir).await?;
    let dest_path = updates_dir.join(&clean_name);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .user_agent(format!("FE-Packing/{}", current_version()))
        .build()
        .map_err(|e| AppError::Deploy(format!("初始化下载客户端失败: {e}")))?;

    let mut download_candidates: Vec<(String, bool)> = Vec::new();
    if !proxy_url.trim().is_empty() {
        download_candidates.push((apply_proxy_url(&trimmed_url, proxy_url), true));
    }
    download_candidates.push((trimmed_url.clone(), false));

    let mut last_err: Option<AppError> = None;
    let mut verified_stats: Option<(u64, Option<u64>)> = None;

    for (idx, (candidate_url, via_proxy)) in download_candidates.iter().enumerate() {
        on_progress(UpdateProgressEvent {
            stage: "downloading".to_string(),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: 0.0,
            message: if idx > 0 {
                format!("代理通道下载或校验异常，正在回退直连 GitHub 重试下载 {clean_name}...")
            } else {
                format!("正在连接下载 {clean_name}...")
            },
        });

        let (downloaded, total_bytes, actual_sha256) = match download_exe_to_path(
            &client,
            candidate_url,
            &dest_path,
            &clean_name,
            *via_proxy,
            &mut on_progress,
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                last_err = Some(err);
                continue;
            }
        };

        on_progress(UpdateProgressEvent {
            stage: "verifying".to_string(),
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.or(Some(downloaded)),
            percent: 100.0,
            message: "正在校对 SHA256SUMS.txt 完整性签名...".to_string(),
        });

        let expected_sha256 =
            match fetch_expected_sha256_for_asset(&client, cs_url, proxy_url, &clean_name).await {
                Ok(h) => h,
                Err(err) => {
                    let _ = std::fs::remove_file(&dest_path);
                    return Err(err);
                }
            };

        if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
            let _ = std::fs::remove_file(&dest_path);
            last_err = Some(AppError::Deploy(format!(
                "更新包 SHA256 校验失败，已终止更新！期望: {expected_sha256}，实际: {actual_sha256}"
            )));
            continue;
        }

        verified_stats = Some((downloaded, total_bytes));
        break;
    }

    let Some((downloaded, total_bytes)) = verified_stats else {
        return Err(last_err.unwrap_or_else(|| AppError::Deploy("下载更新包失败".into())));
    };

    on_progress(UpdateProgressEvent {
        stage: "installing".to_string(),
        downloaded_bytes: downloaded,
        total_bytes: total_bytes.or(Some(downloaded)),
        percent: 100.0,
        message: "校验通过，正在启动安装并重启应用...".to_string(),
    });

    launch_windows_update(&dest_path, &current_exe, is_setup_exe, install_mode)?;
    Ok(clean_name)
}

#[cfg(windows)]
fn spawn_detached_powershell_script(script_path: &Path, script_body: &str) -> AppResult<()> {
    // Prefix UTF-8 BOM so Windows PowerShell 5.1 parses paths containing non-ASCII characters reliably.
    let mut content = String::with_capacity(script_body.len() + 3);
    content.push('\u{FEFF}');
    content.push_str(script_body);
    std::fs::write(script_path, content.as_bytes())?;

    // IMPORTANT: Never combine CREATE_NO_WINDOW with DETACHED_PROCESS when spawning powershell.exe,
    // as those Win32 flags conflict and cause powershell.exe to terminate immediately before executing the script.
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| AppError::Deploy(format!("启动自动更新脚本失败: {e}")))?;
    Ok(())
}

fn launch_windows_update(
    downloaded_exe: &Path,
    current_exe: &Path,
    is_setup_exe: bool,
    install_mode: &str,
) -> AppResult<()> {
    #[cfg(windows)]
    {
        if is_setup_exe {
            if install_mode == "nsis" {
                // NSIS `/P` passive mode skips MUI_PAGE_FINISH (`RunMainBinary`),
                // so a detached helper waits for exit, runs passive `/P /UPDATE`,
                // removes the installer cache, and relaunches the updated binary.
                let updates_dir = downloaded_exe
                    .parent()
                    .ok_or_else(|| AppError::Deploy("无法定位更新缓存目录".into()))?;
                let script_path = updates_dir.join("apply-nsis-update.ps1");
                let log_path = updates_dir.join("last-update.log");
                let pid = std::process::id();
                let target_escaped = current_exe.to_string_lossy().replace('\'', "''");
                let setup_escaped = downloaded_exe.to_string_lossy().replace('\'', "''");
                let log_escaped = log_path.to_string_lossy().replace('\'', "''");
                let script_content = format!(
                    r#"$ErrorActionPreference = 'SilentlyContinue'
$targetPid = {pid}
$targetPath = '{target_escaped}'
$setupPath = '{setup_escaped}'
$logPath = '{log_escaped}'

function Write-UpdateLog([string]$msg) {{
    $ts = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
    Add-Content -Path $logPath -Value "[$ts] $msg" -Encoding UTF8
}}

Set-Content -Path $logPath -Value "=== FE Packing NSIS Auto Update ===" -Encoding UTF8
Write-UpdateLog "Waiting for PID $targetPid to exit..."

for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $targetPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}

Start-Sleep -Milliseconds 300
Write-UpdateLog "Running installer: $setupPath /P /UPDATE"
$proc = Start-Process -FilePath $setupPath -ArgumentList '/P', '/UPDATE' -PassThru -Wait
$exitCode = if ($proc) {{ $proc.ExitCode }} else {{ -1 }}
Write-UpdateLog "Installer exited with code: $exitCode"

Start-Sleep -Milliseconds 500
Remove-Item -Path $setupPath -Force -ErrorAction SilentlyContinue
Write-UpdateLog "Cleaned up installer package; launching: $targetPath"

if (Test-Path $targetPath) {{
    Start-Process -FilePath $targetPath
}} else {{
    Write-UpdateLog "Target exe not found: $targetPath"
}}
"#
                );
                spawn_detached_powershell_script(&script_path, &script_content)?;
                return Ok(());
            }

            Command::new(downloaded_exe)
                .creation_flags(DETACHED_PROCESS)
                .spawn()
                .map_err(|e| AppError::Deploy(format!("启动安装包失败: {e}")))?;
            return Ok(());
        }

        let updates_dir = downloaded_exe
            .parent()
            .ok_or_else(|| AppError::Deploy("无法定位更新缓存目录".into()))?;
        let script_path = updates_dir.join("apply-portable-update.ps1");
        let log_path = updates_dir.join("last-update.log");
        let pid = std::process::id();
        let target_escaped = current_exe.to_string_lossy().replace('\'', "''");
        let source_escaped = downloaded_exe.to_string_lossy().replace('\'', "''");
        let log_escaped = log_path.to_string_lossy().replace('\'', "''");
        let script_content = format!(
            r#"$ErrorActionPreference = 'Stop'
$targetPid = {pid}
$targetPath = '{target_escaped}'
$sourcePath = '{source_escaped}'
$logPath = '{log_escaped}'
$backupPath = "$targetPath.old"

function Write-UpdateLog([string]$msg) {{
    $ts = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
    Add-Content -Path $logPath -Value "[$ts] $msg" -Encoding UTF8 -ErrorAction SilentlyContinue
}}

Set-Content -Path $logPath -Value "=== FE Packing Portable Auto Update ===" -Encoding UTF8 -ErrorAction SilentlyContinue
Write-UpdateLog "Waiting for PID $targetPid to exit..."

for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $targetPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}

Start-Sleep -Milliseconds 250
if (Test-Path $backupPath) {{
    Remove-Item $backupPath -Force -ErrorAction SilentlyContinue
}}
if (Test-Path $targetPath) {{
    Move-Item -Path $targetPath -Destination $backupPath -Force
}}
try {{
    Copy-Item -Path $sourcePath -Destination $targetPath -Force
    Remove-Item $backupPath -Force -ErrorAction SilentlyContinue
    Remove-Item $sourcePath -Force -ErrorAction SilentlyContinue
    Write-UpdateLog "Replaced target exe successfully."
}} catch {{
    Write-UpdateLog "Replace failed: $_"
    if ((Test-Path $backupPath) -and -not (Test-Path $targetPath)) {{
        Move-Item -Path $backupPath -Destination $targetPath -Force -ErrorAction SilentlyContinue
    }}
    throw
}}
Start-Process -FilePath $targetPath
"#,
        );
        spawn_detached_powershell_script(&script_path, &script_content)?;
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        let _ = (downloaded_exe, current_exe, is_setup_exe, install_mode);
        Err(AppError::Deploy("当前仅支持 Windows 平台在线更新".into()))
    }
}

pub fn open_url_in_browser(url: &str) -> AppResult<()> {
    let safe_url = validate_external_http_url(url)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let target: Vec<u16> = safe_url.encode_utf16().chain(std::iter::once(0)).collect();
        // Native ShellExecuteW avoids cmd.exe shell metacharacter injection (&, |, ^, >)
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        } as isize;
        if rc <= 32 {
            return Err(AppError::Deploy(format!("无法打开浏览器（ShellExecute 错误码 {rc}）")));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = safe_url;
        Err(AppError::Deploy("当前仅支持 Windows 平台打开链接".into()))
    }
}

pub fn ensure_exe_dir_backup_cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let backup = PathBuf::from(format!("{}.old", exe.to_string_lossy()));
        if backup.exists() {
            let _ = std::fs::remove_file(backup);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_accurately() {
        assert_eq!(compare_semver("0.1.10", "0.1.2"), Ordering::Greater);
        assert_eq!(compare_semver("v0.2.0", "0.1.9"), Ordering::Greater);
        assert_eq!(compare_semver("v1.0.0", "1.0.0-rc.1"), Ordering::Greater);
        assert_eq!(compare_semver("v0.1.0", "0.1.0"), Ordering::Equal);
        assert_eq!(compare_semver("0.1.0", "0.1.1"), Ordering::Less);
    }

    #[test]
    fn selects_matching_asset_by_install_mode_and_checksum() {
        let assets = vec![
            GitHubReleaseAsset {
                name: "FE-Packing-v0.2.0-x64-portable.exe".into(),
                size: 20_000_000,
                download_url: "https://example.com/portable.exe".into(),
            },
            GitHubReleaseAsset {
                name: "FE-Packing-v0.2.0-x64-setup.exe".into(),
                size: 6_200_000,
                download_url: "https://example.com/setup.exe".into(),
            },
            GitHubReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                size: 256,
                download_url: "https://example.com/SHA256SUMS.txt".into(),
            },
        ];

        assert_eq!(
            select_recommended_asset(&assets, "portable").unwrap().name,
            "FE-Packing-v0.2.0-x64-portable.exe"
        );
        assert_eq!(
            select_recommended_asset(&assets, "nsis").unwrap().name,
            "FE-Packing-v0.2.0-x64-setup.exe"
        );
        assert_eq!(
            select_checksum_asset(&assets).unwrap().name,
            "SHA256SUMS.txt"
        );
    }

    #[test]
    fn parses_sha256sums_lines_and_normalizes_proxy_url() {
        let sums = "\
# release checksums
a3f1b2c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f80  FE-Packing-v0.2.0-x64-portable.exe
b4e2c3d4e5f6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f81 *./FE-Packing-v0.2.0-x64-setup.exe
";
        assert_eq!(
            parse_sha256_for_file(sums, "FE-Packing-v0.2.0-x64-portable.exe").as_deref(),
            Some("a3f1b2c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f80")
        );
        assert_eq!(
            parse_sha256_for_file(sums, "fe-packing-v0.2.0-x64-setup.exe").as_deref(),
            Some("b4e2c3d4e5f6a708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f81")
        );
        assert_eq!(
            apply_proxy_url("https://github.com/a/b/releases/download/v1/x.exe", "https://gh-proxy.com/"),
            "https://gh-proxy.com/https://github.com/a/b/releases/download/v1/x.exe"
        );
        assert_eq!(
            apply_proxy_url("https://github.com/a/b/releases/download/v1/x.exe", ""),
            "https://github.com/a/b/releases/download/v1/x.exe"
        );
    }

    #[cfg(windows)]
    #[test]
    fn spawns_detached_powershell_script_with_utf8_bom_and_chinese_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let nested = tmp.path().join("测试目录");
        std::fs::create_dir_all(&nested).unwrap();
        let script = nested.join("update-check.ps1");
        let output = nested.join("result.txt");
        let output_escaped = output.to_string_lossy().replace('\'', "''");
        let body = format!("Set-Content -Path '{output_escaped}' -Value 'OK' -Encoding UTF8\n");

        spawn_detached_powershell_script(&script, &body).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            if output.exists() {
                let raw = std::fs::read_to_string(&output).unwrap_or_default();
                let cleaned = raw.trim().trim_start_matches('\u{FEFF}');
                if cleaned == "OK" {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!(
            "detached powershell script failed to produce output at {}",
            output.display()
        );
    }

    #[test]
    fn parses_releases_manifest_array_and_wrapped_object() {
        let arr_json = r####"[{
            "tag_name": "v1.0.7",
            "name": "FE Packing v1.0.7",
            "body": "### 更新\n- 绕开 403 限流",
            "html_url": "https://github.com/caprimoon/fe-packing/releases/tag/v1.0.7",
            "published_at": "2026-12-14T03:00:00Z",
            "assets": [{
                "name": "FE-Packing-v1.0.7-x64-setup.exe",
                "size": 7000000,
                "browser_download_url": "https://github.com/caprimoon/fe-packing/releases/download/v1.0.7/FE-Packing-v1.0.7-x64-setup.exe"
            }]
        }]"####;
        let parsed = parse_releases_manifest_json(arr_json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].tag_name, "v1.0.7");

        let wrapped = format!(r#"{{"releases": {arr_json}}}"#);
        let parsed_wrapped = parse_releases_manifest_json(&wrapped).unwrap();
        assert_eq!(parsed_wrapped.len(), 1);
        assert_eq!(parsed_wrapped[0].assets.len(), 1);

        let single_json = r####"{
            "tag_name": "v1.0.14",
            "name": "FE Packing v1.0.14",
            "body": "Single object manifest",
            "html_url": "https://github.com/caprimoon/fe-packing/releases/tag/v1.0.14",
            "published_at": "2026-12-18T03:00:00Z",
            "assets": []
        }"####;
        let parsed_single = parse_releases_manifest_json(single_json).unwrap();
        assert_eq!(parsed_single.len(), 1);
        assert_eq!(parsed_single[0].tag_name, "v1.0.14");
    }

    #[test]
    fn parses_github_releases_atom_feed_and_builds_assets() {
        let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <title>FE Packing v1.0.7</title>
    <updated>2026-12-14T03:30:00Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/caprimoon/fe-packing/releases/tag/v1.0.7"/>
    <content type="html">&lt;h3&gt;更新说明&lt;/h3&gt;&lt;ul&gt;&lt;li&gt;修复 &lt;strong&gt;403&lt;/strong&gt; 限流&lt;/li&gt;&lt;/ul&gt;</content>
  </entry>
</feed>"#;
        let parsed = parse_releases_atom_feed(atom, "caprimoon/fe-packing");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].tag_name, "v1.0.7");
        assert!(parsed[0].body.as_deref().unwrap().contains("**403**"));
        assert_eq!(parsed[0].assets.len(), 3);
        assert!(parsed[0]
            .assets
            .iter()
            .any(|a| a.name == "FE-Packing-v1.0.7-x64-setup.exe"));
    }
}
