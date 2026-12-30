//! `BotPolicyGuard` 四级风险确定性权限护栏（L0–L3）与审计落库。
//!
//! 硬性安全红线：
//! - 先校验 `scopes.workspaces` / `scopes.workflows` 白名单，越界直接 `Deny`；
//! - `RiskLevel::L3`（破坏性或安全底线操作）**绝对禁止静默 `Allow`**，即使配置误写为 `allow` 也会强制降级为 `Confirm`；
//! - 所有判定结果统一写入 SQLite `bot_audit_logs`。

use chrono::Utc;
use uuid::Uuid;
use zf_contracts::bot::{AutonomyDecision, BotAuditLogRecord, BotConfig, RiskLevel};
use zf_store::Store;

/// 权限判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCheckResult {
    pub decision: AutonomyDecision,
    pub risk_level: RiskLevel,
    pub reason: String,
    pub audit_id: String,
}

/// 根据原子动作名返回默认风险等级。
pub fn default_risk_level(action: &str) -> RiskLevel {
    match action.trim().to_ascii_lowercase().as_str() {
        "read_state" | "list_flows" | "inspect_flow" | "read_artifact" | "health" | "metrics"
        | "audit" => RiskLevel::L0,
        "write_memory"
        | "manage_action_items"
        | "start_plain_chat"
        | "propose_workflow_edit"
        | "create_room"
        | "delegate_to_bot" => RiskLevel::L1,
        "start_workflow"
        | "steer_workflow"
        | "submit_approval"
        | "publish_workflow_edit"
        | "create_external_group"
        | "send_external_message"
        | "invite_external_member" => RiskLevel::L2,
        "delete_resources" | "delete_workspace" | "delete_flow" | "modify_security_floor"
        | "modify_bot_autonomy" => RiskLevel::L3,
        _ => RiskLevel::L2,
    }
}

fn scope_allows(allowlist: &[String], target: &str) -> bool {
    if allowlist.is_empty() {
        return false;
    }
    allowlist.iter().any(|entry| {
        let e = entry.trim();
        e == "*" || e == target
    })
}

pub struct BotPolicyGuard;

impl BotPolicyGuard {
    /// 评估一次 Bot 动作是否允许执行，并将决策强制记录到 `bot_audit_logs`。
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_and_audit(
        store: &Store,
        cfg: &BotConfig,
        action: &str,
        risk_override: Option<RiskLevel>,
        target_workspace: Option<&str>,
        target_workflow: Option<&str>,
        target_ref: Option<&str>,
        payload_summary: &str,
    ) -> Result<PolicyCheckResult, String> {
        let risk = risk_override.unwrap_or_else(|| default_risk_level(action));

        let (decision, reason) = if let Some(ws) = target_workspace.filter(|s| !s.is_empty()) {
            if !scope_allows(&cfg.scopes.workspaces, ws) {
                (
                    AutonomyDecision::Deny,
                    format!("工作区 `{ws}` 不在 Bot `{}` 的 scopes.workspaces 白名单内", cfg.id),
                )
            } else if let Some(wf) = target_workflow.filter(|s| !s.is_empty()) {
                if !scope_allows(&cfg.scopes.workflows, wf) {
                    (
                        AutonomyDecision::Deny,
                        format!("工作流 `{wf}` 不在 Bot `{}` 的 scopes.workflows 白名单内", cfg.id),
                    )
                } else {
                    resolve_autonomy(cfg, action, risk)
                }
            } else {
                resolve_autonomy(cfg, action, risk)
            }
        } else if let Some(wf) = target_workflow.filter(|s| !s.is_empty()) {
            if !scope_allows(&cfg.scopes.workflows, wf) {
                (
                    AutonomyDecision::Deny,
                    format!("工作流 `{wf}` 不在 Bot `{}` 的 scopes.workflows 白名单内", cfg.id),
                )
            } else {
                resolve_autonomy(cfg, action, risk)
            }
        } else {
            resolve_autonomy(cfg, action, risk)
        };

        let decision_str = match decision {
            AutonomyDecision::Allow => "allow",
            AutonomyDecision::Confirm => "confirm",
            AutonomyDecision::Deny => "deny",
        };
        let audit_id = format!("aud-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let record = BotAuditLogRecord {
            id: audit_id.clone(),
            bot_id: cfg.id.clone(),
            action: action.to_string(),
            risk_level: risk,
            decision: decision_str.to_string(),
            target_ref: target_ref.map(ToString::to_string),
            payload_summary: payload_summary.chars().take(512).collect(),
            created_at: Utc::now().to_rfc3339(),
        };
        store
            .insert_bot_audit_log(&record)
            .map_err(|e| format!("写入 Bot 审计日志失败: {e}"))?;

        Ok(PolicyCheckResult {
            decision,
            risk_level: risk,
            reason,
            audit_id,
        })
    }
}

fn resolve_autonomy(cfg: &BotConfig, action: &str, risk: RiskLevel) -> (AutonomyDecision, String) {
    let configured = cfg.autonomy.decision_for(action).unwrap_or(match risk {
        RiskLevel::L0 | RiskLevel::L1 => AutonomyDecision::Allow,
        RiskLevel::L2 => AutonomyDecision::Confirm,
        RiskLevel::L3 => AutonomyDecision::Deny,
    });

    // L3 安全底线硬约束：即使配置误写为 allow 也禁止静默放行
    if risk == RiskLevel::L3 && configured == AutonomyDecision::Allow {
        return (
            AutonomyDecision::Confirm,
            format!("动作 `{action}` 属于 L3 高危底线操作，强制降级为人工确认"),
        );
    }

    let reason = match configured {
        AutonomyDecision::Allow => format!("策略允许动作 `{action}`"),
        AutonomyDecision::Confirm => format!("策略要求人工确认动作 `{action}`"),
        AutonomyDecision::Deny => format!("策略禁止动作 `{action}`"),
    };
    (configured, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_guard_enforces_scope_and_l3_floor_and_audits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();

        let mut cfg = BotConfig::new_blank("guard-bot", "守卫测试");
        cfg.scopes.workspaces = vec!["ws-allowed".into()];
        cfg.autonomy.delete_resources = AutonomyDecision::Allow; // 故意配置为 allow 验证 L3 硬拦截

        // 必须先写入 bots 表以满足外键约束
        let now = Utc::now().to_rfc3339();
        store
            .upsert_bot(&zf_store::BotSummaryRecord {
                id: cfg.id.clone(),
                name: cfg.name.clone(),
                description: String::new(),
                avatar: None,
                enabled: true,
                tags: vec![],
                runtime_id: None,
                model: None,
                config_path: "/tmp/bot.toml".into(),
                config_hash: "h".into(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        // 1. 工作区越界直接 Deny
        let r1 = BotPolicyGuard::evaluate_and_audit(
            &store,
            &cfg,
            "read_state",
            None,
            Some("ws-forbidden"),
            None,
            Some("ws-forbidden"),
            "跨工作区读取",
        )
        .unwrap();
        assert_eq!(r1.decision, AutonomyDecision::Deny);

        // 2. L3 操作即便配置 allow 也强制降级 Confirm
        let r2 = BotPolicyGuard::evaluate_and_audit(
            &store,
            &cfg,
            "delete_resources",
            None,
            Some("ws-allowed"),
            None,
            Some("flow-1"),
            "删除资源",
        )
        .unwrap();
        assert_eq!(r2.risk_level, RiskLevel::L3);
        assert_eq!(r2.decision, AutonomyDecision::Confirm);

        // 3. L0 白名单内正常 Allow
        let r3 = BotPolicyGuard::evaluate_and_audit(
            &store,
            &cfg,
            "read_state",
            None,
            Some("ws-allowed"),
            None,
            None,
            "查询状态",
        )
        .unwrap();
        assert_eq!(r3.decision, AutonomyDecision::Allow);

        assert_eq!(store.list_bot_audit_logs("guard-bot", 10).unwrap().len(), 3);
    }
}
