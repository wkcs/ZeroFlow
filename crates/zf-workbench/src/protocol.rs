//! ZeroFlow 远端工作台多路复用 JSON-RPC + 事件流线协议。

use serde::{Deserialize, Serialize};
use zf_contracts::model::ApprovalVerdict;

use crate::service::{
    AgentProfileInput, ApplyPluginBundleInput, ChatAttachmentInput, EffectiveNodeConfigInput,
    ExecutePluginCommandInput, ExportPluginBundleInput, HostInfoDto, InstallPluginSpecInput,
    InvokePluginUiActionInput, MarketPublishParams, NodeOverrideInput, RenderPluginUiInput,
    RuntimeConfigInput, SavePluginConfigInput, SaveSharedSkillInput, SharedMcpInput,
    SwitchBundleProfileInput, WorkspaceConfigInput,
};
use crate::state::WorkbenchBackend;

/// 协议版本号。
pub const PROTOCOL_VERSION: u32 = 1;

/// 线协议帧前缀：屏蔽远端登录 Shell / MOTD / `.bashrc` 或插件 stdout 杂音。
pub const RPC_FRAME_PREFIX: &str = "@@ZF_RPC@@";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireMessage {
    Ready {
        protocol: u32,
        host: HostInfoDto,
    },
    Request {
        id: u64,
        method: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    Response {
        id: u64,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Event {
        event: String,
        payload: serde_json::Value,
    },
    Ping {
        id: u64,
    },
    Pong {
        id: u64,
    },
}

pub fn encode_wire_frame(msg: &WireMessage) -> Result<Vec<u8>, serde_json::Error> {
    let json = serde_json::to_string(msg)?;
    let mut bytes = Vec::with_capacity(RPC_FRAME_PREFIX.len() + json.len() + 1);
    bytes.extend_from_slice(RPC_FRAME_PREFIX.as_bytes());
    bytes.extend_from_slice(json.as_bytes());
    bytes.push(b'\n');
    Ok(bytes)
}

/// 解析一行 stdout：若不以 `RPC_FRAME_PREFIX` 开头则返回 `None`（视为诊断日志输出）。
pub fn decode_wire_frame(line: &str) -> Option<Result<WireMessage, serde_json::Error>> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let body = trimmed.strip_prefix(RPC_FRAME_PREFIX)?;
    Some(serde_json::from_str::<WireMessage>(body))
}

fn parse_params<T: for<'de> Deserialize<'de>>(params: serde_json::Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|e| format!("RPC 参数解析失败: {e}"))
}

/// 兼容省略 `params`（`Value::Null`）的无必填参数 RPC，归一化为 `{}` 后继续走严格 `deny_unknown_fields` 反序列化。
fn parse_optional_params<T: for<'de> Deserialize<'de>>(
    params: serde_json::Value,
) -> Result<T, String> {
    let normalized = if params.is_null() {
        serde_json::json!({})
    } else {
        params
    };
    parse_params(normalized)
}

fn to_json<T: Serialize>(val: T) -> Result<serde_json::Value, String> {
    serde_json::to_value(val).map_err(|e| format!("RPC 结果序列化失败: {e}"))
}

pub async fn dispatch_rpc(
    backend: &WorkbenchBackend,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match method {
        "host_info" => to_json(backend.svc_host_info()),
        "fs_list_dir" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                path: Option<String>,
                #[serde(default)]
                include_files: bool,
                #[serde(default)]
                show_hidden: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_fs_list_dir(p.path.as_deref(), p.include_files, p.show_hidden)?)
        }
        "fs_read_file" => {
            #[derive(Deserialize)]
            struct P {
                path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_fs_read_file(&p.path)?)
        }
        "fs_search_files" => {
            #[derive(Deserialize)]
            struct P {
                root_path: String,
                #[serde(default)]
                query: String,
                #[serde(default)]
                limit: Option<usize>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_fs_search_files(&p.root_path, &p.query, p.limit.unwrap_or(40))?)
        }
        "pty_open" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                cwd: String,
                #[serde(default = "default_pty_cols")]
                cols: u16,
                #[serde(default = "default_pty_rows")]
                rows: u16,
            }
            fn default_pty_cols() -> u16 {
                80
            }
            fn default_pty_rows() -> u16 {
                24
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_pty_open(&p.session_id, &p.cwd, p.cols, p.rows).await?)
        }
        "pty_write" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                data: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_pty_write(&p.session_id, &p.data).await?;
            Ok(serde_json::Value::Null)
        }
        "pty_resize" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                cols: u16,
                rows: u16,
            }
            let p: P = parse_params(params)?;
            backend.svc_pty_resize(&p.session_id, p.cols, p.rows).await?;
            Ok(serde_json::Value::Null)
        }
        "pty_close" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_pty_close(&p.session_id).await?;
            Ok(serde_json::Value::Null)
        }
        "list_workspaces" => to_json(backend.svc_list_workspaces()?),
        "register_workspace" => {
            #[derive(Deserialize)]
            struct P {
                name: String,
                root_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_register_workspace(&p.name, &p.root_path)?)
        }
        "delete_workspace" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_workspace(&p.workspace_id).await?;
            Ok(serde_json::Value::Null)
        }
        "list_flows" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_flows(&p.workspace_id)?)
        }
        "start_flow" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                workflow_yaml: String,
                #[serde(default)]
                inputs: serde_json::Value,
                #[serde(default)]
                flow_id: Option<String>,
                #[serde(default)]
                worktree: Option<zf_contracts::model::SessionWorktreeLaunchOption>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_start_flow(
                        &p.workspace_id,
                        &p.workflow_yaml,
                        p.inputs,
                        p.flow_id,
                        p.worktree,
                    )
                    .await?,
            )
        }
        "start_plain_chat" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                #[serde(default)]
                runtime_id: Option<String>,
                #[serde(default)]
                model_id: Option<String>,
                #[serde(default)]
                worktree: Option<zf_contracts::model::SessionWorktreeLaunchOption>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_start_plain_chat(
                        &p.workspace_id,
                        p.runtime_id.as_deref(),
                        p.model_id.as_deref(),
                        p.worktree,
                    )
                    .await?,
            )
        }
        "get_flow_detail" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_flow_detail(&p.workspace_id, &p.flow_id).await?)
        }
        "update_node_agent" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                node_key: String,
                #[serde(default)]
                agent_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_update_node_agent(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.node_key,
                        p.agent_id.as_deref(),
                    )
                    .await?,
            )
        }
        "dispatch_node" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                node_key: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_dispatch_node(&p.workspace_id, &p.flow_id, &p.node_key)
                    .await?,
            )
        }
        "expand_dynamic_node" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                container_key: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_expand_dynamic_node(&p.workspace_id, &p.flow_id, &p.container_key)
                    .await?,
            )
        }
        "execute_node_with_runtime" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                node_key: String,
                brief: String,
                #[serde(default)]
                runtime_override: Option<String>,
                #[serde(default)]
                model_override: Option<String>,
                #[serde(default)]
                reasoning_effort: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_execute_node_with_options(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.node_key,
                        &p.brief,
                        p.runtime_override.as_deref(),
                        p.model_override.as_deref(),
                        p.reasoning_effort.as_deref(),
                    )
                    .await?,
            )
        }
        "trigger_rework" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                target_node_key: String,
                reason: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_trigger_rework(&p.workspace_id, &p.flow_id, &p.target_node_key, &p.reason)
                    .await?,
            )
        }
        "recover_flow" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_recover_flow(&p.workspace_id, &p.flow_id).await?)
        }
        "archive_flow" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_archive_flow(&p.workspace_id, &p.flow_id).await?)
        }
        "unarchive_flow" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_unarchive_flow(&p.workspace_id, &p.flow_id).await?)
        }
        "delete_flow" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_flow(&p.workspace_id, &p.flow_id).await?;
            Ok(serde_json::Value::Null)
        }
        "chat_orchestrator" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                message: String,
                #[serde(default)]
                attachments: Vec<ChatAttachmentInput>,
                #[serde(default)]
                runtime_override: Option<String>,
                #[serde(default)]
                model_override: Option<String>,
                #[serde(default)]
                reasoning_effort: Option<String>,
                #[serde(default)]
                handoff_mode: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_chat_orchestrator_with_handoff(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.message,
                        &p.attachments,
                        p.runtime_override.as_deref(),
                        p.model_override.as_deref(),
                        p.reasoning_effort.as_deref(),
                        p.handoff_mode.as_deref(),
                    )
                    .await?,
            )
        }
        "interrupt_orchestrator" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_interrupt_orchestrator(&p.workspace_id, &p.flow_id)
                    .await?,
            )
        }
        "revert_orchestrator_turn" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                transcript_item_id: i64,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_revert_orchestrator_turn(
                        &p.workspace_id,
                        &p.flow_id,
                        p.transcript_item_id,
                    )
                    .await?,
            )
        }
        "clear_orchestrator_session" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_clear_orchestrator_session(&p.workspace_id, &p.flow_id)
                    .await?,
            )
        }
        "fork_orchestrator_turn" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                transcript_item_id: i64,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_fork_orchestrator_turn(
                        &p.workspace_id,
                        &p.flow_id,
                        p.transcript_item_id,
                    )
                    .await?,
            )
        }
        "send_orchestrator_followup" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                message: String,
                #[serde(default)]
                attachments: Vec<ChatAttachmentInput>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_send_orchestrator_followup_with_attachments(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.message,
                        &p.attachments,
                    )
                    .await?,
            )
        }
        "get_chat_attachment" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                relative_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_chat_attachment(&p.workspace_id, &p.flow_id, &p.relative_path)
                    .await?,
            )
        }
        "list_agent_sessions" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_agent_sessions(&p.flow_id)?)
        }
        "interrupt_node" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                node_key: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_interrupt_node(&p.workspace_id, &p.flow_id, &p.node_key)
                    .await?,
            )
        }
        "send_agent_message" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                to_session: String,
                message: String,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_send_agent_message(&p.workspace_id, &p.flow_id, &p.to_session, &p.message)
                .await
        }
        "list_transcripts" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                #[serde(default)]
                channel: Option<String>,
                #[serde(default)]
                node_key: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_transcripts(
                &p.flow_id,
                p.channel.as_deref(),
                p.node_key.as_deref(),
            )?)
        }
        "list_artifacts" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_artifacts(&p.flow_id)?)
        }
        "get_artifact_diff" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                artifact_key: String,
                #[serde(default)]
                from_version: Option<u32>,
                #[serde(default)]
                to_version: Option<u32>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_artifact_diff(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.artifact_key,
                        p.from_version,
                        p.to_version,
                    )
                    .await?,
            )
        }
        "get_artifact_content" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                artifact_key: String,
                #[serde(default)]
                version: Option<u32>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_artifact_content(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.artifact_key,
                        p.version,
                    )
                    .await?,
            )
        }
        "get_artifact_preview" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                artifact_key: String,
                #[serde(default)]
                version: Option<u32>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_artifact_preview(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.artifact_key,
                        p.version,
                    )
                    .await?,
            )
        }
        "list_approvals" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                flow_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_approvals(p.flow_id.as_deref())?)
        }
        "submit_approval" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                approval_id: String,
                verdict: ApprovalVerdict,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_submit_approval(&p.workspace_id, &p.approval_id, p.verdict)
                    .await?,
            )
        }
        "list_review_threads" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                #[serde(default)]
                artifact_key: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_review_threads(&p.flow_id, p.artifact_key.as_deref())?)
        }
        "resolve_review_thread" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                thread_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_resolve_review_thread(&p.workspace_id, &p.flow_id, &p.thread_id)
                    .await?,
            )
        }
        "reopen_review_thread" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                thread_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_reopen_review_thread(&p.workspace_id, &p.flow_id, &p.thread_id)
                    .await?,
            )
        }
        "reply_review_thread" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                thread_id: String,
                #[serde(default = "default_human_author")]
                author: String,
                body: String,
            }
            fn default_human_author() -> String {
                "human".into()
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_reply_review_thread(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.thread_id,
                        &p.author,
                        &p.body,
                    )
                    .await?,
            )
        }
        "validate_workflow_yaml" => {
            #[derive(Deserialize)]
            struct P {
                yaml: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_validate_workflow_yaml(&p.yaml))
        }
        "market_search" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                query: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_search(&p.query)?)
        }
        "market_get_yaml" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_get_yaml(&p.id, p.version.as_deref())?)
        }
        "market_get_layout" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_get_layout(&p.id, p.version.as_deref())?)
        }
        "market_publish_from_yaml" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                name: String,
                version: String,
                description: String,
                #[serde(default)]
                tags: Vec<String>,
                workflow_yaml: String,
                #[serde(default)]
                layout_json: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_publish_from_yaml(MarketPublishParams {
                id: &p.id,
                name: &p.name,
                version: &p.version,
                description: &p.description,
                tags: p.tags,
                workflow_yaml: &p.workflow_yaml,
                layout_json: p.layout_json,
            })?)
        }
        "market_delete_workflow" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                version: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_market_delete_workflow(&p.id, &p.version)?;
            Ok(serde_json::Value::Null)
        }
        "probe_runtimes" => to_json(backend.svc_probe_runtimes().await?),
        "probe_runtime_commands" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                runtime_id: String,
                #[serde(default)]
                force_refresh: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_probe_runtime_commands(&p.workspace_id, &p.runtime_id, p.force_refresh)
                    .await?,
            )
        }
        "list_plugins" => to_json(backend.svc_list_plugins()),
        "load_plugin" => {
            #[derive(Deserialize)]
            struct P {
                name: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_load_plugin(&p.name).await?)
        }
        "unload_plugin" => {
            #[derive(Deserialize)]
            struct P {
                name: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_unload_plugin(&p.name).await?)
        }
        "install_plugin" => {
            #[derive(Deserialize)]
            struct P {
                source_dir: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_install_plugin(&p.source_dir).await?)
        }
        "uninstall_plugin" => {
            #[derive(Deserialize)]
            struct P {
                name: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_uninstall_plugin(&p.name).await?)
        }
        "get_security_policy_status" => to_json(backend.svc_get_security_policy_status()),
        "install_plugin_spec" => {
            #[derive(Deserialize)]
            struct P {
                req: InstallPluginSpecInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_install_plugin_spec(p.req).await?)
        }
        "verify_plugins_lock" => {
            backend.svc_verify_plugins_lock()?;
            Ok(serde_json::Value::Null)
        }
        "list_plugin_extensions" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                #[serde(default)]
                plugin_name: Option<String>,
            }
            let p: P = parse_optional_params(params)?;
            to_json(backend.svc_list_plugin_extensions(p.plugin_name.as_deref()))
        }
        "get_plugin_config" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                plugin_name: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_plugin_config(&p.plugin_name)?)
        }
        "save_plugin_config" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: SavePluginConfigInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_plugin_config(p.input).await?)
        }
        "list_plugin_commands" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {}
            let _: P = parse_optional_params(params)?;
            to_json(backend.svc_list_plugin_commands())
        }
        "execute_plugin_command" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: ExecutePluginCommandInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_execute_plugin_command(p.input).await?)
        }
        "list_plugin_workflow_nodes" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {}
            let _: P = parse_optional_params(params)?;
            to_json(backend.svc_list_plugin_workflow_nodes())
        }
        "list_plugin_ui_slots" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                #[serde(default)]
                kind: Option<String>,
            }
            let p: P = parse_optional_params(params)?;
            to_json(backend.svc_list_plugin_ui_slots(p.kind.as_deref()))
        }
        "render_plugin_declarative_ui" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: RenderPluginUiInput,
            }
            let p: P = parse_params(params)?;
            backend.svc_render_plugin_declarative_ui(p.input).await
        }
        "invoke_plugin_ui_action" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: InvokePluginUiActionInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_invoke_plugin_ui_action(p.input).await?)
        }
        "resolve_plugin_ui_asset" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                plugin_slug: String,
                rel_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_resolve_plugin_ui_asset_dto(&p.plugin_slug, &p.rel_path)?)
        }
        "list_plugin_bundles" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {}
            let _: P = parse_optional_params(params)?;
            to_json(backend.svc_list_plugin_bundles()?)
        }
        "export_plugin_bundle" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: ExportPluginBundleInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_export_plugin_bundle(p.input)?)
        }
        "apply_plugin_bundle" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: ApplyPluginBundleInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_apply_plugin_bundle(p.input).await?)
        }
        "switch_bundle_profile" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                input: SwitchBundleProfileInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_switch_bundle_profile(p.input).await?)
        }
        "list_runtime_configs" => to_json(backend.svc_list_runtime_configs()?),
        "scan_runtime" => {
            #[derive(Deserialize)]
            struct P {
                runtime_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_scan_runtime(&p.runtime_id).await?)
        }
        "scan_local_runtimes" => to_json(backend.svc_scan_local_runtimes().await?),
        "save_runtime_config" => {
            #[derive(Deserialize)]
            struct P {
                input: RuntimeConfigInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_runtime_config(p.input).await?)
        }
        "update_workspace_config" => {
            #[derive(Deserialize)]
            struct P {
                input: WorkspaceConfigInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_update_workspace_config(p.input)?)
        }
        "list_agents" => to_json(backend.svc_list_agents()?),
        "save_agent" => {
            #[derive(Deserialize)]
            struct P {
                input: AgentProfileInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_agent(p.input)?)
        }
        "delete_agent" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_agent(&p.id)?;
            Ok(serde_json::Value::Null)
        }
        "reset_builtin_agent" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_reset_builtin_agent(&p.id)?)
        }
        "preview_merged_agent_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                agent_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_preview_merged_agent_config(&p.workspace_id, &p.agent_id)?)
        }
        "list_shared_skills" => to_json(backend.svc_list_shared_skills()?),
        "import_skill_from_path" => {
            #[derive(Deserialize)]
            struct P {
                source_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_import_skill_from_path(&p.source_path)?)
        }
        "delete_shared_skill" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_shared_skill(&p.id)?;
            Ok(serde_json::Value::Null)
        }
        "scan_local_skills" => to_json(backend.svc_scan_local_skills()?),
        "list_shared_mcps" => to_json(backend.svc_list_shared_mcps()?),
        "save_shared_mcp" => {
            #[derive(Deserialize)]
            struct P {
                input: SharedMcpInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_shared_mcp(p.input)?)
        }
        "delete_shared_mcp" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_shared_mcp(&p.id)?;
            Ok(serde_json::Value::Null)
        }
        "scan_local_mcps" => to_json(backend.svc_scan_local_mcps()?),
        "list_all_flows_overview" => to_json(backend.svc_list_all_flows_overview().await?),
        "preview_effective_node_config" => {
            #[derive(Deserialize)]
            struct P {
                input: EffectiveNodeConfigInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_preview_effective_node_config(p.input)?)
        }
        "save_shared_skill" => {
            #[derive(Deserialize)]
            struct P {
                input: SaveSharedSkillInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_shared_skill(p.input)?)
        }
        "test_shared_mcp" => {
            #[derive(Deserialize)]
            struct P {
                input: SharedMcpInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_test_shared_mcp(p.input).await?)
        }
        "update_node_overrides" => {
            #[derive(Deserialize)]
            struct P {
                input: NodeOverrideInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_update_node_overrides(p.input).await?)
        }
        "apply_graph_patch_tx" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                patch: zf_contracts::model::GraphPatchTx,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_apply_graph_patch_tx(&p.workspace_id, &p.flow_id, p.patch)
                    .await?,
            )
        }
        "propose_graph_patch" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                node_key: String,
                reason: String,
                patch: zf_contracts::model::GraphPatchTx,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_propose_graph_patch(
                        &p.workspace_id,
                        &p.flow_id,
                        &p.node_key,
                        &p.reason,
                        p.patch,
                    )
                    .await?,
            )
        }
        "update_flow_resilience" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                autonomy_profile: zf_contracts::dsl::AutonomyProfile,
                resilience: zf_contracts::dsl::ResiliencePolicy,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_update_flow_resilience(
                        &p.workspace_id,
                        &p.flow_id,
                        p.autonomy_profile,
                        p.resilience,
                    )
                    .await?,
            )
        }
        "list_watchdog_health" => to_json(backend.svc_list_watchdog_health().await?),
        "get_metrics_summary" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                flow_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_metrics_summary(p.flow_id.as_deref())?)
        }
        "get_usage_summary" => {
            #[derive(Deserialize)]
            struct P {
                query: zf_usage::UsageSummaryQuery,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_usage_summary(p.query)?)
        }
        "get_usage_status" => to_json(backend.svc_get_usage_status()),
        "trigger_usage_scan" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                runtime_id: Option<String>,
                #[serde(default)]
                full_rebuild: bool,
            }
            let p: P = parse_optional_params(params)?;
            to_json(
                backend
                    .svc_trigger_usage_scan(p.runtime_id, p.full_rebuild)
                    .await?,
            )
        }
        "save_usage_settings" => {
            #[derive(Deserialize)]
            struct P {
                settings: zf_usage::UsageSettings,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_usage_settings(p.settings)?)
        }
        "export_usage_data" => {
            #[derive(Deserialize)]
            struct P {
                format: zf_usage::ExportFormat,
                query: zf_usage::UsageSummaryQuery,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_export_usage_data(p.format, p.query)?)
        }
        "get_fleet_audit" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                #[serde(default)]
                workflow_id: Option<String>,
                #[serde(default)]
                model_id: Option<String>,
                #[serde(default)]
                template_version: Option<String>,
                #[serde(default)]
                category: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_fleet_audit(
                        p.workspace_id.as_deref(),
                        p.workflow_id.as_deref(),
                        p.model_id.as_deref(),
                        p.template_version.as_deref(),
                        p.category.as_deref(),
                    )
                    .await?,
            )
        }
        "list_eval_cases" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workflow_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_eval_cases(p.workflow_id.as_deref())?)
        }
        "run_eval_suite" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                #[serde(default)]
                workflow_id: Option<String>,
                #[serde(default)]
                candidate_overlay_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_run_eval_suite(
                        p.workspace_id.as_deref(),
                        p.workflow_id.as_deref(),
                        p.candidate_overlay_id.as_deref(),
                    )
                    .await?,
            )
        }
        "list_prompt_templates" => to_json(backend.svc_list_prompt_templates()?),
        "save_prompt_template_override" => {
            #[derive(Deserialize)]
            struct P {
                rel_path: String,
                content: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_prompt_template_override(&p.rel_path, &p.content)?)
        }
        "reset_prompt_template_override" => {
            #[derive(Deserialize)]
            struct P {
                rel_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_reset_prompt_template_override(&p.rel_path)?)
        }
        "list_rsi_proposals" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                flow_id: Option<String>,
                #[serde(default)]
                status: Option<String>,
                #[serde(default)]
                limit: Option<usize>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_rsi_proposals(
                p.flow_id.as_deref(),
                p.status.as_deref(),
                p.limit,
            )?)
        }
        "transition_rsi_proposal" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                proposal_id: String,
                action: String,
                #[serde(default)]
                reason: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_transition_rsi_proposal(
                        p.workspace_id.as_deref(),
                        &p.proposal_id,
                        &p.action,
                        p.reason.as_deref(),
                    )
                    .await?,
            )
        }
        "export_eval_from_incident" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                incident_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_export_eval_from_incident(p.workspace_id.as_deref(), &p.incident_id)
                    .await?,
            )
        }
        "replay_flow" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_replay_flow(p.workspace_id.as_deref(), &p.flow_id)
                    .await?,
            )
        }
        "get_project_harness_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_project_harness_config(&p.workspace_id)?)
        }
        "save_project_harness_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                #[serde(default)]
                checks: std::collections::BTreeMap<String, String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_project_harness_config(&p.workspace_id, p.checks)?)
        }
        "list_workspace_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_workspace_worktrees(&p.workspace_id)?)
        }
        "list_all_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                #[serde(default)]
                include_external: Option<bool>,
            }
            let p: P = parse_optional_params(params)?;
            to_json(backend.svc_list_all_worktrees(
                p.workspace_id.as_deref(),
                p.include_external.unwrap_or(true),
            )?)
        }
        "list_workspace_branches" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_workspace_branches(&p.workspace_id)?)
        }
        "switch_workspace_branch" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                branch: String,
                #[serde(default)]
                create_new: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_switch_workspace_branch(
                &p.workspace_id,
                &p.branch,
                p.create_new,
            )?)
        }
        "create_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                #[serde(default)]
                spec: zf_contracts::model::WorktreeCreateSpec,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_create_worktree(&p.workspace_id, p.spec)?)
        }
        "inspect_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_inspect_worktree(&p.workspace_id, &p.worktree_path)
                    .await?,
            )
        }
        "remove_worktree_safe" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                branch_action: zf_contracts::model::WorktreeBranchAction,
                #[serde(default)]
                force_remove_dir: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_remove_worktree_safe(
                        &p.workspace_id,
                        &p.worktree_path,
                        p.branch_action,
                        p.force_remove_dir,
                    )
                    .await?,
            )
        }
        "batch_remove_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                items: Vec<zf_contracts::model::BatchWorktreeRemoveItem>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_batch_remove_worktrees(p.items).await?)
        }
        "recreate_session_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                mode: zf_contracts::model::WorktreeRecreateMode,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_recreate_session_worktree(&p.workspace_id, &p.flow_id, p.mode)
                    .await?,
            )
        }
        "retry_worktree_setup" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_retry_worktree_setup(&p.workspace_id, &p.worktree_path)?)
        }
        "get_worktree_setup_log" => {
            #[derive(Deserialize)]
            struct P {
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_worktree_setup_log(&p.worktree_path)?)
        }
        "get_workspace_worktree_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_workspace_worktree_config(&p.workspace_id)?)
        }
        "save_workspace_worktree_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                config: zf_contracts::model::WorkspaceWorktreeConfig,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_workspace_worktree_config(&p.workspace_id, p.config)?)
        }
        "get_worktree_global_settings" => to_json(backend.svc_get_worktree_global_settings()?),
        "save_worktree_global_settings" => {
            #[derive(Deserialize)]
            struct P {
                settings: zf_contracts::model::WorktreeGlobalSettings,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_worktree_global_settings(p.settings)?)
        }
        "open_path_in_file_manager" => {
            // 远端宿主无本机桌面环境，返回明确提示避免在远端机器误弹窗
            Err("远端宿主不支持直接打开本地文件管理器".to_string())
        }
        "merge_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                target_branch: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_merge_worktree(
                &p.workspace_id,
                &p.worktree_path,
                &p.target_branch,
            )?)
        }
        "remove_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                #[serde(default)]
                force: bool,
            }
            let p: P = parse_params(params)?;
            backend.svc_remove_worktree(&p.workspace_id, &p.worktree_path, p.force)?;
            Ok(serde_json::Value::Null)
        }
        "list_notification_channels" => to_json(backend.svc_list_notification_channels()?),
        "save_notification_channel" => {
            #[derive(Deserialize)]
            struct P {
                input: crate::service::NotificationChannelInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_notification_channel(p.input)?)
        }
        "delete_notification_channel" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_notification_channel(&p.id)?;
            Ok(serde_json::Value::Null)
        }
        "test_notification_channel" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_test_notification_channel(&p.id).await?)
        }
        "fork_flow_from_node" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                request: zf_contracts::model::TimeTravelForkRequest,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_fork_flow_from_node(&p.workspace_id, &p.request)
                    .await?,
            )
        }
        "export_flow_as_playbook" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                request: zf_contracts::model::PlaybookExportRequest,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_export_flow_as_playbook(&p.workspace_id, &p.flow_id, &p.request)
                    .await?,
            )
        }
        "market_list_package_files" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_list_package_files(&p.id, &p.version)?)
        }
        "market_read_package_file" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: String,
                rel_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend.svc_market_read_package_file(&p.id, &p.version, &p.rel_path)?,
            )
        }
        "market_save_package_file" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: String,
                rel_path: String,
                content: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_save_package_file(
                &p.id,
                &p.version,
                &p.rel_path,
                &p.content,
            )?)
        }
        "market_delete_package_file" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                version: String,
                rel_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_market_delete_package_file(
                &p.id,
                &p.version,
                &p.rel_path,
            )?)
        }
        "studio_copilot_generate" => {
            #[derive(Deserialize)]
            struct P {
                request: zf_contracts::model::StudioCopilotRequest,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_studio_copilot_generate(&p.request).await?)
        }
        "studio_copilot_chat" => {
            #[derive(Deserialize)]
            struct P {
                request: crate::copilot::StudioCopilotChatRequest,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_studio_copilot_chat(&p.request).await?)
        }
        "studio_copilot_get_state" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                session_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_studio_copilot_get_state(p.session_id.as_deref())
                    .await?,
            )
        }
        "studio_copilot_list_sessions" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workflow_id: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_studio_copilot_list_sessions(p.workflow_id.as_deref())
                    .await?,
            )
        }
        "studio_copilot_rename_session" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                title: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_studio_copilot_rename_session(&p.session_id, &p.title)
                    .await?,
            )
        }
        "studio_copilot_bind_workflow" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                workflow_id: String,
                #[serde(default)]
                workflow_name: Option<String>,
                #[serde(default)]
                entry_key: Option<String>,
                #[serde(default)]
                is_draft: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_studio_copilot_bind_workflow(
                        &p.session_id,
                        &p.workflow_id,
                        p.workflow_name.as_deref(),
                        p.entry_key.as_deref(),
                        p.is_draft,
                    )
                    .await?,
            )
        }
        "studio_copilot_delete_session" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_studio_copilot_delete_session(&p.session_id)
                .await?;
            to_json(serde_json::json!({ "ok": true }))
        }
        "studio_copilot_interrupt" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_studio_copilot_interrupt(&p.session_id).await?;
            to_json(serde_json::json!({ "ok": true }))
        }
        "studio_copilot_reset" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_studio_copilot_reset(&p.session_id).await?;
            to_json(serde_json::json!({ "ok": true }))
        }
        "studio_copilot_submit_approval" => {
            #[derive(Deserialize)]
            struct P {
                session_id: String,
                approval_id: String,
                verdict: zf_contracts::model::ApprovalVerdict,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_studio_copilot_submit_approval(
                &p.session_id,
                &p.approval_id,
                p.verdict,
            )?)
        }
        "asset_market_catalog" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                query: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_asset_market_catalog(&p.query)?)
        }
        "list_asset_plugins" => to_json(backend.svc_list_asset_plugins()?),
        "import_asset_plugin" => {
            #[derive(Deserialize)]
            struct P {
                source_path: String,
                #[serde(default)]
                overwrite: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_import_asset_plugin(&p.source_path, p.overwrite)?)
        }
        "export_asset_plugin" => {
            #[derive(Deserialize)]
            struct P {
                plugin_id: String,
                output_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_export_asset_plugin(&p.plugin_id, &p.output_path)?)
        }
        "export_custom_asset_plugin" => {
            #[derive(Deserialize)]
            struct P {
                input: crate::service::ExportCustomAssetPluginInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_export_custom_asset_plugin(p.input)?)
        }
        "toggle_asset_plugin" => {
            #[derive(Deserialize)]
            struct P {
                plugin_id: String,
                enabled: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_toggle_asset_plugin(&p.plugin_id, p.enabled)?)
        }
        "uninstall_asset_plugin" => {
            #[derive(Deserialize)]
            struct P {
                plugin_id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_uninstall_asset_plugin(&p.plugin_id)?;
            Ok(serde_json::Value::Null)
        }
        "upsert_shared_template" => {
            #[derive(Deserialize)]
            struct P {
                input: crate::service::SharedTemplateInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_upsert_shared_template(p.input)?)
        }
        "delete_shared_template" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
            }
            let p: P = parse_params(params)?;
            backend.svc_delete_shared_template(&p.id)?;
            Ok(serde_json::Value::Null)
        }
        "import_template_from_path" => {
            #[derive(Deserialize)]
            struct P {
                source_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_import_template_from_path(&p.source_path)?)
        }
        // ============================================================
        // v8.0 zf daemon / Bot 可组合助手底座 / ActionItem RPC
        // ============================================================
        "daemon_status" => to_json(backend.daemon_status_dto().await),
        "daemon_shutdown" => {
            backend.request_daemon_shutdown().await?;
            Ok(serde_json::Value::Null)
        }
        "daemon_install_service" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                dry_run: bool,
            }
            let p: P = parse_params(params)?;
            let res = crate::daemon::install_daemon_service(&backend.data_dir, p.dry_run)
                .map_err(|e| e.to_string())?;
            to_json(res)
        }
        "daemon_uninstall_service" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                dry_run: bool,
            }
            let p: P = parse_params(params)?;
            let res = crate::daemon::uninstall_daemon_service(&backend.data_dir, p.dry_run)
                .map_err(|e| e.to_string())?;
            to_json(res)
        }
        "bot_create" => {
            let input: zf_bot::CreateBotInput = parse_params(params)?;
            to_json(backend.bots.create_bot(input)?)
        }
        "bot_list" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                tag: Option<String>,
                #[serde(default)]
                enabled_only: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.list_bots(p.tag.as_deref(), p.enabled_only)?)
        }
        "bot_show" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.get_bot_detail(&p.bot_id)?)
        }
        "bot_update" => {
            #[derive(Deserialize)]
            struct P {
                config: zf_contracts::bot::BotConfig,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.update_bot_config(p.config)?)
        }
        "bot_get_toml" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
            }
            let p: P = parse_params(params)?;
            // 先校验 bot_id 合法性与存在性
            let _ = backend.bots.get_bot_config(&p.bot_id)?;
            let path = backend.bots.bot_toml_path(&p.bot_id);
            let content = std::fs::read_to_string(&path)
                .map_err(|e| format!("读取 bot.toml 失败: {e}"))?;
            to_json(serde_json::json!({
                "bot_id": p.bot_id,
                "path": path.display().to_string(),
                "content": content,
            }))
        }
        "bot_update_toml" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                content: String,
            }
            let p: P = parse_params(params)?;
            let parsed = zf_contracts::bot::parse_bot_toml(&p.content)?;
            if parsed.id != p.bot_id {
                return Err("bot.toml 中的 id 与当前助手不一致，禁止修改主键 ID".into());
            }
            to_json(backend.bots.update_bot_config(parsed)?)
        }
        "bot_patch" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                key: String,
                value: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.patch_bot_config(&p.bot_id, &p.key, &p.value)?)
        }
        "bot_mode_set" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                #[serde(flatten)]
                input: zf_bot::UpdateBotModeInput,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.update_bot_mode(&p.bot_id, p.input)?)
        }
        "bot_clone" => {
            #[derive(Deserialize)]
            struct P {
                src_bot_id: String,
                new_bot_id: String,
                #[serde(default)]
                new_name: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.clone_bot(&p.src_bot_id, &p.new_bot_id, p.new_name.as_deref())?)
        }
        "bot_delete" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                #[serde(default)]
                purge_memory: bool,
            }
            let p: P = parse_params(params)?;
            backend.bots.delete_bot(&p.bot_id, p.purge_memory)?;
            Ok(serde_json::Value::Null)
        }
        "bot_set_enabled" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                enabled: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.set_enabled(&p.bot_id, p.enabled)?)
        }
        "bot_bind_workflow" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                binding: zf_contracts::bot::BotWorkflowBindingConfig,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.bind_workflow(&p.bot_id, p.binding)?)
        }
        "bot_unbind_workflow" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                binding_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.unbind_workflow(&p.bot_id, &p.binding_id)?)
        }
        "bot_bind_channel" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                account_id: String,
                #[serde(default)]
                dm_policy: zf_contracts::bot::DmPolicy,
                #[serde(default)]
                group_policy: zf_contracts::bot::GroupAccessPolicy,
                #[serde(default)]
                is_primary: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.bind_channel(
                &p.bot_id,
                &p.account_id,
                p.dm_policy,
                p.group_policy,
                p.is_primary,
            )?)
        }
        "bot_unbind_channel" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                account_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.unbind_channel(&p.bot_id, &p.account_id)?)
        }
        "bot_memory_list" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.list_memory_files(&p.bot_id)?)
        }
        "bot_memory_read" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                file: String,
            }
            let p: P = parse_params(params)?;
            let content = backend.bots.read_memory_file(&p.bot_id, &p.file)?;
            Ok(serde_json::json!({
                "bot_id": p.bot_id,
                "file": p.file,
                "content": content,
            }))
        }
        "bot_memory_write" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                file: String,
                content: String,
            }
            let p: P = parse_params(params)?;
            backend
                .bots
                .write_memory_file(&p.bot_id, &p.file, &p.content)?;
            Ok(serde_json::Value::Null)
        }
        "bot_chat" => {
            let req: zf_bot::BotTurnRequest = parse_params(params)?;
            let tx = backend.event_tx.clone();
            let cb: zf_bot::BotDeltaCallback = std::sync::Arc::new(move |payload| {
                let _ = tx.send(crate::state::WorkbenchEvent {
                    event: "zeroflow://agent-delta".into(),
                    payload,
                });
            });
            to_json(
                zf_bot::run_bot_turn_with_delta(
                    &backend.zpf_host,
                    &backend.store,
                    &backend.bots,
                    req,
                    Some(cb),
                )
                .await?,
            )
        }
        "bot_messages" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                #[serde(default = "default_bot_scope")]
                session_scope: String,
                #[serde(default = "default_bot_msg_limit")]
                limit: usize,
            }
            fn default_bot_scope() -> String {
                "desktop:main".to_string()
            }
            fn default_bot_msg_limit() -> usize {
                200
            }
            let p: P = parse_params(params)?;
            let msgs = backend
                .store
                .list_bot_messages(&p.bot_id, &p.session_scope, p.limit)
                .map_err(|e| format!("读取助手对话历史失败: {e}"))?;
            to_json(msgs)
        }
        "bot_session_scopes" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
            }
            let p: P = parse_params(params)?;
            let scopes = backend
                .store
                .list_bot_session_scopes(&p.bot_id)
                .map_err(|e| format!("读取助手会话来源失败: {e}"))?;
            to_json(scopes)
        }
        "bot_run_heartbeat" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                zf_bot::run_heartbeat(&backend.zpf_host, &backend.store, &backend.bots, &p.bot_id)
                    .await?,
            )
        }
        "bot_audit_list" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                #[serde(default = "default_audit_limit")]
                limit: usize,
            }
            fn default_audit_limit() -> usize {
                50
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.list_audit_logs(&p.bot_id, p.limit)?)
        }
        "action_add" => {
            let input: zf_bot::CreateActionItemInput = parse_params(params)?;
            to_json(backend.bots.create_action_item(input)?)
        }
        "action_list" => {
            let filter: zf_store::ActionItemFilter = parse_params(params)?;
            to_json(backend.bots.list_action_items(&filter)?)
        }
        "action_update" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                status: zf_contracts::bot::ActionItemStatus,
                #[serde(default)]
                note: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .bots
                    .update_action_item_status(&p.id, p.status, p.note.as_deref())?,
            )
        }
        "action_done" => {
            #[derive(Deserialize)]
            struct P {
                id: String,
                #[serde(default)]
                note: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.bots.update_action_item_status(
                &p.id,
                zf_contracts::bot::ActionItemStatus::Done,
                p.note.as_deref(),
            )?)
        }
        // ============================================================
        // v8.0 M2 IM 通道账号与配对管理 RPC
        // ============================================================
        "channel_plugin_list" => to_json(backend.channels.list_channel_plugins()),
        "channel_account_list" => to_json(backend.channels.list_accounts()?),
        "channel_account_upsert" => {
            let input: zf_bot::UpsertChannelAccountInput = parse_params(params)?;
            to_json(backend.channels.upsert_account(input)?)
        }
        "channel_account_remove" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
            }
            let p: P = parse_params(params)?;
            backend.channels.remove_account(&p.account_id).await?;
            Ok(serde_json::Value::Null)
        }
        "channel_account_test" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.test_account(&p.account_id).await?)
        }
        "channel_account_connect" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.connect_account(&p.account_id).await?)
        }
        "channel_account_disconnect" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
            }
            let p: P = parse_params(params)?;
            backend.channels.disconnect_account(&p.account_id).await?;
            Ok(serde_json::Value::Null)
        }
        "channel_pairing_list" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                pending_only: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.list_pairings(p.pending_only)?)
        }
        "channel_pairing_approve" => {
            #[derive(Deserialize)]
            struct P {
                code: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.resolve_pairing(&p.code, true)?)
        }
        "channel_pairing_reject" => {
            #[derive(Deserialize)]
            struct P {
                code: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.resolve_pairing(&p.code, false)?)
        }
        "channel_send_message" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
                to: String,
                message: String,
            }
            let p: P = parse_params(params)?;
            let message_id = backend
                .channels
                .send_direct_message(&p.account_id, &p.to, &p.message)
                .await?;
            to_json(serde_json::json!({
                "ok": true,
                "account_id": p.account_id,
                "to": p.to,
                "message_id": message_id,
            }))
        }
        "channel_lookup_users" => {
            #[derive(Deserialize)]
            struct P {
                account_id: String,
                query: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.lookup_users(&p.account_id, &p.query).await?)
        }
        "channel_contacts_list" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                account_id: Option<String>,
                #[serde(default = "default_contacts_limit")]
                limit: usize,
            }
            fn default_contacts_limit() -> usize {
                50
            }
            let p: P = parse_params(params)?;
            to_json(backend.channels.list_contacts(p.account_id.as_deref(), p.limit)?)
        }
        // ============================================================
        // v8.0 M3 CollaborationRoom 多 Bot 群聊与飞书真实拉群 RPC
        // ============================================================
        "room_create" => {
            let input: zf_bot::CreateRoomInput = parse_params(params)?;
            to_json(backend.rooms.create_room(input).await?)
        }
        "room_list" => {
            #[derive(Deserialize, Default)]
            struct P {
                #[serde(default)]
                include_archived: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.rooms.list_rooms(p.include_archived)?)
        }
        "room_show" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.rooms.get_room_detail(&p.room_id)?)
        }
        "room_invite" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default)]
                bot_ids: Vec<String>,
                #[serde(default)]
                member_ids: Vec<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .invite_members(&p.room_id, &p.bot_ids, &p.member_ids)
                    .await?,
            )
        }
        "room_kick" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default)]
                bot_ids: Vec<String>,
                #[serde(default)]
                member_ids: Vec<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .kick_members(&p.room_id, &p.bot_ids, &p.member_ids)
                    .await?,
            )
        }
        "room_bind_external" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                account_id: String,
                external_chat_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .bind_external_chat(&p.room_id, &p.account_id, &p.external_chat_id)?,
            )
        }
        "room_send" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default = "default_sender_kind")]
                sender_kind: String,
                #[serde(default = "default_sender_id")]
                sender_id: String,
                text: String,
                #[serde(default = "default_true_flag")]
                trigger_bots: bool,
                #[serde(default)]
                async_bots: bool,
            }
            fn default_sender_kind() -> String {
                "human".into()
            }
            fn default_sender_id() -> String {
                "owner".into()
            }
            fn default_true_flag() -> bool {
                true
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .send_message_async(
                        &p.room_id,
                        &p.sender_kind,
                        &p.sender_id,
                        &p.text,
                        0,
                        None,
                        p.trigger_bots,
                        p.async_bots,
                    )
                    .await?,
            )
        }
        "room_delegate" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                from_bot_id: String,
                target_bot_id: String,
                brief: String,
                #[serde(default)]
                current_hop_depth: u32,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .delegate_bot(
                        &p.room_id,
                        &p.from_bot_id,
                        &p.target_bot_id,
                        &p.brief,
                        p.current_hop_depth,
                    )
                    .await?,
            )
        }
        "room_messages" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default = "default_room_msg_limit")]
                limit: usize,
            }
            fn default_room_msg_limit() -> usize {
                50
            }
            let p: P = parse_params(params)?;
            to_json(backend.rooms.list_messages(&p.room_id, p.limit)?)
        }
        "room_archive" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default)]
                archive_external: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .rooms
                    .archive_room(&p.room_id, p.archive_external)
                    .await?,
            )
        }
        "room_update_blackboard" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                blackboard: zf_contracts::bot::RoomBlackboard,
            }
            let p: P = parse_params(params)?;
            to_json(backend.rooms.update_blackboard(&p.room_id, p.blackboard)?)
        }
        "room_set_avatar" => {
            #[derive(Deserialize)]
            struct P {
                room_id: String,
                #[serde(default)]
                avatar: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.rooms.set_avatar(&p.room_id, p.avatar)?)
        }
        // ============================================================
        // v8.0 M4 Bot 策略检查与工作流优化闭环 RPC
        // ============================================================
        "bot_policy_check" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                action: String,
                #[serde(default)]
                target_workspace: Option<String>,
                #[serde(default)]
                target_workflow: Option<String>,
                #[serde(default)]
                target_ref: Option<String>,
                #[serde(default)]
                summary: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_bot_policy_check(
                &p.bot_id,
                &p.action,
                p.target_workspace.as_deref(),
                p.target_workflow.as_deref(),
                p.target_ref.as_deref(),
                &p.summary,
            )?)
        }
        "bot_optimize_workflow" => {
            #[derive(Deserialize)]
            struct P {
                bot_id: String,
                workflow_id: String,
                #[serde(default)]
                instruction: Option<String>,
                #[serde(default)]
                current_yaml_override: Option<String>,
                #[serde(default)]
                runtime_id_override: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_bot_optimize_workflow(
                        &p.bot_id,
                        &p.workflow_id,
                        p.instruction.as_deref(),
                        p.current_yaml_override.as_deref(),
                        p.runtime_id_override.as_deref(),
                    )
                    .await?,
            )
        }
        other => Err(format!("未知远端 RPC 方法: `{other}`")),
    }
}
