use crate::error::{AppError, AppResult};
use crate::models::{WecomCaptureResult, WecomConfigSecret};
use chrono::Local;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::process::Command;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const DEFAULT_WECOM_WS_URL: &str = "wss://openws.work.weixin.qq.com";

pub fn send_windows_toast(title: &str, body: &str) {
    #[cfg(windows)]
    {
        let title_owned = title.to_string();
        let body_owned = body.to_string();
        std::thread::spawn(move || {
            let ps_script = r#"
$ErrorActionPreference = 'SilentlyContinue'
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$t = [System.Security.SecurityElement]::Escape($env:FE_TOAST_TITLE)
$b = [System.Security.SecurityElement]::Escape($env:FE_TOAST_BODY)
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml("<toast><visual><binding template='ToastText02'><text id='1'>$t</text><text id='2'>$b</text></binding></visual></toast>")
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('FE Packing')
$notifier.Show($toast)
"#;
            let mut cmd = Command::new("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
                .env("FE_TOAST_TITLE", title_owned)
                .env("FE_TOAST_BODY", body_owned)
                .creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.output();
        });
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body);
    }
}

pub fn build_subscribe_frame(req_id: &str, bot_id: &str, secret: &str) -> Value {
    json!({
        "cmd": "aibot_subscribe",
        "headers": {
            "req_id": req_id
        },
        "body": {
            "bot_id": bot_id,
            "secret": secret
        }
    })
}

pub fn build_send_msg_frame(
    req_id: &str,
    chat_id: &str,
    chat_type: u32,
    markdown_content: &str,
) -> Value {
    json!({
        "cmd": "aibot_send_msg",
        "headers": {
            "req_id": req_id
        },
        "body": {
            "chatid": chat_id,
            "chat_type": chat_type,
            "msgtype": "markdown",
            "markdown": {
                "content": markdown_content
            }
        }
    })
}

pub fn build_ping_frame(req_id: &str) -> Value {
    json!({
        "cmd": "ping",
        "headers": {
            "req_id": req_id
        }
    })
}

pub fn parse_ack_result(val: &Value) -> Option<(i64, String)> {
    let errcode = val
        .get("errcode")
        .and_then(Value::as_i64)
        .or_else(|| val.get("body").and_then(|b| b.get("errcode")).and_then(Value::as_i64))?;
    let errmsg = val
        .get("errmsg")
        .and_then(Value::as_str)
        .or_else(|| val.get("body").and_then(|b| b.get("errmsg")).and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    Some((errcode, errmsg))
}

pub fn extract_captured_chat(val: &Value) -> Option<WecomCaptureResult> {
    let cmd = val.get("cmd").and_then(Value::as_str)?;
    if cmd != "aibot_msg_callback" && cmd != "aibot_event_callback" {
        return None;
    }

    let body = val.get("body")?;
    let is_group = body
        .get("chattype")
        .and_then(Value::as_str)
        .map(|s| s.eq_ignore_ascii_case("group"))
        .unwrap_or(false)
        || body
            .get("chat_type")
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n == 2)
                    .or_else(|| v.as_str().map(|s| s.eq_ignore_ascii_case("group")))
            })
            .unwrap_or(false);

    let chat_type: u32 = if is_group { 2 } else { 1 };
    let sender_userid = body
        .get("from")
        .and_then(|f| f.get("userid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let raw_chatid = body
        .get("chatid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let chat_id = if chat_type == 2 {
        raw_chatid.or_else(|| sender_userid.clone())?
    } else {
        sender_userid.clone().or(raw_chatid)?
    };

    let event_summary = if chat_type == 2 {
        "已捕获群聊会话（群聊 @机器人）".to_string()
    } else if cmd == "aibot_event_callback" {
        let event_type = body
            .get("event")
            .and_then(|e| e.get("eventtype"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if event_type == "enter_chat" {
            "已捕获单聊会话（进入会话事件）".to_string()
        } else {
            "已捕获单聊会话（事件回调）".to_string()
        }
    } else {
        "已捕获单聊会话（来自消息回调）".to_string()
    };

    Some(WecomCaptureResult {
        chat_id,
        chat_type,
        sender_userid,
        event_summary,
    })
}

fn frame_matches_req_id(val: &Value, expected_req_id: &str) -> bool {
    if let Some(req_id) = val
        .get("headers")
        .and_then(|h| h.get("req_id"))
        .and_then(Value::as_str)
    {
        return req_id == expected_req_id;
    }
    let cmd = val.get("cmd").and_then(Value::as_str).unwrap_or("");
    cmd != "aibot_msg_callback" && cmd != "aibot_event_callback" && cmd != "pong"
}

async fn wait_for_ack<S>(
    ws: &mut S,
    expected_req_id: &str,
    action_label: &str,
) -> AppResult<(i64, String)>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(AppError::Deploy(format!(
                "企微{action_label}等待服务端确认超时（15秒）"
            )));
        }

        let next_msg = tokio::time::timeout(remaining, ws.next())
            .await
            .map_err(|_| {
                AppError::Deploy(format!("企微{action_label}等待服务端确认超时（15秒）"))
            })?;

        match next_msg {
            Some(Ok(Message::Text(txt))) => {
                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                    if frame_matches_req_id(&val, expected_req_id) {
                        if let Some(res) = parse_ack_result(&val) {
                            return Ok(res);
                        }
                    }
                }
            }
            Some(Ok(Message::Ping(payload))) => {
                let _ = ws.send(Message::Pong(payload)).await;
            }
            Some(Ok(Message::Close(frame))) => {
                let reason = frame
                    .map(|f| f.reason.to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "连接被服务端关闭".to_string());
                return Err(AppError::Deploy(format!(
                    "企微{action_label}失败：{reason}"
                )));
            }
            Some(Ok(_)) => {}
            Some(Err(e)) => {
                return Err(AppError::Deploy(format!(
                    "企微{action_label}读取响应失败: {e}"
                )));
            }
            None => {
                return Err(AppError::Deploy(format!(
                    "企微{action_label}失败：WebSocket 连接已断开"
                )));
            }
        }
    }
}

async fn connect_and_subscribe(
    ws_url: &str,
    bot_id: &str,
    secret: &str,
) -> AppResult<
    tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
> {
    let url = if ws_url.trim().is_empty() {
        DEFAULT_WECOM_WS_URL
    } else {
        ws_url.trim()
    };
    let bot_id = bot_id.trim();
    let secret = secret.trim();
    if bot_id.is_empty() {
        return Err(AppError::Validation("企微智能机器人 Bot ID 不能为空".into()));
    }
    if secret.is_empty() {
        return Err(AppError::Validation("企微智能机器人 Secret 不能为空".into()));
    }

    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(url),
    )
    .await
    .map_err(|_| AppError::Deploy(format!("连接企微长连接网关 `{url}` 超时（15秒）")))?
    .map_err(|e| AppError::Deploy(format!("连接企微长连接网关 `{url}` 失败: {e}")))?;

    let sub_req_id = Uuid::new_v4().to_string();
    let sub_frame = build_subscribe_frame(&sub_req_id, bot_id, secret);
    ws.send(Message::Text(sub_frame.to_string().into()))
        .await
        .map_err(|e| AppError::Deploy(format!("发送企微认证帧失败: {e}")))?;

    let (errcode, errmsg) = wait_for_ack(&mut ws, &sub_req_id, "认证订阅").await?;
    if errcode != 0 {
        let _ = ws.send(Message::Close(None)).await;
        return Err(AppError::Deploy(format!(
            "企微智能机器人认证失败 (errcode={errcode}): {errmsg}，请检查 Bot ID 与 Secret 是否正确"
        )));
    }
    Ok(ws)
}

pub async fn send_wecom_markdown(cfg: &WecomConfigSecret, markdown: &str) -> AppResult<String> {
    if cfg.mode == "webhook" {
        let url = cfg
            .webhook_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Validation("请先填写企微群机器人 Webhook 地址".into()))?;
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(AppError::Validation(
                "企微 Webhook 地址必须以 https:// 或 http:// 开头".into(),
            ));
        }

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| AppError::Deploy(format!("初始化 HTTP 客户端失败: {e}")))?;
        let payload = json!({
            "msgtype": "markdown",
            "markdown": {
                "content": markdown
            }
        });
        let resp = client
            .post(url)
            .header("Content-Type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .map_err(|e| AppError::Deploy(format!("请求企微 Webhook 失败: {e}")))?;
        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| AppError::Deploy(format!("读取企微 Webhook 响应失败: {e}")))?;
        if !status.is_success() {
            return Err(AppError::Deploy(format!(
                "企微 Webhook HTTP 状态异常 ({status}): {body_text}"
            )));
        }
        let val: Value = serde_json::from_str(&body_text).map_err(|e| {
            AppError::Deploy(format!("解析企微 Webhook 响应 JSON 失败: {e} ({body_text})"))
        })?;
        let errcode = val.get("errcode").and_then(Value::as_i64).unwrap_or(-1);
        let errmsg = val
            .get("errmsg")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if errcode != 0 {
            return Err(AppError::Deploy(format!(
                "企微 Webhook 返回错误 (errcode={errcode}): {errmsg}"
            )));
        }
        return Ok("已通过企微群机器人 Webhook 发送通知".to_string());
    }

    // Default: "aibot_ws"
    let secret = cfg
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation("企微智能机器人 Secret 不能为空".into()))?;
    let chat_id = cfg.chat_id.trim();
    if chat_id.is_empty() {
        return Err(AppError::Validation(
            "目标会话 ID 不能为空（可填企微 userid，或点击「监听捕获 ID」后向机器人发消息自动填入）"
                .into(),
        ));
    }

    let mut ws = connect_and_subscribe(&cfg.ws_url, &cfg.bot_id, secret).await?;
    let msg_req_id = Uuid::new_v4().to_string();
    let frame = build_send_msg_frame(&msg_req_id, chat_id, cfg.chat_type, markdown);
    ws.send(Message::Text(frame.to_string().into()))
        .await
        .map_err(|e| AppError::Deploy(format!("发送企微主动推送消息失败: {e}")))?;

    let ack_result = wait_for_ack(&mut ws, &msg_req_id, "发送消息").await;
    let _ = ws.send(Message::Close(None)).await;

    let (errcode, errmsg) = ack_result?;
    if errcode != 0 {
        return Err(AppError::Deploy(format!(
            "企微智能机器人推送失败 (errcode={errcode}): {errmsg}。若提示会话不存在或无权限，请先在企业微信中给机器人发送一条消息再重试"
        )));
    }

    Ok("已通过企微智能机器人发送通知".to_string())
}

pub async fn capture_wecom_aibot_chat_id(
    ws_url: &str,
    bot_id: &str,
    secret: &str,
    mut cancel_rx: oneshot::Receiver<()>,
) -> AppResult<WecomCaptureResult> {
    let mut ws = connect_and_subscribe(ws_url, bot_id, secret).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            _ = &mut cancel_rx => {
                let _ = ws.send(Message::Close(None)).await;
                return Err(AppError::Validation("已取消监听企微会话 ID".into()));
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = ws.send(Message::Close(None)).await;
                return Err(AppError::Deploy(
                    "等待超时（60秒）：未收到企微消息回调，请确认在企业微信中向该机器人发送任意消息后重试".into(),
                ));
            }
            _ = ping_interval.tick() => {
                let ping_frame = build_ping_frame(&Uuid::new_v4().to_string());
                let _ = ws.send(Message::Text(ping_frame.to_string().into())).await;
            }
            next_msg = ws.next() => {
                match next_msg {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                            if let Some(captured) = extract_captured_chat(&val) {
                                let _ = ws.send(Message::Close(None)).await;
                                return Ok(captured);
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = ws.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let reason = frame
                            .map(|f| f.reason.to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "长连接被服务端关闭（可能存在其他端占用同一机器人长连接）".to_string());
                        return Err(AppError::Deploy(format!("监听中断：{reason}")));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        return Err(AppError::Deploy(format!("监听企微回调异常: {e}")));
                    }
                    None => {
                        return Err(AppError::Deploy("监听中断：WebSocket 连接已断开".into()));
                    }
                }
            }
        }
    }
}

fn format_duration(duration_ms: Option<i64>) -> String {
    match duration_ms {
        Some(ms) if ms >= 1000 => format!("{:.1} 秒", ms as f64 / 1000.0),
        Some(ms) if ms >= 0 => format!("{ms} ms"),
        _ => "-".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn format_deploy_markdown(
    project_name: &str,
    env_name: &str,
    script_name: &str,
    is_prod: bool,
    branch: &str,
    commit_short_sha: &str,
    commit_message: &str,
    commit_author: &str,
    server_label: &str,
    remote_dir: &str,
    health_check_url: Option<&str>,
    operator: &str,
    duration_ms: Option<i64>,
) -> String {
    let prod_tag = if is_prod { " `[正式环境]`" } else { "" };
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let duration_str = format_duration(duration_ms);
    let mut lines = vec![
        "### 🚀 FE Packing 部署完成".to_string(),
        format!("- **项目**：{project_name}"),
        format!("- **环境**：{env_name}{prod_tag} (`{script_name}`)"),
        format!("- **分支与版本**：`{branch}` @ `{commit_short_sha}`"),
        format!("- **提交说明**：{commit_message}（{commit_author}）"),
        format!("- **目标服务器**：{server_label}"),
        format!("- **远端目录**：`{remote_dir}`"),
        format!("- **耗时 / 操作人**：{duration_str} / {operator}"),
        format!("- **完成时间**：{now_str}"),
    ];
    if let Some(url) = health_check_url.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("- **访问/探活地址**：{url}"));
    }
    lines.join("\n")
}

#[allow(clippy::too_many_arguments)]
pub fn format_rollback_markdown(
    project_name: &str,
    env_name: &str,
    script_name: &str,
    is_prod: bool,
    server_label: &str,
    remote_dir: &str,
    operator: &str,
    duration_ms: Option<i64>,
) -> String {
    let prod_tag = if is_prod { " `[正式环境]`" } else { "" };
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let duration_str = format_duration(duration_ms);
    [
        "### ⏪ FE Packing 回滚完成".to_string(),
        format!("- **项目**：{project_name}"),
        format!("- **环境**：{env_name}{prod_tag} (`{script_name}`)"),
        format!("- **目标服务器**：{server_label}"),
        format!("- **远端目录**：`{remote_dir}`（已切换至 `-bak` 备份版本）"),
        format!("- **耗时 / 操作人**：{duration_str} / {operator}"),
        format!("- **完成时间**：{now_str}"),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_subscribe_and_send_frames_with_expected_schema() {
        let sub = build_subscribe_frame("req-1", "aib_xxx", "sec_yyy");
        assert_eq!(sub["cmd"], "aibot_subscribe");
        assert_eq!(sub["headers"]["req_id"], "req-1");
        assert_eq!(sub["body"]["bot_id"], "aib_xxx");
        assert_eq!(sub["body"]["secret"], "sec_yyy");

        let msg = build_send_msg_frame("req-2", "alice", 1, "### hi");
        assert_eq!(msg["cmd"], "aibot_send_msg");
        assert_eq!(msg["headers"]["req_id"], "req-2");
        assert_eq!(msg["body"]["chatid"], "alice");
        assert_eq!(msg["body"]["chat_type"], 1);
        assert_eq!(msg["body"]["msgtype"], "markdown");
        assert_eq!(msg["body"]["markdown"]["content"], "### hi");
    }

    #[test]
    fn parses_ack_and_extracts_single_and_group_chat_callbacks() {
        let ack_ok = json!({
            "headers": { "req_id": "req-1" },
            "errcode": 0,
            "errmsg": "ok"
        });
        assert_eq!(parse_ack_result(&ack_ok), Some((0, "ok".into())));

        let single_msg = json!({
            "cmd": "aibot_msg_callback",
            "body": {
                "chattype": "single",
                "from": { "userid": "zhangsan" },
                "msgtype": "text",
                "text": { "content": "hi" }
            }
        });
        let captured_single = extract_captured_chat(&single_msg).unwrap();
        assert_eq!(captured_single.chat_type, 1);
        assert_eq!(captured_single.chat_id, "zhangsan");
        assert_eq!(captured_single.sender_userid.as_deref(), Some("zhangsan"));

        let enter_chat_evt = json!({
            "cmd": "aibot_event_callback",
            "body": {
                "chattype": "single",
                "from": { "userid": "lisi" },
                "event": { "eventtype": "enter_chat" }
            }
        });
        let captured_evt = extract_captured_chat(&enter_chat_evt).unwrap();
        assert_eq!(captured_evt.chat_type, 1);
        assert_eq!(captured_evt.chat_id, "lisi");
        assert!(captured_evt.event_summary.contains("进入会话"));

        let group_msg = json!({
            "cmd": "aibot_msg_callback",
            "body": {
                "chattype": "group",
                "chatid": "wrGroupChat999",
                "from": { "userid": "wangwu" }
            }
        });
        let captured_group = extract_captured_chat(&group_msg).unwrap();
        assert_eq!(captured_group.chat_type, 2);
        assert_eq!(captured_group.chat_id, "wrGroupChat999");
        assert_eq!(captured_group.sender_userid.as_deref(), Some("wangwu"));
    }

    #[test]
    fn formats_deploy_markdown_cleanly() {
        let md = format_deploy_markdown(
            "demo-web-app",
            "测试环境",
            "build:test",
            false,
            "master",
            "5b58afd4",
            "fix(ui): update layout",
            "alice",
            "demo-test-server (10.0.0.10)",
            "/var/www/demo-web-app",
            Some("http://10.0.0.10:8080"),
            "Administrator",
            Some(3450),
        );
        assert!(md.contains("FE Packing 部署完成"));
        assert!(md.contains("demo-web-app"));
        assert!(md.contains("3.5 秒"));
        assert!(md.contains("http://10.0.0.10:8080"));
    }
}
