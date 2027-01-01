//! 将本地 IPC 网关命令桥接到完整 `WorkflowEngine` 的处理器（支持工作流初始化、节点上报、交付件核查与归档）。

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use zf_contracts::dsl::{find_node_spec, parse_workflow_yaml, NodeSpec};
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{ApprovalKind, ApprovalPayload, ApprovalStatus, RunTokenClaims};
use zf_contracts::prompts::{
    render_prompt, PreCompactVm, PromptTemplate, ReminderVm, SessionResumeVm,
};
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
            } => {
                let effective_max = max_reworks.unwrap_or_else(|| {
                    self.engine
                        .store()
                        .get_flow(flow_id)
                        .ok()
                        .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok())
                        .map(|wf| {
                            crate::engine::resolve_rework_policy_for_target(&wf, None, &target).0
                        })
                        .unwrap_or(5)
                });
                match self
                    .engine
                    .trigger_rework(flow_id, &target, &reason, effective_max)
                {
                    Ok(node) => IpcResponse::Ok {
                        data: serde_json::to_value(node).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REWORK_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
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
            IpcCommand::Context {
                target,
                include_templates,
                template,
            } => self.handle_context(
                claims,
                target.as_deref(),
                include_templates,
                template.as_deref(),
            ),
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
                handoff,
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
                match self.engine.report_node_completion_with_handoff(
                    flow_id, node_key, &output, &summary, artifacts, metadata, handoff,
                ) {
                    Ok(out) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "reported": true,
                            "finished": true,
                            "node_key": out.report.node_key,
                            "node_status": out.node_status,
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
            IpcCommand::NodeBlock { reason, metadata } => {
                let Some(node_key) = claims.node_key.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key，无法上报节点阻断状态".into(),
                    };
                };
                if node_key == "_orchestrator" {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "顶层总编排 Agent 无需调用 node.block，请通过 `zf_ask` 向人类汇报或继续管理顶层节点并调用 `zf flow archive` 结束".into(),
                    };
                }
                match self
                    .engine
                    .report_node_block(flow_id, node_key, &reason, metadata)
                {
                    Ok(out) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "blocked": true,
                            "node_key": out.block.node_key,
                            "parent_orchestrator": out.block.parent_orchestrator,
                            "reason": out.block.reason,
                            "source": out.block.source,
                            "blocked_at": out.block.blocked_at,
                            "status": out.node.status,
                            "block": out.block,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "NODE_BLOCK_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::Ask {
                payload,
                resume_session_id,
            } => {
                self.handle_wait_approval(
                    claims,
                    ApprovalKind::Question,
                    payload,
                    resume_session_id,
                    on_approval_created,
                )
                .await
            }
            IpcCommand::PermissionRequest {
                payload,
                resume_session_id,
            } => {
                self.handle_wait_approval(
                    claims,
                    ApprovalKind::Permission,
                    payload,
                    resume_session_id,
                    on_approval_created,
                )
                .await
            }
            IpcCommand::ReviewSubmit {
                artifact_key,
                patchset_version,
                title,
                wait,
            } => {
                let node_key = claims.node_key.as_deref().unwrap_or("_orchestrator");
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
                                .wait_for_resolution(&apr.approval_id)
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
                                .wait_for_resolution(&apr.approval_id)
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
            IpcCommand::WaveContinue { .. } => IpcResponse::Err {
                code: "REQUIRES_ORCHESTRATOR".into(),
                message: "`wave.continue` 需要由编排监督宿主（OrchestratorIpcHandler）处理".into(),
            },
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
                    let wf_opt = self
                        .engine
                        .store()
                        .get_flow(flow_id)
                        .ok()
                        .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok());
                    let allow_live = wf_opt.as_ref().is_some_and(|w| {
                        w.orchestrator.allow_live_patch || w.security_floor.allow_orchestrator_patch
                    });
                    let require_approval = wf_opt
                        .as_ref()
                        .is_none_or(|w| w.security_floor.require_approval_for_patch);
                    if allow_live && !require_approval {
                        return match self.engine.apply_graph_patch_tx(
                            flow_id,
                            tx,
                            "orchestrator_live_patch",
                        ) {
                            Ok(outcome) => IpcResponse::Ok {
                                data: serde_json::to_value(outcome).unwrap_or_default(),
                            },
                            Err(e) => IpcResponse::Err {
                                code: "PATCH_FAILED".into(),
                                message: e.to_string(),
                            },
                        };
                    }
                    if !allow_live && !require_approval {
                        return IpcResponse::Err {
                            code: "PATCH_FORBIDDEN".into(),
                            message: "当前工作流未开启 `orchestrator.allow_live_patch` 或 `security_floor.allow_orchestrator_patch`，禁止编排直接热改图".into(),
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
            IpcCommand::NodeVerifyAttach {
                node_key,
                verifiers,
                replace,
            } => match self
                .engine
                .attach_runtime_verifiers(flow_id, &node_key, &verifiers, replace)
            {
                Ok(saved) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "node_key": node_key,
                        "count": saved.len(),
                        "verifiers": saved,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "VERIFY_ATTACH_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::NodeVerifyRun { node_key } => {
                let target = node_key.as_deref().or(claims.node_key.as_deref());
                let Some(nk) = target else {
                    return IpcResponse::Err {
                        code: "MISSING_NODE".into(),
                        message: "请通过 --node 指定要验证的目标节点".into(),
                    };
                };
                let stale = self.engine.check_node_verification_staleness(flow_id, nk);
                match self.engine.run_node_verifiers_preview(flow_id, nk) {
                    Ok(report) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "node_key": nk,
                            "stale_before_run": stale,
                            "report": report,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "VERIFY_RUN_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::HookPostTool {
                tool_name,
                is_error,
                output_preview,
                input_preview,
                ..
            } => self.handle_hook_post_tool(
                claims,
                &tool_name,
                is_error,
                &output_preview,
                input_preview.as_deref(),
            ),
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
                reset_context,
            } => {
                let eff_node = node_key.as_deref().or(claims.node_key.as_deref());
                if reset_context {
                    match self.engine.reset_node_context_with_checkpoint(
                        flow_id,
                        eff_node,
                        &trigger,
                        summary.as_deref(),
                        next_steps.as_deref(),
                    ) {
                        Ok(outcome) => {
                            let mut data =
                                serde_json::to_value(outcome.checkpoint).unwrap_or_default();
                            if let Some(obj) = data.as_object_mut() {
                                obj.insert("context_reset".into(), serde_json::json!(true));
                                obj.insert(
                                    "cleared_sessions".into(),
                                    serde_json::json!(outcome.cleared_sessions),
                                );
                                obj.insert(
                                    "node_resume_cleared".into(),
                                    serde_json::json!(outcome.node_resume_cleared),
                                );
                            }
                            IpcResponse::Ok { data }
                        }
                        Err(e) => IpcResponse::Err {
                            code: "CHECKPOINT_RESET_FAILED".into(),
                            message: e.to_string(),
                        },
                    }
                } else {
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
            IpcCommand::HistoryRead {
                scope_key,
                after_seq,
                limit,
                include_tools,
                max_chars_per_item,
                text_offset,
                keyword,
            } => {
                let effective_scope = scope_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| claims.node_key.clone())
                    .unwrap_or_else(|| "_orchestrator".to_string());
                let (channel, node_filter) = if effective_scope == "_orchestrator" {
                    ("orchestrator", None)
                } else {
                    ("subagent", Some(effective_scope.as_str()))
                };
                match self
                    .engine
                    .store()
                    .list_transcript_items(flow_id, Some(channel), node_filter)
                {
                    Ok(raw_items) => {
                        let page = zf_vault::history_read::query_transcript_history(
                            &effective_scope,
                            channel,
                            &raw_items,
                            &zf_vault::history_read::HistoryReadQuery {
                                after_seq,
                                limit,
                                include_tools,
                                max_chars_per_item,
                                text_offset: text_offset.unwrap_or(0),
                                keyword,
                            },
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(page).unwrap_or_default(),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "HISTORY_READ_FAILED".into(),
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
            IpcCommand::RsiOverlays { status } => {
                match self
                    .engine
                    .store()
                    .list_evolution_overlays(status.as_deref(), None)
                {
                    Ok(items) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "count": items.len(),
                            "overlays": items,
                        }),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ReplayFlow { flow_id } => {
                let target_flow = flow_id.as_deref().unwrap_or(claims.flow_id.as_str());
                match crate::observability::replay_flow(&self.engine, target_flow) {
                    Ok(report) => IpcResponse::Ok {
                        data: serde_json::to_value(report).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REPLAY_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::EvalExport {
                incident_id,
                artifact_key,
            } => {
                let res = match (incident_id.as_deref(), artifact_key.as_deref()) {
                    (Some(iid), _) => {
                        crate::observability::export_eval_from_incident(&self.engine, iid)
                    }
                    (None, Some(ak)) => crate::observability::export_eval_from_artifact(
                        &self.engine,
                        &claims.flow_id,
                        ak,
                    ),
                    (None, None) => {
                        return IpcResponse::Err {
                            code: "INVALID_ARGS".into(),
                            message: "必须指定 incident_id 或 artifact_key".into(),
                        }
                    }
                };
                match res {
                    Ok(ec) => IpcResponse::Ok {
                        data: serde_json::to_value(ec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "EVAL_EXPORT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::EvalRun {
                workflow_id,
                candidate_overlay_id,
            } => match crate::observability::run_eval_suite(
                &self.engine,
                workflow_id.as_deref(),
                candidate_overlay_id.as_deref(),
            ) {
                Ok(report) => IpcResponse::Ok {
                    data: serde_json::to_value(report).unwrap_or_default(),
                },
                Err(e) => IpcResponse::Err {
                    code: "EVAL_RUN_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::EvalList { workflow_id } => match self
                .engine
                .store()
                .list_eval_cases(workflow_id.as_deref(), false)
            {
                Ok(cases) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "count": cases.len(),
                        "cases": cases,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::FleetAudit {
                workflow_id,
                model_id,
                template_version,
                category,
            } => {
                let filter = crate::observability::FleetAuditFilter {
                    workspace_id: None,
                    workflow_id,
                    model_id,
                    template_version,
                    category,
                };
                match crate::observability::fleet_audit(&self.engine, &filter) {
                    Ok(report) => IpcResponse::Ok {
                        data: serde_json::to_value(report).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "AUDIT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::PluginToolsList { .. } | IpcCommand::PluginToolCall { .. } => {
                IpcResponse::Err {
                    code: "PLUGIN_HOST_UNAVAILABLE".into(),
                    message: "当前引擎实例未挂载插件宿主，无法查询或调用插件工具".into(),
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
        let blocks = self
            .engine
            .store()
            .list_node_blocks(flow_id)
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
        let mut latest_artifacts: Vec<_> = latest_art_map.values().cloned().collect();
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
                let declared_artifacts: Vec<serde_json::Value> = wf
                    .as_ref()
                    .and_then(|w| find_node_spec(w, k))
                    .map(|ns| {
                        ns.artifacts
                            .iter()
                            .map(|art| {
                                let key = format!("{k}.{}", art.name);
                                serde_json::json!({
                                    "name": art.name,
                                    "artifact_key": key,
                                    "type": art.artifact_type,
                                    "path": art.path,
                                    "description": art.description,
                                    "required": art.required,
                                    "review_required": art.review_required,
                                    "registered_version": latest_art_map.get(&key).map(|r| r.version),
                                    "template": art.template,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let last_report = reports.iter().find(|r| r.node_key == k).cloned();
                let last_block = blocks.iter().find(|b| b.node_key == k).cloned();
                Some(serde_json::json!({
                    "node": rec,
                    "parent_orchestrator": rec.parent_node_key.as_deref().unwrap_or("_orchestrator"),
                    "declared_artifacts": declared_artifacts,
                    "deliverable_check": check,
                    "last_report": last_report,
                    "last_block": last_block,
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
        let stale_artifacts: Vec<String> = self
            .engine
            .store()
            .list_stale_artifact_versions(flow_id)
            .unwrap_or_default()
            .into_iter()
            .map(|a| a.artifact_key)
            .collect();
        let orchestration_mode = wf
            .as_ref()
            .map(|w| w.effective_orchestration_mode().as_str())
            .unwrap_or("autonomous");
        let rework_budgets = wf
            .as_ref()
            .map(|w| build_rework_budgets(w, &all_nodes, &all_edges))
            .unwrap_or_default();
        IpcResponse::Ok {
            data: serde_json::json!({
                "flow": flow,
                "orchestration_mode": orchestration_mode,
                "stale_artifacts": stale_artifacts,
                "rework_budgets": rework_budgets,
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
                "node_blocks": blocks,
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
        let mut latest_art_map: HashMap<String, zf_store::ArtifactVersionRecord> = HashMap::new();
        for a in self
            .engine
            .store()
            .list_artifact_versions(flow_id)
            .unwrap_or_default()
        {
            latest_art_map
                .entry(a.artifact_key.clone())
                .and_modify(|cur| {
                    if a.version > cur.version {
                        *cur = a.clone();
                    }
                })
                .or_insert(a);
        }
        let declared_artifacts: Vec<serde_json::Value> = nspec
            .map(|s| {
                s.artifacts
                    .iter()
                    .map(|art| {
                        let key = format!("{node_key}.{}", art.name);
                        serde_json::json!({
                            "name": art.name,
                            "artifact_key": key,
                            "type": art.artifact_type,
                            "path": art.path,
                            "description": art.description,
                            "required": art.required,
                            "review_required": art.review_required,
                            "registered_version": latest_art_map.get(&key).map(|r| r.version),
                            "template": art.template,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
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
        let last_block = self
            .engine
            .store()
            .get_node_block(flow_id, node_key)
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

        let all_nodes_for_budget = self.engine.store().list_nodes(flow_id).unwrap_or_default();
        let all_edges_for_budget = self.engine.store().list_edges(flow_id).unwrap_or_default();
        let rework_budgets = wf
            .as_ref()
            .map(|w| build_rework_budgets(w, &all_nodes_for_budget, &all_edges_for_budget))
            .unwrap_or_default();
        IpcResponse::Ok {
            data: serde_json::json!({
                "node": node,
                "parent_orchestrator": node.parent_node_key.as_deref().unwrap_or("_orchestrator"),
                "prompt_brief": nspec.and_then(|s| s.prompt_brief.clone()),
                "plan_source": nspec.and_then(|s| s.plan_source.clone()),
                "declared_artifacts": declared_artifacts,
                "deliverable_check": deliverable_check,
                "rework_budgets": rework_budgets,
                "outgoing_edges": outgoing_edges,
                "child_nodes": child_nodes,
                "last_report": last_report,
                "last_block": last_block,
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

    pub fn resolve_caller_capabilities(
        &self,
        claims: &RunTokenClaims,
    ) -> (bool, zf_contracts::agent::ResolvedCapabilityProfile) {
        if matches!(claims.role, zf_contracts::model::RunRole::Human) {
            return (
                true,
                zf_contracts::agent::ResolvedCapabilityProfile::default(),
            );
        }
        let store = self.engine.store();
        let flow = store.get_flow(&claims.flow_id).ok();
        let wf = flow
            .as_ref()
            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok());
        let node_spec = wf.as_ref().and_then(|w| {
            claims
                .node_key
                .as_deref()
                .and_then(|nk| find_node_spec(w, nk))
        });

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
                        node_spec.and_then(|ns| ns.agent.clone())
                    }
                })
            });

        let mut tools_policy = zf_contracts::agent::ToolsPolicy::default();
        if let Some(ref aid) = sess_agent_id {
            let norm = zf_contracts::agent::normalize_agent_id(aid);
            if let Ok(Some(rec)) = store.get_agent(&norm).or_else(|_| store.get_agent(aid)) {
                tools_policy = rec.tools_policy;
            } else if matches!(norm.as_str(), "orchestrator" | "sub-orchestrator" | "studio-copilot")
            {
                tools_policy.allow_shell = false;
            }
        } else if claims.role == zf_contracts::model::RunRole::Orchestrator {
            tools_policy.allow_shell = false;
        }

        let worktree_isolated = node_spec
            .is_some_and(|ns| ns.worktree == zf_contracts::dsl::WorktreeMode::Isolated);
        let node_cap = node_spec.and_then(|ns| ns.capabilities.as_ref());
        let node_iso = node_spec.and_then(|ns| ns.isolation);
        let resolved = zf_contracts::agent::ResolvedCapabilityProfile::resolve(
            &tools_policy,
            worktree_isolated,
            None,
            node_cap,
            node_iso,
        );
        let allow_shell = if node_cap.is_some_and(zf_contracts::agent::CapabilityProfile::has_shell_override)
        {
            resolved.to_legacy_allow_shell()
        } else {
            tools_policy.allow_shell
        };
        (allow_shell, resolved)
    }

    fn handle_hook_pre_tool(
        &self,
        claims: &RunTokenClaims,
        tool_name: &str,
        arguments_json: &str,
    ) -> IpcResponse {
        let flow_rec = self.engine.store().get_flow(&claims.flow_id).ok();
        // 普通对话模式保持开发自由度，仅强制拦截运行时原生提问工具，不套用工作流安全围栏或 orchestrator zf-only 限制
        if flow_rec
            .as_ref()
            .is_some_and(|f| zf_contracts::dsl::is_plain_chat_workflow_id(&f.workflow_id))
        {
            let plain_opts = zf_contracts::hook_rules::PreToolRuleOptions {
                workspace_root: Some(self.engine.workspace_root().to_path_buf()),
                disallow_native_ask: true,
                disallow_native_subagent: false,
                readonly_zeroflow: false,
                allow_shell: true,
                zf_bin: std::env::var("ZF_BIN")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                protect_secrets: false,
                forbidden_write_paths: Vec::new(),
                shell_mode: Some(zf_contracts::agent::ShellMode::Full),
                write_scope: Some(zf_contracts::agent::WriteScope::Workspace),
                stage_dir: None,
                allowed_write_paths: Vec::new(),
                extra_denied_shell_patterns: Vec::new(),
            };
            return match zf_contracts::hook_rules::evaluate_pre_tool(
                tool_name,
                arguments_json,
                &plain_opts,
            ) {
                zf_contracts::hook_rules::PreToolVerdict::Allow => IpcResponse::Ok {
                    data: serde_json::json!({ "decision": "allow" }),
                },
                zf_contracts::hook_rules::PreToolVerdict::Deny(reason) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "decision": "deny",
                        "reason": reason,
                    }),
                },
            };
        }
        let floor = flow_rec
            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok())
            .map(|wf| wf.security_floor)
            .unwrap_or_default();
        let (allow_shell, caps) = self.resolve_caller_capabilities(claims);
        let stage_dir = claims
            .node_key
            .as_deref()
            .and_then(|nk| self.engine.get_node_stage_dir(&claims.flow_id, nk));
        let mut opts = zf_contracts::hook_rules::PreToolRuleOptions {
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
            shell_mode: Some(caps.shell_mode),
            write_scope: Some(caps.write_scope),
            stage_dir,
            allowed_write_paths: caps.write_paths,
            extra_denied_shell_patterns: Vec::new(),
        };
        let zf_home = std::env::var("ZEROFLOW_HOME")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        zf_contracts::hook_rules::apply_evolution_hook_overlays(&mut opts, zf_home.as_deref());
        zf_contracts::hook_rules::apply_evolution_tool_cli_hook_overlays(
            &mut opts,
            zf_home.as_deref(),
        );
        let cap_target = claims.node_key.as_deref().unwrap_or("_orchestrator");
        zf_contracts::hook_rules::apply_evolution_capability_overlays(
            &mut opts,
            zf_home.as_deref(),
            &[cap_target, "global"],
        );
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
                    ..Default::default()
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
                let inc_code = if reason.contains("write_scope") || reason.contains("forbidden") || reason.contains("允许写入范围") {
                    "write_scope_denied"
                } else if reason.contains("敏感凭证") {
                    "secret_read_denied"
                } else if reason.contains("原生子代理") {
                    "native_subagent_blocked"
                } else if reason.contains("shell_mode") || reason.contains("zf-only") || reason.contains("只读 Shell") {
                    "shell_mode_denied"
                } else if reason.contains("探索预算") {
                    "read_budget_exceeded"
                } else if reason.contains(".zeroflow") {
                    "readonly_zeroflow_denied"
                } else if reason.contains("hook_rule overlay") {
                    "overlay_hook_denied"
                } else {
                    "harness_guard_denied"
                };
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
                    evidence_json: serde_json::json!({ "tool_name": tool_name, "event": "pre_tool", "code": inc_code }),
                    started_at: now.clone(),
                    ended_at: now,
                    ..Default::default()
                });
                let _ = self.engine.record_incident(zf_contracts::model::IncidentRecord {
                    flow_id: claims.flow_id.clone(),
                    node_key: claims.node_key.clone(),
                    category: zf_contracts::model::IncidentCategory::HarnessViolation,
                    code: inc_code.into(),
                    severity: zf_contracts::model::IncidentSeverity::Medium,
                    summary: reason.chars().take(300).collect(),
                    evidence_json: serde_json::json!({
                        "tool_name": tool_name,
                        "arguments_json": arguments_json.chars().take(500).collect::<String>(),
                    }),
                    ..Default::default()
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
            ..Default::default()
        });

        let mut completed_nodes = Vec::new();
        let mut recent_rulings = Vec::new();
        if let Ok(bundle) = self.engine.build_resume_bundle(flow_id, node_key) {
            if let Some(done) = bundle["completed_nodes_do_not_rerun"].as_array() {
                completed_nodes = done
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
            }
            if let Some(rulings) = bundle["recent_rulings"].as_array() {
                recent_rulings = rulings
                    .iter()
                    .take(5)
                    .filter_map(|r| r["summary"].as_str().map(ToString::to_string))
                    .collect();
            }
        }
        let mut missing_artifacts = Vec::new();
        if let Some(nk) = node_key {
            if let Ok(check) = self.engine.check_node_deliverables(flow_id, Some(nk), false) {
                missing_artifacts = check.missing;
            }
        }
        let rendered = render_prompt(
            PromptTemplate::PreCompact,
            &PreCompactVm {
                flow_id: flow_id.to_string(),
                node_key: node_key.unwrap_or("_orchestrator").to_string(),
                trigger: trig.to_string(),
                checkpoint_id: cp_id_opt.clone(),
                completed_nodes,
                recent_rulings,
                missing_artifacts,
            },
        )
        .text;
        let additional_context: String = rendered.chars().take(2400).collect();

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

        let is_orchestrator = matches!(claims.role, zf_contracts::model::RunRole::Orchestrator);
        let reminder_role = if is_orchestrator {
            zf_contracts::dsl::ReminderRole::Orchestrator
        } else {
            zf_contracts::dsl::ReminderRole::Executor
        };
        let scope_desc = if is_orchestrator {
            claims
                .orchestrator_scope()
                .map(|s| format!("子工作流编排 (scope=`{s}`)"))
                .unwrap_or_else(|| "顶层总编排 (root)".to_string())
        } else {
            String::new()
        };
        let ready_nodes: Vec<String> = if is_orchestrator {
            self.engine
                .store()
                .list_nodes(flow_id)
                .unwrap_or_default()
                .into_iter()
                .filter(|n| {
                    (n.status == "ready" || n.status == "reworking")
                        && n.parent_node_key.as_deref() == claims.orchestrator_scope()
                })
                .map(|n| n.node_key)
                .collect()
        } else {
            Vec::new()
        };

        let mut session_reminders = Vec::new();
        if let Some(wf) = wf_opt.as_ref() {
            for rem in &wf.session_reminders {
                if !rem.applies(reminder_role, bound_node_key, is_recovery) {
                    continue;
                }
                session_reminders.push(ReminderVm {
                    title: rem.title_or_default().to_string(),
                    content: rem.content.trim().to_string(),
                });
            }
        }

        let outputs_summary = if node_key != "_orchestrator" {
            wf_opt
                .as_ref()
                .and_then(|wf| find_node_spec(wf, node_key))
                .filter(|ns| !ns.outputs.is_empty())
                .map(|ns| {
                    ns.outputs
                        .iter()
                        .map(|o| format!("`{}`({})", o.id, o.label))
                        .collect::<Vec<_>>()
                        .join(" / ")
                })
        } else {
            None
        };

        let mut missing_artifacts = Vec::new();
        let mut required_count = 0usize;
        let mut stale_reviews = Vec::new();
        let mut missing_reviews = Vec::new();
        let mut open_threads_count = 0usize;
        if node_key != "_orchestrator" {
            if let Ok(check) = self.engine.check_node_deliverables(flow_id, Some(node_key), false) {
                missing_artifacts = check.missing;
                required_count = check.required.len();
                stale_reviews = check.stale_reviews;
                missing_reviews = check.missing_reviews;
            }
            if let Ok(threads) = self.engine.store().list_review_threads(flow_id, None) {
                open_threads_count = threads
                    .iter()
                    .filter(|t| {
                        t.artifact_key.starts_with(&format!("{node_key}."))
                            && format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                    })
                    .count();
            }
        }

        let mut completed_nodes = Vec::new();
        let mut recent_rulings = Vec::new();
        let mut deferred_minors = Vec::new();
        let mut latest_checkpoint_id = None;
        let mut latest_checkpoint_summary = None;
        let mut next_action_command = None;
        if let Ok(bundle) = self
            .engine
            .build_resume_bundle(flow_id, (node_key != "_orchestrator").then_some(node_key))
        {
            if let Some(done) = bundle["completed_nodes_do_not_rerun"].as_array() {
                completed_nodes = done
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
            }
            let ruling_limit = if is_recovery { 5 } else { 3 };
            if let Some(rulings) = bundle["recent_rulings"].as_array() {
                recent_rulings = rulings
                    .iter()
                    .take(ruling_limit)
                    .filter_map(|r| r["summary"].as_str().map(ToString::to_string))
                    .collect();
            }
            if is_recovery {
                if let Some(minors) = bundle["deferred_minors"].as_array() {
                    deferred_minors = minors
                        .iter()
                        .take(5)
                        .filter_map(|m| m["summary"].as_str().map(ToString::to_string))
                        .collect();
                }
            }
            if let Some(cp) = bundle.get("latest_checkpoint").filter(|v| !v.is_null()) {
                latest_checkpoint_id = cp["checkpoint_id"].as_str().map(ToString::to_string);
                latest_checkpoint_summary = cp["summary"].as_str().map(ToString::to_string);
            }
            next_action_command = bundle["next_recommended_action"]["command"]
                .as_str()
                .map(ToString::to_string);
        }

        let joined = render_prompt(
            PromptTemplate::SessionResume,
            &SessionResumeVm {
                mode: "session_start".into(),
                source: src_label.to_string(),
                is_recovery,
                is_orchestrator,
                scope_desc,
                flow_id: flow_id.to_string(),
                node_key: node_key.to_string(),
                ready_nodes,
                session_reminders,
                outputs_summary,
                missing_artifacts,
                required_count,
                stale_reviews,
                missing_reviews,
                open_threads_count,
                completed_nodes,
                recent_rulings,
                deferred_minors,
                latest_checkpoint_id,
                latest_checkpoint_summary,
                next_action_command,
                ..Default::default()
            },
        )
        .text;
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
        input_preview: Option<&str>,
    ) -> IpcResponse {
        let is_mutation = zf_contracts::hook_rules::is_file_mutation_tool(tool_name);
        let is_shell = zf_contracts::hook_rules::is_shell_tool(tool_name);
        let is_zf_only = is_shell
            && input_preview.is_some_and(|cmd| {
                zf_contracts::hook_rules::shell_is_zf_only_command(cmd, None)
            });

        let logged = is_error || is_mutation || is_shell;
        if logged {
            let preview: String = output_preview.chars().take(400).collect();
            let _ = self.engine.record_hook_tool_event_detailed(
                &claims.flow_id,
                claims.node_key.as_deref(),
                tool_name,
                is_error,
                &preview,
                input_preview,
                is_mutation,
                is_shell,
                is_zf_only,
            );
        }

        let mut doom_loop_action: Option<&str> = None;
        let mut doom_loop_reason: Option<String> = None;
        if let Some(nk) = claims.node_key.as_deref().filter(|k| !k.trim().is_empty() && *k != "_orchestrator") {
            if is_error {
                let verdict = self.engine.doom_loop().record_error(
                    &claims.flow_id,
                    nk,
                    tool_name,
                    output_preview,
                    &crate::doom_loop::DoomLoopConfig::default(),
                );
                match verdict {
                    crate::doom_loop::DoomLoopVerdict::Ok => {}
                    crate::doom_loop::DoomLoopVerdict::Warn { reason, .. } => {
                        doom_loop_action = Some("warn");
                        doom_loop_reason = Some(reason);
                    }
                    crate::doom_loop::DoomLoopVerdict::TriggerReset { reason, .. } => {
                        let _ = self.engine.reset_node_context_with_checkpoint(
                            &claims.flow_id,
                            Some(nk),
                            "doom_loop_reset",
                            Some(&reason),
                            Some("请在新上下文窗口中重新审视问题根因与前提"),
                        );
                        doom_loop_action = Some("reset");
                        doom_loop_reason = Some(reason);
                    }
                    crate::doom_loop::DoomLoopVerdict::CircuitBreak { reason, fingerprint, .. } => {
                        let _ = self.engine.vault().append_event_only(
                            &claims.flow_id,
                            "doom_loop_circuit_break",
                            "engine",
                            Some(nk),
                            &serde_json::json!({ "reason": reason, "tool_name": tool_name }),
                        );
                        let _ = self.engine.record_incident(zf_contracts::model::IncidentRecord {
                            flow_id: claims.flow_id.clone(),
                            node_key: Some(nk.to_string()),
                            category: zf_contracts::model::IncidentCategory::LoopPathology,
                            code: "doom_loop_repeated_error".into(),
                            severity: zf_contracts::model::IncidentSeverity::High,
                            summary: reason.chars().take(300).collect(),
                            evidence_json: serde_json::json!({
                                "tool_name": tool_name,
                                "fingerprint": fingerprint,
                            }),
                            ..Default::default()
                        });
                        let _ = self.engine.report_node_block(
                            &claims.flow_id,
                            nk,
                            &reason,
                            serde_json::json!({ "source": "doom_loop" }),
                        );
                        doom_loop_action = Some("circuit_break");
                        doom_loop_reason = Some(reason);
                    }
                }
            } else if is_mutation {
                self.engine.doom_loop().record_progress(&claims.flow_id, nk);
            }
        }

        IpcResponse::Ok {
            data: serde_json::json!({
                "logged": logged,
                "doom_loop_action": doom_loop_action,
                "doom_loop_reason": doom_loop_reason,
            }),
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

    fn handle_context(
        &self,
        claims: &RunTokenClaims,
        target_arg: Option<&str>,
        include_templates: bool,
        template_filter: Option<&str>,
    ) -> IpcResponse {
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
        // 与派发路径 `extract_user_request` 保持同一组键名，避免工作流以 `user_request` 声明输入时 `zf context` 丢失原始需求
        let user_request = ["user_request", "requirement", "bug_report", "request", "prompt"]
            .iter()
            .find_map(|key| {
                inputs_val
                    .get(*key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            });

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
                        let wants_content = include_templates
                            || template_filter
                                .map(str::trim)
                                .is_some_and(|f| !f.is_empty() && f == art.name);
                        let resolved_tpl = art.template.as_deref().map(|t| {
                            let path = self.engine.resolve_template_path_for_flow(flow_id, t);
                            if wants_content {
                                let content = std::fs::read_to_string(&path).ok();
                                serde_json::json!({
                                    "ref": t,
                                    "resolved_path": path.display().to_string(),
                                    "content": content,
                                })
                            } else {
                                serde_json::json!({
                                    "ref": t,
                                    "resolved_path": path.display().to_string(),
                                })
                            }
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
                "human_review": nspec.and_then(|n| n.review_gate.clone()),
                "prompt_brief": nspec.and_then(|n| self.engine.resolve_node_prompt_brief(flow_id, &node_key, n)),
                "outputs": node_rec.as_ref().map(|r| &r.outputs),
                "declared_artifacts": declared_artifacts,
                "deliverable_check": deliverable_check,
                "rework_budgets": build_rework_budgets(
                    &wf,
                    &self.engine.store().list_nodes(flow_id).unwrap_or_default(),
                    &self.engine.store().list_edges(flow_id).unwrap_or_default(),
                ),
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

    /// 发起提问或权限请求并阻塞等待人类裁决，直至人类提交裁决后返回结果。
    async fn handle_wait_approval(
        &self,
        claims: &RunTokenClaims,
        kind: ApprovalKind,
        payload: zf_contracts::model::ApprovalPayload,
        resume_session_id: Option<String>,
        on_approval_created: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> IpcResponse {
        let node_key = claims.node_key.as_deref().unwrap_or("_orchestrator");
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
        "blocked" => ("blocked", "任务阻断"),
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

/// 汇总所有返工边（`on_failure.rework_to` 或 `error` 边）两侧计数与剩余预算，消除声明位与计数位歧义。
fn build_rework_budgets(
    wf: &zf_contracts::dsl::WorkflowSpec,
    nodes: &[zf_store::NodeRecord],
    edges: &[zf_store::EdgeRecord],
) -> Vec<serde_json::Value> {
    let mut pairs: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    for spec in &wf.nodes {
        if let Some(fail) = spec.on_failure.as_ref() {
            if let Some(ref tgt) = fail.rework_to {
                let t = tgt.trim();
                if !t.is_empty() {
                    pairs.insert((spec.id.clone(), t.to_string()));
                }
            }
        }
    }
    for e in edges {
        if e.source_output == "error" {
            pairs.insert((e.source_key.clone(), e.target_key.clone()));
        }
    }
    pairs
        .into_iter()
        .map(|(src, tgt)| {
            let (max_reworks, _, _) =
                crate::engine::resolve_rework_policy_for_target(wf, Some(&src), &tgt);
            let src_rec = nodes.iter().find(|n| n.node_key == src || n.node_id == src);
            let tgt_rec = nodes.iter().find(|n| n.node_key == tgt || n.node_id == tgt);
            let target_rework_count = tgt_rec.map(|n| n.rework_count).unwrap_or(0);
            let target_review_rework_count = tgt_rec.map(|n| n.review_rework_count).unwrap_or(0);
            let source_rework_count = src_rec.map(|n| n.rework_count).unwrap_or(0);
            serde_json::json!({
                "source_node": src,
                "target_node": tgt,
                "max_reworks": max_reworks,
                "target_rework_count": target_rework_count,
                "target_review_rework_count": target_review_rework_count,
                "source_rework_count": source_rework_count,
                "remaining_reworks": max_reworks.saturating_sub(target_rework_count),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::model::RunRole;
    use zf_store::Store;

    #[test]
    fn handle_context_renders_dynamic_task_brief_and_lazy_loads_templates() {
        let tmp = tempfile::tempdir().unwrap();
        let tpl_path = tmp.path().join("brief-tpl.md");
        std::fs::write(&tpl_path, "# 模板正文\n## 摘要\n").unwrap();
        let store = Store::open(&tmp.path().join("ctx.db")).unwrap();
        let engine =
            WorkflowEngine::new("ws-ctx", "CTX", tmp.path(), tmp.path(), store.clone()).unwrap();

        let wf_yaml = r#"
schema: zeroflow/v1
id: ctx-dyn-demo
name: 动态上下文测试
version: 1.0.0
nodes:
  - id: start
    name: 开始
    kind: start
  - id: work
    name: 动态执行
    kind: workflow
    dynamic: true
    workflow:
      nodes:
        - id: start
          name: 开始
          kind: start
        - id: do-task
          name: 执行子任务
          kind: task
          prompt_brief: "处理 {{task.id}}（{{task.title}}），范围：{{task.inputs.scope}}，负责人：{{task.inputs.owner}}"
          artifacts:
            - name: report
              type: markdown
              path: out/report.md
              template: brief-tpl.md
        - id: end
          name: 结束
          kind: end
      edges:
        - id: sub1
          source: start
          target: do-task
        - id: sub2
          source: do-task
          target: end
  - id: end
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    target: work
  - id: e2
    source: work
    target: end
"#;
        engine
            .start_flow(
                "flow-ctx",
                wf_yaml,
                serde_json::json!({ "user_request": "验证动态上下文" }),
            )
            .unwrap();
        let mut parent = store.get_node("flow-ctx", "work").unwrap();
        parent.task_inputs_json = Some(
            serde_json::json!({
                "id": "task-42",
                "title": "清洗数据",
                "inputs": { "scope": "dataset/2026" }
            })
            .to_string(),
        );
        store.upsert_node(&parent).unwrap();
        store
            .upsert_node(&zf_store::NodeRecord {
                flow_id: "flow-ctx".into(),
                node_key: "work/t42/do-task".into(),
                parent_node_key: Some("work".into()),
                node_id: "do-task".into(),
                title: "执行子任务".into(),
                dir_rel_path: "01-work/01-t42/01-do-task".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "ready".into(),
                depends_on: vec![],
                outputs: vec![],
                active_output: None,
                agent_id: None,
                runtime_id: None,
                model_id: None,
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 1,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: None,
                finished_at: None,
            })
            .unwrap();

        let handler = EngineIpcHandler { engine };
        let claims = RunTokenClaims {
            token_id: "tok".into(),
            role: RunRole::Executor,
            workspace_id: "ws-ctx".into(),
            flow_id: "flow-ctx".into(),
            node_key: Some("work/t42/do-task".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec![],
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        };

        // 1. 默认精简模式：渲染 {{task.*}} 且清理缺失键，不内联模板全文
        let IpcResponse::Ok { data } = handler.handle_context(&claims, None, false, None) else {
            panic!("handle_context 应成功");
        };
        assert_eq!(data["user_request"], "验证动态上下文");
        assert_eq!(
            data["prompt_brief"],
            "处理 task-42（清洗数据），范围：dataset/2026，负责人：（未指定）"
        );
        assert!(data["declared_artifacts"][0]["template"].get("content").is_none());

        // 2. 指定 --template report 时按需内联正文
        let IpcResponse::Ok { data: data_tpl } =
            handler.handle_context(&claims, None, false, Some("report"))
        else {
            panic!("handle_context(template) 应成功");
        };
        assert!(data_tpl["declared_artifacts"][0]["template"]["content"]
            .as_str()
            .unwrap()
            .contains("# 模板正文"));
    }
}
