//! 外部异步告警通知分发器（Webhook / 飞书 / 钉钉 / Slack / 企业微信）。
//! 采用系统原生 `curl`（通过 stdin 传入 JSON，避免命令行参数泄露密钥与 payload），
//! 并内置 `ring` HMAC-SHA256 签名能力，零额外重型 HTTP 依赖。

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ring::hmac;
use tokio::io::AsyncWriteExt;
use zf_contracts::model::{
    NotificationChannelKind, NotificationChannelRecord, NotificationTestResult,
};

#[derive(Debug, Clone)]
pub struct ExternalAlertPayload {
    pub event_type: String,
    pub flow_id: String,
    pub workspace_name: String,
    pub title: String,
    pub summary: String,
}

pub fn build_channel_body(
    ch: &NotificationChannelRecord,
    alert: &ExternalAlertPayload,
) -> (serde_json::Value, Vec<(String, String)>) {
    let mut headers = Vec::new();
    let header_line = format!(
        "[ZeroFlow · {}] {}",
        alert.workspace_name, alert.title
    );
    let markdown_body = format!(
        "**{}**\n- Flow: `{}`\n- 事件: `{}`\n- 详情: {}",
        header_line, alert.flow_id, alert.event_type, alert.summary
    );

    let body = match ch.kind {
        NotificationChannelKind::Feishu => {
            let mut val = serde_json::json!({
                "msg_type": "text",
                "content": {
                    "text": format!("{}\nFlow: {}\n事件: {}\n{}", header_line, alert.flow_id, alert.event_type, alert.summary),
                }
            });
            if let Some(secret) = ch.secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let ts = unix_ts_secs();
                let sign_str = format!("{ts}\n{secret}");
                let key = hmac::Key::new(hmac::HMAC_SHA256, sign_str.as_bytes());
                let sig = hmac::sign(&key, b"");
                val["timestamp"] = serde_json::Value::String(ts.to_string());
                val["sign"] = serde_json::Value::String(encode_base64(sig.as_ref()));
            }
            val
        }
        NotificationChannelKind::Dingtalk => serde_json::json!({
            "msgtype": "markdown",
            "markdown": {
                "title": header_line,
                "text": markdown_body,
            }
        }),
        NotificationChannelKind::Slack => serde_json::json!({
            "text": format!("*{}*\n• Flow: `{}`\n• Event: `{}`\n{}", header_line, alert.flow_id, alert.event_type, alert.summary),
        }),
        NotificationChannelKind::Wecom => serde_json::json!({
            "msgtype": "markdown",
            "markdown": {
                "content": markdown_body,
            }
        }),
        NotificationChannelKind::Webhook => {
            let payload = serde_json::json!({
                "source": "zeroflow",
                "event": alert.event_type,
                "flow_id": alert.flow_id,
                "workspace": alert.workspace_name,
                "title": alert.title,
                "summary": alert.summary,
                "timestamp": chrono::Utc::now().to_rfc3339(),
            });
            if let Some(secret) = ch.secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let raw = serde_json::to_string(&payload).unwrap_or_default();
                let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
                let sig = hmac::sign(&key, raw.as_bytes());
                headers.push((
                    "X-ZeroFlow-Signature".to_string(),
                    format!("sha256={}", hex::encode(sig.as_ref())),
                ));
            }
            payload
        }
    };

    (body, headers)
}

pub fn channel_matches_event(ch: &NotificationChannelRecord, event_type: &str) -> bool {
    if !ch.enabled || ch.webhook_url.trim().is_empty() {
        return false;
    }
    if ch.events.is_empty() {
        return true;
    }
    let norm = event_type.to_ascii_lowercase();
    ch.events.iter().any(|ev| {
        let e = ev.trim().to_ascii_lowercase();
        e == "*" || e == norm || norm.contains(&e)
    })
}

pub async fn send_channel_alert(
    ch: &NotificationChannelRecord,
    alert: &ExternalAlertPayload,
) -> NotificationTestResult {
    let url = ch.webhook_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return NotificationTestResult {
            ok: false,
            latency_ms: 0,
            status_code: None,
            message: "Webhook URL 必须以 http:// 或 https:// 开头".into(),
        };
    }

    let (body, extra_headers) = build_channel_body(ch, alert);
    let body_bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(e) => {
            return NotificationTestResult {
                ok: false,
                latency_ms: 0,
                status_code: None,
                message: format!("序列化通知负载失败: {e}"),
            };
        }
    };

    let started = Instant::now();
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = tokio::process::Command::new(curl_bin);
    cmd.args([
        "--silent",
        "--show-error",
        "--max-time",
        "8",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-w",
        "\n%{http_code}",
        "--data-binary",
        "@-",
    ]);
    for (k, v) in extra_headers {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    cmd.arg(url)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return NotificationTestResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: None,
                message: format!("无法启动 `{curl_bin}` 发送 Webhook: {e}"),
            };
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&body_bytes).await;
        let _ = stdin.shutdown().await;
    }

    let output = match child.wait_with_output().await {
        Ok(o) => o,
        Err(e) => {
            return NotificationTestResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: None,
                message: format!("等待 Webhook 响应失败: {e}"),
            };
        }
    };

    let latency_ms = started.elapsed().as_millis() as u64;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status_code = stdout
        .lines()
        .last()
        .and_then(|l| l.trim().parse::<u16>().ok());
    let ok = output.status.success() && status_code.is_some_and(|c| (200..300).contains(&c));

    let msg = if ok {
        format!(
            "推送成功（HTTP {} · {}ms）",
            status_code.unwrap_or(200),
            latency_ms
        )
    } else if !stderr.trim().is_empty() {
        format!("推送失败：{}", stderr.trim())
    } else {
        format!(
            "远端返回 HTTP {}：{}",
            status_code.unwrap_or(0),
            stdout.lines().next().unwrap_or("").trim()
        )
    };

    NotificationTestResult {
        ok,
        latency_ms,
        status_code,
        message: msg,
    }
}

fn unix_ts_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_channel(kind: NotificationChannelKind) -> NotificationChannelRecord {
        NotificationChannelRecord {
            id: "ch-1".into(),
            name: "测试通道".into(),
            kind,
            webhook_url: "https://example.com/hook".into(),
            secret: Some("top-secret".into()),
            enabled: true,
            events: vec!["approval".into(), "failed".into()],
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn formats_feishu_and_webhook_with_hmac_signatures() {
        let alert = ExternalAlertPayload {
            event_type: "approval_requested".into(),
            flow_id: "flow-1".into(),
            workspace_name: "ZeroFlow".into(),
            title: "待确认动态计划".into(),
            summary: "dev-tasks 等待审批".into(),
        };
        let feishu = sample_channel(NotificationChannelKind::Feishu);
        let (f_body, _) = build_channel_body(&feishu, &alert);
        assert_eq!(f_body["msg_type"], "text");
        assert!(f_body["sign"].as_str().is_some_and(|s| !s.is_empty()));

        let webhook = sample_channel(NotificationChannelKind::Webhook);
        let (w_body, w_headers) = build_channel_body(&webhook, &alert);
        assert_eq!(w_body["source"], "zeroflow");
        assert!(w_headers
            .iter()
            .any(|(k, v)| k == "X-ZeroFlow-Signature" && v.starts_with("sha256=")));
    }

    #[test]
    fn matches_event_filters_correctly() {
        let ch = sample_channel(NotificationChannelKind::Slack);
        assert!(channel_matches_event(&ch, "approval_requested"));
        assert!(channel_matches_event(&ch, "node_failed"));
        assert!(!channel_matches_event(&ch, "flow_completed"));
    }
}
