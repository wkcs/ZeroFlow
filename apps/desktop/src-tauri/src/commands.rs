//! Tauri v2 前端 IPC Commands 与可直接用于集成测试的服务方法。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use zf_contracts::agent::{AgentHookConfig, ToolsPolicy};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::model::{ApprovalVerdict, InlineCommentThread};
use zf_contracts::zeroflow_runtime::types::{EnvPair, ModelDescriptor, RuntimeCapability, RuntimeInfo};
use zf_host::{PluginDescriptor, ZF_PUBLISHER};
use zf_market::{pack_workflow_dir, CatalogEntry};
use zf_orchestrator::{
    default_mandatory_agent_hooks, preview_merged_agent_config as compute_merged_agent_config,
    AgentDeltaCallback,
};
use zf_store::{
    AgentProfileRecord, AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, EdgeRecord,
    FlowRecord, NodeRecord, RuntimeConfigRecord, SharedMcpRecord, SharedSkillRecord,
    TranscriptItemRecord, WorkspaceRecord,
};
use zf_vault::{ArtifactVault, WorkspaceToml};

use crate::state::{
    copy_dir_recursive, parse_skill_title_and_desc, remove_agent_from_disk,
    reset_builtin_agent_from_md, sync_agent_to_disk, sync_disk_skills_into_store,
    sync_hooks_to_disk, sync_mcps_to_disk, user_home_dir, DesktopAppState,
};

#[derive(Debug, Clone)]
pub struct MarketPublishParams<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub version: &'a str,
    pub description: &'a str,
    pub tags: Vec<String>,
    pub workflow_yaml: &'a str,
    pub layout_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowDetailDto {
    pub flow: FlowRecord,
    pub nodes: Vec<NodeRecord>,
    pub edges: Vec<EdgeRecord>,
    pub artifacts: Vec<ArtifactVersionRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub agent_sessions: Vec<AgentSessionRecord>,
    pub readme_md: String,
    pub resume_md: String,
    pub orchestrator_busy: bool,
    pub active_nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowValidationDto {
    pub valid: bool,
    pub id: Option<String>,
    pub version: Option<String>,
    pub node_count: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfoDto {
    pub id: String,
    pub display_name: String,
    pub cli_version: Option<String>,
    pub binary_path: Option<String>,
    pub online: bool,
    pub authenticated: bool,
    pub account_label: Option<String>,
    pub status_message: Option<String>,
    pub capabilities: RuntimeCapabilityDto,
    pub models: Vec<ModelDescriptorDto>,
}

impl From<RuntimeInfo> for RuntimeInfoDto {
    fn from(r: RuntimeInfo) -> Self {
        Self {
            id: r.id,
            display_name: r.display_name,
            cli_version: r.cli_version,
            binary_path: r.binary_path,
            online: r.online,
            authenticated: r.authenticated,
            account_label: r.account_label,
            status_message: r.status_message,
            capabilities: r.capabilities.into(),
            models: r.models.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCapabilityDto {
    pub supports_resume: bool,
    pub supports_tool_blacklist: bool,
    pub supports_hooks: bool,
    pub supports_mcp: bool,
    pub supports_reasoning_effort: bool,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        Self {
            supports_resume: c.supports_resume,
            supports_tool_blacklist: c.supports_tool_blacklist,
            supports_hooks: c.supports_hooks,
            supports_mcp: c.supports_mcp,
            supports_reasoning_effort: c.supports_reasoning_effort,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDescriptorDto {
    pub id: String,
    pub display_name: String,
    pub context_window: u32,
    pub description: Option<String>,
    pub is_default: bool,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<String>,
}

impl From<ModelDescriptor> for ModelDescriptorDto {
    fn from(m: ModelDescriptor) -> Self {
        Self {
            id: m.id,
            display_name: m.display_name,
            context_window: m.context_window,
            description: m.description,
            is_default: m.is_default,
            default_reasoning_effort: m.default_reasoning_effort,
            supported_reasoning_efforts: m.supported_reasoning_efforts,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeViewDto {
    pub runtime_id: String,
    pub display_name: String,
    pub adapter_id: String,
    pub enabled: bool,
    pub status: String,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    pub last_scanned_at: Option<String>,
    pub scan: Option<RuntimeInfoDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigInput {
    pub runtime_id: String,
    pub display_name: Option<String>,
    pub enabled: bool,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub rescan: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceConfigInput {
    pub workspace_id: String,
    pub name: String,
    pub default_runtime: String,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub max_concurrency: u32,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<String>,
    pub cli_tools: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub role_kind: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<AgentHookConfig>,
    pub cli_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
    pub env: BTreeMap<String, String>,
    pub system_prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedMcpInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedConfigPreviewDto {
    pub runtime: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub agent: Option<String>,
    pub skills: Vec<String>,
    pub hooks: Vec<String>,
    pub custom_hooks: Vec<AgentHookConfig>,
    pub mcp: Vec<String>,
    pub cli: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub disallowed_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteOutcomeDto {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryDto {
    pub flow_id: String,
    pub interrupted_nodes: Vec<String>,
    pub pending_approvals: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactPreviewDto {
    pub artifact_key: String,
    pub version: u32,
    pub artifact_type: String,
    pub relative_path: String,
    pub mime: String,
    pub size_bytes: u64,
    pub encoding: String,
    pub content: String,
    pub truncated: bool,
}

const MAX_TEXT_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const MAX_BINARY_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
const MAX_UTF8_SNIFF_BYTES: usize = 512 * 1024;

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn infer_mime_from_path(rel_path: &str, stored_mime: &str) -> String {
    if !stored_mime.is_empty() && stored_mime != "application/octet-stream" {
        return stored_mime.to_string();
    }
    let ext = std::path::Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("md") | Some("markdown") => "text/markdown",
        Some("html") | Some("htm") => "text/html",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv",
        Some("txt") | Some("log") => "text/plain",
        Some("yaml") | Some("yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("diff") | Some("patch") => "text/x-diff",
        _ => {
            if stored_mime.is_empty() {
                "application/octet-stream"
            } else {
                stored_mime
            }
        }
    }
    .to_string()
}

fn is_text_like_mime(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/yaml"
                | "application/toml"
        )
}

impl DesktopAppState {
    pub fn svc_list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, String> {
        self.store.list_workspaces().map_err(|e| e.to_string())
    }

    pub fn svc_register_workspace(&self, name: &str, root_path: &str) -> Result<WorkspaceRecord, String> {
        self.register_workspace(name, root_path)
            .map_err(|e| e.to_string())
    }

    pub fn svc_list_flows(&self, workspace_id: &str) -> Result<Vec<FlowRecord>, String> {
        self.store
            .list_flows_by_workspace(workspace_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_start_flow(
        &self,
        workspace_id: &str,
        workflow_yaml: &str,
        inputs: serde_json::Value,
        flow_id: Option<String>,
    ) -> Result<FlowRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let fid = flow_id.unwrap_or_else(|| {
            format!(
                "{}-{}",
                chrono::Utc::now().format("%Y%m%d"),
                &uuid::Uuid::new_v4().simple().to_string()[..4]
            )
        });
        let flow = engine
            .create_flow(&fid, workflow_yaml, inputs)
            .map_err(|e| e.to_string())?;
        // 若该工作流对应本地市场/已安装的 `.zfw` 插件包，立即将插件资产快照绑定到当前 Flow 实例
        if let Ok((_, pkg_dir)) = self.market.ensure_installed_persistent(
            &flow.workflow_id,
            Some(&flow.workflow_version),
            &self.workflows_dir(),
        ) {
            let _ = engine.attach_flow_package(&flow.flow_id, &pkg_dir);
        }
        self.emit_event("zeroflow://flow-updated", flow.flow_id.clone());
        Ok(flow)
    }

    pub async fn svc_get_flow_detail(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowDetailDto, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let flow = engine.store().get_flow(flow_id).map_err(|e| e.to_string())?;
        let nodes = engine.store().list_nodes(flow_id).map_err(|e| e.to_string())?;
        let edges = engine.store().list_edges(flow_id).map_err(|e| e.to_string())?;
        let artifacts = engine
            .store()
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?;
        let approvals = engine
            .store()
            .list_approvals(flow_id)
            .map_err(|e| e.to_string())?;
        let (readme_md, resume_md) = engine
            .store()
            .render_flow_docs(flow_id)
            .map_err(|e| e.to_string())?;
        let agent_sessions = engine
            .store()
            .list_agent_sessions(flow_id)
            .unwrap_or_default();
        let orchestrator_busy = orch.is_orchestrator_running(flow_id);
        let active_nodes = orch.active_node_keys(flow_id);
        Ok(FlowDetailDto {
            flow,
            nodes,
            edges,
            artifacts,
            approvals,
            agent_sessions,
            readme_md,
            resume_md,
            orchestrator_busy,
            active_nodes,
        })
    }

    pub async fn svc_dispatch_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .dispatch_node(flow_id, node_key)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_expand_dynamic_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        container_key: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let node = engine
            .expand_dynamic_node(flow_id, container_key)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(node)
    }

    fn make_delta_callback(&self) -> AgentDeltaCallback {
        let slot = self.handle_slot();
        Arc::new(move |delta| {
            if let Some(handle) = slot.read().unwrap().as_ref() {
                let _ = handle.emit("zeroflow://agent-delta", delta);
            }
        })
    }

    pub async fn svc_execute_node_with_runtime(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
    ) -> Result<ExecuteOutcomeDto, String> {
        self.svc_execute_node_with_options(
            workspace_id,
            flow_id,
            node_key,
            brief,
            runtime_override,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn svc_execute_node_with_options(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<ExecuteOutcomeDto, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let res = orch
            .execute_node_with_options_streaming(
                flow_id,
                node_key,
                brief,
                runtime_override,
                model_override,
                effort_override,
                Duration::from_secs(300),
                Some(cb),
            )
            .await;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        let out = res.map_err(|e| e.to_string())?;
        Ok(ExecuteOutcomeDto {
            session_id: out.session_id,
            final_summary: out.final_summary,
        })
    }

    pub async fn svc_trigger_rework(
        &self,
        workspace_id: &str,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let node = engine
            .trigger_rework(flow_id, target_node_key, reason, 5)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(node)
    }

    pub async fn svc_recover_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<RecoveryDto, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let plan = engine.recover_flow(flow_id).map_err(|e| e.to_string())?;
        Ok(RecoveryDto {
            flow_id: plan.flow_id,
            interrupted_nodes: plan.interrupted_nodes,
            pending_approvals: plan.pending_approvals,
        })
    }

    pub async fn svc_archive_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.release_flow_worktrees(flow_id);
        let flow = engine.archive_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(flow)
    }

    pub async fn svc_unarchive_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let flow = engine.unarchive_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(flow)
    }

    pub async fn svc_delete_flow(&self, workspace_id: &str, flow_id: &str) -> Result<(), String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine.delete_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(())
    }

    pub async fn svc_chat_orchestrator(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<TranscriptItemRecord, String> {
        self.svc_chat_orchestrator_opts(workspace_id, flow_id, message, None, None, None)
            .await
    }

    pub async fn svc_chat_orchestrator_opts(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<TranscriptItemRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let rec = orch
            .chat_with_orchestrator_opts(
                flow_id,
                message,
                runtime_override,
                model_override,
                effort_override,
                Some(cb),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(rec)
    }

    pub async fn svc_interrupt_orchestrator(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<Vec<String>, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let interrupted = orch
            .interrupt_flow(flow_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(interrupted)
    }

    pub async fn svc_revert_orchestrator_turn(
        &self,
        workspace_id: &str,
        flow_id: &str,
        transcript_item_id: i64,
    ) -> Result<usize, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let deleted = orch
            .revert_orchestrator_turn(flow_id, transcript_item_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(deleted)
    }

    pub async fn svc_send_orchestrator_followup(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<bool, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let delivered = orch
            .send_orchestrator_followup(flow_id, message)
            .await
            .map_err(|e| e.to_string())?;
        if delivered {
            self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        }
        Ok(delivered)
    }

    pub fn svc_list_agent_sessions(
        &self,
        flow_id: &str,
    ) -> Result<Vec<AgentSessionRecord>, String> {
        self.store
            .list_agent_sessions(flow_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_interrupt_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
    ) -> Result<NodeRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let updated = orch
            .interrupt_node(flow_id, node_key)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(updated)
    }

    pub async fn svc_send_agent_message(
        &self,
        workspace_id: &str,
        flow_id: &str,
        to_session: &str,
        message: &str,
    ) -> Result<serde_json::Value, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let out = orch
            .send_agent_message(
                flow_id,
                None,
                "human",
                to_session,
                message,
                None,
                Vec::new(),
                serde_json::json!({ "from_ui": true }),
                Duration::from_secs(600),
                Some(cb),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(serde_json::to_value(out).unwrap_or_default())
    }

    pub fn svc_list_transcripts(
        &self,
        flow_id: &str,
        channel: Option<&str>,
        node_key: Option<&str>,
    ) -> Result<Vec<TranscriptItemRecord>, String> {
        self.store
            .list_transcript_items(flow_id, channel, node_key)
            .map_err(|e| e.to_string())
    }

    pub fn svc_list_artifacts(&self, flow_id: &str) -> Result<Vec<ArtifactVersionRecord>, String> {
        self.store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_diff(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        from_version: Option<u32>,
        to_version: Option<u32>,
    ) -> Result<String, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .vault()
            .diff_artifact(flow_id, artifact_key, from_version, to_version)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_content(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        version: Option<u32>,
    ) -> Result<String, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let versions: Vec<_> = self
            .store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .collect();
        let rec = match version {
            Some(v) => versions.into_iter().find(|a| a.version == v),
            None => versions.into_iter().max_by_key(|a| a.version),
        }
        .ok_or_else(|| format!("交付件 `{artifact_key}` 不存在"))?;
        engine
            .vault()
            .read_version_payload(flow_id, &rec)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_preview(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        version: Option<u32>,
    ) -> Result<ArtifactPreviewDto, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let versions: Vec<_> = self
            .store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .collect();
        let rec = match version {
            Some(v) => versions.into_iter().find(|a| a.version == v),
            None => versions.into_iter().max_by_key(|a| a.version),
        }
        .ok_or_else(|| format!("交付件 `{artifact_key}` 不存在"))?;

        let bytes = engine
            .vault()
            .read_version_bytes(flow_id, &rec)
            .map_err(|e| e.to_string())?;
        let mime = infer_mime_from_path(&rec.relative_path, &rec.mime);
        let artifact_type = match rec.artifact_type {
            zf_contracts::model::ArtifactType::Markdown => "markdown",
            zf_contracts::model::ArtifactType::Code => "code",
            zf_contracts::model::ArtifactType::Binary => "binary",
        }
        .to_string();

        let (encoding, content, truncated) = match rec.artifact_type {
            zf_contracts::model::ArtifactType::Markdown
            | zf_contracts::model::ArtifactType::Code => {
                let trunc = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
                let slice = if trunc {
                    &bytes[..MAX_TEXT_PREVIEW_BYTES]
                } else {
                    &bytes[..]
                };
                (
                    "utf8".to_string(),
                    String::from_utf8_lossy(slice).into_owned(),
                    trunc,
                )
            }
            zf_contracts::model::ArtifactType::Binary => {
                if (mime.starts_with("image/") || mime == "application/pdf")
                    && bytes.len() <= MAX_BINARY_PREVIEW_BYTES
                {
                    ("base64".to_string(), encode_base64(&bytes), false)
                } else if is_text_like_mime(&mime) {
                    let trunc = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
                    let slice = if trunc {
                        &bytes[..MAX_TEXT_PREVIEW_BYTES]
                    } else {
                        &bytes[..]
                    };
                    (
                        "utf8".to_string(),
                        String::from_utf8_lossy(slice).into_owned(),
                        trunc,
                    )
                } else if bytes.len() <= MAX_UTF8_SNIFF_BYTES
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok()
                {
                    (
                        "utf8".to_string(),
                        String::from_utf8_lossy(&bytes).into_owned(),
                        false,
                    )
                } else {
                    ("unsupported".to_string(), String::new(), false)
                }
            }
        };

        Ok(ArtifactPreviewDto {
            artifact_key: rec.artifact_key,
            version: rec.version,
            artifact_type,
            relative_path: rec.relative_path,
            mime,
            size_bytes: rec.size_bytes,
            encoding,
            content,
            truncated,
        })
    }

    pub fn svc_list_approvals(&self, flow_id: Option<&str>) -> Result<Vec<ApprovalRecord>, String> {
        match flow_id {
            Some(fid) => self.store.list_approvals(fid).map_err(|e| e.to_string()),
            None => self
                .store
                .list_all_pending_approvals()
                .map_err(|e| e.to_string()),
        }
    }

    pub async fn svc_submit_approval(
        &self,
        workspace_id: &str,
        approval_id: &str,
        verdict: ApprovalVerdict,
    ) -> Result<ApprovalRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let pre_apr = self.store.get_approval(approval_id).ok();
        let was_suspended = pre_apr.as_ref().is_some_and(|apr| {
            matches!(
                apr.kind,
                zf_contracts::model::ApprovalKind::Question
                    | zf_contracts::model::ApprovalKind::Permission
            ) && apr.resume_session_id.is_some()
                && !engine
                    .approvals()
                    .has_active_waiters_for(&apr.flow_id, &apr.node_key)
        });
        let verdict_json =
            serde_json::to_string_pretty(&verdict).unwrap_or_else(|_| "{}".to_string());
        let out = engine
            .submit_approval(approval_id, verdict)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", out.record.flow_id.clone());
        self.emit_event("zeroflow://approval-updated", out.record.flow_id.clone());

        // ADR-006：若审批发起方已超过热等待窗口并优雅挂起，人类提交裁决后由宿主自动无缝唤醒原会话继续执行
        if was_suspended {
            let flow_id = out.record.flow_id.clone();
            let node_key = out.record.node_key.clone();
            let resume_sid = out.record.resume_session_id.clone();
            let wake_msg = format!(
                "人类已完成审批单 `{approval_id}` 的回复，裁决结果如下：\n```json\n{verdict_json}\n```\n请基于以上人类答复继续完成当前任务。"
            );
            if node_key == "_orchestrator" {
                let orch_bg = orch.clone();
                let cb = self.make_delta_callback();
                tokio::spawn(async move {
                    if let Err(e) = orch_bg
                        .chat_with_orchestrator_opts(
                            &flow_id,
                            &wake_msg,
                            None,
                            None,
                            None,
                            Some(cb),
                        )
                        .await
                    {
                        eprintln!("[zeroflow] 审批后自动唤醒顶层编排失败: {e}");
                    }
                });
            } else {
                let cb = self.make_delta_callback();
                if let Err(e) = orch.resume_node_async(
                    &flow_id,
                    &node_key,
                    resume_sid.as_deref(),
                    Some(&wake_msg),
                    None,
                    "_orchestrator",
                    Duration::from_secs(600),
                    Some(cb),
                ) {
                    eprintln!("[zeroflow] 审批后自动唤醒节点 `{node_key}` 失败: {e}");
                }
            }
        }
        Ok(out.record)
    }

    pub fn svc_list_review_threads(
        &self,
        flow_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<InlineCommentThread>, String> {
        self.store
            .list_review_threads(flow_id, artifact_key)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_resolve_review_thread(
        &self,
        workspace_id: &str,
        flow_id: &str,
        thread_id: &str,
    ) -> Result<InlineCommentThread, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .approvals()
            .resolve_thread(flow_id, thread_id)
            .map_err(|e| e.to_string())
    }

    pub fn svc_validate_workflow_yaml(&self, yaml: &str) -> WorkflowValidationDto {
        match parse_workflow_yaml(yaml) {
            Ok(wf) => WorkflowValidationDto {
                valid: true,
                id: Some(wf.id),
                version: Some(wf.version),
                node_count: Some(wf.nodes.len()),
                error: None,
            },
            Err(e) => WorkflowValidationDto {
                valid: false,
                id: None,
                version: None,
                node_count: None,
                error: Some(e.to_string()),
            },
        }
    }

    pub fn svc_market_search(&self, query: &str) -> Result<Vec<CatalogEntry>, String> {
        self.market.search(query).map_err(|e| e.to_string())
    }

    pub fn svc_market_get_yaml(&self, id: &str, version: Option<&str>) -> Result<String, String> {
        let (man, pkg_dir) = self
            .market
            .ensure_installed_persistent(id, version, &self.workflows_dir())
            .map_err(|e| e.to_string())?;
        fs::read_to_string(pkg_dir.join(&man.entry)).map_err(|e| e.to_string())
    }

    pub fn svc_market_get_layout(
        &self,
        id: &str,
        version: Option<&str>,
    ) -> Result<Option<String>, String> {
        self.market
            .read_layout_json(id, version.unwrap_or("latest"))
            .map_err(|e| e.to_string())
    }

    pub fn svc_market_publish_from_yaml(
        &self,
        params: MarketPublishParams<'_>,
    ) -> Result<CatalogEntry, String> {
        let stage = std::env::temp_dir().join(format!(
            "zf-pub-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

        #[derive(serde::Serialize)]
        struct ManifestOut<'a> {
            schema: u32,
            id: &'a str,
            name: &'a str,
            version: &'a str,
            publisher: &'a str,
            description: &'a str,
            tags: &'a [String],
        }
        let manifest_toml = toml_string_from_fields(&ManifestOut {
            schema: 1,
            id: params.id,
            name: params.name,
            version: params.version,
            publisher: ZF_PUBLISHER,
            description: params.description,
            tags: &params.tags,
        });
        fs::write(stage.join("zfw.toml"), manifest_toml).map_err(|e| e.to_string())?;
        fs::write(stage.join("workflow.zf.yaml"), params.workflow_yaml).map_err(|e| e.to_string())?;
        if let Some(layout) = params.layout_json {
            fs::write(stage.join(".zf.layout.json"), layout).map_err(|e| e.to_string())?;
        }

        let zfw_out = std::env::temp_dir().join(format!("{}-{}.zfw", params.id, params.version));
        pack_workflow_dir(&stage, &zfw_out).map_err(|e| e.to_string())?;
        let entry = self
            .market
            .publish_archive(&zfw_out)
            .map_err(|e| e.to_string())?;
        let _ = fs::remove_dir_all(&stage);
        let _ = fs::remove_file(&zfw_out);
        Ok(entry)
    }

    pub fn svc_market_delete_workflow(&self, id: &str, version: &str) -> Result<(), String> {
        let matches = self.market.search(id).map_err(|e| e.to_string())?;
        if let Some(entry) = matches
            .iter()
            .find(|e| e.id == id && (version.is_empty() || version == "latest" || e.version == version))
        {
            if entry.tags.iter().any(|t| t == "builtin")
                || entry.id == "feature-delivery"
                || entry.id == "hotfix-triage"
            {
                return Err(format!("内置工作流 `{id}` 不可删除"));
            }
        }
        self.market
            .delete_package(id, version)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_probe_runtimes(&self) -> Result<Vec<RuntimeInfoDto>, String> {
        let rts = self
            .zpf_host
            .probe_all_runtimes()
            .await
            .map_err(|e| e.to_string())?;
        Ok(rts
            .into_iter()
            .filter(|r| r.id != "zero")
            .map(Into::into)
            .collect())
    }

    pub fn svc_list_plugins(&self) -> Vec<PluginDescriptor> {
        self.zpf_host
            .list_plugins()
            .into_iter()
            .filter(|p| p.name != "zf.runtime.zero")
            .collect()
    }

    pub fn svc_list_runtime_configs(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let configs = self.store.list_runtime_configs().map_err(|e| e.to_string())?;
        Ok(configs
            .into_iter()
            .filter(|c| c.runtime_id != "zero")
            .map(runtime_record_to_view)
            .filter(is_runtime_supported_on_machine)
            .collect())
    }

    pub async fn svc_scan_runtime(&self, runtime_id: &str) -> Result<RuntimeViewDto, String> {
        if runtime_id == "zero" {
            return Err("ZeroAgent 运行时已移除".into());
        }
        let mut cfg = self
            .store
            .get_runtime_config(runtime_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到运行时配置 `{runtime_id}`"))?;
        self.scan_single_runtime_cfg(&mut cfg).await?;
        Ok(runtime_record_to_view(cfg))
    }

    pub async fn svc_scan_local_runtimes(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let _ = self.store.delete_runtime_config("zero");
        let mut configs = self.store.list_runtime_configs().map_err(|e| e.to_string())?;
        configs.retain(|c| c.runtime_id != "zero");
        for cfg in &mut configs {
            let _ = self.scan_single_runtime_cfg(cfg).await;
        }
        Ok(configs
            .into_iter()
            .map(runtime_record_to_view)
            .filter(is_runtime_supported_on_machine)
            .collect())
    }

    async fn scan_single_runtime_cfg(&self, cfg: &mut RuntimeConfigRecord) -> Result<(), String> {
        let env_pairs: Vec<EnvPair> = cfg
            .env
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        let info = self
            .zpf_host
            .probe_runtime_with_config(&cfg.adapter_id, cfg.binary_path.clone(), env_pairs)
            .await
            .map_err(|e| e.to_string())?;
        let dto: RuntimeInfoDto = info.into();
        let now = Utc::now().to_rfc3339();
        cfg.last_scanned_at = Some(now.clone());
        cfg.updated_at = now;
        if cfg.default_model.is_none() && !dto.models.is_empty() {
            if let Some(m) = dto.models.iter().find(|m| m.is_default).or(dto.models.first()) {
                cfg.default_model = Some(m.id.clone());
                if cfg.default_reasoning_effort.is_none() {
                    cfg.default_reasoning_effort = m.default_reasoning_effort.clone();
                }
            }
        }
        cfg.cached_scan_json = serde_json::to_string(&dto).ok();
        self.store
            .upsert_runtime_config(cfg)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_save_runtime_config(
        &self,
        input: RuntimeConfigInput,
    ) -> Result<RuntimeViewDto, String> {
        let mut cfg = self
            .store
            .get_runtime_config(&input.runtime_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到运行时配置 `{}`", input.runtime_id))?;
        if let Some(dn) = input.display_name {
            if !dn.trim().is_empty() {
                cfg.display_name = dn.trim().to_string();
            }
        }
        cfg.enabled = input.enabled;
        cfg.binary_path = input.binary_path.filter(|s| !s.trim().is_empty());
        cfg.default_model = input.default_model.filter(|s| !s.trim().is_empty());
        cfg.default_reasoning_effort = input
            .default_reasoning_effort
            .filter(|s| !s.trim().is_empty());
        cfg.env = input.env;
        cfg.extra_args = input
            .extra_args
            .into_iter()
            .filter(|a| !a.trim().is_empty())
            .collect();
        cfg.updated_at = Utc::now().to_rfc3339();
        self.store
            .upsert_runtime_config(&cfg)
            .map_err(|e| e.to_string())?;
        if input.rescan && cfg.enabled {
            self.scan_single_runtime_cfg(&mut cfg).await?;
        }
        Ok(runtime_record_to_view(cfg))
    }

    pub fn svc_update_workspace_config(
        &self,
        input: WorkspaceConfigInput,
    ) -> Result<WorkspaceRecord, String> {
        let mut ws = self
            .store
            .get_workspace(&input.workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("工作空间 `{}` 不存在", input.workspace_id))?;
        if !input.name.trim().is_empty() {
            ws.name = input.name.trim().to_string();
        }
        ws.default_runtime = input.default_runtime;
        ws.default_model = input.default_model.filter(|s| !s.trim().is_empty());
        ws.default_reasoning_effort = input
            .default_reasoning_effort
            .filter(|s| !s.trim().is_empty());
        ws.max_concurrency = input.max_concurrency.max(1);
        ws.skills = dedup_vec(input.skills);
        let mut mcps = vec!["zeroflow-core".to_string()];
        for m in input.mcps {
            if !mcps.contains(&m) {
                mcps.push(m);
            }
        }
        ws.mcps = mcps;
        ws.hooks = dedup_vec(input.hooks);
        let mut cli = vec!["zf".to_string()];
        for c in input.cli_tools {
            if !cli.contains(&c) {
                cli.push(c);
            }
        }
        ws.cli_tools = cli;
        ws.env = input.env;
        self.store
            .upsert_workspace(&ws)
            .map_err(|e| e.to_string())?;

        let vault = ArtifactVault::new(&ws.root_path, self.store.clone());
        let _ = vault.init_workspace(&WorkspaceToml {
            schema: 1,
            workspace_id: ws.id.clone(),
            name: ws.name.clone(),
            default_runtime: ws.default_runtime.clone(),
            default_model: ws.default_model.clone(),
            default_reasoning_effort: ws.default_reasoning_effort.clone(),
            max_concurrency: ws.max_concurrency,
            skills: ws.skills.clone(),
            mcps: ws.mcps.clone(),
            hooks: ws.hooks.clone(),
            cli_tools: ws.cli_tools.clone(),
        });
        Ok(ws)
    }

    pub fn svc_list_agents(&self) -> Result<Vec<AgentProfileRecord>, String> {
        self.store.list_agents().map_err(|e| e.to_string())
    }

    pub fn svc_save_agent(&self, input: AgentProfileInput) -> Result<AgentProfileRecord, String> {
        let id = input.id.trim().to_string();
        if id.is_empty() {
            return Err("Agent ID 不能为空".into());
        }
        let existing = self.store.get_agent(&id).map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let source = existing
            .as_ref()
            .map(|a| a.source.clone())
            .unwrap_or_else(|| "custom".into());
        let created_at = existing
            .as_ref()
            .map(|a| a.created_at.clone())
            .unwrap_or_else(|| now.clone());

        // 强制保留 3 个安全红线 Hooks 不可去除
        let mut hooks = default_mandatory_agent_hooks();
        for h in input.hooks {
            if zf_contracts::dsl::MANDATORY_SECURITY_HOOKS.contains(&h.id.as_str()) {
                continue;
            }
            hooks.push(h);
        }
        let mut mcps = vec!["zeroflow-core".to_string()];
        for m in input.mcps {
            if !mcps.contains(&m) {
                mcps.push(m);
            }
        }
        let mut cli_tools = vec!["zf".to_string()];
        for c in input.cli_tools {
            if !cli_tools.contains(&c) {
                cli_tools.push(c);
            }
        }

        let rec = AgentProfileRecord {
            id,
            name: input.name.trim().to_string(),
            description: input.description,
            role_kind: if input.role_kind == "orchestrator" {
                "orchestrator".into()
            } else {
                "executor".into()
            },
            source,
            runtime_id: input.runtime_id.filter(|s| !s.trim().is_empty()),
            model_id: input.model_id.filter(|s| !s.trim().is_empty()),
            reasoning_effort: input.reasoning_effort.filter(|s| !s.trim().is_empty()),
            skills: dedup_vec(input.skills),
            mcps,
            hooks,
            cli_tools,
            tools_policy: input.tools_policy,
            env: input.env,
            system_prompt: input.system_prompt,
            created_at,
            updated_at: now,
        };
        self.store.upsert_agent(&rec).map_err(|e| e.to_string())?;
        let _ = sync_agent_to_disk(&self.agents_dir(), &rec);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_delete_agent(&self, id: &str) -> Result<(), String> {
        if let Some(existing) = self.store.get_agent(id).map_err(|e| e.to_string())? {
            if existing.source == "builtin" {
                return Err("内置 Agent 不可删除，请使用「恢复默认」".into());
            }
        }
        self.store.delete_agent(id).map_err(|e| e.to_string())?;
        remove_agent_from_disk(&self.agents_dir(), id);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(())
    }

    pub fn svc_reset_builtin_agent(&self, id: &str) -> Result<AgentProfileRecord, String> {
        let rec = reset_builtin_agent_from_md(&self.builtins_root, &self.store, id)
            .map_err(|e| e.to_string())?;
        let _ = sync_agent_to_disk(&self.agents_dir(), &rec);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_preview_merged_agent_config(
        &self,
        workspace_id: &str,
        agent_id: &str,
    ) -> Result<MergedConfigPreviewDto, String> {
        let eff = compute_merged_agent_config(&self.store, &self.builtins_root, workspace_id, agent_id)
            .map_err(|e| e.to_string())?;
        Ok(MergedConfigPreviewDto {
            runtime: eff.runtime,
            model: eff.model,
            reasoning_effort: eff.reasoning_effort,
            agent: eff.agent,
            skills: eff.skills,
            hooks: eff.hooks,
            custom_hooks: eff.custom_hooks,
            mcp: eff.mcp,
            cli: eff.cli,
            env: eff.env,
            disallowed_tools: eff.disallowed_tools,
            tools_policy: eff.tools_policy,
        })
    }

    pub fn svc_list_shared_skills(&self) -> Result<Vec<SharedSkillRecord>, String> {
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );
        self.store.list_shared_skills().map_err(|e| e.to_string())
    }

    /// 从本地目录（含 `SKILL.md`）或单个 `.md` 文件导入 Skill 到 `~/.zeroflow/skills/<id>/`（仅导入管理，不支持编辑）。
    pub fn svc_import_skill_from_path(&self, source_path: &str) -> Result<SharedSkillRecord, String> {
        let src = PathBuf::from(source_path.trim());
        if !src.exists() {
            return Err(format!("路径不存在：{}", src.display()));
        }

        let (skill_id, src_dir_opt, skill_md_path) = if src.is_dir() {
            let md = src.join("SKILL.md");
            if !md.is_file() {
                return Err(format!("所选目录缺少 SKILL.md：{}", src.display()));
            }
            let dir_name = src
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .ok_or_else(|| "无法解析 Skill 目录名".to_string())?;
            (sanitize_skill_id(dir_name)?, Some(src.clone()), md)
        } else if src.is_file() {
            let fname = src
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let raw_id = if fname.eq_ignore_ascii_case("SKILL.md") {
                src.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("imported-skill")
            } else {
                src.file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or("imported-skill")
            };
            let parent_dir = if fname.eq_ignore_ascii_case("SKILL.md") {
                src.parent().map(std::path::Path::to_path_buf)
            } else {
                None
            };
            (sanitize_skill_id(raw_id)?, parent_dir, src.clone())
        } else {
            return Err(format!("不支持的路径类型：{}", src.display()));
        };

        if let Some(existing) = self
            .store
            .get_shared_skill(&skill_id)
            .map_err(|e| e.to_string())?
        {
            if existing.source == "builtin" {
                return Err(format!("`{skill_id}` 为内置协议 Skill，不可覆盖导入"));
            }
        }

        let dest_dir = self.skills_dir().join(&skill_id);
        let same_dir = src_dir_opt
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .zip(dest_dir.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);

        if !same_dir {
            if dest_dir.exists() {
                let _ = fs::remove_dir_all(&dest_dir);
            }
            fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
            if let Some(ref sdir) = src_dir_opt {
                copy_dir_recursive(sdir, &dest_dir).map_err(|e| e.to_string())?;
            } else {
                let content = fs::read_to_string(&skill_md_path).map_err(|e| e.to_string())?;
                fs::write(dest_dir.join("SKILL.md"), content).map_err(|e| e.to_string())?;
            }
        }

        let dest_md = dest_dir.join("SKILL.md");
        let content = fs::read_to_string(&dest_md).map_err(|e| e.to_string())?;
        let (name, description) = parse_skill_title_and_desc(&skill_id, &content);
        let now = Utc::now().to_rfc3339();
        let rec = SharedSkillRecord {
            id: skill_id.clone(),
            name,
            description,
            source: "zeroflow".into(),
            source_path: Some(dest_md.display().to_string()),
            content_md: content,
            tags: vec!["zeroflow".into()],
            enabled: true,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store
            .upsert_shared_skill(&rec)
            .map_err(|e| e.to_string())?;
        Ok(rec)
    }

    pub fn svc_delete_shared_skill(&self, id: &str) -> Result<(), String> {
        let existing = self
            .store
            .get_shared_skill(id)
            .map_err(|e| e.to_string())?;
        if let Some(ref rec) = existing {
            if rec.source == "builtin" {
                return Err("内置协议 Skill 不可删除".into());
            }
            // 安全移除 ~/.zeroflow/skills/<id> 或 ~/.agents/skills/<id> 对应磁盘目录
            let mut allowed_roots = vec![self.skills_dir()];
            if let Some(agents_dir) = self.agents_home_skills_dir() {
                allowed_roots.push(agents_dir);
            }
            let candidate_dir = rec
                .source_path
                .as_deref()
                .map(PathBuf::from)
                .and_then(|p| {
                    if p.is_dir() {
                        Some(p)
                    } else {
                        p.parent().map(std::path::Path::to_path_buf)
                    }
                })
                .unwrap_or_else(|| self.skills_dir().join(id));
            if candidate_dir.is_dir() {
                if let Ok(canon_dir) = candidate_dir.canonicalize() {
                    let is_safe = allowed_roots.iter().any(|root| {
                        root.canonicalize()
                            .ok()
                            .is_some_and(|r| canon_dir != r && canon_dir.starts_with(&r))
                    });
                    if is_safe {
                        fs::remove_dir_all(&canon_dir).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        self.store
            .delete_shared_skill(id)
            .map_err(|e| e.to_string())
    }

    pub fn svc_scan_local_skills(&self) -> Result<Vec<SharedSkillRecord>, String> {
        // 1. 先同步 ~/.zeroflow/skills 与 ~/.agents/skills
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );

        // 2. 从本机 ~/.claude/skills 与 ~/.codex/skills 导入尚未存在的 Skill 到 ~/.zeroflow/skills/
        if let Some(home) = user_home_dir() {
            let import_roots = [
                home.join(".claude").join("skills"),
                home.join(".codex").join("skills"),
            ];
            for root in import_roots {
                if !root.is_dir() {
                    continue;
                }
                if let Ok(entries) = fs::read_dir(&root) {
                    for entry in entries.flatten() {
                        let dir = entry.path();
                        if !dir.is_dir() {
                            continue;
                        }
                        let id = entry.file_name().to_string_lossy().to_string();
                        if id.starts_with('.') || !dir.join("SKILL.md").is_file() {
                            continue;
                        }
                        if self.store.get_shared_skill(&id).ok().flatten().is_some() {
                            continue;
                        }
                        let dest_dir = self.skills_dir().join(&id);
                        if !dest_dir.exists() {
                            let _ = copy_dir_recursive(&dir, &dest_dir);
                        }
                    }
                }
            }
        }

        // 3. 重新同步磁盘目录并返回最新列表
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );
        self.store.list_shared_skills().map_err(|e| e.to_string())
    }

    pub fn svc_list_shared_mcps(&self) -> Result<Vec<SharedMcpRecord>, String> {
        self.store.list_shared_mcps().map_err(|e| e.to_string())
    }

    pub fn svc_save_shared_mcp(&self, input: SharedMcpInput) -> Result<SharedMcpRecord, String> {
        let id = input.id.trim().to_string();
        if id.is_empty() {
            return Err("MCP ID 不能为空".into());
        }
        let existing = self.store.get_shared_mcp(&id).map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let is_builtin = existing
            .as_ref()
            .is_some_and(|m| m.id == "zeroflow-core" || m.source == "builtin");
        let rec = SharedMcpRecord {
            id: id.clone(),
            name: if input.name.trim().is_empty() {
                id
            } else {
                input.name.trim().to_string()
            },
            description: input.description,
            transport: input.transport,
            command: input.command.filter(|s| !s.trim().is_empty()),
            args: input.args,
            url: input.url.filter(|s| !s.trim().is_empty()),
            headers: input.headers,
            env: input.env,
            source: existing
                .as_ref()
                .map(|m| m.source.clone())
                .unwrap_or_else(|| "custom".into()),
            enabled: if is_builtin { true } else { input.enabled },
            tags: dedup_vec(input.tags),
            created_at: existing
                .map(|m| m.created_at)
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };
        self.store
            .upsert_shared_mcp(&rec)
            .map_err(|e| e.to_string())?;
        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_delete_shared_mcp(&self, id: &str) -> Result<(), String> {
        if id == "zeroflow-core" {
            return Err("`zeroflow-core` 为核心内置 MCP，不可删除".into());
        }
        self.store.delete_shared_mcp(id).map_err(|e| e.to_string())?;
        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        Ok(())
    }

    pub fn svc_scan_local_mcps(&self) -> Result<Vec<SharedMcpRecord>, String> {
        let Some(home) = user_home_dir() else {
            return self.svc_list_shared_mcps();
        };
        let now = Utc::now().to_rfc3339();

        // 1. 扫描 ~/.claude.json 与 ~/.claude/settings.json 中的 mcpServers
        for path in [
            home.join(".claude.json"),
            home.join(".claude").join("settings.json"),
        ] {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(map) = val.get("mcpServers").and_then(|v| v.as_object()) {
                        for (id, spec) in map {
                            if id == "zeroflow-core" {
                                continue;
                            }
                            if let Some(rec) = mcp_from_json_spec(id, spec, "imported_claude", &now) {
                                let _ = self.store.upsert_shared_mcp(&rec);
                            }
                        }
                    }
                }
            }
        }

        // 2. 扫描 ~/.codex/config.toml 中的 [mcp_servers.*]
        let codex_cfg = home.join(".codex").join("config.toml");
        if let Ok(raw) = fs::read_to_string(&codex_cfg) {
            if let Ok(val) = toml::from_str::<toml::Value>(&raw) {
                if let Some(map) = val.get("mcp_servers").and_then(|v| v.as_table()) {
                    for (id, spec) in map {
                        if id == "zeroflow-core" {
                            continue;
                        }
                        if let Ok(json_spec) = serde_json::to_value(spec) {
                            if let Some(rec) = mcp_from_json_spec(id, &json_spec, "imported_codex", &now) {
                                let _ = self.store.upsert_shared_mcp(&rec);
                            }
                        }
                    }
                }
            }
        }

        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        self.svc_list_shared_mcps()
    }
}

fn is_runtime_supported_on_machine(view: &RuntimeViewDto) -> bool {
    if view.runtime_id == "zero" {
        return false;
    }
    match &view.scan {
        Some(scan) => scan.online || scan.binary_path.is_some(),
        None => false,
    }
}

fn sanitize_skill_id(raw: &str) -> Result<String, String> {
    let cleaned = raw.trim();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.contains("..")
    {
        return Err(format!("非法的 Skill 目录/名称：`{raw}`"));
    }
    Ok(cleaned.to_string())
}

fn runtime_record_to_view(cfg: RuntimeConfigRecord) -> RuntimeViewDto {
    let scan: Option<RuntimeInfoDto> = cfg
        .cached_scan_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let status = if !cfg.enabled {
        "disabled"
    } else if let Some(ref s) = scan {
        if !s.online {
            "offline"
        } else if !s.authenticated {
            "need_login"
        } else {
            "ready"
        }
    } else {
        "offline"
    }
    .to_string();

    RuntimeViewDto {
        runtime_id: cfg.runtime_id,
        display_name: cfg.display_name,
        adapter_id: cfg.adapter_id,
        enabled: cfg.enabled,
        status,
        binary_path: cfg.binary_path,
        default_model: cfg.default_model,
        default_reasoning_effort: cfg.default_reasoning_effort,
        env: cfg.env,
        extra_args: cfg.extra_args,
        last_scanned_at: cfg.last_scanned_at,
        scan,
    }
}

fn dedup_vec(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && !out.contains(&trimmed) {
            out.push(trimmed);
        }
    }
    out
}

fn mcp_from_json_spec(
    id: &str,
    spec: &serde_json::Value,
    source: &str,
    now: &str,
) -> Option<SharedMcpRecord> {
    let obj = spec.as_object()?;
    let command = obj
        .get("command")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let url = obj.get("url").and_then(|v| v.as_str()).map(ToString::to_string);
    if command.is_none() && url.is_none() {
        return None;
    }
    let transport = obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| if url.is_some() { "http".into() } else { "stdio".into() });
    let args = obj
        .get("args")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    let env = obj
        .get("env")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let headers = obj
        .get("headers")
        .or_else(|| obj.get("http_headers"))
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    Some(SharedMcpRecord {
        id: id.to_string(),
        name: id.to_string(),
        description: format!("从本机 ({source}) 扫描导入"),
        transport,
        command,
        args,
        url,
        headers,
        env,
        source: source.to_string(),
        enabled: true,
        tags: vec![source.to_string()],
        created_at: now.to_string(),
        updated_at: now.to_string(),
    })
}

fn toml_string_from_fields(val: &impl Serialize) -> String {
    let json = serde_json::to_value(val).unwrap_or_default();
    let id = json.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = json.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let version = json.get("version").and_then(|v| v.as_str()).unwrap_or("1.0.0");
    let publisher = json.get("publisher").and_then(|v| v.as_str()).unwrap_or("");
    let description = json.get("description").and_then(|v| v.as_str()).unwrap_or("");
    let tags = json
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    format!(
        "schema = 1\nid = {id:?}\nname = {name:?}\nversion = {version:?}\npublisher = {publisher:?}\ndescription = {description:?}\ntags = [{tags}]\n"
    )
}

#[tauri::command]
pub fn list_workspaces(state: State<'_, DesktopAppState>) -> Result<Vec<WorkspaceRecord>, String> {
    state.svc_list_workspaces()
}

#[tauri::command]
pub fn register_workspace(
    state: State<'_, DesktopAppState>,
    name: String,
    root_path: String,
) -> Result<WorkspaceRecord, String> {
    state.svc_register_workspace(&name, &root_path)
}

#[tauri::command]
pub fn list_flows(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
) -> Result<Vec<FlowRecord>, String> {
    state.svc_list_flows(&workspace_id)
}

#[tauri::command]
pub async fn start_flow(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    workflow_yaml: String,
    inputs: serde_json::Value,
    flow_id: Option<String>,
) -> Result<FlowRecord, String> {
    state
        .svc_start_flow(&workspace_id, &workflow_yaml, inputs, flow_id)
        .await
}

#[tauri::command]
pub async fn get_flow_detail(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowDetailDto, String> {
    state.svc_get_flow_detail(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn dispatch_node(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    state
        .svc_dispatch_node(&workspace_id, &flow_id, &node_key)
        .await
}

#[tauri::command]
pub async fn expand_dynamic_node(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    container_key: String,
) -> Result<NodeRecord, String> {
    state
        .svc_expand_dynamic_node(&workspace_id, &flow_id, &container_key)
        .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn execute_node_with_runtime(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    brief: String,
    runtime_override: Option<String>,
    model_override: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<ExecuteOutcomeDto, String> {
    state
        .svc_execute_node_with_options(
            &workspace_id,
            &flow_id,
            &node_key,
            &brief,
            runtime_override.as_deref(),
            model_override.as_deref(),
            reasoning_effort.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn trigger_rework(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    target_node_key: String,
    reason: String,
) -> Result<NodeRecord, String> {
    state
        .svc_trigger_rework(&workspace_id, &flow_id, &target_node_key, &reason)
        .await
}

#[tauri::command]
pub async fn recover_flow(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<RecoveryDto, String> {
    state.svc_recover_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn archive_flow(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    state.svc_archive_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn unarchive_flow(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    state.svc_unarchive_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn delete_flow(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<(), String> {
    state.svc_delete_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn chat_orchestrator(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    message: String,
    runtime_override: Option<String>,
    model_override: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<TranscriptItemRecord, String> {
    state
        .svc_chat_orchestrator_opts(
            &workspace_id,
            &flow_id,
            &message,
            runtime_override.as_deref(),
            model_override.as_deref(),
            reasoning_effort.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn interrupt_orchestrator(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
) -> Result<Vec<String>, String> {
    state
        .svc_interrupt_orchestrator(&workspace_id, &flow_id)
        .await
}

#[tauri::command]
pub async fn revert_orchestrator_turn(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    transcript_item_id: i64,
) -> Result<usize, String> {
    state
        .svc_revert_orchestrator_turn(&workspace_id, &flow_id, transcript_item_id)
        .await
}

#[tauri::command]
pub async fn send_orchestrator_followup(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    message: String,
) -> Result<bool, String> {
    state
        .svc_send_orchestrator_followup(&workspace_id, &flow_id, &message)
        .await
}

#[tauri::command]
pub fn list_transcripts(
    state: State<'_, DesktopAppState>,
    flow_id: String,
    channel: Option<String>,
    node_key: Option<String>,
) -> Result<Vec<TranscriptItemRecord>, String> {
    state.svc_list_transcripts(&flow_id, channel.as_deref(), node_key.as_deref())
}

#[tauri::command]
pub fn list_agent_sessions(
    state: State<'_, DesktopAppState>,
    flow_id: String,
) -> Result<Vec<AgentSessionRecord>, String> {
    state.svc_list_agent_sessions(&flow_id)
}

#[tauri::command]
pub async fn interrupt_node(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    state
        .svc_interrupt_node(&workspace_id, &flow_id, &node_key)
        .await
}

#[tauri::command]
pub async fn send_agent_message(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    to_session: String,
    message: String,
) -> Result<serde_json::Value, String> {
    state
        .svc_send_agent_message(&workspace_id, &flow_id, &to_session, &message)
        .await
}

#[tauri::command]
pub fn list_artifacts(
    state: State<'_, DesktopAppState>,
    flow_id: String,
) -> Result<Vec<ArtifactVersionRecord>, String> {
    state.svc_list_artifacts(&flow_id)
}

#[tauri::command]
pub async fn get_artifact_diff(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    from_version: Option<u32>,
    to_version: Option<u32>,
) -> Result<String, String> {
    state
        .svc_get_artifact_diff(&workspace_id, &flow_id, &artifact_key, from_version, to_version)
        .await
}

#[tauri::command]
pub async fn get_artifact_content(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<String, String> {
    state
        .svc_get_artifact_content(&workspace_id, &flow_id, &artifact_key, version)
        .await
}

#[tauri::command]
pub async fn get_artifact_preview(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<ArtifactPreviewDto, String> {
    state
        .svc_get_artifact_preview(&workspace_id, &flow_id, &artifact_key, version)
        .await
}

#[tauri::command]
pub fn list_approvals(
    state: State<'_, DesktopAppState>,
    flow_id: Option<String>,
) -> Result<Vec<ApprovalRecord>, String> {
    state.svc_list_approvals(flow_id.as_deref())
}

#[tauri::command]
pub async fn submit_approval(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    approval_id: String,
    verdict: ApprovalVerdict,
) -> Result<ApprovalRecord, String> {
    state
        .svc_submit_approval(&workspace_id, &approval_id, verdict)
        .await
}

#[tauri::command]
pub fn list_review_threads(
    state: State<'_, DesktopAppState>,
    flow_id: String,
    artifact_key: Option<String>,
) -> Result<Vec<InlineCommentThread>, String> {
    state.svc_list_review_threads(&flow_id, artifact_key.as_deref())
}

#[tauri::command]
pub async fn resolve_review_thread(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
) -> Result<InlineCommentThread, String> {
    state
        .svc_resolve_review_thread(&workspace_id, &flow_id, &thread_id)
        .await
}

#[tauri::command]
pub fn validate_workflow_yaml(
    state: State<'_, DesktopAppState>,
    yaml: String,
) -> WorkflowValidationDto {
    state.svc_validate_workflow_yaml(&yaml)
}

#[tauri::command]
pub fn market_search(
    state: State<'_, DesktopAppState>,
    query: String,
) -> Result<Vec<CatalogEntry>, String> {
    state.svc_market_search(&query)
}

#[tauri::command]
pub fn market_get_yaml(
    state: State<'_, DesktopAppState>,
    id: String,
    version: Option<String>,
) -> Result<String, String> {
    state.svc_market_get_yaml(&id, version.as_deref())
}

#[tauri::command]
pub fn market_get_layout(
    state: State<'_, DesktopAppState>,
    id: String,
    version: Option<String>,
) -> Result<Option<String>, String> {
    state.svc_market_get_layout(&id, version.as_deref())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn market_publish_from_yaml(
    state: State<'_, DesktopAppState>,
    id: String,
    name: String,
    version: String,
    description: String,
    tags: Vec<String>,
    workflow_yaml: String,
    layout_json: Option<String>,
) -> Result<CatalogEntry, String> {
    state.svc_market_publish_from_yaml(MarketPublishParams {
        id: &id,
        name: &name,
        version: &version,
        description: &description,
        tags,
        workflow_yaml: &workflow_yaml,
        layout_json,
    })
}

#[tauri::command]
pub fn market_delete_workflow(
    state: State<'_, DesktopAppState>,
    id: String,
    version: String,
) -> Result<(), String> {
    state.svc_market_delete_workflow(&id, &version)
}

#[tauri::command]
pub async fn probe_runtimes(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<RuntimeInfoDto>, String> {
    state.svc_probe_runtimes().await
}

#[tauri::command]
pub fn list_plugins(state: State<'_, DesktopAppState>) -> Vec<PluginDescriptor> {
    state.svc_list_plugins()
}

#[tauri::command]
pub fn list_runtime_configs(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<RuntimeViewDto>, String> {
    state.svc_list_runtime_configs()
}

#[tauri::command]
pub async fn scan_runtime(
    state: State<'_, DesktopAppState>,
    runtime_id: String,
) -> Result<RuntimeViewDto, String> {
    state.svc_scan_runtime(&runtime_id).await
}

#[tauri::command]
pub async fn scan_local_runtimes(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<RuntimeViewDto>, String> {
    state.svc_scan_local_runtimes().await
}

#[tauri::command]
pub async fn save_runtime_config(
    state: State<'_, DesktopAppState>,
    input: RuntimeConfigInput,
) -> Result<RuntimeViewDto, String> {
    state.svc_save_runtime_config(input).await
}

#[tauri::command]
pub fn update_workspace_config(
    state: State<'_, DesktopAppState>,
    input: WorkspaceConfigInput,
) -> Result<WorkspaceRecord, String> {
    state.svc_update_workspace_config(input)
}

#[tauri::command]
pub fn list_agents(state: State<'_, DesktopAppState>) -> Result<Vec<AgentProfileRecord>, String> {
    state.svc_list_agents()
}

#[tauri::command]
pub fn save_agent(
    state: State<'_, DesktopAppState>,
    input: AgentProfileInput,
) -> Result<AgentProfileRecord, String> {
    state.svc_save_agent(input)
}

#[tauri::command]
pub fn delete_agent(state: State<'_, DesktopAppState>, id: String) -> Result<(), String> {
    state.svc_delete_agent(&id)
}

#[tauri::command]
pub fn reset_builtin_agent(
    state: State<'_, DesktopAppState>,
    id: String,
) -> Result<AgentProfileRecord, String> {
    state.svc_reset_builtin_agent(&id)
}

#[tauri::command]
pub fn preview_merged_agent_config(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    agent_id: String,
) -> Result<MergedConfigPreviewDto, String> {
    state.svc_preview_merged_agent_config(&workspace_id, &agent_id)
}

#[tauri::command]
pub fn list_shared_skills(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<SharedSkillRecord>, String> {
    state.svc_list_shared_skills()
}

#[tauri::command]
pub fn import_skill_from_path(
    state: State<'_, DesktopAppState>,
    source_path: String,
) -> Result<SharedSkillRecord, String> {
    state.svc_import_skill_from_path(&source_path)
}

#[tauri::command]
pub fn delete_shared_skill(state: State<'_, DesktopAppState>, id: String) -> Result<(), String> {
    state.svc_delete_shared_skill(&id)
}

#[tauri::command]
pub fn scan_local_skills(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<SharedSkillRecord>, String> {
    state.svc_scan_local_skills()
}

#[tauri::command]
pub fn list_shared_mcps(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<SharedMcpRecord>, String> {
    state.svc_list_shared_mcps()
}

#[tauri::command]
pub fn save_shared_mcp(
    state: State<'_, DesktopAppState>,
    input: SharedMcpInput,
) -> Result<SharedMcpRecord, String> {
    state.svc_save_shared_mcp(input)
}

#[tauri::command]
pub fn delete_shared_mcp(state: State<'_, DesktopAppState>, id: String) -> Result<(), String> {
    state.svc_delete_shared_mcp(&id)
}

#[tauri::command]
pub fn scan_local_mcps(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<SharedMcpRecord>, String> {
    state.svc_scan_local_mcps()
}
