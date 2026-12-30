//! ZeroFlow v8.0 M4：Bot 策略检查 RPC 与工作流优化闭环（联动 Fleet Audit / RSI / Studio Copilot / DAG 校验）。

use serde::{Deserialize, Serialize};
use zf_bot::BotPolicyGuard;
use zf_contracts::bot::{AutonomyDecision, BotWorkflowBindingMode, RiskLevel};
use zf_contracts::model::StudioCopilotRequest;
use zpf_sdk::InvokeOpts;

use crate::state::WorkbenchBackend;

/// 策略检查响应（供 `zf ctl --as-bot` 与前端调用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotPolicyCheckDto {
    /// `allow` | `confirm` | `deny`
    pub decision: String,
    pub risk_level: RiskLevel,
    pub reason: String,
    pub audit_id: String,
}

/// 工作流优化体检报告 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowOptimizationReportDto {
    pub bot_id: String,
    pub workflow_id: String,
    pub audit_first_pass_rate: f64,
    pub audit_total_runs: usize,
    pub top_incident_count: usize,
    pub open_rsi_proposals: usize,
    pub summary: String,
    pub engine_used: String,
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
    pub validation_ok: bool,
    pub validation_errors: Vec<String>,
    pub proposed_yaml: String,
}

impl WorkbenchBackend {
    /// 执行一次受审计的 `BotPolicyGuard` 策略判定。
    pub fn svc_bot_policy_check(
        &self,
        bot_id: &str,
        action: &str,
        target_workspace: Option<&str>,
        target_workflow: Option<&str>,
        target_ref: Option<&str>,
        summary: &str,
    ) -> Result<BotPolicyCheckDto, String> {
        let cfg = self.bots.get_bot_config(bot_id)?;
        let res = BotPolicyGuard::evaluate_and_audit(
            &self.store,
            &cfg,
            action,
            None,
            target_workspace,
            target_workflow,
            target_ref,
            summary,
        )?;
        let decision = match res.decision {
            AutonomyDecision::Allow => "allow",
            AutonomyDecision::Confirm => "confirm",
            AutonomyDecision::Deny => "deny",
        };
        Ok(BotPolicyCheckDto {
            decision: decision.to_string(),
            risk_level: res.risk_level,
            reason: res.reason,
            audit_id: res.audit_id,
        })
    }

    /// 工作流优化闭环：
    /// 1. 经 `BotPolicyGuard` 校验 `propose_workflow_edit` 与 `scopes.workflows`；
    /// 2. 聚合 Fleet Audit 量化指标与待审 RSI 提案；
    /// 3. 调用 Studio Copilot 合成优化后 YAML 草案并执行静态 DAG 校验；
    /// 4. 若该 Bot 绑定了 `optimizer` 模式且配置了飞书 `notify_target`，同步推送摘要。
    pub async fn svc_bot_optimize_workflow(
        &self,
        bot_id: &str,
        workflow_id: &str,
        instruction: Option<&str>,
        current_yaml_override: Option<&str>,
        runtime_id_override: Option<&str>,
    ) -> Result<WorkflowOptimizationReportDto, String> {
        let cfg = self.bots.get_bot_config(bot_id)?;
        let check = BotPolicyGuard::evaluate_and_audit(
            &self.store,
            &cfg,
            "propose_workflow_edit",
            Some(RiskLevel::L1),
            None,
            Some(workflow_id),
            Some(workflow_id),
            instruction.unwrap_or("执行工作流优化体检"),
        )?;
        if check.decision == AutonomyDecision::Deny {
            return Err(check.reason);
        }

        let audit = self
            .svc_get_fleet_audit(None, Some(workflow_id), None, None, None)
            .await?;
        let rsi_list = self
            .svc_list_rsi_proposals(None, Some("proposed"), Some(20))
            .unwrap_or_default();

        // 若未显式传入 YAML，尝试从本地市场查找对应工作流定义
        let current_yaml = match current_yaml_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(y) => Some(y.to_string()),
            None => self.lookup_market_yaml_by_workflow_id(workflow_id),
        };

        let mut merged_instruction = instruction
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("请基于审计指标与常见返工热点优化工作流结构、门禁与自愈容错策略")
            .to_string();
        merged_instruction.push_str(&format!(
            "\n\n[量化证据] flows={}, 节点首次通过率={:.1}%, incidents={}, 待审 RSI 提案={}",
            audit.report.flows_count,
            audit.report.node_first_pass_rate * 100.0,
            audit.report.total_incidents,
            rsi_list.len()
        ));

        let copilot_res = self
            .svc_studio_copilot_generate(&StudioCopilotRequest {
                instruction: merged_instruction,
                current_yaml,
                runtime_id: runtime_id_override
                    .map(ToString::to_string)
                    .or_else(|| cfg.execution.runtime_id.clone()),
                model_id: cfg.execution.model.clone(),
                prefer_llm: false,
            })
            .await?;

        let val_res = self.svc_validate_workflow_yaml(&copilot_res.proposed_yaml);
        let validation_errors = val_res
            .error
            .into_iter()
            .collect::<Vec<_>>();

        let report = WorkflowOptimizationReportDto {
            bot_id: bot_id.to_string(),
            workflow_id: workflow_id.to_string(),
            audit_first_pass_rate: audit.report.node_first_pass_rate,
            audit_total_runs: audit.report.flows_count,
            top_incident_count: audit.report.total_incidents,
            open_rsi_proposals: rsi_list.len(),
            summary: copilot_res.summary,
            engine_used: copilot_res.engine_used,
            changes: copilot_res.changes,
            warnings: copilot_res.warnings,
            validation_ok: val_res.valid,
            validation_errors,
            proposed_yaml: copilot_res.proposed_yaml,
        };

        // 若存在 optimizer 绑定且指定了飞书通道通知目标，则异步推送精简摘要
        let notify_targets: Vec<String> = cfg
            .workflow_bindings
            .iter()
            .filter(|wb| {
                wb.enabled
                    && wb.mode == BotWorkflowBindingMode::Optimizer
                    && (wb.workflow_id == "*" || wb.workflow_id == workflow_id)
            })
            .filter_map(|wb| wb.notify_target.clone())
            .collect();
        if !notify_targets.is_empty() {
            let notice = format!(
                "[ZeroFlow 优化体检 · {}]\n工作流：{}\n首次通过率：{:.1}% | Incidents：{} | 待审 RSI：{}\n校验：{}\n摘要：{}",
                cfg.name,
                workflow_id,
                report.audit_first_pass_rate * 100.0,
                report.top_incident_count,
                report.open_rsi_proposals,
                if report.validation_ok { "通过" } else { "未通过" },
                report.summary
            );
            for target in notify_targets {
                if let Some(rest) = target.strip_prefix("channel:") {
                    if let Some((acc_id, chat_id)) = rest.split_once(':') {
                        if let Ok(Some(acc)) = self.store.get_channel_account(acc_id.trim()) {
                            if let Ok(adapter) = self.zpf_host.channel_adapter(&acc.kind) {
                                let _ = adapter
                                    .send_message(
                                        acc.id,
                                        chat_id.trim().to_string(),
                                        serde_json::json!({ "text": notice }).to_string(),
                                        InvokeOpts::default(),
                                    )
                                    .await;
                            }
                        }
                    }
                }
            }
        }

        Ok(report)
    }

    fn lookup_market_yaml_by_workflow_id(&self, workflow_id: &str) -> Option<String> {
        let plugins = self.store.list_asset_plugins().ok()?;
        for p in plugins {
            let root = std::path::PathBuf::from(&p.install_dir);
            if p.plugin_id == workflow_id {
                let candidate = root.join("workflow.zf.yaml");
                if candidate.is_file() {
                    return std::fs::read_to_string(candidate).ok();
                }
            }
            let wf_dir = root.join("workflows");
            if wf_dir.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&wf_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        if path.is_file() && fname.contains(workflow_id) && fname.ends_with(".yaml") {
                            return std::fs::read_to_string(path).ok();
                        }
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::resolve_or_materialize_builtins_root;
    use zf_bot::CreateBotInput;

    #[tokio::test]
    async fn optimize_workflow_respects_scope_and_returns_valid_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, builtins).await.unwrap();

        backend
            .bots
            .create_bot(CreateBotInput {
                id: "opt-bot".into(),
                name: "优化助手".into(),
                ..Default::default()
            })
            .unwrap();

        // 1. 正常优化体检返回合法 DAG YAML
        let report = backend
            .svc_bot_optimize_workflow(
                "opt-bot",
                "demo-wf",
                Some("开启无人值守过夜自愈策略"),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(report.validation_ok);
        assert!(report.proposed_yaml.contains("schema: zeroflow/v1"));
        assert!(!report.summary.is_empty());

        // 2. 限制 scopes.workflows 后越界必须拒绝
        let mut cfg = backend.bots.get_bot_config("opt-bot").unwrap();
        cfg.scopes.workflows = vec!["allowed-only".into()];
        backend.bots.update_bot_config(cfg).unwrap();

        let err = backend
            .svc_bot_optimize_workflow("opt-bot", "forbidden-wf", None, None, None)
            .await
            .unwrap_err();
        assert!(err.contains("白名单"));
    }
}
