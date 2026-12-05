//! Tauri v2 前端 IPC Commands 与可直接用于集成测试的服务方法。

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::model::{ApprovalVerdict, InlineCommentThread};
use zf_contracts::zeroflow_runtime::types::{ModelDescriptor, RuntimeCapability};
use zf_host::ZF_PUBLISHER;
use zf_market::{pack_workflow_dir, CatalogEntry};
use zf_orchestrator::AgentDeltaCallback;
use zf_store::{
    ApprovalRecord, ArtifactVersionRecord, FlowRecord, NodeRecord, StepRecord,
    TranscriptItemRecord, WorkspaceRecord,
};

use crate::state::DesktopAppState;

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
    pub steps: Vec<StepRecord>,
    pub artifacts: Vec<ArtifactVersionRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub readme_md: String,
    pub resume_md: String,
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
    pub authenticated: bool,
    pub status_message: Option<String>,
    pub capabilities: RuntimeCapabilityDto,
    pub models: Vec<ModelDescriptorDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCapabilityDto {
    pub supports_resume: bool,
    pub supports_tool_blacklist: bool,
    pub supports_hooks: bool,
    pub supports_mcp: bool,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        Self {
            supports_resume: c.supports_resume,
            supports_tool_blacklist: c.supports_tool_blacklist,
            supports_hooks: c.supports_hooks,
            supports_mcp: c.supports_mcp,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDescriptorDto {
    pub id: String,
    pub display_name: String,
    pub context_window: u32,
}

impl From<ModelDescriptor> for ModelDescriptorDto {
    fn from(m: ModelDescriptor) -> Self {
        Self {
            id: m.id,
            display_name: m.display_name,
            context_window: m.context_window,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteOutcomeDto {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryDto {
    pub flow_id: String,
    pub interrupted_steps: Vec<String>,
    pub pending_approvals: Vec<String>,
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
            .start_flow(&fid, workflow_yaml, inputs)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow.flow_id.clone());
        Ok(flow)
    }

    pub async fn svc_get_flow_detail(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowDetailDto, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let flow = engine.store().get_flow(flow_id).map_err(|e| e.to_string())?;
        let nodes = engine.store().list_nodes(flow_id).map_err(|e| e.to_string())?;
        let steps = engine.store().list_steps(flow_id).map_err(|e| e.to_string())?;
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
        Ok(FlowDetailDto {
            flow,
            nodes,
            steps,
            artifacts,
            approvals,
            readme_md,
            resume_md,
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

    pub async fn svc_dispatch_step(
        &self,
        workspace_id: &str,
        flow_id: &str,
        step_key: &str,
    ) -> Result<StepRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .dispatch_step(flow_id, step_key)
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
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let res = orch
            .execute_node_with_runtime_streaming(
                flow_id,
                node_key,
                brief,
                runtime_override,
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

    pub async fn svc_execute_step_with_runtime(
        &self,
        workspace_id: &str,
        flow_id: &str,
        step_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
    ) -> Result<ExecuteOutcomeDto, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let res = orch
            .execute_step_with_runtime_streaming(
                flow_id,
                step_key,
                brief,
                runtime_override,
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
            interrupted_steps: plan.interrupted_steps,
            pending_approvals: plan.pending_approvals,
        })
    }

    pub async fn svc_chat_orchestrator(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<TranscriptItemRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let rec = orch
            .chat_with_orchestrator(flow_id, message)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(rec)
    }

    pub fn svc_list_transcripts(
        &self,
        flow_id: &str,
        channel: Option<&str>,
        node_key: Option<&str>,
        step_key: Option<&str>,
    ) -> Result<Vec<TranscriptItemRecord>, String> {
        self.store
            .list_transcript_items(flow_id, channel, node_key, step_key)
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
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let out = engine
            .submit_approval(approval_id, verdict)
            .map_err(|e| e.to_string())?;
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
        let dest = std::env::temp_dir().join(format!(
            "zf-mkt-read-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let man = self
            .market
            .install(id, version.unwrap_or("latest"), &dest)
            .map_err(|e| e.to_string())?;
        let raw = fs::read_to_string(dest.join(&man.entry)).map_err(|e| e.to_string())?;
        let _ = fs::remove_dir_all(&dest);
        Ok(raw)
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

    pub async fn svc_probe_runtimes(&self) -> Result<Vec<RuntimeInfoDto>, String> {
        let rts = self
            .zpf_host
            .probe_all_runtimes()
            .await
            .map_err(|e| e.to_string())?;
        Ok(rts
            .into_iter()
            .map(|r| RuntimeInfoDto {
                id: r.id,
                display_name: r.display_name,
                cli_version: r.cli_version,
                authenticated: r.authenticated,
                status_message: r.status_message,
                capabilities: r.capabilities.into(),
                models: r.models.into_iter().map(Into::into).collect(),
            })
            .collect())
    }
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
pub async fn dispatch_step(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    step_key: String,
) -> Result<StepRecord, String> {
    state
        .svc_dispatch_step(&workspace_id, &flow_id, &step_key)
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
pub async fn execute_node_with_runtime(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    brief: String,
    runtime_override: Option<String>,
) -> Result<ExecuteOutcomeDto, String> {
    state
        .svc_execute_node_with_runtime(
            &workspace_id,
            &flow_id,
            &node_key,
            &brief,
            runtime_override.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn execute_step_with_runtime(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    step_key: String,
    brief: String,
    runtime_override: Option<String>,
) -> Result<ExecuteOutcomeDto, String> {
    state
        .svc_execute_step_with_runtime(
            &workspace_id,
            &flow_id,
            &step_key,
            &brief,
            runtime_override.as_deref(),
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
pub async fn chat_orchestrator(
    state: State<'_, DesktopAppState>,
    workspace_id: String,
    flow_id: String,
    message: String,
) -> Result<TranscriptItemRecord, String> {
    state
        .svc_chat_orchestrator(&workspace_id, &flow_id, &message)
        .await
}

#[tauri::command]
pub fn list_transcripts(
    state: State<'_, DesktopAppState>,
    flow_id: String,
    channel: Option<String>,
    node_key: Option<String>,
    step_key: Option<String>,
) -> Result<Vec<TranscriptItemRecord>, String> {
    state.svc_list_transcripts(
        &flow_id,
        channel.as_deref(),
        node_key.as_deref(),
        step_key.as_deref(),
    )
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
pub async fn probe_runtimes(
    state: State<'_, DesktopAppState>,
) -> Result<Vec<RuntimeInfoDto>, String> {
    state.svc_probe_runtimes().await
}
