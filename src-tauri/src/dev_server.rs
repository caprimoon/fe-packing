use crate::builder::{kill_process_tree, resolve_node_options_from_db};
use crate::db::{is_unbound_repo_path, Database};
use crate::error::{AppError, AppResult};
use crate::models::{DevLogEvent, DevLogLine, DevServerStatus, ProjectRecord};
use crate::validators::validate_script_name;
use chrono::Utc;
use regex::Regex;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(windows)]
struct ProcessJobGuard(isize);

#[cfg(windows)]
impl ProcessJobGuard {
    fn create_and_assign(child: &std::process::Child) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_info = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_info == 0 {
                CloseHandle(job);
                return None;
            }
            let proc_handle = child.as_raw_handle() as HANDLE;
            let ok_assign = AssignProcessToJobObject(job, proc_handle);
            if ok_assign == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job as isize))
        }
    }

    fn terminate(&self) {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            let _ = TerminateJobObject(self.0 as HANDLE, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessJobGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        self.terminate();
        unsafe {
            let _ = CloseHandle(self.0 as HANDLE);
        }
    }
}

pub const MAX_DEV_LOG_LINES: usize = 1500;

fn ansi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\x1B(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1B]*(?:\x07|\x1B\\)|[@-Z\\-_])")
            .unwrap()
    })
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(https?)://(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]|(?:\d{1,3}\.){3}\d{1,3}):(\d{2,5})(/[^\s\x22'<>)\]]*)?",
        )
        .unwrap()
    })
}

pub fn strip_ansi_codes(raw: &str) -> String {
    let cleaned = ansi_re().replace_all(raw, "");
    cleaned.replace('\r', "")
}

pub fn extract_dev_urls(line: &str) -> (Option<String>, Option<String>, Option<u16>) {
    let lower_line = line.to_ascii_lowercase();
    // Skip plugin/devtools inspector lines such as UnoCSS Inspector or Vite DevTools
    if lower_line.contains("unocss")
        || lower_line.contains("inspector")
        || lower_line.contains("devtools")
    {
        return (None, None, None);
    }

    let mut local_url: Option<String> = None;
    let mut network_url: Option<String> = None;
    let mut port: Option<u16> = None;

    for cap in url_re().captures_iter(line) {
        let scheme = cap
            .get(1)
            .map(|m| m.as_str().to_ascii_lowercase())
            .unwrap_or_else(|| "http".to_string());
        let host = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let parsed_port = cap
            .get(3)
            .and_then(|m| m.as_str().parse::<u16>().ok())
            .unwrap_or(0);
        if parsed_port == 0 {
            continue;
        }
        let path_suffix = cap.get(4).map(|m| m.as_str()).unwrap_or("/");
        let lower_path = path_suffix.to_ascii_lowercase();
        if lower_path.contains("/__unocss")
            || lower_path.contains("/__devtools")
            || lower_path.contains("/__inspect")
            || lower_path.contains("/__vite")
        {
            continue;
        }

        let host_lower = host.to_ascii_lowercase();
        if host_lower == "localhost"
            || host_lower == "127.0.0.1"
            || host_lower == "0.0.0.0"
            || host_lower == "[::1]"
        {
            // Default loopback address to 127.0.0.1 instead of localhost
            if local_url.is_none() {
                local_url = Some(format!("{scheme}://127.0.0.1:{parsed_port}{path_suffix}"));
            }
            if port.is_none() {
                port = Some(parsed_port);
            }
        } else {
            // Skip proxy fake-IP range (198.18.0.0/15) when capturing LAN network URL
            if host_lower.starts_with("198.18.") || host_lower.starts_with("198.19.") {
                if port.is_none() {
                    port = Some(parsed_port);
                }
                continue;
            }
            if network_url.is_none() {
                network_url = Some(format!("{scheme}://{host}:{parsed_port}{path_suffix}"));
            }
            if port.is_none() {
                port = Some(parsed_port);
            }
        }
    }

    (local_url, network_url, port)
}

fn push_ring_log(logs: &mut VecDeque<DevLogLine>, line: DevLogLine) {
    if logs.len() >= MAX_DEV_LOG_LINES {
        logs.pop_front();
    }
    logs.push_back(line);
}

struct ManagedDevProcess {
    status: DevServerStatus,
    logs: VecDeque<DevLogLine>,
    stopping: bool,
    generation: u64,
    #[cfg(windows)]
    job: Option<ProcessJobGuard>,
}

#[derive(Clone, Default)]
pub struct DevServerManager {
    inner: Arc<Mutex<HashMap<String, ManagedDevProcess>>>,
    next_gen: Arc<AtomicU64>,
}

impl DevServerManager {
    pub fn idle_status_for(project: &ProjectRecord, default_script: Option<&str>) -> DevServerStatus {
        DevServerStatus {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            script_name: default_script.unwrap_or("dev").to_string(),
            package_manager: project.package_manager.clone(),
            status: "stopped".to_string(),
            pid: None,
            local_url: None,
            network_url: None,
            port: None,
            started_at: None,
            error_message: None,
        }
    }

    pub fn get_status(
        &self,
        project: &ProjectRecord,
        default_script: Option<&str>,
    ) -> DevServerStatus {
        if let Ok(map) = self.inner.lock() {
            if let Some(entry) = map.get(&project.id) {
                return entry.status.clone();
            }
        }
        Self::idle_status_for(project, default_script)
    }

    pub fn get_logs(&self, project_id: &str) -> Vec<DevLogLine> {
        if let Ok(map) = self.inner.lock() {
            if let Some(entry) = map.get(project_id) {
                return entry.logs.iter().cloned().collect();
            }
        }
        Vec::new()
    }

    pub fn clear_logs(&self, project_id: &str) {
        if let Ok(mut map) = self.inner.lock() {
            if let Some(entry) = map.get_mut(project_id) {
                entry.logs.clear();
            }
        }
    }

    pub fn start_project<FS, FL>(
        &self,
        db: &Database,
        project_id: &str,
        script_name: &str,
        emit_status: FS,
        emit_log: FL,
    ) -> AppResult<DevServerStatus>
    where
        FS: Fn(DevServerStatus) + Send + Sync + 'static,
        FL: Fn(DevLogEvent) + Send + Sync + 'static,
    {
        let safe_script = validate_script_name(script_name)?;
        let project = db.get_project(project_id)?;
        if is_unbound_repo_path(&project.repo_path) {
            return Err(AppError::Validation(format!(
                "项目「{}」尚未绑定本机源码目录，无法启动本地开发服务",
                project.name
            )));
        }
        let repo_path = PathBuf::from(&project.repo_path);
        if !repo_path.is_dir() {
            return Err(AppError::NotFound(format!(
                "项目「{}」本地源码目录不存在: {}",
                project.name,
                repo_path.display()
            )));
        }

        // If already running/starting with same project, return existing active status directly
        if let Ok(map) = self.inner.lock() {
            if let Some(existing) = map.get(&project.id) {
                if existing.status.status == "running" || existing.status.status == "starting" {
                    return Ok(existing.status.clone());
                }
            }
        }

        let _ = db.set_dev_default_script(&project.id, &safe_script);

        let node_options = resolve_node_options_from_db(db);
        let program = if cfg!(windows) {
            if project.package_manager == "npm" {
                "npm.cmd"
            } else {
                "pnpm.cmd"
            }
        } else if project.package_manager == "npm" {
            "npm"
        } else {
            "pnpm"
        };

        let mut cmd = Command::new(program);
        cmd.current_dir(&repo_path)
            .args(["run", &safe_script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("FORCE_COLOR", "0")
            .env("NO_COLOR", "1");
        if let Some(ref opts) = node_options {
            cmd.env("NODE_OPTIONS", opts);
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn().map_err(|e| {
            AppError::Build(format!(
                "启动项目「{}」开发服务失败（{} run {}）: {e}",
                project.name, project.package_manager, safe_script
            ))
        })?;

        let pid = child.id();
        #[cfg(windows)]
        let job_guard = ProcessJobGuard::create_and_assign(&child);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = Utc::now().to_rfc3339();
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;

        let initial_status = DevServerStatus {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            script_name: safe_script.clone(),
            package_manager: project.package_manager.clone(),
            status: "starting".to_string(),
            pid: Some(pid),
            local_url: None,
            network_url: None,
            port: None,
            started_at: Some(started_at.clone()),
            error_message: None,
        };

        let start_line = DevLogLine {
            timestamp: started_at,
            stream: "system".to_string(),
            line: format!(
                "启动本地开发服务：{} run {}（目录：{}，PID：{}）",
                project.package_manager,
                safe_script,
                repo_path.display(),
                pid
            ),
        };

        {
            let mut map = self
                .inner
                .lock()
                .map_err(|_| AppError::Locked("Dev 进程管理器状态异常".into()))?;
            let mut logs = VecDeque::with_capacity(256);
            push_ring_log(&mut logs, start_line.clone());
            map.insert(
                project.id.clone(),
                ManagedDevProcess {
                    status: initial_status.clone(),
                    logs,
                    stopping: false,
                    generation,
                    #[cfg(windows)]
                    job: job_guard,
                },
            );
        }

        let emit_status = Arc::new(emit_status);
        let emit_log = Arc::new(emit_log);

        emit_status(initial_status.clone());
        emit_log(DevLogEvent {
            project_id: project.id.clone(),
            timestamp: start_line.timestamp,
            stream: start_line.stream,
            line: start_line.line,
        });

        // Stream reader helper for stdout / stderr
        let spawn_reader = |pipe: Box<dyn std::io::Read + Send>,
                            stream_name: &'static str,
                            inner: Arc<Mutex<HashMap<String, ManagedDevProcess>>>,
                            proj_id: String,
                            my_gen: u64,
                            on_status: Arc<FS>,
                            on_log: Arc<FL>| {
            std::thread::spawn(move || {
                let reader = BufReader::new(pipe);
                for raw_line in reader.lines().map_while(Result::ok) {
                    let clean = strip_ansi_codes(&raw_line);
                    let trimmed_end = clean.trim_end();
                    if trimmed_end.is_empty() {
                        continue;
                    }
                    let ts = Utc::now().to_rfc3339();
                    let (local_u, net_u, port) = extract_dev_urls(trimmed_end);

                    let mut status_to_emit: Option<DevServerStatus> = None;
                    let mut should_emit_log = false;

                    if let Ok(mut map) = inner.lock() {
                        if let Some(entry) = map.get_mut(&proj_id) {
                            if entry.generation == my_gen {
                                should_emit_log = true;
                                push_ring_log(
                                    &mut entry.logs,
                                    DevLogLine {
                                        timestamp: ts.clone(),
                                        stream: stream_name.to_string(),
                                        line: trimmed_end.to_string(),
                                    },
                                );

                                let mut changed = false;
                                if entry.status.local_url.is_none() {
                                    if let Some(u) = local_u {
                                        entry.status.local_url = Some(u);
                                        changed = true;
                                    }
                                }
                                if entry.status.network_url.is_none() {
                                    if let Some(nu) = net_u {
                                        entry.status.network_url = Some(nu);
                                        changed = true;
                                    }
                                }
                                if entry.status.port.is_none() {
                                    if let Some(p) = port {
                                        entry.status.port = Some(p);
                                        changed = true;
                                    }
                                }
                                if entry.status.status == "starting"
                                    && (entry.status.local_url.is_some()
                                        || entry.status.port.is_some()
                                        || trimmed_end.to_ascii_lowercase().contains("ready in")
                                        || trimmed_end
                                            .to_ascii_lowercase()
                                            .contains("compiled successfully"))
                                {
                                    entry.status.status = "running".to_string();
                                    changed = true;
                                }
                                if changed {
                                    status_to_emit = Some(entry.status.clone());
                                }
                            }
                        }
                    }

                    if should_emit_log {
                        on_log(DevLogEvent {
                            project_id: proj_id.clone(),
                            timestamp: ts,
                            stream: stream_name.to_string(),
                            line: trimmed_end.to_string(),
                        });
                    }
                    if let Some(st) = status_to_emit {
                        on_status(st);
                    }
                }
            });
        };

        if let Some(out) = stdout {
            spawn_reader(
                Box::new(out),
                "stdout",
                Arc::clone(&self.inner),
                project.id.clone(),
                generation,
                Arc::clone(&emit_status),
                Arc::clone(&emit_log),
            );
        }
        if let Some(err) = stderr {
            spawn_reader(
                Box::new(err),
                "stderr",
                Arc::clone(&self.inner),
                project.id.clone(),
                generation,
                Arc::clone(&emit_status),
                Arc::clone(&emit_log),
            );
        }

        // Wait thread to detect process exit and keep state accurate
        let wait_inner = Arc::clone(&self.inner);
        let wait_proj_id = project.id.clone();
        let wait_emit_status = Arc::clone(&emit_status);
        let wait_emit_log = Arc::clone(&emit_log);
        std::thread::spawn(move || {
            let exit_code = child.wait().ok().and_then(|s| s.code());
            let ts = Utc::now().to_rfc3339();
            let mut next_status: Option<DevServerStatus> = None;
            let mut exit_log: Option<DevLogLine> = None;

            if let Ok(mut map) = wait_inner.lock() {
                if let Some(entry) = map.get_mut(&wait_proj_id) {
                    if entry.generation == generation {
                        let was_stopping = entry.stopping;
                        entry.status.pid = None;
                        #[cfg(windows)]
                        {
                            entry.job = None;
                        }
                        if was_stopping || exit_code == Some(0) {
                            entry.status.status = "stopped".to_string();
                            entry.status.error_message = None;
                        } else {
                            let msg = match exit_code {
                                Some(c) => format!("开发服务异常退出（退出码 {c}）"),
                                None => "开发服务已终止".to_string(),
                            };
                            entry.status.status = "error".to_string();
                            entry.status.error_message = Some(msg.clone());
                        }
                        let msg_line = if was_stopping {
                            "开发服务已停止".to_string()
                        } else {
                            match exit_code {
                                Some(0) => "开发服务已正常退出".to_string(),
                                Some(c) => format!("开发服务已退出（退出码 {c}）"),
                                None => "开发服务进程已结束".to_string(),
                            }
                        };
                        let log_line = DevLogLine {
                            timestamp: ts,
                            stream: if was_stopping || exit_code == Some(0) {
                                "system".to_string()
                            } else {
                                "stderr".to_string()
                            },
                            line: msg_line,
                        };
                        push_ring_log(&mut entry.logs, log_line.clone());
                        exit_log = Some(log_line);
                        next_status = Some(entry.status.clone());
                    }
                }
            }

            if let Some(l) = exit_log {
                wait_emit_log(DevLogEvent {
                    project_id: wait_proj_id,
                    timestamp: l.timestamp,
                    stream: l.stream,
                    line: l.line,
                });
            }
            if let Some(st) = next_status {
                wait_emit_status(st);
            }
        });

        Ok(initial_status)
    }

    pub fn stop_project<FS, FL>(
        &self,
        project: &ProjectRecord,
        default_script: Option<&str>,
        emit_status: FS,
        emit_log: FL,
    ) -> DevServerStatus
    where
        FS: Fn(DevServerStatus),
        FL: Fn(DevLogEvent),
    {
        let mut pid_to_kill: Option<u32> = None;
        #[cfg(windows)]
        let mut job_to_terminate: Option<ProcessJobGuard> = None;
        let mut updated_status: Option<DevServerStatus> = None;
        let ts = Utc::now().to_rfc3339();

        if let Ok(mut map) = self.inner.lock() {
            if let Some(entry) = map.get_mut(&project.id) {
                entry.stopping = true;
                pid_to_kill = entry.status.pid.take();
                #[cfg(windows)]
                {
                    job_to_terminate = entry.job.take();
                }
                entry.status.status = "stopped".to_string();
                entry.status.error_message = None;
                push_ring_log(
                    &mut entry.logs,
                    DevLogLine {
                        timestamp: ts.clone(),
                        stream: "system".to_string(),
                        line: "正在停止本地开发服务...".to_string(),
                    },
                );
                updated_status = Some(entry.status.clone());
            }
        }

        #[cfg(windows)]
        if let Some(job) = job_to_terminate {
            job.terminate();
            drop(job);
        }
        if let Some(pid) = pid_to_kill {
            kill_process_tree(pid);
        }

        let status = updated_status.unwrap_or_else(|| Self::idle_status_for(project, default_script));
        emit_log(DevLogEvent {
            project_id: project.id.clone(),
            timestamp: ts,
            stream: "system".to_string(),
            line: "已发送停止指令并清理进程树".to_string(),
        });
        emit_status(status.clone());
        status
    }

    pub fn stop_all<FS>(&self, emit_status: FS) -> usize
    where
        FS: Fn(DevServerStatus),
    {
        #[cfg(windows)]
        let mut to_kill: Vec<(Option<u32>, Option<ProcessJobGuard>, DevServerStatus)> = Vec::new();
        #[cfg(not(windows))]
        let mut to_kill: Vec<(Option<u32>, DevServerStatus)> = Vec::new();
        let ts = Utc::now().to_rfc3339();

        if let Ok(mut map) = self.inner.lock() {
            for entry in map.values_mut() {
                let pid = entry.status.pid.take();
                #[cfg(windows)]
                let job = entry.job.take();
                #[cfg(windows)]
                let active = pid.is_some() || job.is_some();
                #[cfg(not(windows))]
                let active = pid.is_some();

                if active {
                    entry.stopping = true;
                    entry.status.status = "stopped".to_string();
                    entry.status.error_message = None;
                    push_ring_log(
                        &mut entry.logs,
                        DevLogLine {
                            timestamp: ts.clone(),
                            stream: "system".to_string(),
                            line: "已批量停止本地开发服务".to_string(),
                        },
                    );
                    #[cfg(windows)]
                    to_kill.push((pid, job, entry.status.clone()));
                    #[cfg(not(windows))]
                    to_kill.push((pid, entry.status.clone()));
                }
            }
        }

        let count = to_kill.len();
        #[cfg(windows)]
        for (pid, job, st) in to_kill {
            if let Some(j) = job {
                j.terminate();
                drop(j);
            }
            if let Some(p) = pid {
                kill_process_tree(p);
            }
            emit_status(st);
        }
        #[cfg(not(windows))]
        for (pid, st) in to_kill {
            if let Some(p) = pid {
                kill_process_tree(p);
            }
            emit_status(st);
        }
        count
    }

    pub fn stop_all_silent(&self) {
        let _ = self.stop_all(|_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_escape_sequences_cleanly() {
        let raw = "\x1b[32m  VITE v6.4.6\x1b[0m  ready in \x1b[1m512 ms\x1b[22m\r";
        assert_eq!(strip_ansi_codes(raw), "  VITE v6.4.6  ready in 512 ms");
    }

    #[test]
    fn extracts_local_and_network_urls_from_dev_server_output() {
        let (local, net, port) = extract_dev_urls("  ➜  Local:   http://localhost:5173/");
        assert_eq!(local.as_deref(), Some("http://127.0.0.1:5173/"));
        assert!(net.is_none());
        assert_eq!(port, Some(5173));

        // Must ignore UnoCSS Inspector and fake-ip TUN addresses
        let (uno_l, uno_n, uno_p) =
            extract_dev_urls("  ➜  UnoCSS Inspector: http://localhost:5173/__unocss/");
        assert!(uno_l.is_none());
        assert!(uno_n.is_none());
        assert!(uno_p.is_none());

        let (fake_l, fake_n, fake_p) = extract_dev_urls("  ➜  Network: http://198.18.0.1:5173/");
        assert!(fake_l.is_none());
        assert!(fake_n.is_none());
        assert_eq!(fake_p, Some(5173));

        let (local2, net2, port2) = extract_dev_urls("  - Network: http://10.20.30.40:8080/app/");
        assert!(local2.is_none());
        assert_eq!(net2.as_deref(), Some("http://10.20.30.40:8080/app/"));
        assert_eq!(port2, Some(8080));

        let (local3, _, port3) = extract_dev_urls("Listening on http://0.0.0.0:3000");
        assert_eq!(local3.as_deref(), Some("http://127.0.0.1:3000/"));
        assert_eq!(port3, Some(3000));
    }

    #[test]
    fn ring_buffer_caps_dev_log_lines() {
        let mut logs = VecDeque::new();
        for i in 0..(MAX_DEV_LOG_LINES + 50) {
            push_ring_log(
                &mut logs,
                DevLogLine {
                    timestamp: String::new(),
                    stream: "stdout".into(),
                    line: format!("line-{i}"),
                },
            );
        }
        assert_eq!(logs.len(), MAX_DEV_LOG_LINES);
        assert_eq!(logs.front().unwrap().line, "line-50");
        assert_eq!(
            logs.back().unwrap().line,
            format!("line-{}", MAX_DEV_LOG_LINES + 49)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_job_guard_kills_child_process_tree_on_drop() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd.spawn().unwrap();
        let guard = ProcessJobGuard::create_and_assign(&child)
            .expect("expected Windows Job Object assignment to succeed");

        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(
            child.try_wait().unwrap().is_none(),
            "child should still be alive before job drop"
        );

        drop(guard);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut exited = false;
        while std::time::Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(exited, "child process tree should exit immediately when job closes");
    }
}
