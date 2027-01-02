//! 多运行时适配 v3 Phase 3A 原生会话操作服务方法与 DTO：
//! 独立承接 8 项新增原生会话控制能力与原生分叉升级委托，严守 `service.rs` 文件行数棘轮。
//!
//! 涵盖：
//! - `svc_get_flow_runtime_v3_state`
//! - `svc_compact_orchestrator_session`（绑定实时 `make_delta_callback()` 推送 `compaction_status` 与 `context_usage`）
//! - `svc_set_orchestrator_auto_compaction`
//! - `svc_rewind_orchestrator_turn_v3`
//! - `svc_fork_orchestrator_turn_with_title`（统一覆盖 Workflow 与 PlainChat，并绑定新原生 `vendor_session_id`）
//! - `svc_ask_side_question`（零污染主会话，绝不广播 `flow-updated`）
//! - `svc_enqueue_native_followup`（仅接受受控 `ChatAttachmentInput`，由编排层预校验能力与会话后再写金库）
//! - `svc_configure_native_queue`
//! - `svc_get_session_turn_diffs`（边界解析 `files_json` 为强类型 `FileDiffEntryDto` 数组）

use serde::{Deserialize, Serialize};
use zf_contracts::dsl::is_plain_chat_workflow_id;
use zf_contracts::zeroflow_runtime::types::{QueueDeliveryMode, RewindAction, SideQuestionTurn};
use zf_orchestrator::{
    ChatAttachmentInput, FlowRuntimeV3State, RewindOrchestratorOutcome, SideQuestionOutcome,
};
use zf_store::{FlowRecord, TurnDiffRecord};

use crate::state::WorkbenchBackend;

/// 原生支线问答（`/btw`）单条历史轮次 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideQuestionTurnDto {
    pub role: String,
    pub content: String,
}

/// 运行时原生轮次 Diff 单文件条目 DTO（与流式 `turn_diff` 载荷和前端 `FileDiffEntry` 1:1 对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffEntryDto {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    pub unified_diff: String,
    pub additions: u32,
    pub deletions: u32,
}

/// 运行时原生轮次/会话 Diff 记录 DTO（同时暴露边界预解析的强类型 `files` 与原始 `files_json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnDiffRecordDto {
    pub flow_id: String,
    pub scope_key: String,
    pub turn_id: String,
    pub runtime_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_diff: Option<String>,
    #[serde(default)]
    pub files: Vec<FileDiffEntryDto>,
    #[serde(default)]
    pub files_json: String,
    #[serde(default)]
    pub is_cumulative: bool,
    pub updated_at: String,
}

impl From<TurnDiffRecord> for TurnDiffRecordDto {
    fn from(r: TurnDiffRecord) -> Self {
        let files = serde_json::from_str::<Vec<FileDiffEntryDto>>(&r.files_json).unwrap_or_default();
        Self {
            flow_id: r.flow_id,
            scope_key: r.scope_key,
            turn_id: r.turn_id,
            runtime_id: r.runtime_id,
            unified_diff: r.unified_diff,
            files,
            files_json: r.files_json,
            is_cumulative: r.is_cumulative,
            updated_at: r.updated_at,
        }
    }
}

/// 边界严格校验原生回退动作枚举字符串（仅接受 `apply` / `stage` / `unrevert` / `commit`）。
pub fn parse_rewind_action(raw: &str) -> Result<RewindAction, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "apply" => Ok(RewindAction::Apply),
        "stage" => Ok(RewindAction::Stage),
        "unrevert" => Ok(RewindAction::Unrevert),
        "commit" => Ok(RewindAction::Commit),
        other => Err(format!(
            "非法的原生回退动作 `{other}`，仅允许 apply / stage / unrevert / commit"
        )),
    }
}

/// 边界严格校验原生队列投放模式字符串（仅接受 `one-at-a-time` / `all`）。
pub fn parse_queue_delivery_mode(raw: &str) -> Result<QueueDeliveryMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "one-at-a-time" | "one_at_a_time" => Ok(QueueDeliveryMode::OneAtATime),
        "all" => Ok(QueueDeliveryMode::All),
        other => Err(format!(
            "非法的原生队列投放模式 `{other}`，仅允许 one-at-a-time / all"
        )),
    }
}

fn parse_side_question_history(
    history: Vec<SideQuestionTurnDto>,
) -> Result<Vec<SideQuestionTurn>, String> {
    let mut out = Vec::with_capacity(history.len());
    for turn in history {
        let role_raw = turn.role.trim();
        let role = if role_raw.eq_ignore_ascii_case("assistant") {
            "assistant".to_string()
        } else if role_raw.eq_ignore_ascii_case("user") || role_raw.eq_ignore_ascii_case("human") {
            "user".to_string()
        } else {
            return Err(format!(
                "非法的支线历史角色 `{role_raw}`，仅允许 user / assistant"
            ));
        };
        out.push(SideQuestionTurn {
            role,
            content: turn.content,
        });
    }
    Ok(out)
}

impl WorkbenchBackend {
    /// 读取指定 Flow 编排会话的 Phase 3A 原生状态全量快照（上下文占用、自动压缩开关、队列模式、暂存态与检查点映射）。
    pub async fn svc_get_flow_runtime_v3_state(
        &self,
        flow_id: &str,
    ) -> Result<FlowRuntimeV3State, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.get_flow_runtime_v3_state(fid)
            .map_err(|e| e.to_string())
    }

    /// 触发指定 Flow 活跃运行时的原生上下文压缩，并挂接实时 delta 回调以向桌面与远端实时推送 `compaction_status` 和 `context_usage`。
    /// （成功后的 `zeroflow://flow-updated` 由编排层 `notify_flow_updated` 统一广播，避免双发。）
    pub async fn svc_compact_orchestrator_session(
        &self,
        flow_id: &str,
        instructions: Option<String>,
    ) -> Result<(), String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        orch.compact_orchestrator_session_with_delta(fid, instructions, Some(cb))
            .await
            .map_err(|e| e.to_string())
    }

    /// 切换指定 Flow 活跃运行时的原生自动上下文压缩开关并持久化写回。
    pub async fn svc_set_orchestrator_auto_compaction(
        &self,
        flow_id: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.set_orchestrator_auto_compaction(fid, enabled)
            .await
            .map_err(|e| e.to_string())
    }

    /// 三级能力驱动的原生编排会话回退（严格禁止 `rewind=none` 假回退，支持 `apply` / `stage` / `unrevert` / `commit`）。
    pub async fn svc_rewind_orchestrator_turn_v3(
        &self,
        flow_id: &str,
        target_transcript_id: i64,
        revert_files: bool,
        action: &str,
    ) -> Result<RewindOrchestratorOutcome, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let parsed_action = parse_rewind_action(action)?;
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.rewind_orchestrator_turn_v3(fid, target_transcript_id, revert_files, parsed_action)
            .await
            .map_err(|e| e.to_string())
    }

    /// 从指定编排轮次发起原生会话分叉（薄委托至 `OrchestratorService::fork_orchestrator_turn_v3`，
    /// 同时兼容 Workflow 编排对话与 PlainChat，并为新分支绑定厂商原生 `vendor_session_id`）。
    pub async fn svc_fork_orchestrator_turn_with_title(
        &self,
        workspace_id: &str,
        flow_id: &str,
        transcript_item_id: i64,
        new_title: Option<String>,
    ) -> Result<FlowRecord, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let ws_opt = (!workspace_id.trim().is_empty()).then_some(workspace_id);
        let ws_id = self.resolve_flow_workspace_id(fid, ws_opt)?;
        let (engine, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        let outcome = orch
            .fork_orchestrator_turn_v3(fid, transcript_item_id, new_title)
            .await
            .map_err(|e| e.to_string())?;
        // 若冷重启后 Workflow 分支尚未绑定持久化工作流资产包，补齐挂载确保后续节点调度完整
        if !is_plain_chat_workflow_id(&outcome.flow.workflow_id)
            && engine.flow_package_root(&outcome.flow.flow_id).is_none()
        {
            if let Ok((_, pkg_dir)) = self.market.ensure_installed_persistent(
                &outcome.flow.workflow_id,
                Some(&outcome.flow.workflow_version),
                &self.workflows_dir(),
            ) {
                let _ = engine.attach_flow_package(&outcome.flow.flow_id, &pkg_dir);
            }
        }
        Ok(outcome.flow)
    }

    /// 执行原生 `/btw` 支线问答（`native` 直调或 `ephemeral-fork` 临时只读分叉；零污染主会话，不广播主会话变更）。
    pub async fn svc_ask_side_question(
        &self,
        flow_id: &str,
        question: &str,
        history: Vec<SideQuestionTurnDto>,
    ) -> Result<SideQuestionOutcome, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        if question.trim().is_empty() {
            return Err("支线问题不能为空".to_string());
        }
        let wit_history = parse_side_question_history(history)?;
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.ask_side_question(fid, question.to_string(), wit_history)
            .await
            .map_err(|e| e.to_string())
    }

    /// 向支持原生跟进消息队列的运行时投递跟进消息（仅接受受控 `ChatAttachmentInput`，
    /// 彻底杜绝外部任意磁盘路径注入；先在编排层完成能力与会话校验后再写入金库，零孤儿附件）。
    pub async fn svc_enqueue_native_followup(
        &self,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
    ) -> Result<(), String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        if message.trim().is_empty() && attachments.is_empty() {
            return Err("跟进消息内容与附件不能同时为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.enqueue_native_followup_with_uploads(fid, message, attachments)
            .await
            .map_err(|e| e.to_string())
    }

    /// 配置运行时原生队列投放策略（`one-at-a-time` / `all` 与可选清空）并持久化写回。
    pub async fn svc_configure_native_queue(
        &self,
        flow_id: &str,
        steering_mode: Option<&str>,
        followup_mode: Option<&str>,
        clear: bool,
    ) -> Result<(), String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let parsed_steering = match steering_mode.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(parse_queue_delivery_mode(raw)?),
            None => None,
        };
        let parsed_followup = match followup_mode.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(parse_queue_delivery_mode(raw)?),
            None => None,
        };
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.configure_native_queue(fid, parsed_steering, parsed_followup, clear)
            .await
            .map_err(|e| e.to_string())
    }

    /// 查询指定 Flow 编排会话的原生轮次/会话 Diff（合并热会话与 SQLite 持久化记录并解析文件条目）。
    pub async fn svc_get_session_turn_diffs(
        &self,
        flow_id: &str,
    ) -> Result<Vec<TurnDiffRecordDto>, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        let diffs = orch
            .get_session_turn_diffs(fid)
            .await
            .map_err(|e| e.to_string())?;
        Ok(diffs.into_iter().map(Into::into).collect())
    }
}
