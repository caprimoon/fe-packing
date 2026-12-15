use crate::builder::LogSink;
use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::locks::TaskLocks;
use crate::models::{
    ArtifactFileEntry, ArtifactManifest, ConnectionTestResult, NginxRootCandidate, ReleaseMetadata,
    RemoteDiffResult, RemoteDirState, RemoteInspectResult, ServerProfileSecret, TaskRecord,
};
use crate::storage::prune_task_logs;
use crate::validators::{shell_quote_posix, validate_remote_dir, RemotePaths};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
use chrono::{TimeZone, Utc};
use flate2::read::GzDecoder;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use ssh2::Session;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub struct ExecOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait RemoteTransport: Send + Sync {
    fn check_parent_writable(&self, parent: &str) -> AppResult<bool>;
    fn inspect_dir(&self, dir: &str) -> AppResult<RemoteDirState>;
    fn remove_dir(&self, dir: &str) -> AppResult<()>;
    fn ensure_dir(&self, dir: &str) -> AppResult<()>;
    fn rename_dir(&self, from: &str, to: &str) -> AppResult<()>;
    fn write_text_file(&self, remote_file: &str, content: &str) -> AppResult<()>;
    fn upload_and_extract_bundle(
        &self,
        local_archive: &Path,
        local_manifest: &ArtifactManifest,
        staging_dir: &str,
        sink: &dyn LogSink,
    ) -> AppResult<()>;
    fn verify_staging_dir(
        &self,
        staging_dir: &str,
        expected_index_sha256: &str,
        expected_file_count: usize,
    ) -> AppResult<()>;
}

pub struct SshTransport {
    session: Session,
}

impl SshTransport {
    pub fn connect(
        server: &ServerProfileSecret,
        allow_untrusted_fingerprint: bool,
    ) -> AppResult<(Self, String, String)> {
        let addr_str = format!("{}:{}", server.profile.host, server.profile.port);
        let mut addrs = addr_str
            .to_socket_addrs()
            .map_err(|e| AppError::Deploy(format!("无法解析服务器地址 `{addr_str}`: {e}")))?;
        let sock_addr = addrs
            .next()
            .ok_or_else(|| AppError::Deploy(format!("无法解析服务器地址 `{addr_str}`")))?;

        let tcp = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(12))
            .map_err(|e| AppError::Deploy(format!("TCP 连接 `{addr_str}` 失败: {e}")))?;
        tcp.set_read_timeout(Some(Duration::from_secs(30))).ok();
        tcp.set_write_timeout(Some(Duration::from_secs(30))).ok();

        let mut sess = Session::new()
            .map_err(|e| AppError::Deploy(format!("初始化 SSH Session 失败: {e}")))?;
        sess.set_tcp_stream(tcp);
        sess.set_timeout(30_000);
        sess.handshake()
            .map_err(|e| AppError::Deploy(format!("SSH 握手失败: {e}")))?;

        let (key_bytes, key_type) = sess
            .host_key()
            .ok_or_else(|| AppError::Deploy("远端未返回 SSH Host Key".into()))?;
        let key_type_str = format!("{key_type:?}");
        let fp = format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(key_bytes)));

        if let Some(ref expected_fp) = server.profile.host_fingerprint {
            if expected_fp != &fp {
                return Err(AppError::Deploy(format!(
                    "SSH 主机指纹不匹配！已保存: {expected_fp}，当前服务器返回: {fp}。请核实是否存在中间人攻击或服务器重装。"
                )));
            }
        } else if !allow_untrusted_fingerprint {
            return Err(AppError::Deploy(format!(
                "HOST_FINGERPRINT_UNVERIFIED|{key_type_str}|{fp}"
            )));
        }

        let user = &server.profile.username;
        match server.profile.auth_type.as_str() {
            "private_key" => {
                let key_path = server
                    .profile
                    .private_key_path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| AppError::Deploy("未配置 SSH 私钥文件路径".into()))?;
                sess.userauth_pubkey_file(
                    user,
                    None,
                    Path::new(key_path),
                    server.secret_plaintext.as_deref(),
                )
                .map_err(|e| AppError::Deploy(format!("SSH 私钥认证失败: {e}")))?;
            }
            "agent" => {
                sess.userauth_agent(user)
                    .map_err(|e| AppError::Deploy(format!("SSH Agent 认证失败: {e}")))?;
            }
            _ => {
                let pass = server
                    .secret_plaintext
                    .as_deref()
                    .ok_or_else(|| AppError::Deploy("未保存 SSH 登录密码".into()))?;
                sess.userauth_password(user, pass)
                    .map_err(|e| AppError::Deploy(format!("SSH 账号密码认证失败: {e}")))?;
            }
        }

        if !sess.authenticated() {
            return Err(AppError::Deploy("SSH 认证未通过".into()));
        }

        Ok((Self { session: sess }, key_type_str, fp))
    }

    fn exec(&self, cmd: &str) -> AppResult<ExecOutput> {
        let mut ch = self
            .session
            .channel_session()
            .map_err(|e| AppError::Deploy(format!("创建 SSH Channel 失败: {e}")))?;
        ch.exec(cmd)
            .map_err(|e| AppError::Deploy(format!("执行远端命令失败: {e}")))?;

        let mut stdout = String::new();
        let mut stderr = String::new();
        ch.read_to_string(&mut stdout)
            .map_err(|e| AppError::Deploy(format!("读取远端 stdout 失败: {e}")))?;
        ch.stderr()
            .read_to_string(&mut stderr)
            .map_err(|e| AppError::Deploy(format!("读取远端 stderr 失败: {e}")))?;
        ch.wait_close()
            .map_err(|e| AppError::Deploy(format!("关闭 SSH Channel 失败: {e}")))?;
        let code = ch
            .exit_status()
            .map_err(|e| AppError::Deploy(format!("获取远端退出码失败: {e}")))?;
        Ok(ExecOutput {
            code,
            stdout,
            stderr,
        })
    }

    fn upload_file_sftp(&self, local_path: &Path, remote_path: &str) -> AppResult<()> {
        let sftp = self
            .session
            .sftp()
            .map_err(|e| AppError::Deploy(format!("开启 SFTP 通道失败: {e}")))?;
        let mut src = std::fs::File::open(local_path)?;
        let mut dst = sftp
            .create(Path::new(remote_path))
            .map_err(|e| AppError::Deploy(format!("SFTP 创建远端文件 `{remote_path}` 失败: {e}")))?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])
                .map_err(|e| AppError::Deploy(format!("SFTP 写入失败: {e}")))?;
        }
        dst.flush()
            .map_err(|e| AppError::Deploy(format!("SFTP flush 失败: {e}")))?;
        Ok(())
    }
}

impl RemoteTransport for SshTransport {
    fn check_parent_writable(&self, parent: &str) -> AppResult<bool> {
        let q = shell_quote_posix(parent);
        let out = self.exec(&format!("test -d {q} && test -w {q} && echo OK || echo NO"))?;
        Ok(out.stdout.trim() == "OK")
    }

    fn inspect_dir(&self, dir: &str) -> AppResult<RemoteDirState> {
        let q_dir = shell_quote_posix(dir);
        let q_idx = shell_quote_posix(&format!("{dir}/index.html"));
        let q_meta = shell_quote_posix(&format!("{dir}/.fe-packing-release.json"));
        let q_ver = shell_quote_posix(&format!("{dir}/version.json"));
        let cmd = format!(
            "if [ -d {q_dir} ]; then echo EXISTS=1; else echo EXISTS=0; fi; \
             if [ -f {q_idx} ]; then echo IDX=1; \
               if command -v sha256sum >/dev/null 2>&1; then echo IDX_SHA=$(sha256sum {q_idx} | awk '{{print $1}}'); \
               elif command -v shasum >/dev/null 2>&1; then echo IDX_SHA=$(shasum -a 256 {q_idx} | awk '{{print $1}}'); fi; \
               if command -v stat >/dev/null 2>&1; then echo IDX_MTIME=$(stat -c '%Y' {q_idx} 2>/dev/null || echo ''); fi; \
               echo IDX_HEAD_BEGIN; head -c 4096 {q_idx} 2>/dev/null; echo ''; echo IDX_HEAD_END; \
             else echo IDX=0; fi; \
             if [ -d {q_dir} ]; then echo FILE_COUNT=$(find {q_dir} -type f ! -name '.fe-packing-release.json' ! -name '.fe-packing-payload.tar.gz' 2>/dev/null | wc -l); fi; \
             if [ -f {q_meta} ]; then echo META_BEGIN; cat {q_meta}; echo ''; echo META_END; fi; \
             if [ -f {q_ver} ]; then echo VER_JSON_BEGIN; head -c 4096 {q_ver} 2>/dev/null; echo ''; echo VER_JSON_END; fi"
        );
        let out = self.exec(&cmd)?;
        let exists = out.stdout.contains("EXISTS=1");
        let has_index_html = out.stdout.contains("IDX=1");
        let release = extract_between(&out.stdout, "META_BEGIN\n", "\nMETA_END")
            .and_then(|json_str| serde_json::from_str::<ReleaseMetadata>(json_str.trim()).ok());
        let index_html_sha256 = extract_kv_line(&out.stdout, "IDX_SHA=")
            .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()));
        let index_html_mtime = extract_kv_line(&out.stdout, "IDX_MTIME=")
            .and_then(|s| s.parse::<i64>().ok())
            .and_then(|secs| Utc.timestamp_opt(secs, 0).single())
            .map(|dt| dt.to_rfc3339());
        let file_count = extract_kv_line(&out.stdout, "FILE_COUNT=")
            .and_then(|s| s.trim().parse::<usize>().ok());
        let idx_head = extract_between(&out.stdout, "IDX_HEAD_BEGIN\n", "\nIDX_HEAD_END")
            .unwrap_or_default();
        let ver_json = extract_between(&out.stdout, "VER_JSON_BEGIN\n", "\nVER_JSON_END");
        let (detected_commit_sha, detected_branch) =
            parse_embedded_version_info(&idx_head, ver_json.as_deref());

        let metadata_tampered = compute_metadata_tampered(
            release.as_ref(),
            index_html_sha256.as_deref(),
            file_count,
            detected_commit_sha.as_deref(),
        );

        Ok(RemoteDirState {
            exists,
            has_index_html,
            release,
            index_html_sha256,
            index_html_mtime,
            file_count,
            detected_commit_sha,
            detected_branch,
            metadata_tampered,
            matched_artifact_id: None,
            matched_commit_short_sha: None,
            matched_branch: None,
        })
    }

    fn remove_dir(&self, dir: &str) -> AppResult<()> {
        let q = shell_quote_posix(dir);
        let out = self.exec(&format!("rm -rf {q}"))?;
        if out.code != 0 {
            return Err(AppError::Deploy(format!(
                "删除远端目录 `{dir}` 失败: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn ensure_dir(&self, dir: &str) -> AppResult<()> {
        let q = shell_quote_posix(dir);
        let out = self.exec(&format!("mkdir -p {q}"))?;
        if out.code != 0 {
            return Err(AppError::Deploy(format!(
                "创建远端目录 `{dir}` 失败: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn rename_dir(&self, from: &str, to: &str) -> AppResult<()> {
        let q_from = shell_quote_posix(from);
        let q_to = shell_quote_posix(to);
        let out = self.exec(&format!("mv {q_from} {q_to}"))?;
        if out.code != 0 {
            return Err(AppError::Deploy(format!(
                "远端目录重命名 `{from}` -> `{to}` 失败: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn write_text_file(&self, remote_file: &str, content: &str) -> AppResult<()> {
        let sftp = self
            .session
            .sftp()
            .map_err(|e| AppError::Deploy(format!("开启 SFTP 失败: {e}")))?;
        let mut dst = sftp
            .create(Path::new(remote_file))
            .map_err(|e| AppError::Deploy(format!("SFTP 写入 `{remote_file}` 失败: {e}")))?;
        dst.write_all(content.as_bytes())
            .map_err(|e| AppError::Deploy(format!("SFTP 写入失败: {e}")))?;
        Ok(())
    }

    fn upload_and_extract_bundle(
        &self,
        local_archive: &Path,
        _local_manifest: &ArtifactManifest,
        staging_dir: &str,
        sink: &dyn LogSink,
    ) -> AppResult<()> {
        let remote_tar = format!("{staging_dir}/.fe-packing-payload.tar.gz");
        sink.log(
            "system",
            &format!("正在通过 SFTP 上传产物压缩包到 `{remote_tar}`..."),
        );
        self.upload_file_sftp(local_archive, &remote_tar)?;

        let q_stage = shell_quote_posix(staging_dir);
        let q_tar = shell_quote_posix(&remote_tar);
        sink.log("system", "正在远端解压产物并清理临时压缩包...");
        let out = self.exec(&format!("tar -xzf {q_tar} -C {q_stage} && rm -f {q_tar}"))?;
        if out.code != 0 {
            return Err(AppError::Deploy(format!(
                "远端解压失败: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    fn verify_staging_dir(
        &self,
        staging_dir: &str,
        expected_index_sha256: &str,
        expected_file_count: usize,
    ) -> AppResult<()> {
        let q_stage = shell_quote_posix(staging_dir);
        let q_idx = shell_quote_posix(&format!("{staging_dir}/index.html"));
        let cmd = format!(
            "test -f {q_idx} || exit 2; \
             if command -v sha256sum >/dev/null 2>&1; then sha256sum {q_idx} | awk '{{print $1}}'; \
             elif command -v shasum >/dev/null 2>&1; then shasum -a 256 {q_idx} | awk '{{print $1}}'; \
             else echo NO_SHA_TOOL; fi; \
             find {q_stage} -type f ! -name '.fe-packing-release.json' ! -name '.fe-packing-payload.tar.gz' | wc -l"
        );
        let out = self.exec(&cmd)?;
        if out.code == 2 {
            return Err(AppError::Deploy(
                "远端 staging 目录校验失败: 缺少 index.html".into(),
            ));
        }
        if out.code != 0 {
            return Err(AppError::Deploy(format!(
                "远端 staging 校验命令异常: {}",
                out.stderr.trim()
            )));
        }

        let lines: Vec<&str> = out.stdout.lines().map(str::trim).collect();
        if lines.len() >= 2 {
            let remote_sha = lines[0];
            if remote_sha != "NO_SHA_TOOL"
                && !expected_index_sha256.is_empty()
                && remote_sha != expected_index_sha256
            {
                return Err(AppError::Deploy(format!(
                    "远端 index.html SHA-256 不一致: expected={expected_index_sha256}, actual={remote_sha}"
                )));
            }
            if let Ok(remote_count) = lines[1].parse::<usize>() {
                if remote_count != expected_file_count {
                    return Err(AppError::Deploy(format!(
                        "远端解压文件数与 manifest 不一致: expected={expected_file_count}, actual={remote_count}"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn extract_between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let s = haystack.find(start)? + start.len();
    let e = haystack[s..].find(end)? + s;
    Some(&haystack[s..e])
}

pub fn test_ssh_connection(server: &ServerProfileSecret) -> ConnectionTestResult {
    match SshTransport::connect(server, true) {
        Ok((transport, key_type, fp)) => {
            let uname = transport
                .exec("uname -a")
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            let requires_trust = server.profile.host_fingerprint.as_deref() != Some(fp.as_str());
            ConnectionTestResult {
                ok: true,
                message: if uname.is_empty() {
                    "SSH 认证成功".to_string()
                } else {
                    format!("SSH 认证成功 ({uname})")
                },
                host_fingerprint: Some(fp),
                key_type: Some(key_type),
                requires_fingerprint_trust: requires_trust,
            }
        }
        Err(err) => ConnectionTestResult {
            ok: false,
            message: err.to_string(),
            host_fingerprint: None,
            key_type: None,
            requires_fingerprint_trust: false,
        },
    }
}

pub fn inspect_remote_with_transport(
    transport: &dyn RemoteTransport,
    environment_id: &str,
    paths: &RemotePaths,
    health_check_url: Option<&str>,
) -> RemoteInspectResult {
    let checked_at = Utc::now().to_rfc3339();
    let parent_writable = transport.check_parent_writable(&paths.parent).unwrap_or(false);
    let current = match transport.inspect_dir(&paths.current) {
        Ok(s) => s,
        Err(e) => {
            return RemoteInspectResult {
                environment_id: environment_id.to_string(),
                checked_at,
                reachable: false,
                error: Some(e.to_string()),
                parent_writable: false,
                current: empty_dir_state(),
                staging: empty_dir_state(),
                previous: empty_dir_state(),
                health_http_ok: None,
                health_http_status: None,
            }
        }
    };
    let staging = transport
        .inspect_dir(&paths.staging)
        .unwrap_or_else(|_| empty_dir_state());
    let previous = transport
        .inspect_dir(&paths.previous)
        .unwrap_or_else(|_| empty_dir_state());

    let (health_http_ok, health_http_status) = check_http_health(health_check_url);

    RemoteInspectResult {
        environment_id: environment_id.to_string(),
        checked_at,
        reachable: true,
        error: None,
        parent_writable,
        current,
        staging,
        previous,
        health_http_ok,
        health_http_status,
    }
}

pub fn inspect_remote_environment(db: &Database, environment_id: &str) -> AppResult<RemoteInspectResult> {
    let env = db.get_environment(environment_id)?;
    let remote_dir = env
        .remote_dir
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未配置远端部署目录".into()))?;
    let paths = validate_remote_dir(remote_dir)?;
    let server_id = env
        .server_id
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未绑定目标服务器".into()))?;
    let server = db.get_server_with_secret(server_id)?;

    let (transport, _, _) = SshTransport::connect(&server, false)?;
    let mut status = inspect_remote_with_transport(
        &transport,
        &env.id,
        &paths,
        env.health_check_url.as_deref(),
    );

    if status.current.exists
        && (status.current.release.is_none() || status.current.metadata_tampered)
    {
        if let Some(ref live_sha) = status.current.index_html_sha256 {
            if let Ok(artifacts) = db.list_artifacts(&env.project_id, Some(&env.id)) {
                for art in artifacts.into_iter().take(50) {
                    if let Ok(raw) = std::fs::read_to_string(&art.manifest_path) {
                        if let Ok(manifest) = serde_json::from_str::<ArtifactManifest>(&raw) {
                            let matched_idx = manifest
                                .files
                                .iter()
                                .find(|f| f.rel_path == "index.html")
                                .is_some_and(|f| f.sha256.eq_ignore_ascii_case(live_sha));
                            if matched_idx {
                                status.current.matched_artifact_id = Some(art.id);
                                status.current.matched_commit_short_sha = Some(art.commit_short_sha);
                                status.current.matched_branch = Some(art.branch);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    db.update_environment_remote_status(&env.id, &status)?;
    Ok(status)
}

pub fn diff_artifact_with_remote(
    db: &Database,
    environment_id: &str,
    artifact_id: &str,
) -> AppResult<RemoteDiffResult> {
    let env = db.get_environment(environment_id)?;
    let remote_dir = env
        .remote_dir
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未配置远端部署目录".into()))?;
    let paths = validate_remote_dir(remote_dir)?;
    let server_id = env
        .server_id
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未绑定目标服务器".into()))?;
    let server = db.get_server_with_secret(server_id)?;
    let artifact = db.get_artifact(artifact_id)?;
    if artifact.project_id != env.project_id {
        return Err(AppError::Validation("构建产物不属于当前项目".into()));
    }
    let raw_manifest = std::fs::read_to_string(&artifact.manifest_path)?;
    let manifest: ArtifactManifest = serde_json::from_str(&raw_manifest)?;

    let (transport, _, _) = SshTransport::connect(&server, false)?;
    let q_dir = shell_quote_posix(&paths.current);
    let cmd = format!(
        "if [ ! -d {q_dir} ]; then echo DIR_MISSING=1; \
         else cd {q_dir} && (find . -type f ! -name '.fe-packing-release.json' ! -name '.fe-packing-payload.tar.gz' -exec sha256sum {{}} + 2>/dev/null || find . -type f ! -name '.fe-packing-release.json' ! -name '.fe-packing-payload.tar.gz' -exec shasum -a 256 {{}} + 2>/dev/null); fi"
    );
    let out = transport.exec(&cmd)?;
    let remote_map = if out.stdout.contains("DIR_MISSING=1") {
        HashMap::new()
    } else {
        parse_remote_sha256_listing(&out.stdout)
    };
    Ok(compute_manifest_remote_diff(&manifest.files, &remote_map))
}

pub fn run_deploy_task(
    db: &Database,
    locks: &TaskLocks,
    logs_dir: &Path,
    environment_id: &str,
    artifact_id: &str,
    operator: &str,
    sink_factory: impl FnOnce(&str, &Path) -> AppResult<Arc<dyn LogSink>>,
) -> AppResult<TaskRecord> {
    let env = db.get_environment(environment_id)?;
    let project = db.get_project(&env.project_id)?;
    let _guard = locks.acquire(&project.id, &env.id)?;

    let remote_dir = env
        .remote_dir
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未配置远端部署目录".into()))?;
    let paths = validate_remote_dir(remote_dir)?;
    let server_id = env
        .server_id
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未绑定目标服务器".into()))?;
    let server = db.get_server_with_secret(server_id)?;
    let artifact = db.get_artifact(artifact_id)?;
    if artifact.project_id != project.id {
        return Err(AppError::Validation("构建产物不属于当前项目".into()));
    }

    let task_id = Uuid::new_v4().to_string();
    let log_path = logs_dir.join(format!("{task_id}.log"));
    let cmd_summary = format!(
        "deploy {}@{} -> {}:{}",
        artifact.commit_short_sha, artifact.branch, server.profile.host, paths.current
    );

    let task = TaskRecord {
        id: task_id.clone(),
        project_id: project.id.clone(),
        environment_id: env.id.clone(),
        task_type: "deploy".to_string(),
        status: "running".to_string(),
        branch: Some(artifact.branch.clone()),
        commit_sha: Some(artifact.commit_sha.clone()),
        artifact_id: Some(artifact.id.clone()),
        operator: operator.to_string(),
        command_summary: cmd_summary,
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

    let res = (|| -> AppResult<(Option<String>, Option<String>)> {
        sink.log(
            "system",
            &format!(
                "正在连接目标服务器 {} ({}@{}:{})...",
                server.profile.name, server.profile.username, server.profile.host, server.profile.port
            ),
        );
        let (transport, _, _) = SshTransport::connect(&server, false)?;
        let manifest_str = std::fs::read_to_string(&artifact.manifest_path)?;
        let manifest: ArtifactManifest = serde_json::from_str(&manifest_str)?;

        let index_html_sha256 = manifest
            .files
            .iter()
            .find(|f| f.rel_path == "index.html")
            .map(|f| f.sha256.clone());

        let release = ReleaseMetadata {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            environment_id: env.id.clone(),
            environment_name: env.display_name.clone(),
            branch: artifact.branch.clone(),
            commit_sha: artifact.commit_sha.clone(),
            commit_short_sha: artifact.commit_short_sha.clone(),
            script_name: artifact.script_name.clone(),
            artifact_id: artifact.id.clone(),
            archive_sha256: artifact.archive_sha256.clone(),
            deployed_at: Utc::now().to_rfc3339(),
            operator: operator.to_string(),
            index_html_sha256,
            file_count: Some(manifest.file_count),
        };

        let outcome = execute_deploy_transaction(
            &transport,
            &paths,
            Path::new(&artifact.archive_path),
            &manifest,
            &release,
            env.health_check_url.as_deref(),
            sink.as_ref(),
        );

        // Always inspect remote state afterwards so cached status reflects reality
        let after_state = inspect_remote_with_transport(
            &transport,
            &env.id,
            &paths,
            env.health_check_url.as_deref(),
        );
        let _ = db.update_environment_remote_status(&env.id, &after_state);
        outcome
    })();

    let elapsed = started.elapsed().as_millis() as i64;
    match res {
        Ok((before_sha, after_sha)) => {
            db.finish_task(
                &task_id,
                "success",
                Some(0),
                Some(artifact_id),
                before_sha.as_deref(),
                after_sha.as_deref(),
                None,
                elapsed,
            )?;
            sink.finish("success", Some(0));
            if let Ok(settings) = db.get_app_settings() {
                let _ = prune_task_logs(db, logs_dir, settings.task_log_retention_count);
            }
            Ok(db
                .list_tasks(Some(&project.id), Some(&env.id))?
                .into_iter()
                .find(|t| t.id == task_id)
                .unwrap_or(task))
        }
        Err(err) => {
            let msg = err.to_string();
            sink.log("stderr", &format!("部署失败: {msg}"));
            db.finish_task(
                &task_id,
                "failed",
                Some(1),
                Some(artifact_id),
                None,
                None,
                Some(&msg),
                elapsed,
            )?;
            sink.finish("failed", Some(1));
            if let Ok(settings) = db.get_app_settings() {
                let _ = prune_task_logs(db, logs_dir, settings.task_log_retention_count);
            }
            Err(err)
        }
    }
}

pub fn execute_deploy_transaction(
    transport: &dyn RemoteTransport,
    paths: &RemotePaths,
    local_archive: &Path,
    manifest: &ArtifactManifest,
    release: &ReleaseMetadata,
    health_check_url: Option<&str>,
    sink: &dyn LogSink,
) -> AppResult<(Option<String>, Option<String>)> {
    if !transport.check_parent_writable(&paths.parent)? {
        return Err(AppError::Deploy(format!(
            "远端父目录 `{}` 不存在或当前 SSH 用户无写权限",
            paths.parent
        )));
    }

    let current_before = transport.inspect_dir(&paths.current)?;
    let prev_before = transport.inspect_dir(&paths.previous)?;
    let before_sha = current_before
        .release
        .as_ref()
        .map(|r| r.commit_short_sha.clone());

    sink.log(
        "system",
        &format!(
            "步骤 1/6: 准备 staging 目录 `{}`（不触碰当前正式目录）",
            paths.staging
        ),
    );
    transport.remove_dir(&paths.staging)?;
    transport.ensure_dir(&paths.staging)?;

    sink.log("system", "步骤 2/6: 上传并解压产物包到 staging...");
    transport.upload_and_extract_bundle(local_archive, manifest, &paths.staging, sink)?;

    let release_json = serde_json::to_string_pretty(release)?;
    transport.write_text_file(
        &format!("{}/.fe-packing-release.json", paths.staging),
        &release_json,
    )?;

    sink.log("system", "步骤 3/6: 校验远端 staging 文件清单与 index.html 哈希...");
    let expected_idx_sha = manifest
        .files
        .iter()
        .find(|f| f.rel_path == "index.html")
        .map(|f| f.sha256.as_str())
        .unwrap_or("");
    transport.verify_staging_dir(&paths.staging, expected_idx_sha, manifest.file_count)?;

    sink.log("system", "步骤 4/6: 轮换目录（保留上一版本为 -bak）...");
    // Safety (S4): Only delete old -bak when current exists to replace it.
    // If current is missing (e.g. a prior deploy crashed mid-rotation), keep -bak intact as the sole fallback copy.
    if prev_before.exists && current_before.exists {
        sink.log(
            "system",
            &format!("清理旧的回滚版本 `{}`...", paths.previous),
        );
        transport.remove_dir(&paths.previous)?;
    } else if prev_before.exists && !current_before.exists {
        sink.log(
            "system",
            &format!(
                "检测到当前正式目录不存在，保留现有回滚目录 `{}` 不做删除",
                paths.previous
            ),
        );
    }

    let mut moved_current_to_prev = false;
    if current_before.exists {
        sink.log(
            "system",
            &format!("将当前版本 `{}` 移至 `{}`...", paths.current, paths.previous),
        );
        transport.rename_dir(&paths.current, &paths.previous)?;
        moved_current_to_prev = true;
    }

    sink.log(
        "system",
        &format!("将新版本 `{}` 切换为 `{}`...", paths.staging, paths.current),
    );
    if let Err(e) = transport.rename_dir(&paths.staging, &paths.current) {
        if moved_current_to_prev {
            sink.log("stderr", "切换失败，正在将 -bak 恢复回正式目录...");
            match transport.rename_dir(&paths.previous, &paths.current) {
                Ok(()) => sink.log("system", "已成功将 -bak 恢复回正式目录"),
                Err(restore_err) => {
                    sink.log(
                        "stderr",
                        &format!(
                            "【严重告警】自动恢复旧版失败，正式目录 `{}` 可能处于缺失状态，请立即登录服务器人工介入！恢复错误: {restore_err}",
                            paths.current
                        ),
                    );
                    return Err(AppError::Deploy(format!(
                        "切换新版本失败 ({e})，且自动恢复旧版也失败 ({restore_err})，请立即登录服务器检查正式目录 `{}`！",
                        paths.current
                    )));
                }
            }
        }
        return Err(e);
    }

    sink.log("system", "步骤 5/6: 执行部署后健康检查...");
    let post_current = transport.inspect_dir(&paths.current)?;
    let http_result = check_http_health(health_check_url);
    let health_ok = post_current.exists && post_current.has_index_html && http_result.0.unwrap_or(true);

    if !health_ok {
        let reason = if !post_current.exists || !post_current.has_index_html {
            "远端目录缺少 index.html".to_string()
        } else {
            format!(
                "HTTP 健康检查返回异常状态码: {:?}",
                http_result.1
            )
        };
        sink.log("stderr", &format!("健康检查未通过 ({reason})，正在自动恢复 -bak..."));
        if moved_current_to_prev {
            let failed_dir = format!(
                "{}-failed-{}",
                paths.current,
                Utc::now().format("%Y%m%d%H%M%S")
            );
            let move_bad = transport.rename_dir(&paths.current, &failed_dir);
            let restore_old = if move_bad.is_ok() {
                transport.rename_dir(&paths.previous, &paths.current)
            } else {
                Err(AppError::Deploy("未能移走异常的新版目录".into()))
            };
            match (move_bad, restore_old) {
                (Ok(()), Ok(())) => {
                    sink.log(
                        "system",
                        &format!("已成功恢复旧版，失败版本保留于 `{failed_dir}`"),
                    );
                }
                (bad_res, restore_res) => {
                    let detail = format!(
                        "移走失败目录={:?}, 恢复旧版={:?}",
                        bad_res.err().map(|e| e.to_string()),
                        restore_res.err().map(|e| e.to_string())
                    );
                    sink.log(
                        "stderr",
                        &format!(
                            "【严重告警】健康检查失败后的自动恢复未成功，正式目录 `{}` 可能缺失或停留在异常版本，请立即登录服务器人工检查！（{detail}）",
                            paths.current
                        ),
                    );
                    return Err(AppError::Deploy(format!(
                        "部署后健康检查失败 ({reason})，且自动恢复旧版失败，请立即登录服务器检查 `{}`！（{detail}）",
                        paths.current
                    )));
                }
            }
        }
        return Err(AppError::Deploy(format!("部署后健康检查失败: {reason}")));
    }

    sink.log(
        "success",
        &format!(
            "✓ 步骤 6/6: 部署成功！当前版本 {}（保留 -bak 支持一键回滚）",
            release.commit_short_sha
        ),
    );
    Ok((before_sha, Some(release.commit_short_sha.clone())))
}

pub fn run_rollback_task(
    db: &Database,
    locks: &TaskLocks,
    logs_dir: &Path,
    environment_id: &str,
    operator: &str,
    sink_factory: impl FnOnce(&str, &Path) -> AppResult<Arc<dyn LogSink>>,
) -> AppResult<TaskRecord> {
    let env = db.get_environment(environment_id)?;
    let project = db.get_project(&env.project_id)?;
    let _guard = locks.acquire(&project.id, &env.id)?;

    let remote_dir = env
        .remote_dir
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未配置远端部署目录".into()))?;
    let paths = validate_remote_dir(remote_dir)?;
    let server_id = env
        .server_id
        .as_deref()
        .ok_or_else(|| AppError::Validation("该环境尚未绑定目标服务器".into()))?;
    let server = db.get_server_with_secret(server_id)?;

    let task_id = Uuid::new_v4().to_string();
    let log_path = logs_dir.join(format!("{task_id}.log"));
    let cmd_summary = format!("rollback {}:{} <- -bak", server.profile.host, paths.current);

    let task = TaskRecord {
        id: task_id.clone(),
        project_id: project.id.clone(),
        environment_id: env.id.clone(),
        task_type: "rollback".to_string(),
        status: "running".to_string(),
        branch: None,
        commit_sha: None,
        artifact_id: None,
        operator: operator.to_string(),
        command_summary: cmd_summary,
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

    let res = (|| -> AppResult<(Option<String>, Option<String>)> {
        sink.log(
            "system",
            &format!(
                "正在连接服务器 {} 执行回滚...",
                server.profile.name
            ),
        );
        let (transport, _, _) = SshTransport::connect(&server, false)?;
        let outcome = execute_rollback_transaction(
            &transport,
            &paths,
            env.health_check_url.as_deref(),
            sink.as_ref(),
        );
        let after_state = inspect_remote_with_transport(
            &transport,
            &env.id,
            &paths,
            env.health_check_url.as_deref(),
        );
        let _ = db.update_environment_remote_status(&env.id, &after_state);
        outcome
    })();

    let elapsed = started.elapsed().as_millis() as i64;
    match res {
        Ok((before_sha, after_sha)) => {
            db.finish_task(
                &task_id,
                "success",
                Some(0),
                None,
                before_sha.as_deref(),
                after_sha.as_deref(),
                None,
                elapsed,
            )?;
            sink.finish("success", Some(0));
            if let Ok(settings) = db.get_app_settings() {
                let _ = prune_task_logs(db, logs_dir, settings.task_log_retention_count);
            }
            Ok(db
                .list_tasks(Some(&project.id), Some(&env.id))?
                .into_iter()
                .find(|t| t.id == task_id)
                .unwrap_or(task))
        }
        Err(err) => {
            let msg = err.to_string();
            sink.log("stderr", &format!("回滚失败: {msg}"));
            db.finish_task(
                &task_id,
                "failed",
                Some(1),
                None,
                None,
                None,
                Some(&msg),
                elapsed,
            )?;
            sink.finish("failed", Some(1));
            if let Ok(settings) = db.get_app_settings() {
                let _ = prune_task_logs(db, logs_dir, settings.task_log_retention_count);
            }
            Err(err)
        }
    }
}

pub fn execute_rollback_transaction(
    transport: &dyn RemoteTransport,
    paths: &RemotePaths,
    health_check_url: Option<&str>,
    sink: &dyn LogSink,
) -> AppResult<(Option<String>, Option<String>)> {
    let prev = transport.inspect_dir(&paths.previous)?;
    if !prev.exists || !prev.has_index_html {
        return Err(AppError::Deploy(format!(
            "远端不存在可用的回滚版本 `{}`（或缺少 index.html）",
            paths.previous
        )));
    }
    let current = transport.inspect_dir(&paths.current)?;
    let before_sha = current.release.as_ref().map(|r| r.commit_short_sha.clone());
    let after_sha = prev.release.as_ref().map(|r| r.commit_short_sha.clone());

    if current.exists {
        let archived_failed = format!(
            "{}-failed-{}",
            paths.current,
            Utc::now().format("%Y%m%d%H%M%S")
        );
        sink.log(
            "system",
            &format!("保留当前问题版本至 `{archived_failed}` 便于排查..."),
        );
        transport.rename_dir(&paths.current, &archived_failed)?;
    }

    sink.log(
        "system",
        &format!("正在将 `{}` 恢复为正式目录 `{}`...", paths.previous, paths.current),
    );
    transport.rename_dir(&paths.previous, &paths.current)?;

    let post = transport.inspect_dir(&paths.current)?;
    let http_res = check_http_health(health_check_url);
    if !post.exists || !post.has_index_html || !http_res.0.unwrap_or(true) {
        return Err(AppError::Deploy("回滚切换后健康检查未通过".into()));
    }

    sink.log(
        "success",
        &format!("✓ 回滚成功，当前正式版本 SHA={after_sha:?}"),
    );
    Ok((before_sha, after_sha))
}

fn check_http_health(url: Option<&str>) -> (Option<bool>, Option<u16>) {
    let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(_) => return (Some(false), None),
    };
    match client.get(u).send() {
        Ok(resp) => {
            let code = resp.status().as_u16();
            (Some(resp.status().is_success() || resp.status().is_redirection()), Some(code))
        }
        Err(_) => (Some(false), None),
    }
}

fn empty_dir_state() -> RemoteDirState {
    RemoteDirState::default()
}

pub fn scan_server_nginx_roots(
    db: &Database,
    server_id: &str,
) -> AppResult<Vec<NginxRootCandidate>> {
    let server = db.get_server_with_secret(server_id)?;
    let (transport, _, _) = SshTransport::connect(&server, false)?;

    // Strictly read-only inspection of Nginx configuration across standard and /data/apps/nginx paths.
    // Note: `awk '1'` guarantees a trailing newline between concatenated .conf files.
    let cmd = concat!(
        "{ ",
        "/data/apps/nginx/sbin/nginx -T 2>/dev/null; ",
        "nginx -T 2>/dev/null; ",
        "/usr/sbin/nginx -T 2>/dev/null; ",
        "/usr/local/nginx/sbin/nginx -T 2>/dev/null; ",
        "for d in /data/apps/nginx/conf /data/nginx/conf /etc/nginx /usr/local/nginx/conf ",
        "/usr/local/openresty/nginx/conf /opt/nginx/conf /app/nginx/conf ",
        "/data/apps/*/nginx/conf /home/*/nginx/conf; do ",
        "[ -d \"$d\" ] && find \"$d\" -maxdepth 4 -type f \\( -name '*.conf' -o -path '*/sites-enabled/*' \\) -exec awk '1' {} + 2>/dev/null; ",
        "done; ",
        "ps -eo args 2>/dev/null | awk '/[n]ginx: master process/{print $4}' | while read -r bin; do ",
        "conf_dir=$(dirname \"$(dirname \"$bin\")\")/conf; ",
        "[ -d \"$conf_dir\" ] && find \"$conf_dir\" -maxdepth 4 -type f -name '*.conf' -exec awk '1' {} + 2>/dev/null; ",
        "done; ",
        "ps -eo args 2>/dev/null | sed -n 's/.*nginx.* -c \\([^ ]*\\).*/\\1/p' | while read -r cfg; do ",
        "[ -r \"$cfg\" ] && awk '1' \"$cfg\" 2>/dev/null; ",
        "[ -d \"$(dirname \"$cfg\")\" ] && find \"$(dirname \"$cfg\")\" -maxdepth 4 -type f -name '*.conf' -exec awk '1' {} + 2>/dev/null; ",
        "done; ",
        "}"
    );
    let out = transport.exec(cmd)?;
    Ok(parse_nginx_config_roots(&out.stdout))
}

#[derive(Clone)]
struct PendingNginxRoot {
    path: String,
    location: Option<String>,
    directive: String,
}

#[derive(Clone, Default)]
struct NginxScope {
    kind: String,
    ports: Vec<String>,
    server_name: Option<String>,
    location: Option<String>,
    pending_roots: Vec<PendingNginxRoot>,
}

pub fn parse_nginx_config_roots(raw: &str) -> Vec<NginxRootCandidate> {
    let mut stack: Vec<NginxScope> = vec![NginxScope {
        kind: "root".to_string(),
        ..Default::default()
    }];
    let mut results: Vec<NginxRootCandidate> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    for raw_line in raw.lines() {
        let code = raw_line.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }

        let mut token = String::new();
        for ch in code.chars() {
            match ch {
                '{' => {
                    let header = token.trim();
                    let is_server = header
                        .strip_prefix("server")
                        .is_some_and(|rest| rest.trim().is_empty());
                    let loc = header
                        .strip_prefix("location")
                        .filter(|rest| {
                            rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('=') || rest.starts_with('~') || rest.starts_with('^') || rest.starts_with('/') || rest.starts_with('@')
                        })
                        .map(|rest| rest.trim().to_string());

                    let mut next = NginxScope::default();
                    if is_server {
                        next.kind = "server".to_string();
                    } else if let Some(loc_str) = loc {
                        next.kind = "location".to_string();
                        next.location = Some(loc_str);
                    } else {
                        next.kind = header.to_string();
                        if let Some(parent) = stack.last() {
                            next.location = parent.location.clone();
                        }
                    }
                    stack.push(next);
                    token.clear();
                }
                '}' => {
                    let stmt = token.trim();
                    if !stmt.is_empty() {
                        process_nginx_statement(stmt, &mut stack);
                    }
                    if stack.len() > 1 {
                        let popped = stack.pop().unwrap();
                        if popped.kind == "server" {
                            flush_server_scope(&popped, &mut results, &mut seen);
                        } else {
                            // Propagate location pending roots/ports up to enclosing server scope
                            if let Some(parent) = stack.last_mut() {
                                for p in popped.ports {
                                    if !parent.ports.contains(&p) {
                                        parent.ports.push(p);
                                    }
                                }
                                if parent.server_name.is_none() {
                                    parent.server_name = popped.server_name;
                                }
                                parent.pending_roots.extend(popped.pending_roots);
                            }
                        }
                    }
                    token.clear();
                }
                ';' => {
                    let stmt = token.trim();
                    if !stmt.is_empty() {
                        process_nginx_statement(stmt, &mut stack);
                    }
                    token.clear();
                }
                _ => token.push(ch),
            }
        }
    }

    // Flush any remaining scopes (in case a config snippet omitted closing brace)
    while stack.len() > 1 {
        let popped = stack.pop().unwrap();
        if popped.kind == "server" {
            flush_server_scope(&popped, &mut results, &mut seen);
        } else if let Some(parent) = stack.last_mut() {
            parent.pending_roots.extend(popped.pending_roots);
        }
    }
    if let Some(root_scope) = stack.first() {
        flush_server_scope(root_scope, &mut results, &mut seen);
    }

    results.sort_by(|a, b| {
        let rank = |p: &str| -> u8 {
            if p.starts_with("/data") {
                0
            } else if p.starts_with("/var/www") || p.starts_with("/opt") || p.starts_with("/srv") {
                1
            } else if p.contains("/nginx/html") {
                3
            } else {
                2
            }
        };
        rank(&a.path)
            .cmp(&rank(&b.path))
            .then_with(|| a.port.cmp(&b.port))
            .then_with(|| a.path.cmp(&b.path))
    });
    results
}

fn flush_server_scope(
    scope: &NginxScope,
    results: &mut Vec<NginxRootCandidate>,
    seen: &mut HashSet<(String, String, String)>,
) {
    let ports = if scope.ports.is_empty() {
        vec!["80".to_string()]
    } else {
        scope.ports.clone()
    };
    for pending in &scope.pending_roots {
        let loc_str = pending.location.clone().unwrap_or_default();
        for port in &ports {
            let key = (pending.path.clone(), port.clone(), loc_str.clone());
            if seen.insert(key) {
                results.push(NginxRootCandidate {
                    path: pending.path.clone(),
                    port: port.clone(),
                    server_name: scope.server_name.clone(),
                    location: pending.location.clone(),
                    directive: pending.directive.clone(),
                });
            }
        }
    }
}

fn process_nginx_statement(stmt: &str, stack: &mut [NginxScope]) {
    let parts: Vec<&str> = stmt.split_whitespace().collect();
    if parts.is_empty() {
        return;
    }
    let directive = parts[0];
    match directive {
        "listen" if parts.len() >= 2 => {
            if let Some(scope) = stack.last_mut() {
                let raw_port = parts[1]
                    .trim_matches(|c| c == '"' || c == '\'')
                    .rsplit(':')
                    .next()
                    .unwrap_or(parts[1])
                    .to_string();
                if !raw_port.is_empty() && !scope.ports.contains(&raw_port) {
                    scope.ports.push(raw_port);
                }
            }
        }
        "server_name" if parts.len() >= 2 => {
            if let Some(scope) = stack.last_mut() {
                let names = parts[1..]
                    .iter()
                    .map(|s| s.trim_matches(|c| c == '"' || c == '\''))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !names.is_empty() && names != "_" {
                    scope.server_name = Some(names);
                }
            }
        }
        "root" | "alias" if parts.len() >= 2 => {
            let path = parts[1]
                .trim_matches(|c| c == '"' || c == '\'')
                .trim_end_matches('/')
                .to_string();
            if !path.starts_with('/') || path.contains('$') || path == "/" {
                return;
            }
            if let Some(scope) = stack.last_mut() {
                let loc = scope.location.clone();
                scope.pending_roots.push(PendingNginxRoot {
                    path,
                    location: loc,
                    directive: directive.to_string(),
                });
            }
        }
        _ => {}
    }
}

// Helper for extracting tar.gz locally (used by LocalMockTransport in tests)
fn extract_kv_line(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn looks_like_commit_sha(val: &str) -> bool {
    let s = val.trim();
    (7..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse_embedded_version_info(
    index_html_head: &str,
    version_json: Option<&str>,
) -> (Option<String>, Option<String>) {
    let mut commit_sha: Option<String> = None;
    let mut branch: Option<String> = None;

    if let Some(raw_json) = version_json.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(val) = serde_json::from_str::<Value>(raw_json) {
            for key in ["commitSha", "commit_sha", "commit", "sha", "gitCommit"] {
                if let Some(s) = val.get(key).and_then(Value::as_str) {
                    if looks_like_commit_sha(s) {
                        commit_sha = Some(s.trim().to_string());
                        break;
                    }
                }
            }
            for key in ["branch", "gitBranch", "git_branch"] {
                if let Some(s) = val.get(key).and_then(Value::as_str) {
                    let b = s.trim();
                    if !b.is_empty() {
                        branch = Some(b.to_string());
                        break;
                    }
                }
            }
        }
    }

    if commit_sha.is_none() {
        let meta_re = Regex::new(
            r#"(?i)<meta\s+[^>]*name\s*=\s*["'](?:app-commit|git-commit|commit-sha|version-commit)["'][^>]*content\s*=\s*["']([^"']+)["']"#,
        )
        .unwrap();
        let meta_rev_re = Regex::new(
            r#"(?i)<meta\s+[^>]*content\s*=\s*["']([^"']+)["'][^>]*name\s*=\s*["'](?:app-commit|git-commit|commit-sha|version-commit)["']"#,
        )
        .unwrap();
        let comment_re = Regex::new(r"(?i)<!--[^>]*\bcommit\s*[:=]\s*([0-9a-f]{7,40})\b").unwrap();

        if let Some(cap) = meta_re
            .captures(index_html_head)
            .or_else(|| meta_rev_re.captures(index_html_head))
            .or_else(|| comment_re.captures(index_html_head))
        {
            if let Some(m) = cap.get(1) {
                if looks_like_commit_sha(m.as_str()) {
                    commit_sha = Some(m.as_str().trim().to_string());
                }
            }
        }
    }

    if branch.is_none() {
        let branch_re = Regex::new(
            r#"(?i)<meta\s+[^>]*name\s*=\s*["'](?:app-branch|git-branch)["'][^>]*content\s*=\s*["']([^"']+)["']"#,
        )
        .unwrap();
        let branch_rev_re = Regex::new(
            r#"(?i)<meta\s+[^>]*content\s*=\s*["']([^"']+)["'][^>]*name\s*=\s*["'](?:app-branch|git-branch)["']"#,
        )
        .unwrap();
        if let Some(cap) = branch_re
            .captures(index_html_head)
            .or_else(|| branch_rev_re.captures(index_html_head))
        {
            if let Some(m) = cap.get(1) {
                let b = m.as_str().trim();
                if !b.is_empty() {
                    branch = Some(b.to_string());
                }
            }
        }
    }

    (commit_sha, branch)
}

fn compute_metadata_tampered(
    release: Option<&ReleaseMetadata>,
    live_index_sha: Option<&str>,
    live_file_count: Option<usize>,
    detected_commit_sha: Option<&str>,
) -> bool {
    let Some(rel) = release else {
        return false;
    };
    if let (Some(expected), Some(actual)) = (rel.index_html_sha256.as_deref(), live_index_sha) {
        if !expected.eq_ignore_ascii_case(actual) {
            return true;
        }
    }
    if let (Some(expected_cnt), Some(actual_cnt)) = (rel.file_count, live_file_count) {
        if expected_cnt != actual_cnt {
            return true;
        }
    }
    if let Some(detected) = detected_commit_sha {
        let d = detected.to_ascii_lowercase();
        let r_full = rel.commit_sha.to_ascii_lowercase();
        let r_short = rel.commit_short_sha.to_ascii_lowercase();
        if !(r_full.starts_with(&d) || d.starts_with(&r_full) || d.starts_with(&r_short)) {
            return true;
        }
    }
    false
}

pub fn parse_remote_sha256_listing(stdout: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(path_raw) = parts.next().map(str::trim) else {
            continue;
        };
        if hash_raw.len() != 64 || !hash_raw.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let rel = path_raw
            .trim_start_matches('*')
            .trim_start_matches("./")
            .replace('\\', "/");
        if !rel.is_empty() {
            map.insert(rel, hash_raw.to_ascii_lowercase());
        }
    }
    map
}

pub fn compute_manifest_remote_diff(
    local_files: &[ArtifactFileEntry],
    remote_map: &HashMap<String, String>,
) -> RemoteDiffResult {
    let mut local_map: HashMap<String, String> = HashMap::with_capacity(local_files.len());
    for entry in local_files {
        local_map.insert(
            entry.rel_path.replace('\\', "/"),
            entry.sha256.to_ascii_lowercase(),
        );
    }

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();

    for (path, local_sha) in &local_map {
        match remote_map.get(path) {
            None => added.push(path.clone()),
            Some(remote_sha) if remote_sha != local_sha => modified.push(path.clone()),
            _ => {}
        }
    }
    for path in remote_map.keys() {
        if !local_map.contains_key(path) {
            removed.push(path.clone());
        }
    }

    added.sort();
    modified.sort();
    removed.sort();

    let local_index_sha256 = local_map.get("index.html").cloned();
    let remote_index_sha256 = remote_map.get("index.html").cloned();
    let index_html_matched = matches!(
        (&local_index_sha256, &remote_index_sha256),
        (Some(l), Some(r)) if l == r
    );
    let identical = added.is_empty() && modified.is_empty() && removed.is_empty();

    RemoteDiffResult {
        identical,
        index_html_matched,
        local_file_count: local_map.len(),
        remote_file_count: remote_map.len(),
        local_index_sha256,
        remote_index_sha256,
        added,
        modified,
        removed,
    }
}

pub fn unpack_tar_gz_to_dir(archive: &Path, dst: &Path) -> AppResult<()> {
    let f = std::fs::File::open(archive)?;
    let dec = GzDecoder::new(f);
    let mut ar = tar::Archive::new(dec);
    ar.unpack(dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::sha256_file;
    use crate::models::ArtifactFileEntry;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tempfile::TempDir;
    use walkdir::WalkDir;

    struct LocalMockTransport {
        root: PathBuf,
        fail_next_verify: Mutex<bool>,
    }

    impl LocalMockTransport {
        fn new(root: PathBuf) -> Self {
            Self {
                root,
                fail_next_verify: Mutex::new(false),
            }
        }

        fn map(&self, posix_path: &str) -> PathBuf {
            let rel = posix_path.trim_start_matches('/');
            self.root.join(rel)
        }
    }

    impl RemoteTransport for LocalMockTransport {
        fn check_parent_writable(&self, parent: &str) -> AppResult<bool> {
            Ok(self.map(parent).is_dir())
        }

        fn inspect_dir(&self, dir: &str) -> AppResult<RemoteDirState> {
            let p = self.map(dir);
            let exists = p.is_dir();
            let has_index_html = p.join("index.html").is_file();
            let release = std::fs::read_to_string(p.join(".fe-packing-release.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<ReleaseMetadata>(&s).ok());
            Ok(RemoteDirState {
                exists,
                has_index_html,
                release,
                index_html_sha256: None,
                index_html_mtime: None,
                file_count: None,
                detected_commit_sha: None,
                detected_branch: None,
                metadata_tampered: false,
                matched_artifact_id: None,
                matched_commit_short_sha: None,
                matched_branch: None,
            })
        }

        fn remove_dir(&self, dir: &str) -> AppResult<()> {
            let p = self.map(dir);
            if p.exists() {
                std::fs::remove_dir_all(p)?;
            }
            Ok(())
        }

        fn ensure_dir(&self, dir: &str) -> AppResult<()> {
            std::fs::create_dir_all(self.map(dir))?;
            Ok(())
        }

        fn rename_dir(&self, from: &str, to: &str) -> AppResult<()> {
            std::fs::rename(self.map(from), self.map(to))?;
            Ok(())
        }

        fn write_text_file(&self, remote_file: &str, content: &str) -> AppResult<()> {
            std::fs::write(self.map(remote_file), content)?;
            Ok(())
        }

        fn upload_and_extract_bundle(
            &self,
            local_archive: &Path,
            _local_manifest: &ArtifactManifest,
            staging_dir: &str,
            _sink: &dyn LogSink,
        ) -> AppResult<()> {
            unpack_tar_gz_to_dir(local_archive, &self.map(staging_dir))
        }

        fn verify_staging_dir(
            &self,
            staging_dir: &str,
            expected_index_sha256: &str,
            expected_file_count: usize,
        ) -> AppResult<()> {
            if *self.fail_next_verify.lock().unwrap() {
                return Err(AppError::Deploy("injected staging verify failure".into()));
            }
            let p = self.map(staging_dir);
            let idx = p.join("index.html");
            if !idx.is_file() {
                return Err(AppError::Deploy("missing index.html".into()));
            }
            let actual_sha = sha256_file(&idx)?;
            assert_eq!(actual_sha, expected_index_sha256);
            let count = WalkDir::new(&p)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|e| {
                    e.file_type().is_file()
                        && e.file_name() != ".fe-packing-release.json"
                })
                .count();
            assert_eq!(count, expected_file_count);
            Ok(())
        }
    }

    struct NoopSink;
    impl LogSink for NoopSink {
        fn log(&self, _stream: &str, _line: &str) {}
        fn finish(&self, _status: &str, _exit_code: Option<i32>) {}
    }

    fn make_bundle(dir: &Path, html: &str, short_sha: &str) -> (PathBuf, ArtifactManifest, ReleaseMetadata) {
        let src = dir.join(format!("src_{short_sha}"));
        std::fs::create_dir_all(&src).unwrap();
        let idx = src.join("index.html");
        std::fs::write(&idx, html).unwrap();
        let idx_sha = sha256_file(&idx).unwrap();

        let tar_path = dir.join(format!("{short_sha}.tar.gz"));
        {
            let f = std::fs::File::create(&tar_path).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut ar = tar::Builder::new(enc);
            ar.append_path_with_name(&idx, "index.html").unwrap();
            ar.into_inner().unwrap().finish().unwrap();
        }

        let manifest = ArtifactManifest {
            artifact_id: format!("art-{short_sha}"),
            project_id: "p1".into(),
            project_name: "digital-factory-web".into(),
            environment_id: "e1".into(),
            environment_name: "207".into(),
            branch: "develop".into(),
            commit_sha: format!("{short_sha}000000"),
            commit_short_sha: short_sha.into(),
            commit_message: "msg".into(),
            commit_author: "dev".into(),
            script_name: "build:207".into(),
            package_manager: "pnpm".into(),
            out_dir: "dist".into(),
            built_at: Utc::now().to_rfc3339(),
            archive_sha256: "abc".into(),
            file_count: 1,
            total_bytes: html.len() as u64,
            files: vec![ArtifactFileEntry {
                rel_path: "index.html".into(),
                bytes: html.len() as u64,
                sha256: idx_sha,
            }],
        };

        let release = ReleaseMetadata {
            project_id: "p1".into(),
            project_name: "demo-web".into(),
            environment_id: "e1".into(),
            environment_name: "207".into(),
            branch: "develop".into(),
            commit_sha: format!("{short_sha}000000"),
            commit_short_sha: short_sha.into(),
            script_name: "build:207".into(),
            artifact_id: format!("art-{short_sha}"),
            archive_sha256: "abc".into(),
            deployed_at: Utc::now().to_rfc3339(),
            operator: "tester".into(),
            index_html_sha256: Some(manifest.files[0].sha256.clone()),
            file_count: Some(1),
        };

        (tar_path, manifest, release)
    }

    #[test]
    fn mock_deploy_keeps_prev_and_rollback_restores_prev() {
        let tmp = TempDir::new().unwrap();
        let remote_root = tmp.path().join("remote");
        let paths = validate_remote_dir("/var/www/demo-web/portal").unwrap();
        std::fs::create_dir_all(remote_root.join("var/www/demo-web")).unwrap();

        let transport = LocalMockTransport::new(remote_root.clone());
        let bundles_dir = tmp.path().join("bundles");
        std::fs::create_dir_all(&bundles_dir).unwrap();

        // Deploy v1
        let (t1, m1, r1) = make_bundle(&bundles_dir, "<h1>v1</h1>", "aaaa111");
        execute_deploy_transaction(&transport, &paths, &t1, &m1, &r1, None, &NoopSink).unwrap();
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.current).join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );
        assert!(!transport.map(&paths.previous).exists());

        // Deploy v2 -> v1 becomes -prev
        let (t2, m2, r2) = make_bundle(&bundles_dir, "<h1>v2</h1>", "bbbb222");
        let (before, after) =
            execute_deploy_transaction(&transport, &paths, &t2, &m2, &r2, None, &NoopSink).unwrap();
        assert_eq!(before.as_deref(), Some("aaaa111"));
        assert_eq!(after.as_deref(), Some("bbbb222"));
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.current).join("index.html")).unwrap(),
            "<h1>v2</h1>"
        );
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.previous).join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );

        // Failed staging deploy v3 must not touch current or -prev
        *transport.fail_next_verify.lock().unwrap() = true;
        let (t3, m3, r3) = make_bundle(&bundles_dir, "<h1>v3</h1>", "cccc333");
        assert!(execute_deploy_transaction(&transport, &paths, &t3, &m3, &r3, None, &NoopSink).is_err());
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.current).join("index.html")).unwrap(),
            "<h1>v2</h1>"
        );
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.previous).join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );

        // Rollback -> current becomes v1 and v2 is preserved as -failed-*
        let (rb_before, rb_after) =
            execute_rollback_transaction(&transport, &paths, None, &NoopSink).unwrap();
        assert_eq!(rb_before.as_deref(), Some("bbbb222"));
        assert_eq!(rb_after.as_deref(), Some("aaaa111"));
        assert_eq!(
            std::fs::read_to_string(transport.map(&paths.current).join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );
    }

    #[test]
    fn parses_nginx_server_ports_and_roots() {
        let conf = r#"
        server {
            listen 8080;
            server_name test.local;
            # root /should/ignore;
            location / {
                root /data/apps/demo-web/portal;
            }
            location /admin/ {
                alias /data/apps/admin-web/;
            }
        }
        server{
            root  /data/apps/demo-web/early-root;
            listen 9105;
            server_name demo-portal;
            location ~ /tmp/ {
                return 403;
            }
        }
        server {
            listen 443 ssl;
            root /var/www/portal;
        }
        "#;
        let items = parse_nginx_config_roots(conf);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].path, "/data/apps/admin-web");
        assert_eq!(items[0].port, "8080");
        assert_eq!(items[0].directive, "alias");
        assert_eq!(items[1].path, "/data/apps/demo-web/portal");
        assert_eq!(items[2].path, "/data/apps/demo-web/early-root");
        assert_eq!(items[2].port, "9105");
        assert_eq!(items[2].server_name.as_deref(), Some("demo-portal"));
        assert_eq!(items[3].path, "/var/www/portal");
        assert_eq!(items[3].port, "443");
    }

    #[test]
    fn parses_embedded_version_and_computes_remote_diff() {
        let html = r#"<!doctype html><html><head>
            <meta name="app-commit" content="5b58afd491a2" />
            <meta content="master" name="app-branch" />
        </head></html>"#;
        let (sha, branch) = parse_embedded_version_info(html, None);
        assert_eq!(sha.as_deref(), Some("5b58afd491a2"));
        assert_eq!(branch.as_deref(), Some("master"));

        let ver_json = r#"{"commitSha":"99887766aabb","branch":"develop"}"#;
        let (sha2, branch2) = parse_embedded_version_info("<html></html>", Some(ver_json));
        assert_eq!(sha2.as_deref(), Some("99887766aabb"));
        assert_eq!(branch2.as_deref(), Some("develop"));

        let listing = "\
1111111111111111111111111111111111111111111111111111111111111111  ./index.html
2222222222222222222222222222222222222222222222222222222222222222  ./assets/old.js
";
        let remote_map = parse_remote_sha256_listing(listing);
        let local_files = vec![
            ArtifactFileEntry {
                rel_path: "index.html".into(),
                bytes: 100,
                sha256: "1111111111111111111111111111111111111111111111111111111111111111".into(),
            },
            ArtifactFileEntry {
                rel_path: "assets/new.js".into(),
                bytes: 200,
                sha256: "3333333333333333333333333333333333333333333333333333333333333333".into(),
            },
        ];
        let diff = compute_manifest_remote_diff(&local_files, &remote_map);
        assert!(!diff.identical);
        assert!(diff.index_html_matched);
        assert_eq!(diff.added, vec!["assets/new.js"]);
        assert!(diff.modified.is_empty());
        assert_eq!(diff.removed, vec!["assets/old.js"]);
    }
}
