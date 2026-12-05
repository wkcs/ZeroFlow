//! 将本地 IPC 网关命令桥接到完整 `WorkflowEngine` 的处理器。

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use zf_contracts::dsl::{parse_workflow_yaml, NodeSpec};
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{ApprovalKind, RunTokenClaims};
use zf_host::IpcCommandHandler;

use crate::approval::WaitOutcome;
use crate::engine::{HotWaitApprovalParams, RegisterArtifactParams, WorkflowEngine};

pub struct EngineIpcHandler {
    pub engine: WorkflowEngine,
}

#[async_trait]
impl IpcCommandHandler for EngineIpcHandler {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
        let flow_id = &claims.flow_id;
        match cmd {
            IpcCommand::ArtifactRegister {
                name,
                from_path,
                from_git,
                ..
            } => {
                let Some(node_key) = claims.node_key.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key".into(),
                    };
                };
                let registered_by = format!("{:?}", claims.role).to_lowercase();
                match self.engine.register_artifact(RegisterArtifactParams {
                    flow_id,
                    node_key,
                    step_key: claims.step_key.as_deref(),
                    artifact_name: &name,
                    from_path: from_path.map(PathBuf::from),
                    from_git,
                    registered_by: &registered_by,
                }) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REGISTER_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactVerify { target_node } => {
                let flow = match self.engine.store().get_flow(flow_id) {
                    Ok(f) => f,
                    Err(e) => {
                        return IpcResponse::Err {
                            code: "NOT_FOUND".into(),
                            message: e.to_string(),
                        }
                    }
                };
                let Ok(wf) = parse_workflow_yaml(&flow.workflow_yaml) else {
                    return IpcResponse::Err {
                        code: "INVALID_WORKFLOW".into(),
                        message: "解析 flow.yaml 失败".into(),
                    };
                };
                match self
                    .engine
                    .vault()
                    .verify_artifacts(flow_id, &wf, target_node.as_deref())
                {
                    Ok(verified) => IpcResponse::Ok {
                        data: serde_json::json!({ "verified": verified }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "VERIFY_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactRecall {
                target,
                level,
                section,
                offset,
                limit,
            } => match self.engine.vault().recall_artifact(
                flow_id,
                &target,
                level,
                section.as_deref(),
                offset,
                limit,
            ) {
                Ok(out) => IpcResponse::Ok {
                    data: serde_json::to_value(out).unwrap_or_default(),
                },
                Err(e) => IpcResponse::Err {
                    code: "RECALL_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactDiff {
                target,
                from_version,
                to_version,
            } => match self
                .engine
                .vault()
                .diff_artifact(flow_id, &target, from_version, to_version)
            {
                Ok(diff) => IpcResponse::Ok {
                    data: serde_json::json!({ "diff": diff }),
                },
                Err(e) => IpcResponse::Err {
                    code: "DIFF_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactList { node_key } => {
                match self.engine.store().list_artifact_versions(flow_id) {
                    Ok(list) => {
                        let filtered: Vec<_> = list
                            .into_iter()
                            .filter(|a| node_key.as_ref().is_none_or(|k| &a.node_key == k))
                            .collect();
                        IpcResponse::Ok {
                            data: serde_json::to_value(filtered).unwrap_or_default(),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::Ask {
                payload,
                hot_wait_ms,
                resume_session_id,
            } => {
                self.handle_wait_approval(
                    claims,
                    ApprovalKind::Question,
                    payload,
                    hot_wait_ms,
                    resume_session_id,
                )
                .await
            }
            IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms,
                resume_session_id,
            } => {
                self.handle_wait_approval(
                    claims,
                    ApprovalKind::Permission,
                    payload,
                    hot_wait_ms,
                    resume_session_id,
                )
                .await
            }
            IpcCommand::ReviewSubmit {
                artifact_key,
                patchset_version,
                title,
            } => {
                let node_key = claims.node_key.as_deref().unwrap_or("");
                match self.engine.approvals().create_artifact_review(
                    flow_id,
                    node_key,
                    claims.step_key.as_deref(),
                    &artifact_key,
                    patchset_version,
                    title.as_deref(),
                ) {
                    Ok(apr) => IpcResponse::Ok {
                        data: serde_json::to_value(apr).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REVIEW_SUBMIT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ApprovalStatus { approval_id } => {
                match self.engine.store().get_approval(&approval_id) {
                    Ok(apr) => IpcResponse::Ok {
                        data: serde_json::to_value(apr).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "NOT_FOUND".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::FlowStatus => match self.engine.store().get_flow(flow_id) {
                Ok(flow) => {
                    let nodes = self.engine.store().list_nodes(flow_id).unwrap_or_default();
                    let steps = self.engine.store().list_steps(flow_id).unwrap_or_default();
                    IpcResponse::Ok {
                        data: serde_json::json!({ "flow": flow, "nodes": nodes, "steps": steps }),
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::FlowNote { append } => {
                if let Err(e) = self
                    .engine
                    .store()
                    .append_orchestrator_note(flow_id, &append)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        self.engine
                            .vault()
                            .refresh_flow_docs(flow_id)
                            .map_err(|e| e.to_string())
                    })
                {
                    return IpcResponse::Err {
                        code: "NOTE_FAILED".into(),
                        message: e,
                    };
                }
                IpcResponse::Ok {
                    data: serde_json::json!({ "appended": true }),
                }
            }
            IpcCommand::FlowRework { target, reason } => {
                match self.engine.trigger_rework(flow_id, &target, &reason, 5) {
                    Ok(node) => IpcResponse::Ok {
                        data: serde_json::to_value(node).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REWORK_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::DispatchRun { target, .. } => {
                let res = if target.contains('.') {
                    self.engine
                        .dispatch_step(flow_id, &target)
                        .map(|s| serde_json::to_value(s).unwrap_or_default())
                } else {
                    self.engine
                        .dispatch_node(flow_id, &target)
                        .map(|n| serde_json::to_value(n).unwrap_or_default())
                };
                match res {
                    Ok(data) => IpcResponse::Ok { data },
                    Err(e) => IpcResponse::Err {
                        code: "DISPATCH_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::GraphPatch { patch_json } => {
                let Ok(node_spec) = serde_json::from_value::<NodeSpec>(patch_json) else {
                    return IpcResponse::Err {
                        code: "INVALID_PATCH".into(),
                        message: "补丁 JSON 不是合法的 NodeSpec".into(),
                    };
                };
                match self.engine.apply_graph_patch(flow_id, node_spec) {
                    Ok(()) => IpcResponse::Ok {
                        data: serde_json::json!({ "patched": true }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "PATCH_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            other => IpcResponse::Err {
                code: "UNSUPPORTED".into(),
                message: format!("暂未实现的引擎命令: {other:?}"),
            },
        }
    }
}

impl EngineIpcHandler {
    async fn handle_wait_approval(
        &self,
        claims: &RunTokenClaims,
        kind: ApprovalKind,
        payload: zf_contracts::model::ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
    ) -> IpcResponse {
        let node_key = claims.node_key.as_deref().unwrap_or("flow");
        let wait = Duration::from_millis(hot_wait_ms.unwrap_or(60_000));
        match self
            .engine
            .request_approval_with_hot_wait(HotWaitApprovalParams {
                flow_id: &claims.flow_id,
                node_key,
                step_key: claims.step_key.as_deref(),
                kind,
                payload,
                resume_session_id: resume_session_id.as_deref(),
                hot_wait: wait,
            })
            .await
        {
            Ok(WaitOutcome::Resolved {
                approval_id,
                verdict,
                threads,
            }) => IpcResponse::Approved {
                approval_id,
                verdict,
                threads,
            },
            Ok(WaitOutcome::Suspended { approval_id }) => IpcResponse::Suspended {
                approval_id,
                message: "等待人类审批超时热窗口，会话已挂起并保存恢复句柄".into(),
            },
            Err(e) => IpcResponse::Err {
                code: "APPROVAL_FAILED".into(),
                message: e.to_string(),
            },
        }
    }
}
