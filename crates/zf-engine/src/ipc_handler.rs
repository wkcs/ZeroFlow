//! 将本地 IPC 网关命令桥接到完整 `WorkflowEngine` 的处理器（支持工作流初始化、节点上报、交付件核查与归档）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use zf_contracts::dsl::{find_node_spec, parse_workflow_yaml, NodeSpec};
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{ApprovalKind, ApprovalPayload, ApprovalStatus, RunTokenClaims};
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
                content,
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
                match self.engine.register_artifact_with_content(
                    RegisterArtifactParams {
                        flow_id,
                        node_key,
                        artifact_name: &name,
                        from_path: from_path.map(PathBuf::from),
                        from_git,
                        registered_by: &registered_by,
                    },
                    content,
                ) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REGISTER_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactRead {
                mode,
                target,
                node_key,
                section,
                offset,
                limit,
                from_version,
                to_version,
                latest_only,
            } => self.handle_artifact_read(
                flow_id,
                &mode,
                target.as_deref(),
                node_key.as_deref(),
                section.as_deref(),
                offset,
                limit,
                from_version,
                to_version,
                latest_only,
            ),
            IpcCommand::Context { target } => self.handle_context(claims, target.as_deref()),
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
                        "review_ok": check.review_ok,
                        "children_ok": check.children_ok,
                        "target_node": check.target_node,
                        "verified": check.registered,
                        "required": check.required,
                        "registered": check.registered,
                        "missing": check.missing,
                        "optional_registered": check.optional_registered,
                        "tampered_files": check.tampered_files,
                        "missing_reviews": check.missing_reviews,
                        "stale_reviews": check.stale_reviews,
                        "incomplete_children": check.incomplete_children,
                        "items": check.items,
                        "review_checks": check.review_checks,
                        "child_node_checks": check.child_node_checks,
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
                            "finished": true,
                            "node_key": out.report.node_key,
                            "parent_orchestrator": out.report.parent_orchestrator,
                            "output": out.report.output,
                            "summary": out.report.summary,
                            "artifacts": out.report.artifacts,
                            "reported_at": out.report.reported_at,
                            "deliverable_check": out.deliverable_check,
                            "completion_md_path": out.completion.as_ref().map(|c| &c.completion_md_path),
                            "completion_json_path": out.completion.as_ref().map(|c| &c.completion_json_path),
                            "completion": out.completion,
                        }),
                    },
                    Err(crate::EngineError::CheckFailed { message, .. }) => IpcResponse::Err {
                        code: "CHECK_FAILED".into(),
                        message,
                    },
                    Err(crate::EngineError::Vault(zf_vault::VaultError::TamperDetected {
                        ..
                    })) => IpcResponse::Err {
                        code: "TAMPER_DETECTED".into(),
                        message: "检测到 .zeroflow 受管文件完整性异常，请核查".into(),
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
            IpcCommand::ReviewStatus {
                artifact,
                target_node,
            } => self.handle_review_status(claims, artifact.as_deref(), target_node.as_deref()),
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
                items,
                edges,
            } => {
                let expand_res = if let Some(split_items) = items.filter(|v| !v.is_empty()) {
                    self.engine
                        .dynamic_split_node(
                            flow_id,
                            &target,
                            split_items,
                            edges.unwrap_or_default(),
                        )
                        .and_then(|_| {
                            self.engine
                                .store()
                                .get_node(flow_id, &target)
                                .map_err(crate::EngineError::from)
                        })
                } else {
                    self.engine.expand_dynamic_node(flow_id, &target)
                };
                match expand_res {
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
                }
            }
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
                Err(crate::EngineError::CheckFailed { message, .. }) => IpcResponse::Err {
                    code: "CHECK_FAILED".into(),
                    message,
                },
                Err(crate::EngineError::Vault(zf_vault::VaultError::TamperDetected {
                    path,
                    expected,
                    actual,
                })) => IpcResponse::Err {
                    code: "TAMPER_DETECTED".into(),
                    message: format!(
                        "安全告警: `.zeroflow` 受管文件 `{path}` 遭到旁路篡改（预期 {expected}，实际 {actual}）"
                    ),
                },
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
                // v4.0 事务型热改图：优先识别 GraphPatchTx（AI 提议必须进入人工审批门禁；人类可直接应用）
                if let Ok(tx) = serde_json::from_value::<zf_contracts::model::GraphPatchTx>(
                    patch_json.clone(),
                ) {
                    if matches!(claims.role, zf_contracts::model::RunRole::Human) {
                        return match self.engine.apply_graph_patch_tx(flow_id, tx, "human") {
                            Ok(outcome) => IpcResponse::Ok {
                                data: serde_json::to_value(outcome).unwrap_or_default(),
                            },
                            Err(e) => IpcResponse::Err {
                                code: "PATCH_FAILED".into(),
                                message: e.to_string(),
                            },
                        };
                    }
                    let reason = if tx.reason.trim().is_empty() {
                        "编排 Agent 请求动态调整工作流图".to_string()
                    } else {
                        tx.reason.clone()
                    };
                    let target_node = tx
                        .scope_node_key
                        .clone()
                        .unwrap_or_else(|| "_orchestrator".to_string());
                    return match self.engine.propose_graph_patch(
                        flow_id,
                        &target_node,
                        "orchestrator",
                        &reason,
                        tx,
                    ) {
                        Ok(apr) => IpcResponse::Suspended {
                            approval_id: apr.approval_id,
                            message: "AI 运行期改图补丁已提交审批中心，待人类批准后事务应用".into(),
                        },
                        Err(e) => IpcResponse::Err {
                            code: "PATCH_VALIDATION_FAILED".into(),
                            message: e.to_string(),
                        },
                    };
                }

                // 兼容旧版单节点 NodeSpec 补丁
                let Ok(node_spec) = serde_json::from_value::<NodeSpec>(patch_json) else {
                    return IpcResponse::Err {
                        code: "INVALID_PATCH".into(),
                        message: "补丁 JSON 既不是合法的 GraphPatchTx，也不是合法的 NodeSpec".into(),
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
            IpcCommand::HookPreTool {
                tool_name,
                arguments_json,
                ..
            } => self.handle_hook_pre_tool(claims, &tool_name, &arguments_json),
            IpcCommand::HookSessionStart { source } => {
                self.handle_hook_session_start(claims, source.as_deref())
            }
            IpcCommand::HookPreCompact {
                trigger,
                custom_instructions,
            } => self.handle_hook_pre_compact(
                claims,
                trigger.as_deref(),
                custom_instructions.as_deref(),
            ),
            IpcCommand::HookStop { stop_hook_active } => {
                self.handle_hook_stop(claims, stop_hook_active)
            }
            IpcCommand::HookPostTool {
                tool_name,
                is_error,
                output_preview,
                ..
            } => self.handle_hook_post_tool(claims, &tool_name, is_error, &output_preview),
            IpcCommand::FlowResume { node_key } => {
                let target = node_key.as_deref().or(claims.node_key.as_deref());
                match self.engine.build_resume_bundle(flow_id, target) {
                    Ok(bundle) => IpcResponse::Ok { data: bundle },
                    Err(e) => IpcResponse::Err {
                        code: "RESUME_BUNDLE_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::LedgerAdd {
                kind,
                summary,
                detail,
                evidence_ref,
                node_key,
            } => {
                let actor = claims
                    .node_key
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", claims.role).to_lowercase());
                let eff_node = node_key.as_deref().or(claims.node_key.as_deref());
                let parsed_kind = zf_contracts::model::LedgerEntryKind::parse_lossy(&kind);
                match self.engine.add_ledger_entry(
                    flow_id,
                    eff_node,
                    parsed_kind,
                    &actor,
                    &summary,
                    detail.as_deref(),
                    evidence_ref.as_deref(),
                ) {
                    Ok(entry) => IpcResponse::Ok {
                        data: serde_json::to_value(entry).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "LEDGER_ADD_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::LedgerList {
                kind,
                node_key,
                limit,
            } => {
                let parsed_kind = kind
                    .as_deref()
                    .map(zf_contracts::model::LedgerEntryKind::parse_lossy);
                match self.engine.store().list_ledger_entries(
                    flow_id,
                    parsed_kind,
                    node_key.as_deref(),
                    limit,
                ) {
                    Ok(entries) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "flow_id": flow_id,
                            "count": entries.len(),
                            "entries": entries,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::CheckpointCreate {
                trigger,
                summary,
                next_steps,
                node_key,
            } => {
                let eff_node = node_key.as_deref().or(claims.node_key.as_deref());
                match self.engine.create_context_checkpoint(
                    flow_id,
                    eff_node,
                    &trigger,
                    summary.as_deref(),
                    next_steps.as_deref(),
                ) {
                    Ok(cp) => IpcResponse::Ok {
                        data: serde_json::to_value(cp).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "CHECKPOINT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::CheckpointList { limit, latest_only } => {
                let eff_limit = if latest_only { Some(1) } else { limit };
                match self
                    .engine
                    .store()
                    .list_context_checkpoints(flow_id, eff_limit)
                {
                    Ok(cps) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "flow_id": flow_id,
                            "count": cps.len(),
                            "checkpoints": cps,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::JournalSummary { node_key } => {
                match self
                    .engine
                    .build_journal_summary(flow_id, node_key.as_deref())
                {
                    Ok(data) => IpcResponse::Ok { data },
                    Err(e) => IpcResponse::Err {
                        code: "JOURNAL_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::JournalSpans {
                node_key,
                kind,
                errors_only,
                limit,
                offset,
            } => match self.engine.store().list_dev_trace_spans(
                flow_id,
                node_key.as_deref(),
                kind.as_deref(),
                errors_only,
                offset.unwrap_or(0),
                limit.unwrap_or(100),
            ) {
                Ok(spans) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "flow_id": flow_id,
                        "count": spans.len(),
                        "spans": spans,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::JournalExport { out_path } => {
                match self
                    .engine
                    .export_development_journal(flow_id, out_path.as_deref().map(std::path::Path::new))
                {
                    Ok(data) => IpcResponse::Ok { data },
                    Err(e) => IpcResponse::Err {
                        code: "JOURNAL_EXPORT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::RsiAnalyze { include_spans } => {
                match self.engine.run_rsi_analysis(flow_id, include_spans) {
                    Ok(data) => IpcResponse::Ok { data },
                    Err(e) => IpcResponse::Err {
                        code: "RSI_ANALYZE_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::RsiPropose {
                dimension,
                patch_target,
                target_ref,
                root_cause,
                title,
                diagnosis,
                proposed_patch,
                expected_gain,
                regression_risk,
                evidence_citations,
                parent_proposal_id,
            } => match self.engine.propose_rsi(crate::RsiProposeParams {
                flow_id: flow_id.to_string(),
                dimension,
                patch_target,
                target_ref,
                root_cause,
                title,
                diagnosis,
                proposed_patch,
                expected_gain,
                regression_risk,
                evidence_citations,
                parent_proposal_id,
            }) {
                Ok(rec) => IpcResponse::Ok {
                    data: serde_json::to_value(rec).unwrap_or_default(),
                },
                Err(e) => IpcResponse::Err {
                    code: "RSI_PROPOSE_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::RsiList {
                status,
                patch_target,
                limit,
            } => match self.engine.store().list_rsi_proposals(
                Some(flow_id),
                status.as_deref(),
                patch_target.as_deref(),
                limit.unwrap_or(50),
            ) {
                Ok(items) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "flow_id": flow_id,
                        "count": items.len(),
                        "proposals": items,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::RsiInspect { proposal_id } => {
                match self.engine.store().get_rsi_proposal(&proposal_id) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "NOT_FOUND".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::RsiVerify { proposal_id } => {
                match self.engine.verify_rsi_proposal(&proposal_id) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "RSI_VERIFY_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::RsiTransition {
                proposal_id,
                action,
                reason,
            } => {
                let actor = format!("{:?}", claims.role).to_lowercase();
                match self.engine.transition_rsi_proposal(
                    &proposal_id,
                    &action,
                    reason.as_deref(),
                    &actor,
                ) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "RSI_TRANSITION_FAILED".into(),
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

    fn resolve_caller_allow_shell(&self, claims: &RunTokenClaims) -> bool {
        if matches!(claims.role, zf_contracts::model::RunRole::Human) {
            return true;
        }
        let store = self.engine.store();
        let flow = store.get_flow(&claims.flow_id).ok();
        let wf = flow
            .as_ref()
            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok());

        // 优先查询本次会话记录的 Agent ID，其次从节点定义推断
        let sess_agent_id = claims
            .agent_run_id
            .as_deref()
            .and_then(|rid| store.get_agent_session(rid).ok())
            .and_then(|s| s.agent_id)
            .or_else(|| {
                claims
                    .node_key
                    .as_deref()
                    .and_then(|nk| store.get_node(&claims.flow_id, nk).ok())
                    .and_then(|n| n.agent_id)
            })
            .or_else(|| {
                wf.as_ref().and_then(|w| {
                    if claims.role == zf_contracts::model::RunRole::Orchestrator {
                        Some(w.orchestrator.agent.clone())
                    } else {
                        claims
                            .node_key
                            .as_deref()
                            .and_then(|nk| find_node_spec(w, nk))
                            .and_then(|ns| ns.agent.clone())
                    }
                })
            });

        if let Some(ref aid) = sess_agent_id {
            let norm = zf_contracts::agent::normalize_agent_id(aid);
            // 先查数据库用户/插件覆写配置
            if let Ok(Some(rec)) = store.get_agent(&norm) {
                return rec.tools_policy.allow_shell;
            }
            if let Ok(Some(rec)) = store.get_agent(aid) {
                return rec.tools_policy.allow_shell;
            }
            // 内置核心编排与工坊助手默认为受限 zf-only 模式（allow_shell = false）
            if matches!(norm.as_str(), "orchestrator" | "sub-orchestrator" | "studio-copilot") {
                return false;
            }
        } else if claims.role == zf_contracts::model::RunRole::Orchestrator {
            return false;
        }
        true
    }

    fn handle_hook_pre_tool(
        &self,
        claims: &RunTokenClaims,
        tool_name: &str,
        arguments_json: &str,
    ) -> IpcResponse {
        let floor = self
            .engine
            .store()
            .get_flow(&claims.flow_id)
            .ok()
            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok())
            .map(|wf| wf.security_floor)
            .unwrap_or_default();
        let allow_shell = self.resolve_caller_allow_shell(claims);
        let opts = zf_contracts::hook_rules::PreToolRuleOptions {
            workspace_root: Some(self.engine.workspace_root().to_path_buf()),
            disallow_native_ask: floor.disallow_native_ask,
            disallow_native_subagent: floor.disallow_native_subagent,
            readonly_zeroflow: floor.readonly_zeroflow,
            allow_shell,
            zf_bin: std::env::var("ZF_BIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            protect_secrets: floor.protect_secrets,
            forbidden_write_paths: floor.forbidden_write_paths,
        };
        let mut verdict =
            zf_contracts::hook_rules::evaluate_pre_tool(tool_name, arguments_json, &opts);
        // 节点运行于独立隔离 Worktree 时，以 Worktree 根补充评估 forbidden_write_paths，
        // 拦截 `<worktree_dir>/<forbidden_prefix>/...` 绝对路径写入；其余开关保持关闭，
        // 避免当 worktree 位于 `.zeroflow/worktrees/...` 祖先路径下时误触发 readonly_zeroflow。
        if matches!(verdict, zf_contracts::hook_rules::PreToolVerdict::Allow)
            && !opts.forbidden_write_paths.is_empty()
        {
            if let Some(wt_dir) = claims
                .node_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "_orchestrator")
                .and_then(|nk| self.engine.get_node_worktree_dir(&claims.flow_id, nk))
                .filter(|wt| wt.as_path() != self.engine.workspace_root().as_path())
            {
                let wt_opts = zf_contracts::hook_rules::PreToolRuleOptions {
                    workspace_root: Some(wt_dir),
                    disallow_native_ask: false,
                    disallow_native_subagent: false,
                    readonly_zeroflow: false,
                    allow_shell: true,
                    zf_bin: opts.zf_bin.clone(),
                    protect_secrets: false,
                    forbidden_write_paths: opts.forbidden_write_paths.clone(),
                };
                verdict =
                    zf_contracts::hook_rules::evaluate_pre_tool(tool_name, arguments_json, &wt_opts);
            }
        }
        match verdict {
            zf_contracts::hook_rules::PreToolVerdict::Allow => IpcResponse::Ok {
                data: serde_json::json!({ "decision": "allow" }),
            },
            zf_contracts::hook_rules::PreToolVerdict::Deny(reason) => {
                let now = chrono::Utc::now().to_rfc3339();
                let _ = self.engine.record_dev_trace_span(&zf_contracts::model::DevTraceSpan {
                    span_id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                    flow_id: claims.flow_id.clone(),
                    node_key: claims.node_key.clone(),
                    agent_run_id: claims.agent_run_id.clone(),
                    attempt: 1,
                    span_kind: "hook_decision".into(),
                    name: format!("pre_tool:{tool_name}"),
                    status: "blocked".into(),
                    runtime_id: None,
                    model_id: None,
                    prompt_hash: None,
                    skills: Vec::new(),
                    duration_ms: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    estimated_cost_usd: 0.0,
                    input_summary: Some(arguments_json.chars().take(300).collect()),
                    output_summary: Some(reason.chars().take(500).collect()),
                    error_message: Some(reason.chars().take(500).collect()),
                    evidence_json: serde_json::json!({ "tool_name": tool_name, "event": "pre_tool" }),
                    started_at: now.clone(),
                    ended_at: now,
                });
                IpcResponse::Ok {
                    data: serde_json::json!({
                        "decision": "deny",
                        "reason": reason,
                    }),
                }
            }
        }
    }

    fn handle_hook_pre_compact(
        &self,
        claims: &RunTokenClaims,
        trigger: Option<&str>,
        custom_instructions: Option<&str>,
    ) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let node_key = claims.node_key.as_deref();
        let trig = trigger.unwrap_or("auto");
        let summary = match custom_instructions.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ci) => format!("上下文压缩前自动检查点（trigger={trig}）：{}", ci.chars().take(180).collect::<String>()),
            None => format!("上下文压缩前自动检查点（trigger={trig}）"),
        };

        let mut cp_id_opt = None;
        if let Ok(cp) = self
            .engine
            .create_context_checkpoint(flow_id, node_key, "pre_compact", Some(&summary), None)
        {
            cp_id_opt = Some(cp.checkpoint_id);
        }

        let now = chrono::Utc::now().to_rfc3339();
        let _ = self.engine.record_dev_trace_span(&zf_contracts::model::DevTraceSpan {
            span_id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            agent_run_id: claims.agent_run_id.clone(),
            attempt: 1,
            span_kind: "checkpoint".into(),
            name: "pre_compact".into(),
            status: "ok".into(),
            runtime_id: None,
            model_id: None,
            prompt_hash: None,
            skills: vec![],
            duration_ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            estimated_cost_usd: 0.0,
            input_summary: Some(format!("trigger={trig}")),
            output_summary: cp_id_opt.clone(),
            error_message: None,
            evidence_json: serde_json::json!({
                "event": "pre_compact",
                "trigger": trig,
                "checkpoint_id": cp_id_opt,
            }),
            started_at: now.clone(),
            ended_at: now,
        });

        let mut lines = vec![format!(
            "[ZeroFlow PreCompact 锚点保留提示] flow=`{flow_id}` node=`{}` trigger=`{trig}`",
            node_key.unwrap_or("_orchestrator")
        )];
        if let Some(cp_id) = &cp_id_opt {
            lines.push(format!("已自动保存压缩前无损检查点: `{cp_id}`（压缩后务必保留该 ID 并执行 `zf resume`）"));
        }
        if let Ok(bundle) = self.engine.build_resume_bundle(flow_id, node_key) {
            if let Some(done) = bundle["completed_nodes_do_not_rerun"].as_array() {
                if !done.is_empty() {
                    let list: Vec<&str> = done.iter().filter_map(|v| v.as_str()).collect();
                    lines.push(format!("必须保留的已完成禁重跑节点: {}", list.join(", ")));
                }
            }
            if let Some(rulings) = bundle["recent_rulings"].as_array() {
                for r in rulings.iter().take(5) {
                    if let Some(sum) = r["summary"].as_str() {
                        lines.push(format!("必须保留的裁决: {sum}"));
                    }
                }
            }
        }
        if let Some(nk) = node_key {
            if let Ok(check) = self.engine.check_node_deliverables(flow_id, Some(nk), false) {
                if !check.missing.is_empty() {
                    lines.push(format!("未登记必填交付件: {}", check.missing.join(", ")));
                }
            }
        }
        lines.push("压缩摘要请完整保留当前节点目标、分支状态、已登记产物 Key、未关闭评审问题、检查点 ID 与下一步命令。".into());
        let additional_context: String = lines.join("\n").chars().take(2400).collect();

        IpcResponse::Ok {
            data: serde_json::json!({
                "checkpoint_id": cp_id_opt,
                "additional_context": additional_context,
            }),
        }
    }

    fn handle_hook_session_start(
        &self,
        claims: &RunTokenClaims,
        source: Option<&str>,
    ) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let bound_node_key = claims
            .node_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "_orchestrator");
        let node_key = bound_node_key.unwrap_or("_orchestrator");
        let src_label = source.unwrap_or("startup");
        let is_recovery = matches!(src_label, "compact" | "clear" | "resume");
        let char_budget = if is_recovery { 6000 } else { 3200 };

        let flow_opt = self.engine.store().get_flow(flow_id).ok();
        let wf_opt = flow_opt
            .as_ref()
            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok());

        let mut lines = Vec::new();
        lines.push("<EXTREMELY_IMPORTANT>".to_string());
        if is_recovery {
            lines.push(format!(
                "[ZeroFlow SessionStart/{src_label} · 强恢复重注入] flow=`{flow_id}` node=`{node_key}`"
            ));
            lines.push(
                "你刚经历上下文压缩 / 清空 / 跨会话恢复。**压缩摘要不是真相源——相信 ZeroFlow 状态机、账本（LEDGER.md）、检查点与 `git log` 胜过你自己的记忆！**"
                    .into(),
            );
        } else {
            lines.push(format!(
                "[ZeroFlow SessionStart/{src_label}] flow=`{flow_id}` node=`{node_key}`"
            ));
        }

        // 1. 角色元技能核心铁律强重注入
        match claims.role {
            zf_contracts::model::RunRole::Orchestrator => {
                let scope_desc = claims
                    .orchestrator_scope()
                    .map(|s| format!("子工作流编排 (scope=`{s}`)"))
                    .unwrap_or_else(|| "顶层总编排 (root)".to_string());
                lines.push(format!("\n## 角色铁律（{scope_desc}）"));
                lines.push("1. 启动/恢复第一步执行 `zf resume` 与 `zf flow status`；严禁重跑已完成节点。".into());
                lines.push("2. 瘦编排异步派发：`zf dispatch run --target <node> --brief \"<目标+产物Key+验收标准>\"`（禁贴长文历史）。".into());
                lines.push("3. **先核 `exit_status`**：子节点返回 `failed` / `interrupted` / `stalled` / `incomplete_exit` 时**绝对禁止调用 `zf node accept`**！".into());
                lines.push("4. **Rulings, not stalls**：遇冲突/歧义先依 spec 自主裁决并 `zf ledger add --kind ruling` 记账推进；仅在不可逆破坏、安全敏感、跨工作树副作用或计划彻底失效时向人类 `zf_ask` 拍板。".into());
                lines.push("5. 子编排 `<scope>/end` 收敛后严禁调用 `zf flow archive`，必须执行 `zf node finish` 向上级汇报；顶层 `end` 完成后执行 `zf flow archive`。".into());
                if let Ok(nodes) = self.engine.store().list_nodes(flow_id) {
                    let ready: Vec<String> = nodes
                        .iter()
                        .filter(|n| {
                            (n.status == "ready" || n.status == "reworking")
                                && n.parent_node_key.as_deref() == claims.orchestrator_scope()
                        })
                        .map(|n| n.node_key.clone())
                        .collect();
                    if !ready.is_empty() {
                        lines.push(format!("待派发 ready_nodes: {}", ready.join(", ")));
                    }
                }
            }
            _ => {
                lines.push("\n## 角色铁律（Executor）".into());
                lines.push("1. 启动/恢复先运行 `zf context`（恢复模式先运行 `zf resume`）；按需用 `zf artifact read --mode summary|section` 渐进读取上游产物。".into());
                lines.push("2. **只读金库与密钥护栏**：严禁直写 `.zeroflow/`（统一走 `zf artifact register`）；严禁读取 `.env` / 私钥 / 证书 / `credentials.json`（仅允许查 `.env.example`）。".into());
                lines.push("3. **人工交互硬收口**：严禁纯文本提问或调用原生 `AskUserQuestion`，统一走 `zf_ask` / `zf_review_request` / `zf_permission_request`（或同源 CLI）；**收到 `suspended_waiting_human`（退出码 `5`）立即正常结束本回合等待唤醒，严禁走 `error`！**".into());
                lines.push("4. **证据先行**：宣称通过/完成前必须亲自运行新鲜验证命令并读全输出；重要裁决与延后次要项用 `zf ledger add` 记账。".into());
                lines.push("5. **主动审核与完成收口**：需人工审核的交付件须由你主动发起 `zf_review_request` 获得匹配最新版本的 `approved` 审核件；完成后务必执行 `zf node finish --output <exit> --summary \"<总结>\"` 收口（退出码 `3` 当场按缺失清单补齐）。".into());
            }
        }

        // 2. 工作流声明式会话提醒（由 workflow.zf.yaml 的 session_reminders 通用驱动）
        if let Some(wf) = wf_opt.as_ref() {
            let current_role = match claims.role {
                zf_contracts::model::RunRole::Orchestrator => "orchestrator",
                _ => "executor",
            };
            for rem in &wf.session_reminders {
                if rem.when == zf_contracts::dsl::ReminderTrigger::RecoveryOnly && !is_recovery {
                    continue;
                }
                if !rem.roles.is_empty()
                    && !rem
                        .roles
                        .iter()
                        .any(|r| r.trim().eq_ignore_ascii_case(current_role))
                {
                    continue;
                }
                if !rem.nodes.is_empty() {
                    // 未绑定具体执行节点（None / 空串 / _orchestrator 哨兵）时不匹配节点限定提醒
                    let Some(actual_node_key) = bound_node_key else {
                        continue;
                    };
                    let node_tail = actual_node_key.rsplit('/').next().unwrap_or(actual_node_key);
                    if !rem.nodes.iter().any(|n| {
                        let clean = n.trim();
                        !clean.is_empty() && (clean == actual_node_key || clean == node_tail)
                    }) {
                        continue;
                    }
                }
                let heading = rem
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("工作流纪律提醒");
                lines.push(format!("\n## {heading}"));
                lines.push(rem.content.trim().to_string());
            }
        }

        // 3. 当前节点契约锚点（Goal / 验收 / 交付件 / 审核 / 评审批注 / 合法出口）
        if let (Some(wf), true) = (wf_opt.as_ref(), node_key != "_orchestrator") {
            if let Some(nspec) = find_node_spec(wf, node_key) {
                lines.push(format!("\n## 当前节点契约锚点（`{node_key}`）"));
                if let Some(g) = nspec.goal.as_deref().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("- 目标：{g}"));
                }
                if !nspec.acceptance_criteria.is_empty() {
                    lines.push(format!(
                        "- 验收标准：{}",
                        nspec
                            .acceptance_criteria
                            .iter()
                            .take(4)
                            .map(|s| s.trim())
                            .collect::<Vec<_>>()
                            .join("；")
                    ));
                }
                if !nspec.outputs.is_empty() {
                    let outs: Vec<String> = nspec
                        .outputs
                        .iter()
                        .map(|o| format!("`{}`({})", o.id, o.label))
                        .collect();
                    lines.push(format!("- 合法出口：{}", outs.join(" / ")));
                }
            }
        }
        if node_key != "_orchestrator" {
            if let Ok(check) = self.engine.check_node_deliverables(flow_id, Some(node_key), false) {
                if !check.missing.is_empty() {
                    lines.push(format!("- 当前未登记必填交付件: {}", check.missing.join(", ")));
                } else if !check.required.is_empty() {
                    lines.push(format!("- 必填交付件已齐全 ({} 项)", check.required.len()));
                }
                if !check.stale_reviews.is_empty() {
                    lines.push(format!(
                        "- 已失效人工审核（需重新发起审核）: {}",
                        check.stale_reviews.join(", ")
                    ));
                }
                if !check.missing_reviews.is_empty() {
                    lines.push(format!(
                        "- 待主动发起人工审核: {}",
                        check.missing_reviews.join(", ")
                    ));
                }
            }
            if let Ok(threads) = self.engine.store().list_review_threads(flow_id, None) {
                let open_cnt = threads
                    .iter()
                    .filter(|t| {
                        t.artifact_key.starts_with(&format!("{node_key}."))
                            && format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                    })
                    .count();
                if open_cnt > 0 {
                    lines.push(format!(
                        "- 存在 {open_cnt} 条未关闭的返工评审批注，请优先通过 `zf context` 查看并核销。"
                    ));
                }
            }
        }

        // 4. 跨会话恢复真相包（禁重跑清单 / 最近裁决 / 延后次要项 / 最新检查点 / 下一步命令）
        if let Ok(bundle) = self
            .engine
            .build_resume_bundle(flow_id, (node_key != "_orchestrator").then_some(node_key))
        {
            lines.push("\n## 跨会话恢复真相包".into());
            if let Some(done) = bundle["completed_nodes_do_not_rerun"].as_array() {
                if !done.is_empty() {
                    let list: Vec<&str> = done.iter().filter_map(|v| v.as_str()).collect();
                    lines.push(format!(
                        "- 禁重跑已完成节点（以状态机与 git log 为准）: {}",
                        list.join(", ")
                    ));
                }
            }
            let ruling_limit = if is_recovery { 5 } else { 3 };
            if let Some(rulings) = bundle["recent_rulings"].as_array() {
                for r in rulings.iter().take(ruling_limit) {
                    if let Some(sum) = r["summary"].as_str() {
                        lines.push(format!("- 最近裁决: {sum}"));
                    }
                }
            }
            if is_recovery {
                if let Some(minors) = bundle["deferred_minors"].as_array() {
                    for m in minors.iter().take(5) {
                        if let Some(sum) = m["summary"].as_str() {
                            lines.push(format!("- 未处理延后次要项: {sum}"));
                        }
                    }
                }
            }
            if let Some(cp) = bundle.get("latest_checkpoint").filter(|v| !v.is_null()) {
                if let (Some(id), Some(sum)) = (cp["checkpoint_id"].as_str(), cp["summary"].as_str())
                {
                    lines.push(format!("- 最新检查点 `{id}`: {sum}"));
                }
            }
            if let Some(cmd) = bundle["next_recommended_action"]["command"].as_str() {
                lines.push(format!("- 推荐下一步: `{cmd}`"));
            }
        }
        lines.push("</EXTREMELY_IMPORTANT>".to_string());

        let joined = lines.join("\n");
        let capped: String = if joined.chars().count() > char_budget {
            let mut body: String = joined.chars().take(char_budget.saturating_sub(28)).collect();
            body.push_str("\n</EXTREMELY_IMPORTANT>");
            body
        } else {
            joined
        };
        IpcResponse::Ok {
            data: serde_json::json!({
                "additional_context": capped,
            }),
        }
    }

    fn handle_hook_stop(
        &self,
        claims: &RunTokenClaims,
        _stop_hook_active: bool,
    ) -> IpcResponse {
        // 顶层总编排 Agent 每回合结束等待子节点或人类消息，始终放行；子工作流编排与普通节点均受收口检查保护
        let is_sub_orchestrator =
            claims.role == zf_contracts::model::RunRole::Orchestrator && claims.orchestrator_scope().is_some();
        if claims.role != zf_contracts::model::RunRole::Executor && !is_sub_orchestrator {
            return IpcResponse::Ok {
                data: serde_json::json!({ "decision": "allow" }),
            };
        }
        let Some(node_key) = claims.node_key.as_deref() else {
            return IpcResponse::Ok {
                data: serde_json::json!({ "decision": "allow" }),
            };
        };
        let flow_id = &claims.flow_id;

        // 若存在挂起中的人类审批单（或节点已处于终态/等待态），立即放行以支持优雅挂起
        let has_open_approval = self
            .engine
            .store()
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| {
                a.status == ApprovalStatus::Pending
                    && (a.node_key == node_key
                        || (is_sub_orchestrator
                            && a.node_key.starts_with(&format!("{node_key}/"))))
            });
        if has_open_approval {
            return IpcResponse::Ok {
                data: serde_json::json!({
                    "decision": "allow",
                    "reason": "waiting_human_approval",
                }),
            };
        }
        if let Ok(node_rec) = self.engine.store().get_node(flow_id, node_key) {
            if matches!(
                node_rec.status.as_str(),
                "completed" | "waiting_review" | "waiting_approval" | "cancelled" | "failed"
            ) {
                return IpcResponse::Ok {
                    data: serde_json::json!({ "decision": "allow" }),
                };
            }
        }

        // 子工作流编排若仍有正在运行或等待审批的子节点，放行本轮退出等待子节点回报
        if is_sub_orchestrator {
            let prefix = format!("{node_key}/");
            let has_active_child = self
                .engine
                .store()
                .list_nodes(flow_id)
                .unwrap_or_default()
                .iter()
                .any(|n| {
                    n.node_key.starts_with(&prefix)
                        && matches!(
                            n.status.as_str(),
                            "running"
                                | "expanding"
                                | "waiting_for_approval"
                                | "waiting_review"
                                | "waiting_plan_approval"
                        )
                });
            if has_active_child {
                return IpcResponse::Ok {
                    data: serde_json::json!({
                        "decision": "allow",
                        "reason": "waiting_children",
                    }),
                };
            }
        }

        let check = self
            .engine
            .check_node_deliverables(flow_id, Some(node_key), false)
            .ok();
        let missing = check
            .as_ref()
            .map(|c| c.missing.clone())
            .unwrap_or_default();
        let missing_reviews = check
            .as_ref()
            .map(|c| c.missing_reviews.clone())
            .unwrap_or_default();
        let stale_reviews = check
            .as_ref()
            .map(|c| c.stale_reviews.clone())
            .unwrap_or_default();
        let incomplete_children = check
            .as_ref()
            .map(|c| c.incomplete_children.clone())
            .unwrap_or_default();

        // 检查本节点最新会话以来是否已通过 `zf node finish` 生成完成交付件
        let latest_sess_created = self
            .engine
            .store()
            .latest_agent_session_for_node(flow_id, node_key)
            .ok()
            .flatten()
            .map(|s| s.created_at);
        let reported_in_attempt = self
            .engine
            .store()
            .get_node_report(flow_id, node_key)
            .ok()
            .flatten()
            .is_some_and(|rep| {
                latest_sess_created
                    .as_deref()
                    .is_none_or(|created| rep.reported_at.as_str() >= created)
            });

        if !reported_in_attempt {
            let mut hints = Vec::new();
            if !missing.is_empty() {
                hints.push(format!("缺少必填交付件：{missing:?}"));
            }
            if !stale_reviews.is_empty() {
                hints.push(format!("旧人工审核已失效（需对最新版本重审）：{stale_reviews:?}"));
            }
            if !missing_reviews.is_empty() {
                hints.push(format!("尚未提供通过的人工审核交付件：{missing_reviews:?}"));
            }
            if !incomplete_children.is_empty() {
                hints.push(format!("子工作流存在未完成子节点：{incomplete_children:?}"));
            }
            let detail = if hints.is_empty() {
                format!(
                    "节点 `{node_key}` 尚未执行 `zf node finish` 生成标准完成交付件并汇报上级编排。请立即运行 `zf node finish --output <exit> --summary \"...\"` 收口。"
                )
            } else {
                format!(
                    "禁止直接退出：{}。请补齐后执行 `zf node finish --output <exit> --summary \"...\"`（若需人工决策请调 `zf_ask`，需人工审核请调 `zf_review_request`）。",
                    hints.join("；")
                )
            };
            let now = chrono::Utc::now().to_rfc3339();
            let _ = self.engine.record_dev_trace_span(&zf_contracts::model::DevTraceSpan {
                span_id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                flow_id: flow_id.to_string(),
                node_key: Some(node_key.to_string()),
                agent_run_id: claims.agent_run_id.clone(),
                attempt: 1,
                span_kind: "hook_decision".into(),
                name: "stop_guard".into(),
                status: "blocked".into(),
                runtime_id: None,
                model_id: None,
                prompt_hash: None,
                skills: Vec::new(),
                duration_ms: 0,
                input_tokens: 0,
                output_tokens: 0,
                estimated_cost_usd: 0.0,
                input_summary: None,
                output_summary: Some(detail.chars().take(500).collect()),
                error_message: Some(detail.chars().take(500).collect()),
                evidence_json: serde_json::json!({
                    "event": "stop",
                    "missing_artifacts": missing,
                    "missing_reviews": missing_reviews,
                }),
                started_at: now.clone(),
                ended_at: now,
            });
            return IpcResponse::Ok {
                data: serde_json::json!({
                    "decision": "block",
                    "missing_artifacts": missing,
                    "missing_reviews": missing_reviews,
                    "stale_reviews": stale_reviews,
                    "incomplete_children": incomplete_children,
                    "reported": false,
                    "reason": detail,
                }),
            };
        }

        IpcResponse::Ok {
            data: serde_json::json!({ "decision": "allow" }),
        }
    }

    fn handle_review_status(
        &self,
        claims: &RunTokenClaims,
        artifact_filter: Option<&str>,
        target_node: Option<&str>,
    ) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let resolved_node = target_node
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| claims.node_key.clone());

        let check = match self.engine.check_node_deliverables(
            flow_id,
            resolved_node.as_deref(),
            false,
        ) {
            Ok(c) => c,
            Err(e) => {
                return IpcResponse::Err {
                    code: "REVIEW_STATUS_FAILED".into(),
                    message: e.to_string(),
                }
            }
        };

        let all_reviews = self
            .engine
            .vault()
            .list_review_deliverables(flow_id)
            .unwrap_or_default();
        let all_approvals = self
            .engine
            .store()
            .list_approvals(flow_id)
            .unwrap_or_default();
        let all_threads = self
            .engine
            .store()
            .list_review_threads(flow_id, None)
            .unwrap_or_default();
        let all_versions = self
            .engine
            .store()
            .list_artifact_versions(flow_id)
            .unwrap_or_default();

        // 归一化过滤键（支持短名如 prd 或完整键名如 clarify.prd）
        let trimmed_filter = artifact_filter.map(str::trim).filter(|s| !s.is_empty());
        let matches_filter = |key: &str| -> bool {
            let Some(f) = trimmed_filter else {
                return true;
            };
            key == f || key.rsplit('.').next() == Some(f)
        };

        let mut items: Vec<serde_json::Value> = Vec::new();
        let mut seen_keys = std::collections::HashSet::new();

        for rc in &check.review_checks {
            if !matches_filter(&rc.artifact_key) {
                continue;
            }
            seen_keys.insert(rc.artifact_key.clone());
            let pending_approval_id = all_approvals
                .iter()
                .find(|a| {
                    a.status == ApprovalStatus::Pending
                        && matches!(
                            &a.payload,
                            ApprovalPayload::ArtifactReview { artifact_key, .. }
                                if artifact_key == &rc.artifact_key
                        )
                })
                .map(|a| a.approval_id.clone());

            let open_threads_count = all_threads
                .iter()
                .filter(|t| {
                    t.artifact_key == rc.artifact_key
                        && format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                })
                .count();

            // 若当前存在待处理审批单且尚未获得有效 approved，状态直观呈现 pending
            let normalized_status = match rc.status.as_str() {
                "rejected" => "request_changes",
                "approved" => "approved",
                "stale" if pending_approval_id.is_some() => "pending",
                "missing" if pending_approval_id.is_some() => "pending",
                other => other,
            };

            items.push(serde_json::json!({
                "artifact_key": rc.artifact_key,
                "source_node_key": rc.source_node_key,
                "required": rc.required,
                "latest_version": rc.latest_artifact_version,
                "latest_blake3": rc.latest_artifact_blake3,
                "reviewed_version": rc.reviewed_version,
                "round": rc.round,
                "status": normalized_status,
                "latest_review_path": rc.review_deliverable_path,
                "pending_approval_id": pending_approval_id,
                "open_threads_count": open_threads_count,
                "open_blockers_count": rc.open_blockers_count,
                "reason": rc.reason,
            }));
        }

        // 若显式查询某个非必填审核交付件（例如节点自愿发起评审的产物），也一并返回其状态
        if trimmed_filter.is_some() || !all_reviews.is_empty() || all_approvals.iter().any(|a| matches!(a.payload, ApprovalPayload::ArtifactReview { .. })) {
            let mut candidate_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            for rv in &all_reviews {
                if resolved_node
                    .as_deref()
                    .is_none_or(|n| rv.node_key == n || rv.node_key.starts_with(&format!("{n}/")))
                {
                    candidate_keys.insert(rv.artifact_key.clone());
                }
            }
            for apr in &all_approvals {
                if let ApprovalPayload::ArtifactReview { artifact_key, .. } = &apr.payload {
                    if resolved_node
                        .as_deref()
                        .is_none_or(|n| apr.node_key == n || apr.node_key.starts_with(&format!("{n}/")))
                    {
                        candidate_keys.insert(artifact_key.clone());
                    }
                }
            }
            for ver in &all_versions {
                if trimmed_filter.is_some()
                    && resolved_node.as_deref().is_none_or(|n| ver.node_key == n)
                {
                    candidate_keys.insert(ver.artifact_key.clone());
                }
            }

            for key in candidate_keys {
                if seen_keys.contains(&key) || !matches_filter(&key) {
                    continue;
                }
                let latest_ver = all_versions
                    .iter()
                    .filter(|v| v.artifact_key == key)
                    .max_by_key(|v| v.version);
                let latest_rv = all_reviews
                    .iter()
                    .filter(|r| r.artifact_key == key)
                    .max_by_key(|r| (r.reviewed_version, r.round));
                let pending_approval_id = all_approvals
                    .iter()
                    .find(|a| {
                        a.status == ApprovalStatus::Pending
                            && matches!(
                                &a.payload,
                                ApprovalPayload::ArtifactReview { artifact_key, .. }
                                    if artifact_key == &key
                            )
                    })
                    .map(|a| a.approval_id.clone());
                let open_threads_count = all_threads
                    .iter()
                    .filter(|t| {
                        t.artifact_key == key
                            && format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                    })
                    .count();
                let open_blockers_count = all_threads
                    .iter()
                    .filter(|t| {
                        t.artifact_key == key
                            && format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                            && format!("{:?}", t.severity).eq_ignore_ascii_case("Blocker")
                    })
                    .count();

                let status = if let Some(rv) = latest_rv {
                    if let Some(lv) = latest_ver {
                        if rv.reviewed_version != lv.version || rv.reviewed_blake3 != lv.blake3 {
                            if pending_approval_id.is_some() {
                                "pending"
                            } else {
                                "stale"
                            }
                        } else if rv.verdict == "approved" {
                            "approved"
                        } else if rv.verdict == "request_changes" {
                            "request_changes"
                        } else {
                            "commented"
                        }
                    } else {
                        rv.verdict.as_str()
                    }
                } else if pending_approval_id.is_some() {
                    "pending"
                } else {
                    "missing"
                };

                items.push(serde_json::json!({
                    "artifact_key": key,
                    "source_node_key": latest_ver.map(|v| v.node_key.clone()).or_else(|| resolved_node.clone()),
                    "required": false,
                    "latest_version": latest_ver.map(|v| v.version),
                    "latest_blake3": latest_ver.map(|v| v.blake3.clone()),
                    "reviewed_version": latest_rv.map(|r| r.reviewed_version),
                    "round": latest_rv.map(|r| r.round),
                    "status": status,
                    "latest_review_path": latest_rv.map(|r| r.relative_path.clone()),
                    "pending_approval_id": pending_approval_id,
                    "open_threads_count": open_threads_count,
                    "open_blockers_count": open_blockers_count,
                    "reason": serde_json::Value::Null,
                }));
            }
        }

        IpcResponse::Ok {
            data: serde_json::json!({
                "flow_id": flow_id,
                "target_node": resolved_node,
                "items": items,
                "missing_reviews": check.missing_reviews,
                "stale_reviews": check.stale_reviews,
            }),
        }
    }

    fn handle_hook_post_tool(
        &self,
        claims: &RunTokenClaims,
        tool_name: &str,
        is_error: bool,
        output_preview: &str,
    ) -> IpcResponse {
        if is_error {
            let preview: String = output_preview.chars().take(400).collect();
            let _ = self.engine.record_hook_tool_event(
                &claims.flow_id,
                claims.node_key.as_deref(),
                tool_name,
                true,
                &preview,
            );
        }
        IpcResponse::Ok {
            data: serde_json::json!({ "logged": is_error }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_artifact_read(
        &self,
        flow_id: &str,
        mode: &str,
        target: Option<&str>,
        node_key: Option<&str>,
        section: Option<&str>,
        offset: Option<usize>,
        limit: Option<usize>,
        from_version: Option<u32>,
        to_version: Option<u32>,
        latest_only: bool,
    ) -> IpcResponse {
        match mode.trim().to_ascii_lowercase().as_str() {
            "list" => match self.engine.store().list_artifact_versions(flow_id) {
                Ok(list) => {
                    let filtered: Vec<_> = list
                        .into_iter()
                        .filter(|a| node_key.is_none_or(|k| a.node_key == k))
                        .collect();
                    if latest_only {
                        let mut best: HashMap<String, zf_store::ArtifactVersionRecord> =
                            HashMap::new();
                        for a in filtered {
                            best.entry(a.artifact_key.clone())
                                .and_modify(|cur| {
                                    if a.version > cur.version {
                                        *cur = a.clone();
                                    }
                                })
                                .or_insert(a);
                        }
                        let mut out: Vec<_> = best.into_values().collect();
                        out.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "mode": "list",
                                "count": out.len(),
                                "artifacts": out,
                            }),
                        }
                    } else {
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "mode": "list",
                                "count": filtered.len(),
                                "artifacts": filtered,
                            }),
                        }
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            "diff" => {
                let Some(tgt) = target else {
                    return IpcResponse::Err {
                        code: "INVALID_PARAMS".into(),
                        message: "mode=diff 时必须提供 target（格式 `<node_key>.<artifact_name>`）".into(),
                    };
                };
                match self
                    .engine
                    .vault()
                    .diff_artifact(flow_id, tgt, from_version, to_version)
                {
                    Ok(diff) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "mode": "diff",
                            "target": tgt,
                            "diff": diff,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "DIFF_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            other => {
                let Some(tgt) = target else {
                    return IpcResponse::Err {
                        code: "INVALID_PARAMS".into(),
                        message: format!(
                            "mode={other} 时必须提供 target（格式 `<node_key>.<artifact_name>`）"
                        ),
                    };
                };
                let level = match other {
                    "section" => zf_contracts::ipc::RecallLevel::Section,
                    "full" => zf_contracts::ipc::RecallLevel::Full,
                    _ => zf_contracts::ipc::RecallLevel::Summary,
                };
                match self
                    .engine
                    .vault()
                    .recall_artifact(flow_id, tgt, level, section, offset, limit)
                {
                    Ok(out) => {
                        let threads = self
                            .engine
                            .store()
                            .list_review_threads(flow_id, Some(tgt))
                            .unwrap_or_default();
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "mode": other,
                                "artifact": out,
                                "review_threads": threads,
                            }),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "READ_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
        }
    }

    fn handle_context(&self, claims: &RunTokenClaims, target_arg: Option<&str>) -> IpcResponse {
        let flow_id = &claims.flow_id;
        let flow = match self.engine.store().get_flow(flow_id) {
            Ok(f) => f,
            Err(e) => {
                return IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                };
            }
        };
        let wf = match parse_workflow_yaml(&flow.workflow_yaml) {
            Ok(w) => w,
            Err(e) => {
                return IpcResponse::Err {
                    code: "INVALID_WORKFLOW".into(),
                    message: e.to_string(),
                };
            }
        };
        let node_key = target_arg
            .map(ToString::to_string)
            .or_else(|| claims.node_key.clone())
            .unwrap_or_else(|| "_orchestrator".into());

        let inputs_val: serde_json::Value =
            serde_json::from_str(&flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        let user_request = inputs_val
            .get("requirement")
            .or_else(|| inputs_val.get("bug_report"))
            .or_else(|| inputs_val.get("request"))
            .or_else(|| inputs_val.get("prompt"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);

        let all_artifacts = self
            .engine
            .store()
            .list_artifact_versions(flow_id)
            .unwrap_or_default();
        let mut latest_arts: HashMap<String, zf_store::ArtifactVersionRecord> = HashMap::new();
        for a in all_artifacts {
            latest_arts
                .entry(a.artifact_key.clone())
                .and_modify(|cur| {
                    if a.version > cur.version {
                        *cur = a.clone();
                    }
                })
                .or_insert(a);
        }
        let mut upstream_artifacts: Vec<serde_json::Value> = latest_arts
            .values()
            .map(|a| {
                serde_json::json!({
                    "artifact_key": a.artifact_key,
                    "node_key": a.node_key,
                    "name": a.name,
                    "type": a.artifact_type,
                    "version": a.version,
                    "relative_path": a.relative_path,
                })
            })
            .collect();
        upstream_artifacts.sort_by(|a, b| {
            a["artifact_key"]
                .as_str()
                .cmp(&b["artifact_key"].as_str())
        });

        let node_rec = self.engine.store().get_node(flow_id, &node_key).ok();
        let nspec = find_node_spec(&wf, &node_key);
        let declared_artifacts: Vec<serde_json::Value> = nspec
            .map(|ns| {
                ns.artifacts
                    .iter()
                    .map(|art| {
                        let resolved_tpl = art.template.as_deref().map(|t| {
                            let path = self.engine.resolve_template_path_for_flow(flow_id, t);
                            let content = std::fs::read_to_string(&path).ok();
                            serde_json::json!({
                                "ref": t,
                                "resolved_path": path.display().to_string(),
                                "content": content,
                            })
                        });
                        let key = format!("{node_key}.{}", art.name);
                        serde_json::json!({
                            "name": art.name,
                            "artifact_key": key,
                            "type": art.artifact_type,
                            "path": art.path,
                            "description": art.description,
                            "required": art.required,
                            "review_required": art.review_required,
                            "registered_version": latest_arts.get(&key).map(|r| r.version),
                            "template": resolved_tpl,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let open_review_threads: Vec<_> = self
            .engine
            .store()
            .list_review_threads(flow_id, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                    && (node_key == "_orchestrator"
                        || t.artifact_key.starts_with(&format!("{node_key}.")))
            })
            .collect();

        let worktree_dir = self
            .engine
            .get_node_worktree_dir(flow_id, &node_key)
            .map(|p| p.display().to_string());

        let deliverable_check = if node_key != "_orchestrator" {
            self.engine
                .check_node_deliverables(flow_id, Some(&node_key), false)
                .ok()
        } else {
            None
        };

        let resume_bundle = self
            .engine
            .build_resume_bundle(flow_id, (node_key != "_orchestrator").then_some(node_key.as_str()))
            .ok();

        IpcResponse::Ok {
            data: serde_json::json!({
                "flow_id": flow.flow_id,
                "workflow_id": flow.workflow_id,
                "workflow_name": flow.workflow_name,
                "workflow_goal": wf.goal,
                "workflow_acceptance_criteria": wf.acceptance_criteria,
                "flow_status": flow.status,
                "caller": {
                    "role": format!("{:?}", claims.role).to_lowercase(),
                    "scope": claims.orchestrator_scope(),
                    "node_key": claims.node_key,
                    "agent_run_id": claims.agent_run_id,
                    "parent_run_id": claims.parent_run_id,
                },
                "allow_orchestrator_patch": wf.security_floor.allow_orchestrator_patch,
                "user_request": user_request,
                "inputs": inputs_val,
                "node": node_rec,
                "node_goal": nspec.and_then(|n| n.goal.clone()),
                "node_acceptance_criteria": nspec.map(|n| n.acceptance_criteria.clone()).unwrap_or_default(),
                "human_review": nspec.and_then(|n| n.review_gate.clone()),
                "prompt_brief": nspec.and_then(|n| n.prompt_brief.clone()),
                "outputs": node_rec.as_ref().map(|r| &r.outputs),
                "declared_artifacts": declared_artifacts,
                "deliverable_check": deliverable_check,
                "upstream_artifacts": upstream_artifacts,
                "open_review_threads": open_review_threads,
                "worktree_dir": worktree_dir,
                "completed_nodes_do_not_rerun": resume_bundle.as_ref().map(|b| b["completed_nodes_do_not_rerun"].clone()),
                "recent_rulings": resume_bundle.as_ref().map(|b| b["recent_rulings"].clone()),
                "deferred_minors": resume_bundle.as_ref().map(|b| b["deferred_minors"].clone()),
                "latest_checkpoint": resume_bundle.as_ref().map(|b| b["latest_checkpoint"].clone()),
                "next_recommended_action": resume_bundle.as_ref().map(|b| b["next_recommended_action"].clone()),
                "context_budget_hint": "请优先使用 `zf artifact read --mode summary|section` 渐进读取上游产物，避免全文塞爆上下文；关键裁决请用 `zf ledger add --kind ruling` 记账，上下文偏满前用 `zf checkpoint create` 留存快照。",
            }),
        }
    }

    async fn handle_wait_approval(
        &self,
        claims: &RunTokenClaims,
        kind: ApprovalKind,
        payload: zf_contracts::model::ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
        on_approval_created: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> IpcResponse {
        let node_key = claims.node_key.as_deref().unwrap_or("_orchestrator");
        // ADR-006：支持热等待窗口（由调用参数 hot_wait_ms 传入）；超时优雅挂起并返回清晰提示，由宿主审批后自动唤醒
        let timeout: Option<Duration> = hot_wait_ms.filter(|&ms| ms > 0).map(Duration::from_millis);
        let effective_resume_id = resume_session_id.or_else(|| {
            claims
                .agent_run_id
                .as_deref()
                .and_then(|rid| self.engine.store().get_agent_session(rid).ok())
                .and_then(|s| s.vendor_session_id.or(Some(s.run_id)))
        });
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
                effective_resume_id.as_deref(),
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
                message: "status=suspended_waiting_human: 人类尚未在热等待窗口内回复，当前会话已安全挂起并保存恢复句柄。请立即正常结束本回合等待宿主自动唤醒，严禁走 error 出口。".into(),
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
        "incomplete_exit" => ("incomplete_exit", "未收口退出"),
        "interrupted" => ("interrupted", "人工暂停"),
        "cancelled" => ("cancelled", "已中止"),
        "failed" => ("failed", "错误中止"),
        "waiting_approval" => ("waiting_approval", "等待审批"),
        "waiting_children" => ("waiting_children", "等待子节点"),
        "stalled" => ("stalled", "停滞待处理"),
        "running" | "dispatched" => ("running", "运行中"),
        "idle" => ("idle", "空闲"),
        _ => ("unknown", "未知"),
    }
}
