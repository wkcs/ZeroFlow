//! 将本地 IPC 网关命令桥接到完整 `WorkflowEngine` 的处理器（支持工作流初始化、节点上报、交付件核查与归档）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use zf_contracts::dsl::{find_node_spec, parse_workflow_yaml, NodeSpec};
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{ApprovalKind, ApprovalStatus, RunTokenClaims};
use zf_host::IpcCommandHandler;

use crate::approval::WaitOutcome;
use crate::engine::{RegisterArtifactParams, WorkflowEngine};

pub struct EngineIpcHandler {
    pub engine: WorkflowEngine,
}

#[async_trait]
impl IpcCommandHandler for EngineIpcHandler {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
        self.handle_with_notifier(claims, cmd, None).await
    }
}

impl EngineIpcHandler {
    pub async fn handle_with_notifier(
        &self,
        claims: &RunTokenClaims,
        cmd: IpcCommand,
        on_approval_created: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> IpcResponse {
        let flow_id = &claims.flow_id;
        match cmd {
            IpcCommand::FlowInit {
                request,
                inputs_json,
                summary,
            } => {
                let scope = claims.orchestrator_scope();
                match self.engine.init_flow_by_orchestrator(
                    flow_id,
                    scope,
                    &request,
                    inputs_json,
                    summary.as_deref(),
                ) {
                    Ok(out) => IpcResponse::Ok {
                        data: serde_json::to_value(out).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "FLOW_INIT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::FlowStatus {
                scope,
                include_events,
                events_limit,
            } => self.handle_flow_status(claims, scope.as_deref(), include_events, events_limit),
            IpcCommand::FlowUpdate {
                status,
                active_node_key,
                summary,
            } => {
                let actor = format!("{:?}", claims.role).to_lowercase();
                match self.engine.update_flow_state(
                    flow_id,
                    &status,
                    active_node_key.as_deref(),
                    summary.as_deref(),
                    &actor,
                ) {
                    Ok(flow) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "flow": flow,
                            "readme_path": self.engine.vault().flow_dir(flow_id).join("README.md").display().to_string(),
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "FLOW_UPDATE_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::FlowNote { append } => {
                let note_text = match claims.orchestrator_scope() {
                    Some(sc) => format!("[{sc}] {append}"),
                    None => append,
                };
                if let Err(e) = self
                    .engine
                    .store()
                    .append_orchestrator_note(flow_id, &note_text)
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
                    data: serde_json::json!({
                        "appended": true,
                        "readme_path": self.engine.vault().flow_dir(flow_id).join("README.md").display().to_string(),
                    }),
                }
            }
            IpcCommand::FlowRework {
                target,
                reason,
                max_reworks,
            } => match self
                .engine
                .trigger_rework(flow_id, &target, &reason, max_reworks.unwrap_or(5))
            {
                Ok(node) => IpcResponse::Ok {
                    data: serde_json::to_value(node).unwrap_or_default(),
                },
                Err(e) => IpcResponse::Err {
                    code: "REWORK_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::FlowEvents { node_key, limit } => {
                match self.engine.store().list_events(flow_id) {
                    Ok(events) => {
                        let filtered: Vec<_> = events
                            .into_iter()
                            .filter(|ev| {
                                node_key
                                    .as_ref()
                                    .is_none_or(|k| ev.node_key.as_deref() == Some(k.as_str()))
                            })
                            .collect();
                        let take_n = limit.unwrap_or(50);
                        let start = filtered.len().saturating_sub(take_n);
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "total": filtered.len(),
                                "events": &filtered[start..],
                            }),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "EVENTS_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::FlowArchive { summary, out_path } => {
                let actor = format!("{:?}", claims.role).to_lowercase();
                match self.engine.archive_and_package_flow(
                    flow_id,
                    summary.as_deref(),
                    out_path.map(PathBuf::from),
                    &actor,
                ) {
                    Ok(out) => IpcResponse::Ok {
                        data: serde_json::to_value(out).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "ARCHIVE_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactRegister {
                name,
                target_node,
                from_path,
                from_git,
                ..
            } => {
                let node_key_owned = target_node.or_else(|| claims.node_key.clone());
                let Some(node_key) = node_key_owned.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key 且未指定 --target-node".into(),
                    };
                };
                let registered_by = format!("{:?}", claims.role).to_lowercase();
                match self.engine.register_artifact(RegisterArtifactParams {
                    flow_id,
                    node_key,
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
            IpcCommand::ArtifactVerify {
                target_node,
                completeness_only,
            } => match self.engine.check_node_deliverables(
                flow_id,
                target_node.as_deref(),
                !completeness_only,
            ) {
                Ok(check) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "passed": check.passed,
                        "complete": check.complete,
                        "integrity_ok": check.integrity_ok,
                        "target_node": check.target_node,
                        "verified": check.registered,
                        "required": check.required,
                        "registered": check.registered,
                        "missing": check.missing,
                        "optional_registered": check.optional_registered,
                        "tampered_files": check.tampered_files,
                        "items": check.items,
                        "inherited_from_nodes": check.inherited_from_nodes,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "VERIFY_FAILED".into(),
                    message: e.to_string(),
                },
            },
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
            IpcCommand::ArtifactList {
                node_key,
                latest_only,
            } => match self.engine.store().list_artifact_versions(flow_id) {
                Ok(list) => {
                    let filtered: Vec<_> = list
                        .into_iter()
                        .filter(|a| node_key.as_ref().is_none_or(|k| &a.node_key == k))
                        .collect();
                    if latest_only {
                        let mut best: HashMap<String, _> = HashMap::new();
                        for a in filtered {
                            best.entry(a.artifact_key.clone())
                                .and_modify(|cur: &mut zf_store::ArtifactVersionRecord| {
                                    if a.version > cur.version {
                                        *cur = a.clone();
                                    }
                                })
                                .or_insert(a);
                        }
                        let mut out: Vec<_> = best.into_values().collect();
                        out.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
                        IpcResponse::Ok {
                            data: serde_json::to_value(out).unwrap_or_default(),
                        }
                    } else {
                        IpcResponse::Ok {
                            data: serde_json::to_value(filtered).unwrap_or_default(),
                        }
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactInspect { target, version } => {
                self.handle_artifact_inspect(flow_id, &target, version)
            }
            IpcCommand::NodeInfo { target } => self.handle_node_info(claims, target.as_deref()),
            IpcCommand::NodeReport {
                output,
                summary,
                artifacts,
                metadata,
            } => {
                let Some(node_key) = claims.node_key.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key，无法上报节点完成状态".into(),
                    };
                };
                if node_key == "_orchestrator" {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "顶层总编排 Agent 无需调用 node.report，请直接管理顶层节点并在结束时调用 `zf flow archive`".into(),
                    };
                }
                match self.engine.report_node_completion(
                    flow_id, node_key, &output, &summary, artifacts, metadata,
                ) {
                    Ok(out) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "reported": true,
                            "node_key": out.report.node_key,
                            "parent_orchestrator": out.report.parent_orchestrator,
                            "output": out.report.output,
                            "summary": out.report.summary,
                            "artifacts": out.report.artifacts,
                            "reported_at": out.report.reported_at,
                            "deliverable_check": out.deliverable_check,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "NODE_REPORT_FAILED".into(),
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
                    on_approval_created,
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
                    on_approval_created,
                )
                .await
            }
            IpcCommand::ReviewSubmit {
                artifact_key,
                patchset_version,
                title,
                hot_wait_ms: _,
                wait,
            } => {
                let node_key = claims.node_key.as_deref().unwrap_or("_orchestrator");
                // 评审/审批统一采用阻塞等待直至人类完成裁决，不再因热等待超时返回 Suspended
                let timeout: Option<Duration> = None;
                let notify_cb = |apr: &zf_store::ApprovalRecord| {
                    if let Some(cb) = on_approval_created {
                        cb(&apr.flow_id);
                    }
                };
                match self
                    .engine
                    .submit_review_blocking(
                        flow_id,
                        node_key,
                        &artifact_key,
                        patchset_version,
                        title.as_deref(),
                        wait,
                        timeout,
                        Some(&notify_cb),
                    )
                    .await
                {
                    Ok((_apr, Some(WaitOutcome::Resolved {
                        approval_id,
                        verdict,
                        threads,
                    }))) => IpcResponse::Approved {
                        approval_id,
                        verdict,
                        threads,
                    },
                    Ok((_apr, Some(WaitOutcome::Suspended { approval_id }))) => {
                        IpcResponse::Suspended {
                            approval_id,
                            message: "评审等待超时，已转为挂起状态".into(),
                        }
                    }
                    Ok((apr, None)) => IpcResponse::Ok {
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
            IpcCommand::ApprovalList { pending_only } => {
                match self.engine.store().list_approvals(flow_id) {
                    Ok(list) => {
                        let filtered: Vec<_> = list
                            .into_iter()
                            .filter(|a| !pending_only || a.status == ApprovalStatus::Pending)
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
            IpcCommand::DispatchRun { target, .. } => {
                match self.engine.dispatch_node(flow_id, &target) {
                    Ok(n) => IpcResponse::Ok {
                        data: serde_json::to_value(n).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "DISPATCH_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::DynamicSplit {
                target,
                items,
                edges,
            } => match self.engine.dynamic_split_node(flow_id, &target, items, edges) {
                Ok(created) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "target": target,
                        "nodes": created,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "DYNAMIC_SPLIT_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::AgentList {
                node_key,
                dispatched_by,
                status,
            } => match self.engine.store().list_agent_sessions(flow_id) {
                Ok(list) => {
                    let filtered: Vec<_> = list
                        .into_iter()
                        .filter(|s| node_key.as_ref().is_none_or(|k| &s.node_key == k))
                        .filter(|s| {
                            dispatched_by.as_ref().is_none_or(|d| {
                                s.dispatched_by_run_id.as_deref() == Some(d.as_str())
                                    || s.dispatched_by_node_key.as_deref() == Some(d.as_str())
                            })
                        })
                        .filter(|s| status.as_ref().is_none_or(|st| &s.status == st))
                        .collect();
                    let sessions_with_exit: Vec<serde_json::Value> = filtered
                        .into_iter()
                        .map(|s| {
                            let mut v = serde_json::to_value(&s).unwrap_or_default();
                            if let Some(obj) = v.as_object_mut() {
                                let (exit_status, exit_label) = classify_session_exit_status(&s.status);
                                obj.insert("exit_status".into(), serde_json::json!(exit_status));
                                obj.insert("exit_status_label".into(), serde_json::json!(exit_label));
                            }
                            v
                        })
                        .collect();
                    IpcResponse::Ok {
                        data: serde_json::json!({
                            "flow_id": flow_id,
                            "count": sessions_with_exit.len(),
                            "sessions": sessions_with_exit,
                        }),
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::AgentInspect { session } => {
                match self.engine.store().find_agent_session(flow_id, &session) {
                    Ok(Some(rec)) => {
                        let messages = self
                            .engine
                            .store()
                            .list_agent_messages(flow_id, Some(&rec.run_id))
                            .unwrap_or_default();
                        let (exit_status, exit_label) = classify_session_exit_status(&rec.status);
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "session": rec,
                                "exit_status": exit_status,
                                "exit_status_label": exit_label,
                                "messages": messages,
                            }),
                        }
                    }
                    Ok(None) => IpcResponse::Err {
                        code: "NOT_FOUND".into(),
                        message: format!("未在当前工作流 `{flow_id}` 中找到会话 `{session}`"),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::DynamicExpand {
                target,
                wait_for_approval,
            } => match self.engine.expand_dynamic_node(flow_id, &target) {
                Ok(mut container) => {
                    let mut review_outcome = serde_json::Value::Null;
                    if wait_for_approval && container.status == "waiting_plan_approval" {
                        if let Some(cb) = on_approval_created {
                            cb(flow_id);
                        }
                        if let Some(apr) = self
                            .engine
                            .store()
                            .list_approvals(flow_id)
                            .unwrap_or_default()
                            .into_iter()
                            .rev()
                            .find(|a| {
                                a.node_key == target
                                    && a.kind == ApprovalKind::PlanGate
                                    && a.status == ApprovalStatus::Pending
                            })
                        {
                            if let Ok(WaitOutcome::Resolved {
                                approval_id,
                                verdict,
                                threads,
                            }) = self
                                .engine
                                .approvals()
                                .wait_for_resolution(&apr.approval_id, None)
                                .await
                            {
                                review_outcome = serde_json::json!({
                                    "approval_id": approval_id,
                                    "verdict": verdict,
                                    "threads": threads,
                                });
                                if let Ok(updated) = self.engine.store().get_node(flow_id, &target) {
                                    container = updated;
                                }
                            }
                        }
                    }
                    let children: Vec<_> = self
                        .engine
                        .store()
                        .list_nodes(flow_id)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|n| n.parent_node_key.as_deref() == Some(target.as_str()))
                        .collect();
                    IpcResponse::Ok {
                        data: serde_json::json!({
                            "node": container,
                            "children": children,
                            "approval": review_outcome,
                        }),
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "DYNAMIC_EXPAND_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::NodeComplete {
                target,
                output,
                summary,
                wait_for_review,
            } => match self.engine.complete_node_with_output(
                flow_id,
                &target,
                Some(output.as_str()),
                summary.as_deref(),
            ) {
                Ok(mut node) => {
                    let mut review_outcome = serde_json::Value::Null;
                    if wait_for_review && node.status == "waiting_review" {
                        if let Some(cb) = on_approval_created {
                            cb(flow_id);
                        }
                        if let Some(apr) = self
                            .engine
                            .store()
                            .list_approvals(flow_id)
                            .unwrap_or_default()
                            .into_iter()
                            .rev()
                            .find(|a| {
                                a.node_key == target
                                    && a.kind == ApprovalKind::ArtifactReview
                                    && a.status == ApprovalStatus::Pending
                            })
                        {
                            if let Ok(WaitOutcome::Resolved {
                                approval_id,
                                verdict,
                                threads,
                            }) = self
                                .engine
                                .approvals()
                                .wait_for_resolution(&apr.approval_id, None)
                                .await
                            {
                                review_outcome = serde_json::json!({
                                    "approval_id": approval_id,
                                    "verdict": verdict,
                                    "threads": threads,
                                });
                                if let Ok(updated) = self.engine.store().get_node(flow_id, &target) {
                                    node = updated;
                                }
                            }
                        }
                    }
                    let all_nodes = self.engine.store().list_nodes(flow_id).unwrap_or_default();
                    let ready: Vec<String> = all_nodes
                        .iter()
                        .filter(|n| {
                            n.parent_node_key == node.parent_node_key
                                && (n.status == "ready" || n.status == "reworking")
                        })
                        .map(|n| n.node_key.clone())
                        .collect();
                    let routed_targets: Vec<String> = self
                        .engine
                        .store()
                        .list_edges(flow_id)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|e| {
                            e.scope_node_key == node.parent_node_key
                                && e.source_key == node.node_key
                                && e.source_output == output
                        })
                        .map(|e| e.target_key)
                        .collect();
                    let waiting_review = node.status == "waiting_review";
                    IpcResponse::Ok {
                        data: serde_json::json!({
                            "node": node,
                            "chosen_output": output,
                            "routed_targets": routed_targets,
                            "ready_nodes": ready,
                            "waiting_review": waiting_review,
                            "review": review_outcome,
                            "readme_path": self.engine.vault().flow_dir(flow_id).join("README.md").display().to_string(),
                        }),
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "COMPLETE_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::DispatchCancel { target } => {
                match self.engine.interrupt_node(flow_id, &target) {
                    Ok(node) => IpcResponse::Ok {
                        data: serde_json::to_value(node).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "CANCEL_FAILED".into(),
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

    fn handle_flow_status(
        &self,
        claims: &RunTokenClaims,
        scope_arg: Option<&str>,
        include_events: bool,
        events_limit: Option<usize>,
    ) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let flow = match self.engine.store().get_flow(flow_id) {
            Ok(f) => f,
            Err(e) => {
                return IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                }
            }
        };
        let wf = parse_workflow_yaml(&flow.workflow_yaml).ok();
        let all_nodes = self.engine.store().list_nodes(flow_id).unwrap_or_default();
        let all_edges = self.engine.store().list_edges(flow_id).unwrap_or_default();
        let all_artifacts = self
            .engine
            .store()
            .list_artifact_versions(flow_id)
            .unwrap_or_default();
        let all_approvals = self
            .engine
            .store()
            .list_approvals(flow_id)
            .unwrap_or_default();
        let reports = self
            .engine
            .store()
            .list_node_reports(flow_id)
            .unwrap_or_default();

        let effective_scope = scope_arg.or_else(|| claims.orchestrator_scope());
        let scoped_nodes: Vec<_> = match effective_scope {
            Some(sc) => all_nodes
                .iter()
                .filter(|n| n.node_key == sc || n.node_key.starts_with(&format!("{sc}/")))
                .cloned()
                .collect(),
            None => all_nodes.clone(),
        };
        let scoped_edges: Vec<_> = match effective_scope {
            Some(sc) => all_edges
                .iter()
                .filter(|e| {
                    e.scope_node_key.as_deref() == Some(sc)
                        || e.scope_node_key
                            .as_deref()
                            .is_some_and(|sk| sk.starts_with(&format!("{sc}/")))
                })
                .cloned()
                .collect(),
            None => all_edges.clone(),
        };
        let ready_nodes: Vec<String> = all_nodes
            .iter()
            .filter(|n| {
                n.parent_node_key.as_deref() == effective_scope
                    && (n.status == "ready" || n.status == "reworking")
            })
            .map(|n| n.node_key.clone())
            .collect();

        // 去重最新交付件摘要
        let mut latest_art_map: HashMap<String, zf_store::ArtifactVersionRecord> = HashMap::new();
        for a in all_artifacts {
            latest_art_map
                .entry(a.artifact_key.clone())
                .and_modify(|cur| {
                    if a.version > cur.version {
                        *cur = a.clone();
                    }
                })
                .or_insert(a);
        }
        let mut latest_artifacts: Vec<_> = latest_art_map.into_values().collect();
        latest_artifacts.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));

        let pending_approvals: Vec<_> = all_approvals
            .into_iter()
            .filter(|a| a.status == ApprovalStatus::Pending)
            .collect();

        let inputs: serde_json::Value =
            serde_json::from_str(&flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        let user_request = inputs
            .get("user_request")
            .or_else(|| inputs.get("requirement"))
            .or_else(|| inputs.get("bug_report"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);

        let current_node_detail = claims
            .node_key
            .as_deref()
            .filter(|k| !k.is_empty() && *k != "_orchestrator")
            .and_then(|k| {
                let rec = all_nodes.iter().find(|n| n.node_key == k)?;
                let check = wf.as_ref().and_then(|w| {
                    self.engine
                        .vault()
                        .check_deliverable_completeness(flow_id, w, Some(k), false)
                        .ok()
                });
                let declared_artifacts = wf
                    .as_ref()
                    .and_then(|w| find_node_spec(w, k))
                    .map(|ns| ns.artifacts.clone())
                    .unwrap_or_default();
                let last_report = reports.iter().find(|r| r.node_key == k).cloned();
                Some(serde_json::json!({
                    "node": rec,
                    "parent_orchestrator": rec.parent_node_key.as_deref().unwrap_or("_orchestrator"),
                    "declared_artifacts": declared_artifacts,
                    "deliverable_check": check,
                    "last_report": last_report,
                }))
            });

        let recent_events = if include_events {
            let evs = self.engine.store().list_events(flow_id).unwrap_or_default();
            let lim = events_limit.unwrap_or(20);
            let start = evs.len().saturating_sub(lim);
            Some(evs[start..].to_vec())
        } else {
            None
        };

        let flow_dir = self.engine.vault().flow_dir(flow_id);
        let agent_sessions: Vec<serde_json::Value> = self
            .engine
            .store()
            .list_agent_sessions(flow_id)
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                let mut v = serde_json::to_value(&s).unwrap_or_default();
                if let Some(obj) = v.as_object_mut() {
                    let (exit_status, exit_label) = classify_session_exit_status(&s.status);
                    obj.insert("exit_status".into(), serde_json::json!(exit_status));
                    obj.insert("exit_status_label".into(), serde_json::json!(exit_label));
                }
                v
            })
            .collect();
        IpcResponse::Ok {
            data: serde_json::json!({
                "flow": flow,
                "inputs": inputs,
                "user_request": user_request,
                "caller": {
                    "role": format!("{:?}", claims.role).to_lowercase(),
                    "node_key": claims.node_key,
                    "agent_run_id": claims.agent_run_id,
                    "parent_run_id": claims.parent_run_id,
                    "scope": claims.orchestrator_scope(),
                    "is_root_orchestrator": claims.is_root_orchestrator(),
                },
                "current_node": current_node_detail,
                "ready_nodes": ready_nodes,
                "nodes": scoped_nodes,
                "edges": scoped_edges,
                "artifacts": latest_artifacts,
                "pending_approvals": pending_approvals,
                "node_reports": reports,
                "dispatched_agents": agent_sessions,
                "recent_events": recent_events,
                "readme_path": flow_dir.join("README.md").display().to_string(),
                "resume_path": flow_dir.join("RESUME.md").display().to_string(),
            }),
        }
    }

    fn handle_node_info(&self, claims: &RunTokenClaims, target: Option<&str>) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let node_key = match target.or(claims.node_key.as_deref()) {
            Some(k) if !k.is_empty() && k != "_orchestrator" => k,
            _ => {
                return IpcResponse::Err {
                    code: "MISSING_TARGET".into(),
                    message: "请通过 `--target <node_key>` 指定要查询的节点".into(),
                }
            }
        };
        let flow = match self.engine.store().get_flow(flow_id) {
            Ok(f) => f,
            Err(e) => {
                return IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                }
            }
        };
        let node = match self.engine.store().get_node(flow_id, node_key) {
            Ok(n) => n,
            Err(e) => {
                return IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                }
            }
        };
        let wf = parse_workflow_yaml(&flow.workflow_yaml).ok();
        let nspec = wf.as_ref().and_then(|w| find_node_spec(w, node_key));
        let declared_artifacts = nspec.map(|s| s.artifacts.clone()).unwrap_or_default();
        let deliverable_check = wf.as_ref().and_then(|w| {
            self.engine
                .vault()
                .check_deliverable_completeness(flow_id, w, Some(node_key), false)
                .ok()
        });
        let outgoing_edges: Vec<_> = self
            .engine
            .store()
            .list_edges(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.source_key == node_key)
            .collect();
        let last_report = self
            .engine
            .store()
            .get_node_report(flow_id, node_key)
            .ok()
            .flatten();
        let child_nodes: Vec<_> = self
            .engine
            .store()
            .list_nodes(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n.parent_node_key.as_deref() == Some(node_key))
            .collect();

        IpcResponse::Ok {
            data: serde_json::json!({
                "node": node,
                "parent_orchestrator": node.parent_node_key.as_deref().unwrap_or("_orchestrator"),
                "prompt_brief": nspec.and_then(|s| s.prompt_brief.clone()),
                "plan_source": nspec.and_then(|s| s.plan_source.clone()),
                "declared_artifacts": declared_artifacts,
                "deliverable_check": deliverable_check,
                "outgoing_edges": outgoing_edges,
                "child_nodes": child_nodes,
                "last_report": last_report,
            }),
        }
    }

    fn handle_artifact_inspect(
        &self,
        flow_id: &str,
        target: &str,
        version: Option<u32>,
    ) -> IpcResponse {
        let versions: Vec<_> = match self.engine.store().list_artifact_versions(flow_id) {
            Ok(list) => list
                .into_iter()
                .filter(|a| a.artifact_key == target)
                .collect(),
            Err(e) => {
                return IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                }
            }
        };
        if versions.is_empty() {
            return IpcResponse::Err {
                code: "NOT_FOUND".into(),
                message: format!("未找到交付件 `{target}`"),
            };
        }
        let selected = match version {
            Some(v) => versions.iter().find(|a| a.version == v).cloned(),
            None => versions.last().cloned(),
        };
        let Some(selected) = selected else {
            return IpcResponse::Err {
                code: "NOT_FOUND".into(),
                message: format!("交付件 `{target}` 不存在指定版本"),
            };
        };
        let threads = self
            .engine
            .store()
            .list_review_threads(flow_id, Some(target))
            .unwrap_or_default();
        IpcResponse::Ok {
            data: serde_json::json!({
                "artifact": selected,
                "versions_count": versions.len(),
                "versions": versions,
                "review_threads": threads,
            }),
        }
    }

    async fn handle_wait_approval(
        &self,
        claims: &RunTokenClaims,
        kind: ApprovalKind,
        payload: zf_contracts::model::ApprovalPayload,
        _hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
        on_approval_created: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> IpcResponse {
        let node_key = claims.node_key.as_deref().unwrap_or("_orchestrator");
        // 审批与提问统一阻塞等待直至人类提交裁决，避免超时返回 Suspended 误导 Agent 走 error 出口
        let timeout: Option<Duration> = None;
        let notify_cb = |apr: &zf_store::ApprovalRecord| {
            if let Some(cb) = on_approval_created {
                cb(&apr.flow_id);
            }
        };
        match self
            .engine
            .request_approval_blocking(
                &claims.flow_id,
                node_key,
                kind,
                payload,
                resume_session_id.as_deref(),
                timeout,
                Some(&notify_cb),
            )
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

fn classify_session_exit_status(status: &str) -> (&'static str, &'static str) {
    match status {
        "completed" => ("completed", "正常结束"),
        "interrupted" => ("interrupted", "人工暂停"),
        "cancelled" => ("cancelled", "已中止"),
        "failed" => ("failed", "错误中止"),
        "waiting_approval" => ("waiting_approval", "等待审批"),
        "running" | "dispatched" => ("running", "运行中"),
        "idle" => ("idle", "空闲"),
        _ => ("unknown", "未知"),
    }
}
