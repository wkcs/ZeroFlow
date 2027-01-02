use super::*;

use crate::service_runtime_v3::UpdateFlowRuntimeOptionsInput;
use crate::service_runtime_v3_ops::SideQuestionTurnDto;

fn default_rewind_action_apply() -> String {
    "apply".to_string()
}

/// 判断是否为多运行时 v3 控制面 RPC 方法（权限选项、实时审批、原生 Subagent、双段式中断与 Phase 3A 原生会话操作）。
pub(super) fn is_runtime_v3_rpc(method: &str) -> bool {
    matches!(
        method,
        "update_flow_runtime_options"
            | "list_model_option_preferences"
            | "respond_runtime_permission"
            | "list_subagent_runs"
            | "get_subagent_transcript"
            | "stop_subagent"
            | "interrupt_orchestrator"
            | "get_flow_runtime_v3_state"
            | "compact_orchestrator_session"
            | "set_orchestrator_auto_compaction"
            | "rewind_orchestrator_turn_v3"
            | "ask_side_question"
            | "enqueue_native_followup"
            | "configure_native_queue"
            | "get_session_turn_diffs"
    )
}

/// 分发多运行时 v3 控制面 JSON-RPC 请求（供本机 `host_rpc` 与远端 SSH/WSL/WSS 共用）。
pub(super) async fn dispatch_runtime_v3_rpc(
    backend: &WorkbenchBackend,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match method {
        "update_flow_runtime_options" => {
            // 同时兼容平铺入参 `{ flow_id, permission_mode, ... }` 与包裹入参 `{ input: { ... } }`
            let target = match params.as_object() {
                Some(map)
                    if !map.contains_key("flow_id")
                        && map.get("input").is_some_and(serde_json::Value::is_object) =>
                {
                    map.get("input").cloned().unwrap_or(serde_json::Value::Null)
                }
                _ => params,
            };
            let input: UpdateFlowRuntimeOptionsInput = parse_params(target)?;
            to_json(backend.svc_update_flow_runtime_options(input).await?)
        }
        "list_model_option_preferences" => {
            #[derive(Default, Deserialize)]
            struct P {
                #[serde(default)]
                runtime_id: Option<String>,
            }
            let p: P = if params.is_null() {
                P::default()
            } else {
                parse_params(params)?
            };
            to_json(backend.svc_list_model_option_preferences(p.runtime_id.as_deref())?)
        }
        "respond_runtime_permission" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                approval_id: String,
                decision: String,
                #[serde(default)]
                feedback: Option<String>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_respond_runtime_permission(
                        &p.flow_id,
                        &p.approval_id,
                        &p.decision,
                        p.feedback.as_deref(),
                    )
                    .await?,
            )
        }
        "list_subagent_runs" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_subagent_runs(&p.flow_id).await?)
        }
        "get_subagent_transcript" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                subagent_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_get_subagent_transcript(&p.flow_id, &p.subagent_id)
                    .await?,
            )
        }
        "stop_subagent" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                subagent_id: String,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_stop_subagent(&p.flow_id, &p.subagent_id)
                .await?;
            Ok(serde_json::Value::Null)
        }
        "interrupt_orchestrator" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                #[serde(default)]
                force: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_interrupt_orchestrator_with_force(&p.workspace_id, &p.flow_id, p.force)
                    .await?,
            )
        }
        "get_flow_runtime_v3_state" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_flow_runtime_v3_state(&p.flow_id).await?)
        }
        "compact_orchestrator_session" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                #[serde(default)]
                instructions: Option<String>,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_compact_orchestrator_session(&p.flow_id, p.instructions)
                .await?;
            Ok(serde_json::Value::Null)
        }
        "set_orchestrator_auto_compaction" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                enabled: bool,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_set_orchestrator_auto_compaction(&p.flow_id, p.enabled)
                .await?;
            Ok(serde_json::Value::Null)
        }
        "rewind_orchestrator_turn_v3" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                #[serde(default, alias = "transcript_item_id")]
                target_transcript_id: i64,
                #[serde(default)]
                revert_files: bool,
                #[serde(default = "default_rewind_action_apply")]
                action: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_rewind_orchestrator_turn_v3(
                        &p.flow_id,
                        p.target_transcript_id,
                        p.revert_files,
                        &p.action,
                    )
                    .await?,
            )
        }
        "ask_side_question" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                question: String,
                #[serde(default)]
                history: Vec<SideQuestionTurnDto>,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_ask_side_question(&p.flow_id, &p.question, p.history)
                    .await?,
            )
        }
        "enqueue_native_followup" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                message: String,
                #[serde(default)]
                attachments: Vec<ChatAttachmentInput>,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_enqueue_native_followup(&p.flow_id, &p.message, &p.attachments)
                .await?;
            Ok(serde_json::Value::Null)
        }
        "configure_native_queue" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
                #[serde(default)]
                steering_mode: Option<String>,
                #[serde(default)]
                followup_mode: Option<String>,
                #[serde(default)]
                clear: bool,
            }
            let p: P = parse_params(params)?;
            backend
                .svc_configure_native_queue(
                    &p.flow_id,
                    p.steering_mode.as_deref(),
                    p.followup_mode.as_deref(),
                    p.clear,
                )
                .await?;
            Ok(serde_json::Value::Null)
        }
        "get_session_turn_diffs" => {
            #[derive(Deserialize)]
            struct P {
                flow_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_session_turn_diffs(&p.flow_id).await?)
        }
        _ => Err(format!("未知多运行时 v3 RPC 方法: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use zf_contracts::zeroflow_runtime::types::{
        AuthState, AuthStatus, HookCapabilities, ModelDescriptor, OptionChoice, OptionConflict,
        OptionDescriptor, OptionKind, OptionRole, PermissionEnforcement, PermissionModeDescriptor,
        PermissionReplyDecision, PermissionRequestEvent, RewindSupport, RuntimeCapability,
        RuntimeInfo, SideQuestionMode, SkillDeliveryMode, SteeringMode, TransportMode,
    };
    use zf_orchestrator::{
        AgentStreamDelta, GatewayPermissionRequest, GatewaySessionKind, PermissionGatewayOutcome,
    };
    use zf_store::{NewTranscriptItem, SubagentRunRecord};

    use super::*;
    use crate::assets::resolve_or_materialize_builtins_root;
    use crate::server::serve_io;
    use crate::service::RuntimeInfoDto;

    async fn boot_test_backend() -> (tempfile::TempDir, WorkbenchBackend, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let ws_dir = dir.path().join("repo");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, builtins).await.unwrap();
        let ws = backend
            .svc_register_workspace("v3-rpc-test", &ws_dir.display().to_string())
            .unwrap();
        let flow = backend
            .svc_start_plain_chat(&ws.id, None, None, None)
            .await
            .unwrap();
        (dir, backend, ws.id, flow.flow_id)
    }

    #[test]
    fn recognizes_all_runtime_v3_rpc_methods() {
        for method in [
            "update_flow_runtime_options",
            "list_model_option_preferences",
            "respond_runtime_permission",
            "list_subagent_runs",
            "get_subagent_transcript",
            "stop_subagent",
            "interrupt_orchestrator",
            "get_flow_runtime_v3_state",
            "compact_orchestrator_session",
            "set_orchestrator_auto_compaction",
            "rewind_orchestrator_turn_v3",
            "ask_side_question",
            "enqueue_native_followup",
            "configure_native_queue",
            "get_session_turn_diffs",
        ] {
            assert!(
                is_runtime_v3_rpc(method),
                "is_runtime_v3_rpc 应识别 `{method}`"
            );
        }
        assert!(!is_runtime_v3_rpc("host_info"));
        assert!(!is_runtime_v3_rpc("list_flows"));
    }

    #[test]
    fn update_options_input_roundtrip_distinguishes_omitted_vs_explicit_null() {
        let omitted: UpdateFlowRuntimeOptionsInput =
            serde_json::from_value(serde_json::json!({ "flow_id": "f1" })).unwrap();
        assert_eq!(omitted.permission_mode, None);
        assert_eq!(omitted.reasoning_effort, None);
        let omitted_json = serde_json::to_value(&omitted).unwrap();
        assert!(omitted_json.get("permission_mode").is_none());
        assert!(omitted_json.get("reasoning_effort").is_none());

        let cleared: UpdateFlowRuntimeOptionsInput = serde_json::from_value(serde_json::json!({
            "flow_id": "f1",
            "permission_mode": null,
            "reasoning_effort": null
        }))
        .unwrap();
        assert_eq!(cleared.permission_mode, Some(None));
        assert_eq!(cleared.reasoning_effort, Some(None));
        let cleared_json = serde_json::to_value(&cleared).unwrap();
        assert_eq!(cleared_json.get("permission_mode"), Some(&serde_json::Value::Null));
        assert_eq!(cleared_json.get("reasoning_effort"), Some(&serde_json::Value::Null));

        // 序列化后再反序列化（跨远端 JSON-RPC 往返）仍严格保留显式 null
        let roundtripped: UpdateFlowRuntimeOptionsInput =
            serde_json::from_value(cleared_json).unwrap();
        assert_eq!(roundtripped.permission_mode, Some(None));
        assert_eq!(roundtripped.reasoning_effort, Some(None));

        let set_val: UpdateFlowRuntimeOptionsInput = serde_json::from_value(serde_json::json!({
            "flow_id": "f1",
            "permission_mode": "acceptEdits",
            "reasoning_effort": "high"
        }))
        .unwrap();
        assert_eq!(set_val.permission_mode, Some(Some("acceptEdits".into())));
        assert_eq!(set_val.reasoning_effort, Some(Some("high".into())));
    }

    #[test]
    fn runtime_info_dto_serializes_v3_capabilities_permission_modes_and_model_options() {
        let info = RuntimeInfo {
            id: "codex".into(),
            display_name: "Codex".into(),
            cli_version: Some("0.99.0".into()),
            binary_path: Some("/usr/local/bin/codex".into()),
            online: true,
            auth: AuthStatus {
                state: AuthState::Authenticated,
                account_label: Some("team".into()),
                auth_method: None,
                login_hint: None,
            },
            status_message: None,
            capabilities: RuntimeCapability {
                transport: TransportMode::AppServer,
                supports_resume: true,
                supports_fork: true,
                supports_followup: true,
                steering: SteeringMode::InjectLive,
                supports_mcp: true,
                supports_tool_policy: true,
                supports_reasoning_effort: true,
                supports_compact: true,
                supports_compact_instructions: true,
                supports_context_usage: true,
                supports_orthogonal_plan: true,
                supports_native_subagents: true,
                supports_stop_subagent: true,
                supports_live_option_update: true,
                supports_live_permission_callback: true,
                supports_user_input_callback: true,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: false,
                hooks: HookCapabilities {
                    pre_tool_use: true,
                    post_tool_use: true,
                    session_start: true,
                    pre_compact: false,
                },
                rewind: RewindSupport::HistoryOnly,
                supports_staged_rewind: false,
                side_question: SideQuestionMode::EphemeralFork,
                supports_turn_diff: true,
                supports_auto_compaction_toggle: false,
                supports_native_followup_queue: false,
                supports_queue_mode: false,
            },
            permission_modes: vec![
                PermissionModeDescriptor {
                    id: "read-only".into(),
                    label: "Read Only".into(),
                    description: Some("只读询问".into()),
                    rank: 1,
                    is_plan: false,
                    enforcement: PermissionEnforcement::Native,
                    requires_restart: false,
                },
                PermissionModeDescriptor {
                    id: "workspace-write".into(),
                    label: "Workspace Write".into(),
                    description: None,
                    rank: 2,
                    is_plan: false,
                    enforcement: PermissionEnforcement::Hybrid,
                    requires_restart: false,
                },
                PermissionModeDescriptor {
                    id: "full-access".into(),
                    label: "Full Access".into(),
                    description: None,
                    rank: 4,
                    is_plan: false,
                    enforcement: PermissionEnforcement::AcpCallback,
                    requires_restart: true,
                },
            ],
            default_permission_mode: Some("read-only".into()),
            models: vec![ModelDescriptor {
                id: "gpt-5.4".into(),
                display_name: "GPT-5.4".into(),
                context_window: 272_000,
                description: Some("主力模型".into()),
                is_default: true,
                default_reasoning_effort: Some("high".into()),
                supported_reasoning_efforts: vec!["medium".into(), "high".into()],
                options: vec![OptionDescriptor {
                    id: "speed".into(),
                    label: "Speed".into(),
                    kind: OptionKind::Select,
                    role: OptionRole::Speed,
                    choices: vec![OptionChoice {
                        value: "fast".into(),
                        label: "Fast".into(),
                        description: Some("低延迟档位".into()),
                        conflicts_with: vec![OptionConflict {
                            option_id: "reasoning".into(),
                            value: "xhigh".into(),
                        }],
                    }],
                    current_value: Some("standard".into()),
                    idle_only: false,
                }],
            }],
            slash_commands: Vec::new(),
        };

        let dto = RuntimeInfoDto::from(info);
        let json = serde_json::to_value(&dto).unwrap();

        assert_eq!(json["default_permission_mode"], serde_json::json!("read-only"));
        let modes = json["permission_modes"]
            .as_array()
            .expect("permission_modes 应序列化为数组");
        assert_eq!(modes.len(), 3);
        assert_eq!(modes[0]["id"], "read-only");
        assert_eq!(modes[0]["enforcement"], "native");
        assert_eq!(modes[1]["enforcement"], "hybrid");
        assert_eq!(modes[2]["enforcement"], "acp-callback");
        assert_eq!(modes[2]["requires_restart"], true);

        assert_eq!(json["capabilities"]["supports_fork"], true);
        assert_eq!(json["capabilities"]["steering"], "inject-live");
        assert_eq!(json["capabilities"]["supports_compact_instructions"], true);
        assert_eq!(json["capabilities"]["supports_context_usage"], true);
        assert_eq!(json["capabilities"]["supports_orthogonal_plan"], true);
        assert_eq!(json["capabilities"]["supports_native_subagents"], true);
        assert_eq!(json["capabilities"]["supports_stop_subagent"], true);
        assert_eq!(json["capabilities"]["supports_live_option_update"], true);
        assert_eq!(json["capabilities"]["supports_live_permission_callback"], true);
        assert_eq!(json["capabilities"]["supports_user_input_callback"], true);
        assert_eq!(json["capabilities"]["rewind"], "history-only");
        assert_eq!(json["capabilities"]["supports_staged_rewind"], false);
        assert_eq!(json["capabilities"]["side_question"], "ephemeral-fork");
        assert_eq!(json["capabilities"]["supports_turn_diff"], true);
        assert_eq!(json["capabilities"]["supports_auto_compaction_toggle"], false);
        assert_eq!(json["capabilities"]["supports_native_followup_queue"], false);
        assert_eq!(json["capabilities"]["supports_queue_mode"], false);

        let opts = json["models"][0]["options"]
            .as_array()
            .expect("models[0].options 应序列化为数组");
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0]["id"], "speed");
        assert_eq!(opts[0]["kind"], "select");
        assert_eq!(opts[0]["role"], "speed");
        assert_eq!(opts[0]["choices"][0]["conflicts_with"][0]["option_id"], "reasoning");

        // 校验旧版 v2 缓存 JSON 向前兼容反序列化不报错
        let legacy_json = serde_json::json!({
            "id": "claude-code",
            "display_name": "Claude Code",
            "cli_version": "1.0.0",
            "binary_path": "/usr/local/bin/claude",
            "online": true,
            "authenticated": true,
            "account_label": null,
            "status_message": null,
            "capabilities": {
                "transport": "native-stream",
                "supports_resume": true,
                "supports_followup": true,
                "supports_mcp": true,
                "supports_tool_policy": true,
                "supports_reasoning_effort": true,
                "supports_compact": true,
                "skill_delivery": "native-roots",
                "instructions_each_start": true,
                "hooks": {
                    "pre_tool_use": true,
                    "post_tool_use": true,
                    "session_start": true,
                    "pre_compact": true
                }
            },
            "models": [{
                "id": "claude-sonnet-4-6",
                "display_name": "Sonnet",
                "context_window": 200000,
                "description": null,
                "is_default": true,
                "default_reasoning_effort": "medium",
                "supported_reasoning_efforts": ["low", "medium", "high"]
            }]
        });
        let legacy_dto: RuntimeInfoDto =
            serde_json::from_value(legacy_json).expect("旧版 cached_scan_json 应兼容反序列化");
        assert_eq!(legacy_dto.id, "claude-code");
        assert_eq!(legacy_dto.capabilities.transport, "native-stream");
        assert_eq!(legacy_dto.capabilities.steering, "none");
        assert_eq!(legacy_dto.capabilities.rewind, "none");
        assert_eq!(legacy_dto.capabilities.side_question, "none");
        assert!(!legacy_dto.capabilities.supports_turn_diff);
        assert!(!legacy_dto.capabilities.supports_native_followup_queue);
        assert!(legacy_dto.permission_modes.is_empty());
        assert!(legacy_dto.models[0].options.is_empty());
    }

    #[tokio::test]
    async fn update_flow_runtime_options_distinguishes_omitted_vs_explicit_null_and_persists() {
        let (_dir, backend, ws_id, flow_id) = boot_test_backend().await;
        let mut ev_rx = backend.subscribe_events();

        // 1. 设置权限模式、交互模式与思考等级
        let res1 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "permission_mode": "acceptEdits",
                "interaction_mode": "plan",
                "reasoning_effort": "high"
            }),
        )
        .await
        .expect("首次更新运行时选项应成功");
        assert_eq!(res1["permission_mode"], "acceptEdits");
        assert_eq!(res1["interaction_mode"], "plan");
        assert_eq!(res1["reasoning_effort"], "high");

        // 校验广播 zeroflow://runtime-options-updated 事件
        let mut saw_opt_event = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if ev.event == "zeroflow://runtime-options-updated"
                && ev.payload["flow_id"] == flow_id
                && ev.payload["permission_mode"] == "acceptEdits"
            {
                saw_opt_event = true;
            }
        }
        assert!(saw_opt_event, "应广播 zeroflow://runtime-options-updated");

        // 校验 FlowDetail 与 FlowRecord 已持久化返回
        let detail = backend.svc_get_flow_detail(&ws_id, &flow_id).await.unwrap();
        assert_eq!(detail.flow.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(detail.flow.interaction_mode, "plan");
        assert_eq!(detail.flow.reasoning_effort.as_deref(), Some("high"));

        let listed = backend.svc_list_flows(&ws_id).unwrap();
        let listed_flow = listed.iter().find(|f| f.flow_id == flow_id).unwrap();
        assert_eq!(listed_flow.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(listed_flow.interaction_mode, "plan");
        assert_eq!(listed_flow.reasoning_effort.as_deref(), Some("high"));

        // 2. 仅更新 interaction_mode，省略 permission_mode 与 reasoning_effort：必须保留原值
        let res2 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "interaction_mode": "default"
            }),
        )
        .await
        .expect("局部更新应保留省略字段");
        assert_eq!(res2["permission_mode"], "acceptEdits");
        assert_eq!(res2["interaction_mode"], "default");
        assert_eq!(res2["reasoning_effort"], "high");

        // 3. 显式传 permission_mode: null 清空权限模式，同时省略 reasoning_effort：仅清空前者
        let res3 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "permission_mode": null
            }),
        )
        .await
        .expect("显式传 null 应清空 permission_mode");
        assert!(res3["permission_mode"].is_null());
        assert_eq!(res3["interaction_mode"], "default");
        assert_eq!(res3["reasoning_effort"], "high");

        // 4. 包裹 `{ "input": { ... } }` 形态同样兼容清空 reasoning_effort
        let res4 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "input": {
                    "flow_id": flow_id,
                    "reasoning_effort": null
                }
            }),
        )
        .await
        .expect("包裹 input 形态同样应支持");
        assert!(res4["reasoning_effort"].is_null());

        // 5. 非法 interaction_mode 必须在边界报错
        let bad = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "interaction_mode": "turbo_yolo"
            }),
        )
        .await;
        assert!(bad.is_err(), "非法 interaction_mode 应拒绝");

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn respond_runtime_permission_resolves_gateway_and_emits_permission_events() {
        let (dir, backend, ws_id, flow_id) = boot_test_backend().await;
        let (_, orch) = backend.get_workspace_services(&ws_id).await.unwrap();
        let mut ev_rx = backend.subscribe_events();

        let (opened_tx, opened_rx) = tokio::sync::oneshot::channel::<String>();
        let opened_tx = Arc::new(std::sync::Mutex::new(Some(opened_tx)));

        let gw = Arc::clone(orch.permission_gateway());
        let fid_for_req = flow_id.clone();
        let ws_root = dir.path().join("repo");
        let waiter_task = tokio::spawn(async move {
            let ev = PermissionRequestEvent {
                request_id: "req-rpc-1".into(),
                turn_id: "turn-rpc-1".into(),
                subagent_id: Some("sub-perm-1".into()),
                tool_name: "Bash".into(),
                tool_kind: "shell".into(),
                title: "执行构建检查".into(),
                arguments_json: r#"{"command":"cargo check"}"#.into(),
                target_paths: Vec::new(),
                command: Some("cargo check".into()),
                plan_markdown: None,
                native_options_json: "[]".into(),
            };
            let req = GatewayPermissionRequest::from_native_event(
                fid_for_req,
                "_orchestrator",
                GatewaySessionKind::PlainChat,
                1,
                false,
                ws_root,
                None,
                Some(1),
                Some("测试子代理".into()),
                &ev,
            );
            let on_opened = move |summary: &zf_orchestrator::PendingPermissionSummary| {
                if let Some(tx) = opened_tx.lock().unwrap().take() {
                    let _ = tx.send(summary.approval_id.clone());
                }
            };
            gw.evaluate_and_wait_with_notifier(req, Some(&on_opened))
                .await
        });

        let approval_id = opened_rx.await.expect("网关应弹出待审批单");

        // 通过 JSON-RPC 裁决 allow_session（验证铁律 1：outbound_decision 必须降级为 allow_once）
        let resp = dispatch_rpc(
            &backend,
            "respond_runtime_permission",
            serde_json::json!({
                "flow_id": flow_id,
                "approval_id": approval_id,
                "decision": "allow_session",
                "feedback": "批准当前会话构建命令"
            }),
        )
        .await
        .expect("respond_runtime_permission 应成功");
        assert_eq!(resp["primary_approval_id"], approval_id);
        assert_eq!(resp["outbound_decision"], "allow_once");
        assert!(resp["recorded_grant_key"].is_string());

        let outcome = waiter_task.await.unwrap();
        assert!(matches!(
            outcome,
            PermissionGatewayOutcome::Allow {
                outbound_decision: PermissionReplyDecision::AllowOnce,
                ..
            }
        ));

        // 校验 PermissionGatewayEvent（Opened + Resolved）与 approval-updated 均已推送至工作台事件总线
        let mut saw_opened = false;
        let mut saw_resolved = false;
        let mut saw_approval_updated = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if ev.event == "zeroflow://permission-event" {
                if ev.payload["event"] == "opened"
                    && ev.payload["approval_id"] == approval_id
                    && ev.payload["subagent_id"] == "sub-perm-1"
                {
                    saw_opened = true;
                }
                if ev.payload["event"] == "resolved" && ev.payload["approval_id"] == approval_id {
                    saw_resolved = true;
                }
            }
            if ev.event == "zeroflow://approval-updated" && ev.payload == flow_id {
                saw_approval_updated = true;
            }
        }
        assert!(saw_opened, "应广播 permission-event(opened)");
        assert!(saw_resolved, "应广播 permission-event(resolved)");
        assert!(saw_approval_updated, "应广播 zeroflow://approval-updated");

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn subagent_rpcs_and_force_interrupt_and_remote_wire_parity_work_end_to_end() {
        let (_dir, backend, ws_id, flow_id) = boot_test_backend().await;

        let mut running =
            SubagentRunRecord::new_running("sub-run-1", &flow_id, "turn-1", "claude-code", "代码审查");
        running.parent_call_id = Some("call-agent-1".into());
        running.model_id = Some("claude-sonnet-4-6".into());
        running.tool_calls_count = 2;
        backend.store.upsert_subagent_run(&running).unwrap();

        let mut parked =
            SubagentRunRecord::new_running("sub-park-1", &flow_id, "turn-1", "claude-code", "常驻监控");
        parked.status = "parked".into();
        backend.store.upsert_subagent_run(&parked).unwrap();

        let find_subagent_status = |sid: &str| -> String {
            backend
                .store
                .list_subagent_runs(&flow_id)
                .unwrap()
                .into_iter()
                .find(|r| r.subagent_id == sid)
                .unwrap_or_else(|| panic!("未找到子代理 {sid}"))
                .status
        };

        backend
            .store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: &flow_id,
                channel: "subagent:sub-run-1",
                node_key: Some("_orchestrator"),
                attempt: 1,
                role: "assistant",
                runtime_id: Some("claude-code"),
                model_id: Some("claude-sonnet-4-6"),
                content: "子代理分析完成",
                metadata: serde_json::json!({}),
            })
            .unwrap();

        // 1. list_subagent_runs
        let runs_val = dispatch_rpc(
            &backend,
            "list_subagent_runs",
            serde_json::json!({ "flow_id": flow_id }),
        )
        .await
        .expect("list_subagent_runs 应成功");
        let runs = runs_val.as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs
            .iter()
            .any(|r| r["subagent_id"] == "sub-run-1" && r["tool_calls_count"] == 2));

        // 2. get_subagent_transcript
        let items_val = dispatch_rpc(
            &backend,
            "get_subagent_transcript",
            serde_json::json!({ "flow_id": flow_id, "subagent_id": "sub-run-1" }),
        )
        .await
        .expect("get_subagent_transcript 应成功");
        let items = items_val.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["channel"], "subagent:sub-run-1");
        assert_eq!(items[0]["content"], "子代理分析完成");

        // 3. stop_subagent
        dispatch_rpc(
            &backend,
            "stop_subagent",
            serde_json::json!({ "flow_id": flow_id, "subagent_id": "sub-run-1" }),
        )
        .await
        .expect("stop_subagent 应成功");
        assert_eq!(find_subagent_status("sub-run-1"), "stopped");

        // 4. interrupt_orchestrator 兼容缺省 force=false 与显式 force=true，且不破坏 parked 子代理
        let mut running2 =
            SubagentRunRecord::new_running("sub-run-2", &flow_id, "turn-2", "claude-code", "并发检索");
        running2.status = "running".into();
        backend.store.upsert_subagent_run(&running2).unwrap();

        let int_default = dispatch_rpc(
            &backend,
            "interrupt_orchestrator",
            serde_json::json!({ "workspace_id": ws_id, "flow_id": flow_id }),
        )
        .await
        .expect("缺省 force 的 interrupt_orchestrator 应向后兼容");
        assert!(int_default.is_array());

        let mut running3 =
            SubagentRunRecord::new_running("sub-run-3", &flow_id, "turn-3", "claude-code", "强制收口");
        running3.status = "running".into();
        backend.store.upsert_subagent_run(&running3).unwrap();

        let int_force = dispatch_rpc(
            &backend,
            "interrupt_orchestrator",
            serde_json::json!({ "workspace_id": ws_id, "flow_id": flow_id, "force": true }),
        )
        .await
        .expect("force=true 的 interrupt_orchestrator 应成功");
        assert!(int_force.is_array());
        assert_eq!(find_subagent_status("sub-run-3"), "stopped");
        assert_eq!(
            find_subagent_status("sub-park-1"),
            "parked",
            "强停不得收口 parked 停泊子代理"
        );

        // 5. respond_runtime_permission 非法 decision 必须在边界拦截
        let bad_decision = dispatch_rpc(
            &backend,
            "respond_runtime_permission",
            serde_json::json!({
                "flow_id": flow_id,
                "approval_id": "apr-nonexistent",
                "decision": "allow_always_global"
            }),
        )
        .await;
        assert!(bad_decision.is_err(), "非法 decision 必须报错");

        // 6. 远端 stdio 线协议透传校验：AgentStreamDelta.subagent_id 与 v3 RPC 无过滤直通
        let backend = Arc::new(backend);
        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let (client_read, mut client_write) = tokio::io::split(client_io);

        let srv_backend = Arc::clone(&backend);
        let srv_task = tokio::spawn(async move {
            serve_io(srv_backend, server_read, server_write)
                .await
                .unwrap();
        });

        let mut reader = BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert!(matches!(
            decode_wire_frame(&line).unwrap().unwrap(),
            WireMessage::Ready { .. }
        ));

        // 触发携带 subagent_id 的 agent-delta 广播，验证远端事件流无损保留 subagent_id
        let cb = backend.make_delta_callback();
        cb(AgentStreamDelta {
            flow_id: flow_id.clone(),
            channel: "subagent:sub-run-1".into(),
            node_key: "_orchestrator".into(),
            role: "assistant".into(),
            runtime_id: "claude-code".into(),
            model_id: Some("claude-sonnet-4-6".into()),
            call_id: None,
            tool_name: None,
            tool_input: None,
            is_error: None,
            content: "子代理流式输出".into(),
            subagent_id: Some("sub-run-1".into()),
        });

        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Event { event, payload } => {
                assert_eq!(event, "zeroflow://agent-delta");
                assert_eq!(payload["subagent_id"], "sub-run-1");
                assert_eq!(payload["content"], "子代理流式输出");
            }
            other => panic!("预期收到 agent-delta 事件，实际: {other:?}"),
        }

        // 通过远端线协议调用 list_subagent_runs 并关闭服务
        let req_frame = encode_wire_frame(&WireMessage::Request {
            id: 42,
            method: "list_subagent_runs".into(),
            params: serde_json::json!({ "flow_id": flow_id }),
        })
        .unwrap();
        client_write.write_all(&req_frame).await.unwrap();
        client_write.flush().await.unwrap();

        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Response {
                id: 42,
                ok: true,
                result: Some(val),
                ..
            } => {
                assert_eq!(val.as_array().unwrap().len(), 4);
            }
            other => panic!("预期远端 list_subagent_runs 成功返回，实际: {other:?}"),
        }

        let shutdown_frame = encode_wire_frame(&WireMessage::Request {
            id: 43,
            method: "shutdown".into(),
            params: serde_json::json!({}),
        })
        .unwrap();
        client_write.write_all(&shutdown_frame).await.unwrap();
        client_write.flush().await.unwrap();
        srv_task.await.unwrap();
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn rpc_update_flow_runtime_options_persists_extra_options_and_model_preference() {
        let (_dir, backend, ws_id, flow_id) = boot_test_backend().await;
        let mut ev_rx = backend.subscribe_events();

        // 写入带合成键 __zf_* 的 extra_options 与思考等级，并传入 runtime_id + model_id
        let res1 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "runtime_id": "codex",
                "model_id": "gpt-5.4",
                "reasoning_effort": "high",
                "extra_options": [
                    { "id": "service_tier", "value": "fast" },
                    { "id": " __zf_speed ", "value": "fast" }
                ]
            }),
        )
        .await
        .expect("update_flow_runtime_options 写入 extra_options 应成功");
        assert_eq!(res1["extra_options"]["service_tier"], "fast");
        assert!(
            res1["extra_options"].get("__zf_speed").is_none(),
            "回执 extra_options 不得包含合成键 __zf_*"
        );
        assert_eq!(res1["reasoning_effort"], "high");

        // 校验广播的 zeroflow://runtime-options-updated 事件携带最新 extra_options
        let mut saw_extra = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if ev.event == "zeroflow://runtime-options-updated"
                && ev.payload["flow_id"] == flow_id
                && ev.payload["extra_options"]["service_tier"] == "fast"
            {
                saw_extra = true;
            }
        }
        assert!(saw_extra, "runtime-options-updated 事件应携带 extra_options");

        // 校验 flows.extra_options 与 model_option_preferences 已同步落库
        let detail = backend.svc_get_flow_detail(&ws_id, &flow_id).await.unwrap();
        assert_eq!(
            detail.flow.extra_options.get("service_tier").map(String::as_str),
            Some("fast")
        );
        let pref = backend
            .store
            .get_model_option_preference("codex", "gpt-5.4")
            .unwrap()
            .expect("应落库 model_option_preferences");
        assert_eq!(pref.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            pref.extra_options.get("service_tier").map(String::as_str),
            Some("fast")
        );

        // 通过 clear_reasoning_effort=true 与空值删除 extra_options 键，并同步偏好记忆
        let res2 = dispatch_rpc(
            &backend,
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow_id,
                "runtime_id": "codex",
                "model_id": "gpt-5.4",
                "clear_reasoning_effort": true,
                "extra_options": [
                    { "id": "service_tier", "value": "" }
                ]
            }),
        )
        .await
        .expect("清空 reasoning_effort 与 extra_options 键应成功");
        assert!(res2["reasoning_effort"].is_null());
        assert!(res2["extra_options"].get("service_tier").is_none());

        let pref2 = backend
            .store
            .get_model_option_preference("codex", "gpt-5.4")
            .unwrap()
            .unwrap();
        assert!(pref2.reasoning_effort.is_none());
        assert!(pref2.extra_options.is_empty());

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn rpc_list_model_option_preferences_returns_saved_entries() {
        let (_dir, backend, _ws_id, _flow_id) = boot_test_backend().await;
        assert!(
            is_runtime_v3_rpc("list_model_option_preferences"),
            "is_runtime_v3_rpc 应识别 list_model_option_preferences"
        );

        let mut codex_extra = std::collections::BTreeMap::new();
        codex_extra.insert("service_tier".into(), "fast".into());
        backend
            .store
            .upsert_model_option_preference("codex", "gpt-5.4", Some("high"), &codex_extra)
            .unwrap();

        let mut claude_extra = std::collections::BTreeMap::new();
        claude_extra.insert("effort_mode".into(), "max".into());
        backend
            .store
            .upsert_model_option_preference(
                "claude-code",
                "claude-sonnet-4-6",
                Some("medium"),
                &claude_extra,
            )
            .unwrap();

        // 省略或 null -> 全部条目
        let all = dispatch_rpc(
            &backend,
            "list_model_option_preferences",
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(all.as_array().unwrap().len(), 2);

        let all_null = dispatch_rpc(
            &backend,
            "list_model_option_preferences",
            serde_json::json!({ "runtime_id": null }),
        )
        .await
        .unwrap();
        assert_eq!(all_null.as_array().unwrap().len(), 2);

        // 指定 runtime_id -> 仅返回对应运行时条目
        let codex_only = dispatch_rpc(
            &backend,
            "list_model_option_preferences",
            serde_json::json!({ "runtime_id": "codex" }),
        )
        .await
        .unwrap();
        let codex_arr = codex_only.as_array().unwrap();
        assert_eq!(codex_arr.len(), 1);
        assert_eq!(codex_arr[0]["runtime_id"], "codex");
        assert_eq!(codex_arr[0]["canonical_model_id"], "gpt-5.4");
        assert_eq!(codex_arr[0]["reasoning_effort"], "high");
        assert_eq!(codex_arr[0]["extra_options"]["service_tier"], "fast");

        // 显式传空白字符串 -> 一致返回空数组，绝不误返回全部
        let blank = dispatch_rpc(
            &backend,
            "list_model_option_preferences",
            serde_json::json!({ "runtime_id": "   " }),
        )
        .await
        .unwrap();
        assert_eq!(blank.as_array().unwrap().len(), 0);

        backend.shutdown_shared().await;
    }

    #[test]
    fn runtime_info_dto_maps_three_auth_states_honestly() {
        let make_info = |online: bool,
                         state: AuthState,
                         auth_method: Option<&str>,
                         login_hint: Option<&str>| {
            RuntimeInfo {
                id: "codex".into(),
                display_name: "Codex".into(),
                cli_version: Some("0.99.0".into()),
                binary_path: Some("/usr/local/bin/codex".into()),
                online,
                auth: AuthStatus {
                    state,
                    account_label: None,
                    auth_method: auth_method.map(ToString::to_string),
                    login_hint: login_hint.map(ToString::to_string),
                },
                status_message: None,
                capabilities: RuntimeCapability {
                    transport: TransportMode::AppServer,
                    supports_resume: true,
                    supports_fork: false,
                    supports_followup: true,
                    steering: SteeringMode::None,
                    supports_mcp: true,
                    supports_tool_policy: true,
                    supports_reasoning_effort: true,
                    supports_compact: true,
                    supports_compact_instructions: false,
                    supports_context_usage: false,
                    supports_orthogonal_plan: false,
                    supports_native_subagents: false,
                    supports_stop_subagent: false,
                    supports_live_option_update: false,
                    supports_live_permission_callback: false,
                    supports_user_input_callback: false,
                    skill_delivery: SkillDeliveryMode::NativeRoots,
                    instructions_each_start: false,
                    hooks: HookCapabilities {
                        pre_tool_use: false,
                        post_tool_use: false,
                        session_start: false,
                        pre_compact: false,
                    },
                    rewind: RewindSupport::None,
                    supports_staged_rewind: false,
                    side_question: SideQuestionMode::None,
                    supports_turn_diff: false,
                    supports_auto_compaction_toggle: false,
                    supports_native_followup_queue: false,
                    supports_queue_mode: false,
                },
                permission_modes: Vec::new(),
                default_permission_mode: None,
                models: Vec::new(),
                slash_commands: vec![zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor {
                    name: "review".into(),
                    description: Some("审查".into()),
                    argument_hint: None,
                    kind: "command".into(),
                    source: Some("native".into()),
                    aliases: vec!["rv".into()],
                    insert_only: true,
                }],
            }
        };

        let authed = RuntimeInfoDto::from(make_info(true, AuthState::Authenticated, Some("oauth"), None));
        assert_eq!(authed.auth_state, "authenticated");
        assert!(authed.authenticated);
        assert_eq!(authed.auth_method.as_deref(), Some("oauth"));
        assert_eq!(authed.slash_commands[0].aliases, vec!["rv"]);
        assert!(authed.slash_commands[0].insert_only);
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(true, Some(&authed)),
            "ready"
        );

        let unauthed = RuntimeInfoDto::from(make_info(
            true,
            AuthState::Unauthenticated,
            Some("api_key"),
            Some("codex login"),
        ));
        assert_eq!(unauthed.auth_state, "unauthenticated");
        assert!(!unauthed.authenticated);
        assert_eq!(unauthed.login_hint.as_deref(), Some("codex login"));
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(true, Some(&unauthed)),
            "need_login"
        );

        // AuthState::Unknown 必须映射为 ready + auth_state="unknown" + authenticated=false，绝不能变 need_login
        let unknown = RuntimeInfoDto::from(make_info(true, AuthState::Unknown, None, None));
        assert_eq!(unknown.auth_state, "unknown");
        assert!(!unknown.authenticated);
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(true, Some(&unknown)),
            "ready"
        );

        let offline = RuntimeInfoDto::from(make_info(false, AuthState::Unauthenticated, None, None));
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(true, Some(&offline)),
            "offline"
        );
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(false, Some(&authed)),
            "disabled"
        );

        // 兼容旧版 cached_scan_json（缺 auth_state 字段时按 authenticated 布尔回退并归一化）
        let mut legacy_unauth: RuntimeInfoDto = serde_json::from_value(serde_json::json!({
            "id": "claude-code",
            "display_name": "Claude Code",
            "cli_version": "1.0.0",
            "binary_path": "/usr/local/bin/claude",
            "online": true,
            "authenticated": false,
            "account_label": null,
            "status_message": null,
            "capabilities": {
                "transport": "native-stream",
                "skill_delivery": "native-roots"
            },
            "models": []
        }))
        .unwrap();
        crate::service_runtime_v3::normalize_legacy_runtime_scan(&mut legacy_unauth);
        assert_eq!(legacy_unauth.auth_state, "unauthenticated");
        assert_eq!(
            crate::service_runtime_v3::resolve_runtime_view_status(true, Some(&legacy_unauth)),
            "need_login"
        );
    }

    #[tokio::test]
    async fn commands_updated_callback_merges_workspace_cache_and_emits_host_event() {
        let (_dir, backend, ws_id, flow_id) = boot_test_backend().await;
        let mut ev_rx = backend.subscribe_events();

        // 预置一条静态扫描缓存（含 deploy 与 review，TTL 设为较早时刻）
        let stale_at = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(55))
            .unwrap_or_else(std::time::Instant::now);
        backend
            .runtime_commands_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (ws_id.clone(), "scripted-rt".into()),
                crate::state::CachedRuntimeCommands {
                    fetched_at: stale_at,
                    commands: vec![
                        crate::service::SlashCommandDescriptorDto {
                            name: "deploy".into(),
                            description: Some("静态部署".into()),
                            argument_hint: None,
                            kind: "command".into(),
                            source: Some("project".into()),
                            aliases: vec!["dp".into()],
                            insert_only: true,
                        },
                        crate::service::SlashCommandDescriptorDto {
                            name: "review".into(),
                            description: Some("静态描述".into()),
                            argument_hint: None,
                            kind: "command".into(),
                            source: Some("user".into()),
                            aliases: Vec::new(),
                            insert_only: true,
                        },
                    ],
                    supports_compact: true,
                    scanned_at: "2026-01-01T00:00:00Z".into(),
                },
            );

        // 触发活会话 CommandsUpdated（包含 mcp_prompt 与原生 review）
        crate::service_runtime_v3::handle_commands_updated(
            &backend.runtime_commands_cache,
            &backend.event_tx,
            &backend.store,
            &ws_id,
            &flow_id,
            "scripted-rt",
            vec![
                zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor {
                    name: "mcp__db__query".into(),
                    description: Some("MCP 查询提示".into()),
                    argument_hint: Some("<sql>".into()),
                    kind: "mcp_prompt".into(),
                    source: Some("mcp:db".into()),
                    aliases: Vec::new(),
                    insert_only: true,
                },
                zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor {
                    name: "review".into(),
                    description: None,
                    argument_hint: None,
                    kind: "native".into(),
                    source: Some("native".into()),
                    aliases: Vec::new(),
                    insert_only: false,
                },
            ],
        );

        // 验证缓存已合并：保留 deploy 与 mcp_prompt，review 保持主命令 insert_only=false，且 TTL 已刷新
        let cached = backend
            .runtime_commands_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(ws_id.clone(), "scripted-rt".into()))
            .map(|c| (c.fetched_at, c.supports_compact, c.commands.clone()))
            .expect("缓存条目应存在");
        assert!(cached.0.elapsed() < std::time::Duration::from_secs(5), "TTL 必须刷新");
        assert!(cached.1, "合并时应保留 supports_compact");
        assert_eq!(cached.2.len(), 3);
        let review = cached.2.iter().find(|c| c.name == "review").unwrap();
        assert!(!review.insert_only, "次命令不得翻转主命令 insert_only");
        assert_eq!(review.description.as_deref(), Some("静态描述"));
        let mcp = cached.2.iter().find(|c| c.name == "mcp__db__query").unwrap();
        assert_eq!(mcp.kind, "mcp_prompt");
        assert!(mcp.insert_only);

        // 验证静态强刷合并辅助函数在单次加锁内保留活会话 mcp_prompt
        let merged_after_static =
            crate::service_runtime_v3::store_static_commands_preserving_live_mcp(
                &backend.runtime_commands_cache,
                &ws_id,
                "scripted-rt",
                vec![crate::service::SlashCommandDescriptorDto {
                    name: "build".into(),
                    description: Some("静态构建".into()),
                    argument_hint: None,
                    kind: "command".into(),
                    source: Some("project".into()),
                    aliases: Vec::new(),
                    insert_only: false,
                }],
                true,
                "2026-01-02T00:00:00Z".into(),
            );
        assert!(merged_after_static.iter().any(|c| c.name == "build"));
        assert!(
            merged_after_static
                .iter()
                .any(|c| c.name == "mcp__db__query" && c.kind == "mcp_prompt"),
            "静态扫描刷新时应保留既有活会话 mcp_prompt"
        );

        // 验证广播 zeroflow://commands-updated 事件
        let mut saw_cmds_event = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if ev.event == "zeroflow://commands-updated" {
                assert_eq!(ev.payload["flow_id"], flow_id);
                assert_eq!(ev.payload["workspace_id"], ws_id);
                assert_eq!(ev.payload["runtime_id"], "scripted-rt");
                let arr = ev.payload["commands"].as_array().unwrap();
                assert_eq!(arr.len(), 3);
                saw_cmds_event = true;
            }
        }
        assert!(saw_cmds_event, "应广播 zeroflow://commands-updated");

        // 顺带验证 OptionsUpdated 事件载荷
        crate::service_runtime_v3::handle_options_updated(
            &backend.event_tx,
            &ws_id,
            &flow_id,
            "scripted-rt",
            vec![OptionDescriptor {
                id: "service_tier".into(),
                label: "Service Tier".into(),
                kind: OptionKind::Select,
                role: OptionRole::Speed,
                choices: Vec::new(),
                current_value: Some("fast".into()),
                idle_only: false,
            }],
        );
        let mut saw_opts_event = false;
        while let Ok(ev) = ev_rx.try_recv() {
            if ev.event == "zeroflow://runtime-options-updated" {
                assert_eq!(ev.payload["flow_id"], flow_id);
                assert_eq!(ev.payload["workspace_id"], ws_id);
                assert_eq!(ev.payload["runtime_id"], "scripted-rt");
                assert_eq!(ev.payload["options"][0]["id"], "service_tier");
                saw_opts_event = true;
            }
        }
        assert!(saw_opts_event, "OptionsUpdated 应广播 zeroflow://runtime-options-updated");

        backend.shutdown_shared().await;
    }

    #[test]
    fn runtime_capability_dto_serializes_all_7_phase3a_fields_and_loopback_http() {
        let cap = RuntimeCapability {
            transport: TransportMode::LoopbackHttp,
            supports_resume: true,
            supports_fork: true,
            supports_followup: true,
            steering: SteeringMode::InjectLive,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            supports_compact_instructions: true,
            supports_context_usage: true,
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: true,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: false,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
            rewind: RewindSupport::HistoryAndFiles,
            supports_staged_rewind: true,
            side_question: SideQuestionMode::Native,
            supports_turn_diff: true,
            supports_auto_compaction_toggle: true,
            supports_native_followup_queue: true,
            supports_queue_mode: true,
        };
        let dto = crate::service::RuntimeCapabilityDto::from(cap);
        let json = serde_json::to_value(&dto).unwrap();
        assert_eq!(json["transport"], "loopback-http");
        assert_eq!(json["rewind"], "history-and-files");
        assert_eq!(json["supports_staged_rewind"], true);
        assert_eq!(json["side_question"], "native");
        assert_eq!(json["supports_turn_diff"], true);
        assert_eq!(json["supports_auto_compaction_toggle"], true);
        assert_eq!(json["supports_native_followup_queue"], true);
        assert_eq!(json["supports_queue_mode"], true);

        // 校验 kebab-case alias 兼容反序列化（如缓存原始 WIT JSON）
        let from_kebab: crate::service::RuntimeCapabilityDto = serde_json::from_value(
            serde_json::json!({
                "transport": "acp",
                "skill_delivery": "native-roots",
                "rewind": "history-only",
                "supports-staged-rewind": false,
                "side-question": "ephemeral-fork",
                "supports-turn-diff": true,
                "supports-auto-compaction-toggle": true,
                "supports-native-followup-queue": true,
                "supports-queue-mode": true
            }),
        )
        .unwrap();
        assert_eq!(from_kebab.rewind, "history-only");
        assert_eq!(from_kebab.side_question, "ephemeral-fork");
        assert!(from_kebab.supports_turn_diff);
        assert!(from_kebab.supports_auto_compaction_toggle);
        assert!(from_kebab.supports_native_followup_queue);
        assert!(from_kebab.supports_queue_mode);
    }

    #[tokio::test]
    async fn phase3a_8_native_rpcs_dispatch_validate_and_work_over_remote_wire() {
        let (_dir, backend, _ws_id, flow_id) = boot_test_backend().await;

        // 预置一条 turn_diff 记录与一条 transcript 检查点，验证只读快照与 diff 解析
        let human_rec = backend
            .store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: &flow_id,
                channel: "orchestrator",
                node_key: Some("_orchestrator"),
                attempt: 1,
                role: "human",
                runtime_id: Some("claude-code"),
                model_id: Some("claude-sonnet-4-6"),
                content: "检查原生状态 RPC",
                metadata: serde_json::json!({
                    "native_checkpoint": {
                        "runtime_id": "claude-code",
                        "checkpoint_id": "cp-rpc-1",
                        "turn_id": "turn-rpc-1",
                        "user_message_id": "msg-u-1",
                        "includes_files": true
                    }
                }),
            })
            .unwrap();
        let mut handles = std::collections::BTreeMap::new();
        handles.insert(
            "claude-code".to_string(),
            zf_store::RuntimeHandleEntry {
                vendor_session_id: "sess-claude-rpc".into(),
                synced_transcript_id: human_rec.id,
                model_id: Some("claude-sonnet-4-6".into()),
                bound_at: chrono::Utc::now().to_rfc3339(),
                context_usage: Some(zf_store::StoredContextUsage {
                    used_tokens: 42_000,
                    context_window: 200_000,
                    auto_compact_window: Some(165_000),
                    cache_read_tokens: 18_000,
                    cache_write_tokens: 3_200,
                    breakdown_json: Some(r#"{"system":8000,"messages":34000}"#.into()),
                    updated_at: chrono::Utc::now().to_rfc3339(),
                }),
                auto_compaction_enabled: Some(true),
                queue_steering_mode: Some("one-at-a-time".into()),
                queue_followup_mode: Some("all".into()),
                staged_rewind: Some(zf_store::StagedRewindState {
                    target_transcript_id: human_rec.id,
                    checkpoint_id: "cp-rpc-1".into(),
                    revert_files: true,
                    staged_at: chrono::Utc::now().to_rfc3339(),
                }),
                ..Default::default()
            },
        );
        backend
            .store
            .upsert_session_runtime_binding(&zf_store::SessionRuntimeBindingRecord {
                flow_id: flow_id.clone(),
                scope_key: "_orchestrator".into(),
                active_runtime_id: Some("claude-code".into()),
                active_model_id: Some("claude-sonnet-4-6".into()),
                context_epoch: 1,
                handles,
                pending_handoff: None,
                updated_at: chrono::Utc::now().to_rfc3339(),
            })
            .unwrap();
        backend
            .store
            .upsert_turn_diff(&zf_store::TurnDiffRecord {
                flow_id: flow_id.clone(),
                scope_key: "_orchestrator".into(),
                turn_id: "turn-rpc-1".into(),
                runtime_id: "codex".into(),
                unified_diff: Some("diff --git a/src/lib.rs b/src/lib.rs\n+pub fn ok() {}".into()),
                files_json: serde_json::json!([{
                    "path": "src/lib.rs",
                    "old_path": null,
                    "status": "modified",
                    "unified_diff": "+pub fn ok() {}",
                    "additions": 1,
                    "deletions": 0
                }])
                .to_string(),
                is_cumulative: false,
                updated_at: chrono::Utc::now().to_rfc3339(),
            })
            .unwrap();

        // 1. get_flow_runtime_v3_state 应完整返回上下文占用、队列策略、暂存态与检查点映射
        let state_val = dispatch_rpc(
            &backend,
            "get_flow_runtime_v3_state",
            serde_json::json!({ "flow_id": flow_id }),
        )
        .await
        .expect("get_flow_runtime_v3_state 应成功");
        assert_eq!(state_val["flow_id"], flow_id);
        assert_eq!(state_val["active_runtime_id"], "claude-code");
        assert_eq!(state_val["has_native_session"], true);
        assert_eq!(state_val["context_usage"]["used_tokens"], 42_000);
        assert_eq!(state_val["context_usage"]["auto_compact_window"], 165_000);
        assert_eq!(state_val["auto_compaction_enabled"], true);
        assert_eq!(state_val["queue_modes"]["steering_mode"], "one-at-a-time");
        assert_eq!(state_val["queue_modes"]["followup_mode"], "all");
        assert_eq!(state_val["staged_rewind"]["checkpoint_id"], "cp-rpc-1");
        assert_eq!(
            state_val["checkpoint_ids_by_transcript"][human_rec.id.to_string()],
            "cp-rpc-1"
        );

        // 2. get_session_turn_diffs 应返回带解析后 files 数组的 TurnDiffRecordDto
        let diffs_val = dispatch_rpc(
            &backend,
            "get_session_turn_diffs",
            serde_json::json!({ "flow_id": flow_id }),
        )
        .await
        .expect("get_session_turn_diffs 应成功");
        let diffs = diffs_val.as_array().unwrap();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0]["turn_id"], "turn-rpc-1");
        assert_eq!(diffs[0]["files"][0]["path"], "src/lib.rs");
        assert_eq!(diffs[0]["files"][0]["additions"], 1);

        // 3. 边界参数强校验：非法 rewind action、非法 queue mode、空支线问题、空跟进消息必须全部被拒绝（绝非“未知方法”）
        let bad_action = dispatch_rpc(
            &backend,
            "rewind_orchestrator_turn_v3",
            serde_json::json!({
                "flow_id": flow_id,
                "target_transcript_id": human_rec.id,
                "revert_files": false,
                "action": "invalid_action"
            }),
        )
        .await
        .expect_err("非法 rewind action 应报错");
        assert!(bad_action.contains("非法"), "unexpected err: {bad_action}");

        let bad_queue_mode = dispatch_rpc(
            &backend,
            "configure_native_queue",
            serde_json::json!({
                "flow_id": flow_id,
                "steering_mode": "burst_invalid",
                "followup_mode": null,
                "clear": false
            }),
        )
        .await
        .expect_err("非法 queue mode 应报错");
        assert!(
            bad_queue_mode.contains("非法"),
            "unexpected err: {bad_queue_mode}"
        );

        let empty_q = dispatch_rpc(
            &backend,
            "ask_side_question",
            serde_json::json!({
                "flow_id": flow_id,
                "question": "   ",
                "history": [{ "role": "user", "content": "前情" }]
            }),
        )
        .await
        .expect_err("空支线问题应报错");
        assert!(empty_q.contains("不能为空"), "unexpected err: {empty_q}");

        let empty_followup = dispatch_rpc(
            &backend,
            "enqueue_native_followup",
            serde_json::json!({
                "flow_id": flow_id,
                "message": "  ",
                "attachments": []
            }),
        )
        .await
        .expect_err("空跟进消息与空附件应报错");
        assert!(
            empty_followup.contains("不能同时为空"),
            "unexpected err: {empty_followup}"
        );

        // 3b. 安全边界回归：
        // (a) 传入含任意磁盘路径 `path` 且缺 `data_base64` 的附件 JSON 必须被拒绝，绝不读取磁盘路径或写金库；
        // (b) 对不支持原生跟进队列的运行时（claude-code）传合法 Base64 附件调用必须返回 Err 且金库 attachments/ 零残留；
        // (c) fork_orchestrator_turn 省略 workspace_id 时参数解析正常并按 Flow 自动归属工作区（命中后续能力/会话校验而非缺参错）。
        let path_injection_err = dispatch_rpc(
            &backend,
            "enqueue_native_followup",
            serde_json::json!({
                "flow_id": flow_id,
                "message": "检查路径注入防护",
                "attachments": [{
                    "name": "passwd.txt",
                    "mime": "text/plain",
                    "path": "/etc/passwd"
                }]
            }),
        )
        .await
        .expect_err("缺少 data_base64 且携带任意 path 的附件必须被拒绝");
        assert!(
            path_injection_err.contains("data_base64"),
            "应提示缺少 data_base64，实际: {path_injection_err}"
        );

        let unsupported_att_err = dispatch_rpc(
            &backend,
            "enqueue_native_followup",
            serde_json::json!({
                "flow_id": flow_id,
                "message": "带附件测试防孤儿落盘",
                "attachments": [{
                    "id": "att-orphan-guard",
                    "name": "note.txt",
                    "mime": "text/plain",
                    "size": 5,
                    "data_base64": "aGVsbG8="
                }]
            }),
        )
        .await
        .expect_err("不支持原生跟进队列的运行时应拒绝并零落盘");
        assert!(
            unsupported_att_err.contains("不支持原生跟进消息队列"),
            "unexpected err: {unsupported_att_err}"
        );
        let (eng, _) = backend.get_workspace_services(&_ws_id).await.unwrap();
        let truth_att_dir = eng.vault().truth_flow_dir(&flow_id).join("attachments");
        let mirror_att_dir = eng.vault().flow_dir(&flow_id).join("attachments");
        assert!(
            !truth_att_dir.exists()
                || std::fs::read_dir(&truth_att_dir).unwrap().next().is_none(),
            "校验拒绝后真值金库 attachments/ 不得残留孤儿文件"
        );
        assert!(
            !mirror_att_dir.exists()
                || std::fs::read_dir(&mirror_att_dir).unwrap().next().is_none(),
            "校验拒绝后镜像金库 attachments/ 不得残留孤儿文件"
        );

        let fork_omit_ws_err = dispatch_rpc(
            &backend,
            "fork_orchestrator_turn",
            serde_json::json!({
                "flow_id": flow_id,
                "transcript_item_id": human_rec.id,
                "new_title": "省略工作区 ID 测试"
            }),
        )
        .await
        .expect_err("未加载真实 claude-code 进程时应进入运行时/能力分支而非参数缺失报错");
        assert!(
            !fork_omit_ws_err.contains("missing field `workspace_id`"),
            "fork_orchestrator_turn 省略 workspace_id 时不得报缺参错误，实际: {fork_omit_ws_err}"
        );

        // 4. compact_orchestrator_session 与 set_orchestrator_auto_compaction 路由已注册（空 flow_id 触发边界校验而非未知 RPC）
        let compact_err = dispatch_rpc(
            &backend,
            "compact_orchestrator_session",
            serde_json::json!({ "flow_id": "  ", "instructions": "聚焦架构" }),
        )
        .await
        .expect_err("空 flow_id 应被边界拒绝");
        assert!(
            compact_err.contains("flow_id 不能为空"),
            "unexpected err: {compact_err}"
        );

        let auto_compact_err = dispatch_rpc(
            &backend,
            "set_orchestrator_auto_compaction",
            serde_json::json!({ "flow_id": "  ", "enabled": true }),
        )
        .await
        .expect_err("空 flow_id 应被边界拒绝");
        assert!(
            auto_compact_err.contains("flow_id 不能为空"),
            "unexpected err: {auto_compact_err}"
        );

        // 5. 远端 SSH/WSL stdio 线协议验证 get_flow_runtime_v3_state 与 get_session_turn_diffs 全链路透传
        let backend = Arc::new(backend);
        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let (client_read, mut client_write) = tokio::io::split(client_io);

        let srv_backend = Arc::clone(&backend);
        let srv_task = tokio::spawn(async move {
            serve_io(srv_backend, server_read, server_write)
                .await
                .unwrap();
        });

        let mut reader = BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert!(matches!(
            decode_wire_frame(&line).unwrap().unwrap(),
            WireMessage::Ready { .. }
        ));

        let req_state = encode_wire_frame(&WireMessage::Request {
            id: 201,
            method: "get_flow_runtime_v3_state".into(),
            params: serde_json::json!({ "flow_id": flow_id }),
        })
        .unwrap();
        client_write.write_all(&req_state).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Response {
                id: 201,
                ok: true,
                result: Some(val),
                ..
            } => {
                assert_eq!(val["active_runtime_id"], "claude-code");
                assert_eq!(val["context_usage"]["used_tokens"], 42_000);
            }
            other => panic!("预期远端 get_flow_runtime_v3_state 成功，实际: {other:?}"),
        }

        let req_diffs = encode_wire_frame(&WireMessage::Request {
            id: 202,
            method: "get_session_turn_diffs".into(),
            params: serde_json::json!({ "flow_id": flow_id }),
        })
        .unwrap();
        client_write.write_all(&req_diffs).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Response {
                id: 202,
                ok: true,
                result: Some(val),
                ..
            } => {
                assert_eq!(val.as_array().unwrap().len(), 1);
                assert_eq!(val[0]["files"][0]["path"], "src/lib.rs");
            }
            other => panic!("预期远端 get_session_turn_diffs 成功，实际: {other:?}"),
        }

        let shutdown_frame = encode_wire_frame(&WireMessage::Request {
            id: 203,
            method: "shutdown".into(),
            params: serde_json::json!({}),
        })
        .unwrap();
        client_write.write_all(&shutdown_frame).await.unwrap();
        client_write.flush().await.unwrap();
        srv_task.await.unwrap();
        backend.shutdown_shared().await;
    }
}
