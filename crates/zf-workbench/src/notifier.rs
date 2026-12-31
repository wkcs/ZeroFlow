//! 运维与度量 IM 渠道告警直发分发器（复用全局 `zeroflow:channel` 插件账号，不经过 AI 推理，零 Token 消耗）。
//! 允许直接选用已被 Bot 绑定的 IM 账号向指定群聊或用户发送纯文本工作流告警与通知。

use std::time::Instant;

use zf_bot::ChannelGateway;
use zf_contracts::model::{NotificationChannelRecord, NotificationTestResult};

#[derive(Debug, Clone)]
pub struct ExternalAlertPayload {
    pub event_type: String,
    pub flow_id: String,
    pub workspace_name: String,
    pub title: String,
    pub summary: String,
}

/// 将工作流告警格式化为清晰简洁的纯文本 IM 消息（不经 LLM 改写）。
pub fn format_im_alert_text(alert: &ExternalAlertPayload) -> String {
    format!(
        "[ZeroFlow · {}] {}\n工作流：{}\n事件：{}\n详情：{}",
        alert.workspace_name, alert.title, alert.flow_id, alert.event_type, alert.summary
    )
}

/// 判断某条 IM 告警通知规则是否启用、配置完整且匹配当前事件类型。
pub fn channel_matches_event(ch: &NotificationChannelRecord, event_type: &str) -> bool {
    if !ch.enabled
        || ch.channel_account_id.trim().is_empty()
        || ch.target_id.trim().is_empty()
    {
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

/// 通过 `ChannelGateway` 使用全局 IM 通道账号直接发送告警消息（不经过 AI，且不受 Bot 独占绑定限制）。
pub async fn send_im_channel_alert(
    channels: &ChannelGateway,
    ch: &NotificationChannelRecord,
    alert: &ExternalAlertPayload,
) -> NotificationTestResult {
    let account_id = ch.channel_account_id.trim();
    let target_id = ch.target_id.trim();
    if account_id.is_empty() {
        return NotificationTestResult {
            ok: false,
            latency_ms: 0,
            status_code: None,
            message: "未绑定全局 IM 通道账号".into(),
        };
    }
    if target_id.is_empty() {
        return NotificationTestResult {
            ok: false,
            latency_ms: 0,
            status_code: None,
            message: "推送目标会话或用户 ID 不能为空".into(),
        };
    }

    let text = format_im_alert_text(alert);
    let started = Instant::now();
    match channels
        .send_direct_message(account_id, target_id, &text)
        .await
    {
        Ok(mid) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            NotificationTestResult {
                ok: true,
                latency_ms,
                status_code: None,
                message: format!("IM 告警推送成功（{}ms，消息 ID: {}）", latency_ms, mid),
            }
        }
        Err(err) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            NotificationTestResult {
                ok: false,
                latency_ms,
                status_code: None,
                message: format!("IM 告警推送失败：{err}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::model::NotificationChannelKind;

    fn sample_channel(account_id: &str, target_id: &str) -> NotificationChannelRecord {
        NotificationChannelRecord {
            id: "ch-im-1".into(),
            name: "研发值守群".into(),
            kind: NotificationChannelKind::ImChannel,
            channel_account_id: account_id.into(),
            target_id: target_id.into(),
            target_label: Some("研发值守飞书群".into()),
            webhook_url: String::new(),
            secret: None,
            enabled: true,
            events: vec!["approval".into(), "failed".into()],
            created_at: "2026-12-31T00:00:00Z".into(),
            updated_at: "2026-12-31T00:00:00Z".into(),
        }
    }

    #[test]
    fn formats_im_alert_text_cleanly() {
        let alert = ExternalAlertPayload {
            event_type: "approval_requested".into(),
            flow_id: "flow-1".into(),
            workspace_name: "ZeroFlow".into(),
            title: "待确认动态计划".into(),
            summary: "dev-tasks 等待审批".into(),
        };
        let text = format_im_alert_text(&alert);
        assert!(text.contains("[ZeroFlow · ZeroFlow] 待确认动态计划"));
        assert!(text.contains("工作流：flow-1"));
        assert!(text.contains("事件：approval_requested"));
        assert!(text.contains("详情：dev-tasks 等待审批"));
    }

    #[test]
    fn matches_event_filters_and_requires_im_target() {
        let ch = sample_channel("feishu-ops-app", "oc_duty_01");
        assert!(channel_matches_event(&ch, "approval_requested"));
        assert!(channel_matches_event(&ch, "node_failed"));
        assert!(!channel_matches_event(&ch, "flow_completed"));

        let missing_acc = sample_channel("", "oc_duty_01");
        assert!(!channel_matches_event(&missing_acc, "approval_requested"));

        let missing_target = sample_channel("feishu-ops-app", "   ");
        assert!(!channel_matches_event(&missing_target, "approval_requested"));
    }
}
