//! 无头工作台核心服务方法与 DTO（本地桌面宿主与远端 `zf serve` 共用同一份实现）。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::agent::{
    normalize_agent_id, parse_agent_markdown, AgentHookConfig, AgentHookKind, ToolsPolicy,
};
use zf_contracts::dsl::{parse_workflow_yaml, NodeSpec};
use zf_contracts::model::{ApprovalVerdict, InlineCommentThread};
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, ModelDescriptor, RuntimeCapability, RuntimeInfo, SlashCommandDescriptor,
};
use zf_host::{PluginDescriptor, ZF_PUBLISHER};
use zf_market::{pack_workflow_dir, CatalogEntry};
pub use zf_orchestrator::ChatAttachmentInput;
use zf_orchestrator::{
    default_mandatory_agent_hooks, preview_merged_agent_config as compute_merged_agent_config,
};
use zf_store::{
    AgentProfileRecord, AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, EdgeRecord,
    FlowRecord, NewTranscriptItem, NodeRecord, RuntimeConfigRecord, SharedMcpRecord,
    SharedSkillRecord, TranscriptItemRecord, WorkspaceRecord,
};
use zf_vault::{ArtifactVault, WorkspaceToml};

use crate::state::{
    copy_dir_recursive, expand_tilde, parse_skill_title_and_desc, remove_agent_from_disk,
    reset_builtin_agent_from_md, sync_agent_to_disk, sync_disk_skills_into_store,
    sync_hooks_to_disk, sync_mcps_to_disk, user_home_dir, WorkbenchBackend,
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
pub struct HostInfoDto {
    pub hostname: String,
    pub username: String,
    pub os: String,
    pub arch: String,
    pub home_dir: String,
    pub zeroflow_home: String,
    pub zf_version: String,
    pub path_sep: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsEntryDto {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub is_git_repo: bool,
    pub has_skill_md: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsDirListingDto {
    pub path: String,
    pub parent: Option<String>,
    pub home_dir: String,
    pub path_sep: String,
    pub entries: Vec<FsEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowDetailDto {
    pub flow: FlowRecord,
    pub nodes: Vec<NodeRecord>,
    pub edges: Vec<EdgeRecord>,
    pub artifacts: Vec<ArtifactVersionRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub agent_sessions: Vec<AgentSessionRecord>,
    #[serde(default)]
    pub package_agents: Vec<AgentProfileRecord>,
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
pub struct SlashCommandDescriptorDto {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub argument_hint: Option<String>,
    #[serde(default = "default_slash_kind")]
    pub kind: String,
    #[serde(default)]
    pub source: Option<String>,
}

fn default_slash_kind() -> String {
    "command".into()
}

impl From<SlashCommandDescriptor> for SlashCommandDescriptorDto {
    fn from(s: SlashCommandDescriptor) -> Self {
        Self {
            name: s.name,
            description: s.description,
            argument_hint: s.argument_hint,
            kind: s.kind,
            source: s.source,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCommandsResultDto {
    pub runtime_id: String,
    pub supports_compact: bool,
    pub commands: Vec<SlashCommandDescriptorDto>,
    pub scanned_at: String,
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
    #[serde(default)]
    pub slash_commands: Vec<SlashCommandDescriptorDto>,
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
            slash_commands: r.slash_commands.into_iter().map(Into::into).collect(),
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
    #[serde(default)]
    pub supports_compact: bool,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        Self {
            supports_resume: c.supports_resume,
            supports_tool_blacklist: c.supports_tool_blacklist,
            supports_hooks: c.supports_hooks,
            supports_mcp: c.supports_mcp,
            supports_reasoning_effort: c.supports_reasoning_effort,
            supports_compact: c.supports_compact,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachmentPreviewDto {
    pub name: String,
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

fn detect_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(raw) = fs::read_to_string("/etc/hostname") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output() {
        if out.status.success() {
            let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !h.is_empty() {
                return h;
            }
        }
    }
    "unknown".to_string()
}

fn detect_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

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
    let ext = Path::new(rel_path)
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

impl WorkbenchBackend {
    pub fn svc_host_info(&self) -> HostInfoDto {
        let home_dir = user_home_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    "C:\\".to_string()
                } else {
                    "/".to_string()
                }
            });
        HostInfoDto {
            hostname: detect_hostname(),
            username: detect_username(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            home_dir,
            zeroflow_home: self.data_dir.display().to_string(),
            zf_version: env!("CARGO_PKG_VERSION").to_string(),
            path_sep: std::path::MAIN_SEPARATOR.to_string(),
        }
    }

    pub fn svc_fs_list_dir(
        &self,
        path: Option<&str>,
        include_files: bool,
        show_hidden: bool,
    ) -> Result<FsDirListingDto, String> {
        let home = user_home_dir().unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from("C:\\")
            } else {
                PathBuf::from("/")
            }
        });
        let raw = path.map(str::trim).filter(|s| !s.is_empty());
        let target = match raw {
            None => home.clone(),
            Some(p) => expand_tilde(p),
        };
        if !target.exists() {
            return Err(format!("路径不存在：{}", target.display()));
        }
        if !target.is_dir() {
            return Err(format!("目标不是目录：{}", target.display()));
        }

        let canonical = target.canonicalize().unwrap_or(target);
        // Windows canonicalize 可能返回 `\\?\C:\...`，为前端展示去除扩展前缀
        let display_path = strip_windows_verbatim_prefix(&canonical);
        let parent = canonical
            .parent()
            .map(strip_windows_verbatim_prefix)
            .filter(|p| !p.is_empty() && p != &display_path);

        let mut entries = Vec::new();
        let read_dir = fs::read_dir(&canonical).map_err(|e| format!("无法读取目录 {}: {e}", display_path))?;
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let entry_path = item.path();
            let symlink_meta = fs::symlink_metadata(&entry_path).ok();
            let is_symlink = symlink_meta
                .as_ref()
                .is_some_and(|m| m.file_type().is_symlink());
            let meta = fs::metadata(&entry_path).ok();
            let is_dir = meta
                .as_ref()
                .map(|m| m.is_dir())
                .unwrap_or_else(|| symlink_meta.as_ref().is_some_and(|m| m.is_dir()));
            if !is_dir && !include_files {
                continue;
            }
            let size_bytes = if is_dir {
                0
            } else {
                meta.as_ref().map(|m| m.len()).unwrap_or(0)
            };
            let is_git_repo = is_dir && entry_path.join(".git").exists();
            let has_skill_md = is_dir && entry_path.join("SKILL.md").is_file();
            entries.push(FsEntryDto {
                name,
                path: strip_windows_verbatim_prefix(&entry_path),
                is_dir,
                is_symlink,
                size_bytes,
                is_git_repo,
                has_skill_md,
            });
        }

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(FsDirListingDto {
            path: display_path,
            parent,
            home_dir: strip_windows_verbatim_prefix(&home),
            path_sep: std::path::MAIN_SEPARATOR.to_string(),
            entries,
        })
    }

    pub fn svc_list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, String> {
        self.store.list_workspaces().map_err(|e| e.to_string())
    }

    pub fn svc_register_workspace(
        &self,
        name: &str,
        root_path: &str,
    ) -> Result<WorkspaceRecord, String> {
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
        let package_agents = load_flow_package_agents(engine.flow_package_root(flow_id).as_deref());
        let orchestrator_busy = orch.is_orchestrator_running(flow_id);
        let active_nodes = orch.active_node_keys(flow_id);
        Ok(FlowDetailDto {
            flow,
            nodes,
            edges,
            artifacts,
            approvals,
            agent_sessions,
            package_agents,
            readme_md,
            resume_md,
            orchestrator_busy,
            active_nodes,
        })
    }

    pub async fn svc_update_node_agent(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        agent_id: Option<&str>,
    ) -> Result<NodeRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        if orch.active_node_keys(flow_id).iter().any(|k| k == node_key) {
            return Err(format!(
                "节点 `{node_key}` 正在执行中，请先停止该节点后再更改 Agent"
            ));
        }

        let cleaned_agent = agent_id.map(str::trim).filter(|s| !s.is_empty());
        let pkg_root = engine.flow_package_root(flow_id);
        let (resolved_runtime, resolved_model) =
            resolve_agent_runtime_model(&self.store, &self.builtins_root, pkg_root.as_deref(), cleaned_agent);

        let updated = engine
            .update_node_agent(
                flow_id,
                node_key,
                cleaned_agent,
                resolved_runtime.as_deref(),
                resolved_model.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(updated)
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
        self.svc_chat_orchestrator_with_attachments(
            workspace_id,
            flow_id,
            message,
            &[],
            runtime_override,
            model_override,
            effort_override,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn svc_chat_orchestrator_with_attachments(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<TranscriptItemRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let res = orch
            .chat_with_orchestrator_with_attachments(
                flow_id,
                message,
                attachments,
                runtime_override,
                model_override,
                effort_override,
                Some(cb),
            )
            .await
            .map_err(|e| e.to_string());
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        res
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

    pub async fn svc_clear_orchestrator_session(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<TranscriptItemRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let rec = orch
            .clear_orchestrator_session(flow_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(rec)
    }

    /// 从指定编排消息轮次创建独立分支会话：复制截至该消息的编排对话记录与关联附件文件，返回新工作流。
    pub async fn svc_fork_orchestrator_turn(
        &self,
        workspace_id: &str,
        flow_id: &str,
        transcript_item_id: i64,
    ) -> Result<FlowRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let store = engine.store();
        let source_flow = store.get_flow(flow_id).map_err(|e| e.to_string())?;
        let target = store
            .get_transcript_item(transcript_item_id)
            .map_err(|e| e.to_string())?;
        if target.flow_id != flow_id || target.channel != "orchestrator" {
            return Err(format!(
                "目标对话记录 `{transcript_item_id}` 不属于工作流 `{flow_id}` 的编排会话"
            ));
        }

        let source_items: Vec<TranscriptItemRecord> = store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|t| t.id <= transcript_item_id)
            .collect();

        let mut forked_inputs: serde_json::Value =
            serde_json::from_str(&source_flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        if !forked_inputs.is_object() {
            forked_inputs = serde_json::json!({});
        }
        if let Some(obj) = forked_inputs.as_object_mut() {
            obj.insert("forked_from_flow_id".into(), serde_json::json!(flow_id));
            obj.insert(
                "forked_from_turn_id".into(),
                serde_json::json!(transcript_item_id),
            );
            let mut labeled = false;
            for key in ["user_request", "requirement", "bug_report"] {
                if let Some(existing) = obj.get(key).and_then(|v| v.as_str()).map(str::trim) {
                    if !existing.is_empty() {
                        let next_title = if existing.ends_with("(分支)") {
                            existing.to_string()
                        } else {
                            format!("{existing} (分支)")
                        };
                        obj.insert(key.into(), serde_json::json!(next_title));
                        labeled = true;
                        break;
                    }
                }
            }
            if !labeled {
                obj.insert(
                    "user_request".into(),
                    serde_json::json!(format!("{} (分支)", source_flow.workflow_name)),
                );
            }
        }

        let new_flow_id = format!(
            "{}-br-{}",
            Utc::now().format("%Y%m%d"),
            &uuid::Uuid::new_v4().simple().to_string()[..4]
        );
        let created = engine
            .create_flow(&new_flow_id, &source_flow.workflow_yaml, forked_inputs)
            .map_err(|e| e.to_string())?;
        if let Ok((_, pkg_dir)) = self.market.ensure_installed_persistent(
            &created.workflow_id,
            Some(&created.workflow_version),
            &self.workflows_dir(),
        ) {
            let _ = engine.attach_flow_package(&created.flow_id, &pkg_dir);
        }
        if !source_items.is_empty() {
            let _ = engine.begin_flow(&created.flow_id);
        }

        let vault = engine.vault();
        for item in &source_items {
            let meta_val: serde_json::Value = serde_json::from_str(&item.metadata_json)
                .unwrap_or_else(|_| serde_json::json!({}));
            if let Some(atts) = meta_val.get("attachments").and_then(|v| v.as_array()) {
                for att in atts {
                    if let Some(rel) = att.get("relative_path").and_then(|v| v.as_str()) {
                        let norm_rel = rel.trim().replace('\\', "/");
                        if norm_rel.starts_with("attachments/")
                            && !norm_rel.contains("..")
                            && !norm_rel.starts_with('/')
                        {
                            let src_truth = vault.truth_flow_dir(flow_id).join(&norm_rel);
                            let src_mirror = vault.flow_dir(flow_id).join(&norm_rel);
                            let bytes = if src_truth.is_file() {
                                fs::read(&src_truth).ok()
                            } else if src_mirror.is_file() {
                                fs::read(&src_mirror).ok()
                            } else {
                                None
                            };
                            if let Some(b) = bytes {
                                let _ = vault.write_managed_file(&created.flow_id, &norm_rel, &b);
                            }
                        }
                    }
                }
            }
            store
                .append_transcript_item(&NewTranscriptItem {
                    flow_id: &created.flow_id,
                    channel: &item.channel,
                    node_key: item.node_key.as_deref(),
                    attempt: item.attempt,
                    role: &item.role,
                    runtime_id: item.runtime_id.as_deref(),
                    model_id: item.model_id.as_deref(),
                    content: &item.content,
                    metadata: meta_val,
                })
                .map_err(|e| e.to_string())?;
        }

        let _ = vault.refresh_flow_docs(&created.flow_id);
        let refreshed = store
            .get_flow(&created.flow_id)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", created.flow_id.clone());
        Ok(refreshed)
    }

    pub async fn svc_send_orchestrator_followup(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<bool, String> {
        self.svc_send_orchestrator_followup_with_attachments(workspace_id, flow_id, message, &[])
            .await
    }

    pub async fn svc_send_orchestrator_followup_with_attachments(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
    ) -> Result<bool, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let delivered = orch
            .send_orchestrator_followup_with_attachments(flow_id, message, attachments)
            .await
            .map_err(|e| e.to_string())?;
        if delivered {
            self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        }
        Ok(delivered)
    }

    pub async fn svc_get_chat_attachment(
        &self,
        workspace_id: &str,
        flow_id: &str,
        relative_path: &str,
    ) -> Result<ChatAttachmentPreviewDto, String> {
        let norm_rel = relative_path.trim().replace('\\', "/");
        if !norm_rel.starts_with("attachments/")
            || norm_rel.contains("..")
            || norm_rel.starts_with('/')
            || norm_rel.contains(':')
        {
            return Err("非法附件相对路径".into());
        }
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let vault = engine.vault();
        let truth_full = vault.truth_flow_dir(flow_id).join(&norm_rel);
        let mirror_full = vault.flow_dir(flow_id).join(&norm_rel);
        let bytes = if truth_full.is_file() {
            fs::read(&truth_full).map_err(|e| format!("读取附件失败: {e}"))?
        } else if mirror_full.is_file() {
            fs::read(&mirror_full).map_err(|e| format!("读取附件失败: {e}"))?
        } else {
            return Err(format!("附件 `{norm_rel}` 不存在或已被清理"));
        };

        let mime = infer_mime_from_path(&norm_rel, "");
        let size_bytes = bytes.len() as u64;
        let file_name = Path::new(&norm_rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&norm_rel)
            .to_string();

        const MAX_CHAT_IMAGE_PREVIEW_BYTES: usize = 15 * 1024 * 1024;
        let (encoding, content, truncated) =
            if (mime.starts_with("image/") || mime == "application/pdf")
                && bytes.len() <= MAX_CHAT_IMAGE_PREVIEW_BYTES
            {
                ("base64".to_string(), encode_base64(&bytes), false)
            } else if is_text_like_mime(&mime)
                || (bytes.len() <= MAX_TEXT_PREVIEW_BYTES
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok())
            {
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
            } else {
                ("unsupported".to_string(), String::new(), false)
            };

        Ok(ChatAttachmentPreviewDto {
            name: file_name,
            relative_path: norm_rel,
            mime,
            size_bytes,
            encoding,
            content,
            truncated,
        })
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
                && !engine.approvals().has_active_waiter(approval_id)
        });
        let out = engine
            .submit_approval(approval_id, verdict.clone())
            .map_err(|e| e.to_string())?;

        // ADR-006：若审批发起方已超过热等待窗口并优雅挂起，人类提交裁决后以工具消息记录结果并由宿主自动唤醒原会话
        if was_suspended {
            let cb = self.make_delta_callback();
            let timeout = if out.record.node_key == "_orchestrator" {
                Duration::from_secs(1800)
            } else {
                Duration::from_secs(600)
            };
            if let Err(e) = orch.wake_after_approval(&out.record, &verdict, timeout, Some(cb)) {
                eprintln!(
                    "[zeroflow] 审批单 `{approval_id}` 自动唤醒 `{}` 失败: {e}",
                    out.record.node_key
                );
            }
        }
        self.emit_event("zeroflow://flow-updated", out.record.flow_id.clone());
        self.emit_event("zeroflow://approval-updated", out.record.flow_id.clone());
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

    fn is_builtin_workflow_id(&self, id: &str) -> Result<bool, String> {
        let clean = id.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        if clean == "feature-delivery" || clean == "hotfix-triage" {
            return Ok(true);
        }
        if self
            .builtins_root
            .join("official-plugins")
            .join(clean)
            .join("zfw.toml")
            .is_file()
        {
            return Ok(true);
        }
        let matches = self.market.search(clean).map_err(|e| e.to_string())?;
        Ok(matches
            .iter()
            .any(|e| e.id == clean && is_builtin_catalog_entry(e)))
    }

    fn resolve_agent_file_for_publish(&self, raw_ref: &str, norm_id: &str) -> Option<PathBuf> {
        let fname = format!("{norm_id}.md");
        let direct_candidates = [
            self.agents_dir().join(&fname),
            self.builtins_root.join("builtins").join("agents").join(&fname),
        ];
        for cand in direct_candidates {
            if cand.is_file() {
                return Some(cand);
            }
        }

        let official_root = self.builtins_root.join("official-plugins");
        if official_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&official_root) {
                let mut dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                dirs.sort();
                for dir in dirs {
                    let by_id = dir.join("agents").join(&fname);
                    if by_id.is_file() {
                        return Some(by_id);
                    }
                    if is_safe_rel_path(raw_ref) {
                        let by_rel = dir.join(raw_ref);
                        if by_rel.is_file() {
                            return Some(by_rel);
                        }
                    }
                }
            }
        }

        let workflows_root = self.workflows_dir();
        if workflows_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&workflows_root) {
                let mut id_dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                id_dirs.sort();
                for id_dir in id_dirs {
                    if let Ok(vrd) = fs::read_dir(&id_dir) {
                        let mut ver_dirs: Vec<PathBuf> = vrd
                            .filter_map(|e| e.ok().map(|x| x.path()))
                            .filter(|p| p.is_dir())
                            .collect();
                        ver_dirs.sort();
                        for ver_dir in ver_dirs.into_iter().rev() {
                            let by_id = ver_dir.join("agents").join(&fname);
                            if by_id.is_file() {
                                return Some(by_id);
                            }
                            if is_safe_rel_path(raw_ref) {
                                let by_rel = ver_dir.join(raw_ref);
                                if by_rel.is_file() {
                                    return Some(by_rel);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn resolve_template_file_for_publish(&self, tpl_rel: &str) -> Option<PathBuf> {
        if !is_safe_rel_path(tpl_rel) {
            return None;
        }
        let direct = self.builtins_root.join(tpl_rel);
        if direct.is_file() {
            return Some(direct);
        }

        let official_root = self.builtins_root.join("official-plugins");
        if official_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&official_root) {
                let mut dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                dirs.sort();
                for dir in dirs {
                    let cand = dir.join(tpl_rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }

        let workflows_root = self.workflows_dir();
        if workflows_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&workflows_root) {
                let mut id_dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                id_dirs.sort();
                for id_dir in id_dirs {
                    if let Ok(vrd) = fs::read_dir(&id_dir) {
                        let mut ver_dirs: Vec<PathBuf> = vrd
                            .filter_map(|e| e.ok().map(|x| x.path()))
                            .filter(|p| p.is_dir())
                            .collect();
                        ver_dirs.sort();
                        for ver_dir in ver_dirs.into_iter().rev() {
                            let cand = ver_dir.join(tpl_rel);
                            if cand.is_file() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn stage_publish_assets(&self, stage: &Path, workflow_yaml: &str) -> Result<(), String> {
        let wf = parse_workflow_yaml(workflow_yaml).map_err(|e| e.to_string())?;
        let mut agent_refs = BTreeSet::new();
        let mut template_refs = BTreeSet::new();
        agent_refs.insert(wf.orchestrator.agent.clone());
        collect_publish_asset_refs(&wf.nodes, &mut agent_refs, &mut template_refs);

        for raw_agent in agent_refs {
            let norm = normalize_agent_id(&raw_agent);
            if norm.is_empty()
                || matches!(norm.as_str(), "orchestrator" | "sub-orchestrator" | "worker")
            {
                continue;
            }
            if let Some(src) = self.resolve_agent_file_for_publish(&raw_agent, &norm) {
                let dst = stage.join("agents").join(format!("{norm}.md"));
                if !dst.is_file() {
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                }
            }
        }

        for tpl_rel in template_refs {
            if let Some(src) = self.resolve_template_file_for_publish(&tpl_rel) {
                let dst = stage.join(&tpl_rel);
                if !dst.is_file() {
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                }
            }
        }

        Ok(())
    }

    pub fn svc_market_publish_from_yaml(
        &self,
        params: MarketPublishParams<'_>,
    ) -> Result<CatalogEntry, String> {
        if self.is_builtin_workflow_id(params.id)? {
            return Err(format!(
                "内置工作流 `{}` 不可直接修改，请重命名 ID 后再发布",
                params.id
            ));
        }

        let safe_tags: Vec<String> = params
            .tags
            .into_iter()
            .filter(|t| t != "builtin" && t != "official")
            .collect();

        let stage = std::env::temp_dir().join(format!(
            "zf-pub-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        let zfw_out = std::env::temp_dir().join(format!(
            "{}-{}-{}.zfw",
            params.id,
            params.version,
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));

        let result = (|| -> Result<CatalogEntry, String> {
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
                tags: &safe_tags,
            });
            fs::write(stage.join("zfw.toml"), manifest_toml).map_err(|e| e.to_string())?;
            fs::write(stage.join("workflow.zf.yaml"), params.workflow_yaml)
                .map_err(|e| e.to_string())?;
            if let Some(layout) = params.layout_json {
                fs::write(stage.join(".zf.layout.json"), layout).map_err(|e| e.to_string())?;
            }
            self.stage_publish_assets(&stage, params.workflow_yaml)?;

            pack_workflow_dir(&stage, &zfw_out).map_err(|e| e.to_string())?;
            let entry = self
                .market
                .publish_archive(&zfw_out)
                .map_err(|e| e.to_string())?;
            // 同步刷新本地持久化安装目录，避免同版本重新发布后读到旧缓存 YAML
            let _ = self
                .market
                .install_persistent(&entry.id, &entry.version, &self.workflows_dir());
            Ok(entry)
        })();

        let _ = fs::remove_dir_all(&stage);
        let _ = fs::remove_file(&zfw_out);
        result
    }

    pub fn svc_market_delete_workflow(&self, id: &str, version: &str) -> Result<(), String> {
        if self.is_builtin_workflow_id(id)? {
            return Err(format!("内置工作流 `{id}` 不可删除"));
        }
        let matches = self.market.search(id).map_err(|e| e.to_string())?;
        if let Some(entry) = matches.iter().find(|e| {
            e.id == id && (version.is_empty() || version == "latest" || e.version == version)
        }) {
            if is_builtin_catalog_entry(entry) {
                return Err(format!("内置工作流 `{id}` 不可删除"));
            }
        }
        self.market
            .delete_package(id, version)
            .map_err(|e| e.to_string())?;
        if !version.is_empty() && version != "latest" {
            let installed = self.workflows_dir().join(id).join(version);
            if installed.is_dir() {
                let _ = fs::remove_dir_all(&installed);
            }
        }
        Ok(())
    }

    pub async fn svc_probe_runtimes(&self) -> Result<Vec<RuntimeInfoDto>, String> {
        let rts = self
            .zpf_host
            .probe_all_runtimes()
            .await
            .map_err(|e| e.to_string())?;
        Ok(rts.into_iter().map(Into::into).collect())
    }

    pub async fn svc_probe_runtime_commands(
        &self,
        workspace_id: &str,
        runtime_id: &str,
        force_refresh: bool,
    ) -> Result<RuntimeCommandsResultDto, String> {
        const CACHE_TTL: Duration = Duration::from_secs(60);
        let cache_key = (workspace_id.to_string(), runtime_id.to_string());
        if !force_refresh {
            let guard = self.runtime_commands_cache.lock().await;
            if let Some(cached) = guard.get(&cache_key) {
                if cached.fetched_at.elapsed() < CACHE_TTL {
                    return Ok(RuntimeCommandsResultDto {
                        runtime_id: runtime_id.to_string(),
                        supports_compact: cached.supports_compact,
                        commands: cached.commands.clone(),
                        scanned_at: cached.scanned_at.clone(),
                    });
                }
            }
        }

        let ws_root = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .map(|w| w.root_path);
        let Some(cfg) = self
            .store
            .get_runtime_config(runtime_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(RuntimeCommandsResultDto {
                runtime_id: runtime_id.to_string(),
                supports_compact: false,
                commands: Vec::new(),
                scanned_at: Utc::now().to_rfc3339(),
            });
        };
        if !cfg.enabled {
            return Ok(RuntimeCommandsResultDto {
                runtime_id: runtime_id.to_string(),
                supports_compact: false,
                commands: Vec::new(),
                scanned_at: Utc::now().to_rfc3339(),
            });
        }

        let env_pairs: Vec<EnvPair> = cfg
            .env
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        let raw_cmds = self
            .zpf_host
            .probe_runtime_commands(
                &cfg.adapter_id,
                ws_root,
                cfg.binary_path.clone(),
                env_pairs,
            )
            .await
            .map_err(|e| e.to_string())?;
        let commands: Vec<SlashCommandDescriptorDto> =
            raw_cmds.into_iter().map(Into::into).collect();
        let cached_supports_compact = cfg
            .cached_scan_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<RuntimeInfoDto>(s).ok())
            .map(|info| info.capabilities.supports_compact)
            .unwrap_or_else(|| matches!(runtime_id, "claude-code" | "codex"));
        let scanned_at = Utc::now().to_rfc3339();
        {
            let mut guard = self.runtime_commands_cache.lock().await;
            guard.insert(
                cache_key,
                crate::state::CachedRuntimeCommands {
                    fetched_at: Instant::now(),
                    commands: commands.clone(),
                    supports_compact: cached_supports_compact,
                    scanned_at: scanned_at.clone(),
                },
            );
        }
        Ok(RuntimeCommandsResultDto {
            runtime_id: runtime_id.to_string(),
            supports_compact: cached_supports_compact,
            commands,
            scanned_at,
        })
    }

    pub fn svc_list_plugins(&self) -> Vec<PluginDescriptor> {
        self.zpf_host.list_plugins()
    }

    pub fn svc_list_runtime_configs(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let configs = self.store.list_runtime_configs().map_err(|e| e.to_string())?;
        Ok(configs
            .into_iter()
            .filter(|c| self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            .map(runtime_record_to_view)
            .filter(is_runtime_supported_on_machine)
            .collect())
    }

    pub async fn svc_scan_runtime(&self, runtime_id: &str) -> Result<RuntimeViewDto, String> {
        let mut cfg = self
            .store
            .get_runtime_config(runtime_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到运行时配置 `{runtime_id}`"))?;
        self.scan_single_runtime_cfg(&mut cfg).await?;
        Ok(runtime_record_to_view(cfg))
    }

    pub async fn svc_scan_local_runtimes(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let mut configs: Vec<RuntimeConfigRecord> = self
            .store
            .list_runtime_configs()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|c| self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            .collect();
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
            if let Some(m) = dto
                .models
                .iter()
                .find(|m| m.is_default)
                .or(dto.models.first())
            {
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
        let eff =
            compute_merged_agent_config(&self.store, &self.builtins_root, workspace_id, agent_id)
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

    /// 从目录（含 `SKILL.md`）或单个 `.md` 文件导入 Skill 到 `~/.zeroflow/skills/<id>/`（仅导入管理，不支持编辑）。
    pub fn svc_import_skill_from_path(&self, source_path: &str) -> Result<SharedSkillRecord, String> {
        let src = expand_tilde(source_path.trim());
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
                src.parent().map(Path::to_path_buf)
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
                        p.parent().map(Path::to_path_buf)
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
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );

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
                            if let Some(rec) = mcp_from_json_spec(id, spec, "imported_claude", &now)
                            {
                                let _ = self.store.upsert_shared_mcp(&rec);
                            }
                        }
                    }
                }
            }
        }

        let codex_cfg = home.join(".codex").join("config.toml");
        if let Ok(raw) = fs::read_to_string(&codex_cfg) {
            if let Ok(val) = toml::from_str::<toml::Value>(&raw) {
                if let Some(map) = val.get("mcp_servers").and_then(|v| v.as_table()) {
                    for (id, spec) in map {
                        if id == "zeroflow-core" {
                            continue;
                        }
                        if let Ok(json_spec) = serde_json::to_value(spec) {
                            if let Some(rec) =
                                mcp_from_json_spec(id, &json_spec, "imported_codex", &now)
                            {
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

fn strip_windows_verbatim_prefix(path: &Path) -> String {
    let s = path.display().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s
}

fn is_runtime_supported_on_machine(view: &RuntimeViewDto) -> bool {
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
    let url = obj
        .get("url")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    if command.is_none() && url.is_none() {
        return None;
    }
    let transport = obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if url.is_some() {
                "http".into()
            } else {
                "stdio".into()
            }
        });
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
        description: format!("从当前主机 ({source}) 扫描导入"),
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
    let version = json
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("1.0.0");
    let publisher = json.get("publisher").and_then(|v| v.as_str()).unwrap_or("");
    let description = json
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");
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

fn is_builtin_catalog_entry(entry: &CatalogEntry) -> bool {
    entry.tags.iter().any(|t| t == "builtin" || t == "official")
        || entry.archive_rel_path.starts_with("builtins/")
        || entry.id == "feature-delivery"
        || entry.id == "hotfix-triage"
}

fn is_safe_rel_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
    {
        return false;
    }
    !trimmed.split(['/', '\\']).any(|seg| seg == "..")
}

fn collect_publish_asset_refs(
    nodes: &[NodeSpec],
    agents: &mut BTreeSet<String>,
    templates: &mut BTreeSet<String>,
) {
    for n in nodes {
        if let Some(a) = &n.agent {
            if !a.trim().is_empty() {
                agents.insert(a.clone());
            }
        }
        for art in &n.artifacts {
            if let Some(t) = &art.template {
                if !t.trim().is_empty() {
                    templates.insert(t.clone());
                }
            }
        }
        if let Some(sub) = &n.workflow {
            if let Some(o) = &sub.orchestrator {
                if !o.agent.trim().is_empty() {
                    agents.insert(o.agent.clone());
                }
            }
            collect_publish_asset_refs(&sub.nodes, agents, templates);
        }
    }
}

fn load_flow_package_agents(pkg_root: Option<&Path>) -> Vec<AgentProfileRecord> {
    let Some(pkg) = pkg_root else {
        return Vec::new();
    };
    let agents_dir = pkg.join("agents");
    let Ok(entries) = fs::read_dir(&agents_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    paths.sort();

    let now = Utc::now().to_rfc3339();
    let mut out = Vec::new();
    for path in paths {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(def) = parse_agent_markdown(&raw) else {
            continue;
        };
        let role_kind = match def.manifest.role_kind {
            zf_contracts::model::RunRole::Orchestrator => "orchestrator",
            _ => "executor",
        }
        .to_string();

        let mut mcps = vec!["zeroflow-core".to_string()];
        for m in &def.manifest.mcp {
            if !mcps.contains(m) {
                mcps.push(m.clone());
            }
        }

        let mut hooks = default_mandatory_agent_hooks();
        for hid in &def.manifest.hooks {
            if !hooks.iter().any(|h| h.id == *hid) {
                hooks.push(AgentHookConfig {
                    id: hid.clone(),
                    kind: AgentHookKind::Builtin,
                    event: "PreToolUse".into(),
                    matcher: "*".into(),
                    command: String::new(),
                    timeout_ms: None,
                    enabled: true,
                });
            }
        }
        for ch in &def.manifest.custom_hooks {
            hooks.push(ch.clone());
        }

        let mut cli_tools = vec!["zf".to_string()];
        for c in &def.manifest.cli {
            if !cli_tools.contains(c) {
                cli_tools.push(c.clone());
            }
        }

        let desc = def.manifest.description.clone().unwrap_or_else(|| {
            def.system_prompt
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string()
        });

        out.push(AgentProfileRecord {
            id: format!("agents/{fname}"),
            name: def.manifest.name,
            description: desc,
            role_kind,
            source: "package".into(),
            runtime_id: def.manifest.default_runtime,
            model_id: def.manifest.default_model,
            reasoning_effort: def.manifest.default_reasoning_effort,
            skills: def.manifest.skills,
            mcps,
            hooks,
            cli_tools,
            tools_policy: def.manifest.tools_policy,
            env: def.manifest.env,
            system_prompt: def.system_prompt,
            created_at: now.clone(),
            updated_at: now.clone(),
        });
    }
    out
}

fn resolve_agent_runtime_model(
    store: &zf_store::Store,
    builtins_root: &Path,
    pkg_root: Option<&Path>,
    agent_ref: Option<&str>,
) -> (Option<String>, Option<String>) {
    let Some(raw) = agent_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    if let Some(pkg) = pkg_root {
        if is_safe_rel_path(raw) {
            let candidate = pkg.join(raw);
            if candidate.is_file() {
                if let Ok(content) = fs::read_to_string(&candidate) {
                    if let Ok(def) = parse_agent_markdown(&content) {
                        return (def.manifest.default_runtime, def.manifest.default_model);
                    }
                }
            }
        }
    }
    let norm = normalize_agent_id(raw);
    if let Some(rec) = store
        .get_agent(raw)
        .ok()
        .flatten()
        .or_else(|| store.get_agent(&norm).ok().flatten())
    {
        return (rec.runtime_id, rec.model_id);
    }
    let builtin_path = builtins_root
        .join("builtins")
        .join("agents")
        .join(format!("{norm}.md"));
    if builtin_path.is_file() {
        if let Ok(content) = fs::read_to_string(&builtin_path) {
            if let Ok(def) = parse_agent_markdown(&content) {
                return (def.manifest.default_runtime, def.manifest.default_model);
            }
        }
    }
    (None, None)
}
