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
//! - `svc_enqueue_native_followup`（支持 Base64 上传附件安全落盘金库与已物化附件路径）
//! - `svc_configure_native_queue`
//! - `svc_get_session_turn_diffs`（边界解析 `files_json` 为强类型 `FileDiffEntryDto` 数组）

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use zf_contracts::dsl::is_plain_chat_workflow_id;
use zf_contracts::zeroflow_runtime::types::{
    AttachmentItem, QueueDeliveryMode, RewindAction, SideQuestionTurn,
};
use zf_orchestrator::{
    ChatAttachmentInput, FlowRuntimeV3State, RewindOrchestratorOutcome, SideQuestionOutcome,
};
use zf_store::{FlowRecord, TurnDiffRecord};

use crate::state::WorkbenchBackend;

const MAX_FOLLOWUP_ATTACHMENTS: usize = 16;
const MAX_FOLLOWUP_ATTACHMENT_BYTES: usize = 15 * 1024 * 1024;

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

/// 原生跟进消息附件入参：兼容前端直传 `ChatAttachmentInput`（安全落盘金库）与已物化磁盘路径附件项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NativeFollowupAttachmentInput {
    /// 已物化路径的原生附件项（需显式携带 `path` 字段）。
    Materialized {
        name: String,
        #[serde(default)]
        mime: String,
        path: String,
        #[serde(default)]
        size_bytes: u64,
        #[serde(default)]
        is_image: bool,
    },
    /// 前端聊天上传格式（含 Base64 数据，由服务端解码并写入 Flow 金库后转为 `AttachmentItem`）。
    Upload(ChatAttachmentInput),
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

fn strip_data_url_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix("data:") {
        if let Some((_, payload)) = rest.split_once(",") {
            return payload;
        }
    }
    raw
}

fn sanitize_followup_filename(name: &str, is_image: bool, idx: usize) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        if is_image {
            format!("image_{idx}.png")
        } else {
            format!("attachment_{idx}.bin")
        }
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn infer_followup_mime(name: &str, raw_mime: &str) -> String {
    let m = raw_mime.trim();
    if !m.is_empty() {
        return m.to_string();
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png".into()
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg".into()
    } else if lower.ends_with(".webp") {
        "image/webp".into()
    } else if lower.ends_with(".gif") {
        "image/gif".into()
    } else if lower.ends_with(".json") {
        "application/json".into()
    } else if lower.ends_with(".md") {
        "text/markdown".into()
    } else {
        "application/octet-stream".into()
    }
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
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", fid.to_string());
        Ok(())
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
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", fid.to_string());
        Ok(())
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
        let outcome = orch
            .rewind_orchestrator_turn_v3(fid, target_transcript_id, revert_files, parsed_action)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", fid.to_string());
        Ok(outcome)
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
        self.emit_event("zeroflow://flow-updated", outcome.flow.flow_id.clone());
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

    /// 向支持原生跟进消息队列的运行时投递跟进消息（如 Pi `follow_up`），并在服务端安全物化上传附件。
    pub async fn svc_enqueue_native_followup(
        &self,
        flow_id: &str,
        message: &str,
        attachments: Vec<NativeFollowupAttachmentInput>,
    ) -> Result<(), String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        if message.trim().is_empty() && attachments.is_empty() {
            return Err("跟进消息内容与附件不能同时为空".to_string());
        }
        if attachments.len() > MAX_FOLLOWUP_ATTACHMENTS {
            return Err(format!(
                "单条跟进消息最多支持 {MAX_FOLLOWUP_ATTACHMENTS} 个附件（当前 {} 个）",
                attachments.len()
            ));
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (engine, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;

        let vault = engine.vault();
        let mut wit_attachments = Vec::with_capacity(attachments.len());
        for (idx, item) in attachments.into_iter().enumerate() {
            match item {
                NativeFollowupAttachmentInput::Materialized {
                    name,
                    mime,
                    path,
                    size_bytes,
                    is_image,
                } => {
                    let clean_path = path.trim();
                    if clean_path.is_empty() {
                        return Err("原生跟进附件路径不能为空".to_string());
                    }
                    let inferred_mime = infer_followup_mime(&name, &mime);
                    wit_attachments.push(AttachmentItem {
                        name: if name.trim().is_empty() {
                            format!("attachment_{idx}")
                        } else {
                            name.trim().to_string()
                        },
                        mime: inferred_mime.clone(),
                        path: clean_path.to_string(),
                        size_bytes,
                        is_image: is_image || inferred_mime.starts_with("image/"),
                    });
                }
                NativeFollowupAttachmentInput::Upload(att) => {
                    let raw_b64 = strip_data_url_prefix(att.data_base64.trim());
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(raw_b64)
                        .map_err(|e| format!("解码跟进附件 `{}` 失败: {e}", att.name))?;
                    if bytes.len() > MAX_FOLLOWUP_ATTACHMENT_BYTES {
                        return Err(format!(
                            "跟进附件 `{}` 大小超过 15 MB 上限",
                            att.name
                        ));
                    }
                    let mime = infer_followup_mime(&att.name, &att.mime);
                    let is_image = mime.starts_with("image/");
                    let short_tok = &uuid::Uuid::new_v4().simple().to_string()[..8];
                    let safe_name = sanitize_followup_filename(&att.name, is_image, idx);
                    let rel_path = format!("attachments/{short_tok}_{safe_name}");
                    vault
                        .write_managed_file(fid, &rel_path, &bytes)
                        .map_err(|e| format!("保存跟进附件 `{}` 至金库失败: {e}", att.name))?;
                    let abs_path = vault.flow_dir(fid).join(&rel_path);
                    wit_attachments.push(AttachmentItem {
                        name: if att.name.trim().is_empty() {
                            safe_name
                        } else {
                            att.name.trim().to_string()
                        },
                        mime,
                        path: abs_path.display().to_string(),
                        size_bytes: bytes.len() as u64,
                        is_image,
                    });
                }
            }
        }

        orch.enqueue_native_followup(fid, message.to_string(), wit_attachments)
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
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", fid.to_string());
        Ok(())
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
