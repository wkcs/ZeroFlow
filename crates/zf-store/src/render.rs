//! 确定性 `README.md` 与 `RESUME.md` 物化渲染器（工作流 / 节点层级视图，已移除 Step）。

use std::collections::HashMap;

use zf_contracts::model::{
    ApprovalPayload, ApprovalStatus, ApprovalVerdict, ContextCheckpointRecord, DevTraceSpan,
    FlowLedgerEntry, InlineCommentThread, LedgerEntryKind, NextRecommendedAction,
    NodeMetricRecord,
};

use crate::store::{
    AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, FlowRecord, NodeRecord,
    OrchestratorNoteRecord,
};

pub const NOTES_START_MARKER: &str = "<!-- ZEROFLOW:ORCHESTRATOR-NOTES:START -->";
pub const NOTES_END_MARKER: &str = "<!-- ZEROFLOW:ORCHESTRATOR-NOTES:END -->";

pub fn render_readme(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    notes: &[OrchestratorNoteRecord],
) -> String {
    let mut latest_by_node: HashMap<String, Vec<String>> = HashMap::new();
    let mut best_ver: HashMap<String, &ArtifactVersionRecord> = HashMap::new();
    for a in artifacts {
        best_ver
            .entry(a.artifact_key.clone())
            .and_modify(|cur| {
                if a.version > cur.version {
                    *cur = a;
                }
            })
            .or_insert(a);
    }
    let mut latest_artifacts: Vec<&ArtifactVersionRecord> = best_ver.values().copied().collect();
    latest_artifacts.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
    for a in &latest_artifacts {
        let label = format!("`{}` (v{})", a.relative_path, a.version);
        latest_by_node
            .entry(a.node_key.clone())
            .or_default()
            .push(label);
    }

    let total_runs: u32 = nodes.iter().map(|n| n.attempts).sum();
    let active_display = flow.active_node_key.as_deref().unwrap_or("无");

    let mut out = String::new();
    out.push_str("<!-- ZEROFLOW:AUTO-GENERATED:HEADER -->\n");
    out.push_str(&format!(
        "# 工作流运行报告：{} (`{}`)\n\n",
        flow.workflow_name, flow.flow_id
    ));
    out.push_str("> 本文件由 ZeroFlow Core (`zf` CLI) 自动维护并受只读基线保护，禁止任何 Agent 直接编辑。\n\n");
    out.push_str(&format!(
        "- **模板**：`{}@{}`\n",
        flow.workflow_id, flow.workflow_version
    ));
    out.push_str(&format!(
        "- **当前状态**：`{}`（当前活跃：`{}`）\n",
        flow.status, active_display
    ));
    out.push_str(&format!(
        "- **创建时间**：`{}` | **最近更新**：`{}`\n",
        flow.created_at, flow.updated_at
    ));
    out.push_str(&format!(
        "- **累计指标**：节点运行次数 `{}` | 返工次数 `{}` | 人工参与次数 `{}`\n\n",
        total_runs, flow.total_reworks, flow.total_human_turns
    ));

    // 1. 原始任务需求（由总编排 Agent 在 start 节点通过 `zf flow init` 登记落盘）
    out.push_str("## 1. 原始任务需求\n\n");
    render_inputs_section(&mut out, &flow.inputs_json);

    out.push_str("## 2. 节点执行总览\n\n");
    out.push_str(
        "| 节点 | 类型 | 状态 | Agent / Runtime | 输出端口 | 起止时间 | 运行 | 返工 | 交付件 |\n",
    );
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");

    for n in nodes {
        let depth = n.node_key.matches('/').count();
        let indent = if depth > 0 {
            format!("{}↳ ", "  ".repeat(depth))
        } else {
            String::new()
        };
        let kind_label = if n.is_dynamic {
            format!("{} (dynamic)", n.kind)
        } else {
            n.kind.clone()
        };
        let agent_rt = format!(
            "{} / {}",
            n.agent_id.as_deref().unwrap_or("-"),
            n.runtime_id.as_deref().unwrap_or("-")
        );
        let span = format_span(n.started_at.as_deref(), n.finished_at.as_deref());
        let arts = latest_by_node
            .get(&n.node_key)
            .map(|v| v.join(", "))
            .unwrap_or_else(|| "-".into());
        out.push_str(&format!(
            "| {}`{}` ({}) | `{}` | `{}` | {} | `{}` | {} | {} | {} | {} |\n",
            indent,
            n.node_key,
            n.title,
            kind_label,
            n.status,
            agent_rt,
            n.active_output.as_deref().unwrap_or("-"),
            span,
            n.attempts,
            n.rework_count,
            arts
        ));
    }

    out.push_str("\n## 3. 交付件清单\n\n");
    if latest_artifacts.is_empty() {
        out.push_str("暂无已登记交付件。\n");
    } else {
        out.push_str("| 交付件 Key | 最新版本 | 类型 | 相对路径 | 大小 (Bytes) | BLAKE3 | 登记者 |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for a in &latest_artifacts {
            let hash_short = &a.blake3[..12.min(a.blake3.len())];
            out.push_str(&format!(
                "| `{}` | `v{}` | `{:?}` | `{}` | {} | `{}` | `{}` |\n",
                a.artifact_key,
                a.version,
                a.artifact_type,
                a.relative_path,
                a.size_bytes,
                hash_short,
                a.registered_by
            ));
        }
    }

    out.push_str("\n## 4. 人工参与与审批记录\n\n");
    if approvals.is_empty() {
        out.push_str("暂无人工参与记录。\n");
    } else {
        out.push_str("| 时间 | 节点 | 类型 | 摘要 | 裁决结果 |\n");
        out.push_str("| --- | --- | --- | --- | --- |\n");
        for a in approvals {
            let summary = summarize_payload(&a.payload);
            let verdict_str = match (&a.status, &a.verdict) {
                (ApprovalStatus::Pending, _) => "待审批 (Pending)".to_string(),
                (ApprovalStatus::Cancelled, _) => "已取消".to_string(),
                (ApprovalStatus::Resolved, Some(v)) => summarize_verdict(v),
                (ApprovalStatus::Resolved, None) => "已处理".to_string(),
            };
            out.push_str(&format!(
                "| `{}` | `{}` | `{:?}` (`{}`) | {} | {} |\n",
                a.created_at, a.node_key, a.kind, a.approval_id, summary, verdict_str
            ));
        }
    }
    out.push_str("<!-- /ZEROFLOW:AUTO-GENERATED:HEADER -->\n\n");

    out.push_str(NOTES_START_MARKER);
    out.push_str("\n## 5. 编排决策备注（由编排 Agent 通过 `zf flow note` 维护）\n");
    if notes.is_empty() {
        out.push_str("- 暂无备注。\n");
    } else {
        for n in notes {
            out.push_str(&format!("- `[{}]` {}\n", n.created_at, n.note));
        }
    }
    out.push_str(NOTES_END_MARKER);
    out.push('\n');
    out
}

pub fn render_resume(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    agent_sessions: &[AgentSessionRecord],
) -> String {
    render_resume_with_context(flow, nodes, artifacts, approvals, agent_sessions, &[], None)
}

/// 单一确定性恢复路由引擎：依据工作流真实状态计算唯一下一步推荐动作（借鉴 GSD smart-entry 与 OpenSpec nextSteps）。
pub fn compute_next_recommended_action(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    approvals: &[ApprovalRecord],
    agent_sessions: &[AgentSessionRecord],
) -> NextRecommendedAction {
    compute_next_recommended_action_with_artifacts(flow, nodes, &[], approvals, agent_sessions)
}

/// 增强版恢复路由引擎：额外感知最新交付件 `stale` 脏标记与顶层 `end=skipped` 假死状态。
pub fn compute_next_recommended_action_with_artifacts(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    _agent_sessions: &[AgentSessionRecord],
) -> NextRecommendedAction {
    if let Some(pending) = approvals.iter().find(|a| a.status == ApprovalStatus::Pending) {
        return NextRecommendedAction {
            situation: "waiting_approval".into(),
            action: format!(
                "等待人工处理审批单 `{}`（节点 `{}`）",
                pending.approval_id, pending.node_key
            ),
            command: format!("zf approval status --id {}", pending.approval_id),
            reason: "存在阻塞中的提问、审核或权限审批单，请勿跳过或误判失败".into(),
            target_node: Some(pending.node_key.clone()),
        };
    }

    if let Some(blocked) = nodes.iter().find(|n| n.status == "blocked") {
        return NextRecommendedAction {
            situation: "blocked".into(),
            action: format!("排查阻断原因并恢复节点 `{}` ({})", blocked.node_key, blocked.title),
            command: format!(
                "zf dispatch resume --target {} --message \"<自定义唤醒提示词>\"",
                blocked.node_key
            ),
            reason: "存在被阻断的节点，须先解决阻断原因（环境问题、外部依赖或人工打断）再恢复执行，严禁直接 accept 放行或反复重试".into(),
            target_node: Some(blocked.node_key.clone()),
        };
    }

    if let Some(bad) = nodes
        .iter()
        .find(|n| matches!(n.status.as_str(), "interrupted" | "failed"))
    {
        return NextRecommendedAction {
            situation: bad.status.clone(),
            action: format!("恢复中断或失败的节点 `{}` ({})", bad.node_key, bad.title),
            command: format!(
                "zf dispatch resume --target {} --message \"<自定义唤醒提示词>\"",
                bad.node_key
            ),
            reason: "存在中断或失败节点，须先恢复或排查，严禁直接 accept 放行".into(),
            target_node: Some(bad.node_key.clone()),
        };
    }

    if let Some(rw) = nodes.iter().find(|n| n.status == "reworking") {
        return NextRecommendedAction {
            situation: "reworking".into(),
            action: format!("继续执行返工节点 `{}` ({})", rw.node_key, rw.title),
            command: format!("zf dispatch run --target {}", rw.node_key),
            reason: "节点正处于返工队列，优先完成定向修复与复验".into(),
            target_node: Some(rw.node_key.clone()),
        };
    }

    if let Some(running) = nodes
        .iter()
        .find(|n| n.status == "running" && n.kind != "start" && n.kind != "end")
    {
        return NextRecommendedAction {
            situation: "running".into(),
            action: format!("等待或检查运行中节点 `{}` ({})", running.node_key, running.title),
            command: format!("zf node info --target {}", running.node_key),
            reason: "当前已有活跃执行节点，可等待回报或查看其会话进展".into(),
            target_node: Some(running.node_key.clone()),
        };
    }

    if let Some(ready) = nodes
        .iter()
        .find(|n| n.status == "ready" && n.kind != "start" && n.kind != "end")
    {
        let has_children = nodes
            .iter()
            .any(|c| c.parent_node_key.as_deref() == Some(ready.node_key.as_str()));
        if ready.is_dynamic && !has_children {
            return NextRecommendedAction {
                situation: "ready_dynamic".into(),
                action: format!("展开动态节点 `{}` ({})", ready.node_key, ready.title),
                command: format!("zf dynamic expand --target {}", ready.node_key),
                reason: "该节点为待裂化动态容器，请先根据上游计划展开子任务".into(),
                target_node: Some(ready.node_key.clone()),
            };
        }
        return NextRecommendedAction {
            situation: "ready".into(),
            action: format!("派发就绪节点 `{}` ({})", ready.node_key, ready.title),
            command: format!("zf dispatch run --target {}", ready.node_key),
            reason: "上游前置条件已满足，可立即异步派发执行".into(),
            target_node: Some(ready.node_key.clone()),
        };
    }

    let root_end_ready = nodes.iter().any(|n| {
        n.parent_node_key.is_none()
            && n.kind == "end"
            && matches!(n.status.as_str(), "ready" | "completed")
    });
    if flow.status == "archived" {
        return NextRecommendedAction {
            situation: "archived".into(),
            action: "工作流已归档，可执行 7 维度开发复盘与 RSI 改进分析".into(),
            command: "zf rsi analyze".into(),
            reason: "复盘完整开发轨迹可沉淀改进经验，反哺后续工作流".into(),
            target_node: None,
        };
    }
    if flow.status == "completed" || root_end_ready {
        return NextRecommendedAction {
            situation: "ready_to_archive".into(),
            action: "工作流全部阶段已收敛，执行归档打包".into(),
            command: "zf flow archive --summary \"已完成全部阶段并通过验收\"".into(),
            reason: "顶层结束节点已就绪或完成，归档时将自动导出完整开发档案".into(),
            target_node: Some("end".into()),
        };
    }

    // 诊断：上游交付件更新导致已完成下游节点产物被标 stale，但节点尚未复位复验
    if flow.status == "running" && !artifacts.is_empty() {
        let mut latest_by_key: std::collections::HashMap<&str, &ArtifactVersionRecord> =
            std::collections::HashMap::new();
        for a in artifacts {
            latest_by_key
                .entry(a.artifact_key.as_str())
                .and_modify(|cur| {
                    if a.version > cur.version {
                        *cur = a;
                    }
                })
                .or_insert(a);
        }
        if let Some(stale_node) = nodes.iter().find(|n| {
            n.status == "completed"
                && latest_by_key
                    .values()
                    .any(|a| a.node_key == n.node_key && a.stale)
        }) {
            return NextRecommendedAction {
                situation: "stale_reverify".into(),
                action: format!(
                    "复验产物已过期的节点 `{}` ({})",
                    stale_node.node_key, stale_node.title
                ),
                command: format!(
                    "zf node rework --target {} --reason \"上游依赖产物已更新，需复验\"",
                    stale_node.node_key
                ),
                reason: "上游交付件已更新并将本节点旧产物标为 stale，但节点尚未复位执行".into(),
                target_node: Some(stale_node.node_key.clone()),
            };
        }
    }

    // 诊断：顶层业务节点全部已终态，但 end 仍停留在 skipped 导致 flow 未自动收敛
    if flow.status == "running" {
        let root_tasks: Vec<&NodeRecord> = nodes
            .iter()
            .filter(|n| n.parent_node_key.is_none() && n.kind != "start" && n.kind != "end")
            .collect();
        let all_root_tasks_done = !root_tasks.is_empty()
            && root_tasks
                .iter()
                .all(|n| matches!(n.status.as_str(), "completed" | "skipped"));
        let root_end_skipped = nodes.iter().any(|n| {
            n.parent_node_key.is_none() && n.kind == "end" && n.status == "skipped"
        });
        if all_root_tasks_done && root_end_skipped {
            return NextRecommendedAction {
                situation: "end_skipped_stalled".into(),
                action: "收尾节点 `end` 处于 skipped 状态导致工作流未收敛".into(),
                command: "zf flow archive --summary \"全部业务节点已完成\"".into(),
                reason: "所有任务节点已完成但 end 节点曾被分支裁剪跳过，可归档收口或检查拓扑状态"
                    .into(),
                target_node: Some("end".into()),
            };
        }
    }

    NextRecommendedAction {
        situation: flow.status.clone(),
        action: "检查工作流实时状态与事件时间线".into(),
        command: "zf flow status --include-events".into(),
        reason: "未检测到明确的阻塞或就绪节点，请先确认拓扑状态".into(),
        target_node: flow.active_node_key.clone(),
    }
}

/// 增强版跨会话恢复指南渲染器（含一键推荐下一步、已完成禁重跑清单、裁决账本与最新检查点）。
pub fn render_resume_with_context(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    agent_sessions: &[AgentSessionRecord],
    ledger: &[FlowLedgerEntry],
    latest_checkpoint: Option<&ContextCheckpointRecord>,
) -> String {
    let next_action =
        compute_next_recommended_action_with_artifacts(flow, nodes, artifacts, approvals, agent_sessions);
    let completed_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "completed" && n.kind != "start" && n.kind != "end")
        .map(|n| n.node_key.as_str())
        .collect();

    let mut out = String::new();
    out.push_str(&format!("# ZeroFlow 会话恢复指南 (`{}`)\n\n", flow.flow_id));
    out.push_str("> 任何新会话或上下文压缩后接管本工作流时，请优先读取本文件、`STATE.json` 与 `LEDGER.md`，或直接执行 `zf resume`。\n\n");

    out.push_str("## 0. 一键恢复建议（Next Recommended Action）\n");
    out.push_str(&format!("- **当前局面**：`{}`\n", next_action.situation));
    out.push_str(&format!("- **推荐动作**：{}\n", next_action.action));
    out.push_str(&format!("- **推荐命令**：`{}`\n", next_action.command));
    out.push_str(&format!("- **判断依据**：{}\n", next_action.reason));
    if !completed_nodes.is_empty() {
        out.push_str(&format!(
            "- **严禁重跑（已完成节点）**：`{}`\n",
            completed_nodes.join("`, `")
        ));
    }

    out.push_str("\n## 1. 当前执行快照\n");
    out.push_str(&format!("- **Flow 状态**：`{}`\n", flow.status));
    out.push_str(&format!(
        "- **恢复指针**：`{}`\n",
        flow.active_node_key.as_deref().unwrap_or("无活跃节点")
    ));
    if let Some(orch) = &flow.orchestrator_session_id {
        out.push_str(&format!("- **编排 Agent 会话句柄**：`{orch}`\n"));
    }

    let pending: Vec<&ApprovalRecord> = approvals
        .iter()
        .filter(|a| a.status == ApprovalStatus::Pending)
        .collect();
    if pending.is_empty() {
        out.push_str("- **待处理阻塞审批**：无\n");
    } else {
        out.push_str("- **待处理阻塞审批**：\n");
        for p in pending {
            out.push_str(&format!(
                "  - `{}` ({:?})：{}\n",
                p.approval_id,
                p.kind,
                summarize_payload(&p.payload)
            ));
        }
    }

    let resumable_nodes: Vec<&NodeRecord> = nodes
        .iter()
        .filter(|n| n.resume_session_id.is_some())
        .collect();
    if !resumable_nodes.is_empty() {
        out.push_str("- **可复用外部节点会话句柄**：\n");
        for n in resumable_nodes {
            out.push_str(&format!(
                "  - `{}` (`{}`): `{}`\n",
                n.node_key,
                n.status,
                n.resume_session_id.as_deref().unwrap_or("")
            ));
        }
    }

    if !agent_sessions.is_empty() {
        out.push_str("\n## 2. 已派发 Agent 会话登记表（用于精确恢复与点对点通信）\n\n");
        out.push_str("| Run ID | 节点 | 角色 | 派发者 (Run ID / 节点) | Runtime 会话 ID | 状态 |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- |\n");
        for s in agent_sessions {
            let dispatcher = match (&s.dispatched_by_node_key, &s.dispatched_by_run_id) {
                (Some(k), Some(r)) => format!("`{k}` (`{r}`)"),
                (Some(k), None) => format!("`{k}`"),
                (None, Some(r)) => format!("`{r}`"),
                (None, None) => "-".into(),
            };
            out.push_str(&format!(
                "| `{}` | `{}` | `{}` | {} | `{}` | `{}` |\n",
                s.run_id,
                s.node_key,
                s.role,
                dispatcher,
                s.vendor_session_id.as_deref().unwrap_or("-"),
                s.status
            ));
        }
    }

    out.push_str("\n## 3. 已登记交付件召回索引\n");
    let mut best: HashMap<String, &ArtifactVersionRecord> = HashMap::new();
    for a in artifacts {
        best.entry(a.artifact_key.clone())
            .and_modify(|cur| {
                if a.version > cur.version {
                    *cur = a;
                }
            })
            .or_insert(a);
    }
    if best.is_empty() {
        out.push_str("- 暂未登记交付件。\n");
    } else {
        let mut list: Vec<&ArtifactVersionRecord> = best.into_values().collect();
        list.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
        for a in list {
            out.push_str(&format!(
                "- `{}@v{}` -> `{}` (blake3: `{}`)\n",
                a.artifact_key,
                a.version,
                a.relative_path,
                &a.blake3[..12.min(a.blake3.len())]
            ));
        }
    }

    out.push_str("\n## 4. 新会话恢复引导指令\n");
    out.push_str(
        "1. 执行 `zf resume` 与 `zf flow status --include-events` 核对实时节点状态与下一步推荐动作；\n",
    );
    if !completed_nodes.is_empty() {
        out.push_str(&format!(
            "2. 切勿重跑已处于 `completed` 状态的节点：`{}`；\n",
            completed_nodes.join("`, `")
        ));
    } else {
        out.push_str("2. 按节点拓扑就绪队列继续派发未完成节点；\n");
    }
    out.push_str(
        "3. 若需唤醒既有会话或向指定 Agent 发消息，可使用 `zf agent send --to <run_id|vendor_session_id> --message \"...\"` 或 `zf dispatch resume --target <node_key> --session <run_id> --message \"<自定义唤醒提示词>\"`。\n",
    );

    out.push_str("\n## 5. 关键裁决与延后项（Rulings & Deferred Minors）\n");
    let rulings: Vec<&FlowLedgerEntry> = ledger
        .iter()
        .filter(|e| e.kind == LedgerEntryKind::Ruling)
        .rev()
        .take(5)
        .collect();
    let minors: Vec<&FlowLedgerEntry> = ledger
        .iter()
        .filter(|e| e.kind == LedgerEntryKind::DeferredMinor)
        .rev()
        .take(5)
        .collect();
    if rulings.is_empty() && minors.is_empty() {
        out.push_str("- 暂无关键裁决或延后项。\n");
    } else {
        for r in rulings {
            out.push_str(&format!(
                "- **[裁决]** `{}` {}: {}\n",
                r.node_key.as_deref().unwrap_or("flow"),
                r.created_at,
                r.summary
            ));
        }
        for m in minors {
            out.push_str(&format!(
                "- **[延后次要项]** `{}` {}: {}\n",
                m.node_key.as_deref().unwrap_or("flow"),
                m.created_at,
                m.summary
            ));
        }
    }

    out.push_str("\n## 6. 最新跨会话检查点（Latest Checkpoint）\n");
    if let Some(cp) = latest_checkpoint {
        out.push_str(&format!(
            "- **检查点 ID**：`{}`（触发：`{}`，时间：`{}`）\n",
            cp.checkpoint_id, cp.trigger, cp.created_at
        ));
        out.push_str(&format!("- **交接摘要**：{}\n", cp.summary));
        out.push_str(&format!("- **下一步命令**：`{}`\n", cp.next_action.command));
    } else {
        out.push_str("- 暂未生成跨会话检查点。\n");
    }
    out
}

/// 渲染结构化工作流账本 `LEDGER.md`。
pub fn render_ledger_md(flow: &FlowRecord, entries: &[FlowLedgerEntry]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# 工作流决策与恢复账本：`{}` (`{}`)\n\n",
        flow.workflow_name, flow.flow_id
    ));
    out.push_str("> 本文件由 ZeroFlow Core 自动物化，记录所有自主裁决（Rulings）、里程碑、延后次要项与升级记录，确保跨会话与压缩后零遗忘。\n\n");
    if entries.is_empty() {
        out.push_str("暂无账本记录。可使用 `zf ledger add --kind ruling --summary \"...\"` 记录。\n");
        return out;
    }

    let groups: &[(LedgerEntryKind, &str)] = &[
        (LedgerEntryKind::Ruling, "自主裁决（Rulings）"),
        (LedgerEntryKind::Blocker, "当前阻塞（Blockers）"),
        (LedgerEntryKind::Escalation, "连续返工升级（Escalations）"),
        (LedgerEntryKind::DeferredMinor, "延后次要项（Deferred Minors）"),
        (LedgerEntryKind::Milestone, "阶段里程碑（Milestones）"),
        (LedgerEntryKind::Lesson, "经验教训（Lessons）"),
        (LedgerEntryKind::Handoff, "跨会话交接（Handoffs）"),
        (LedgerEntryKind::ContextPressure, "上下文压力事件（Context Pressure）"),
    ];
    for (kind, heading) in groups {
        let items: Vec<&FlowLedgerEntry> = entries.iter().filter(|e| &e.kind == kind).collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("## {heading} ({})\n\n", items.len()));
        for e in items {
            let loc = e.node_key.as_deref().unwrap_or("flow");
            let ev = e
                .evidence_ref
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" · 证据：`{s}`"))
                .unwrap_or_default();
            out.push_str(&format!(
                "- `#{}` `[{}]` `{}` (by `{}`){ev}：{}\n",
                e.id, e.created_at, loc, e.actor, e.summary
            ));
            if let Some(d) = e.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("  > {}\n", d.replace('\n', "\n  > ")));
            }
        }
        out.push('\n');
    }
    out
}

/// 渲染机器可读状态契约 `STATE.json`（`schema: "zeroflow-state/v1"`）。
pub fn render_state_json(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    ledger: &[FlowLedgerEntry],
    latest_checkpoint: Option<&ContextCheckpointRecord>,
    agent_sessions: &[AgentSessionRecord],
) -> serde_json::Value {
    let completed_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "completed" && n.kind != "start" && n.kind != "end")
        .map(|n| n.node_key.as_str())
        .collect();
    let skipped_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "skipped")
        .map(|n| n.node_key.as_str())
        .collect();
    let ready_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "ready" && n.kind != "start" && n.kind != "end")
        .map(|n| n.node_key.as_str())
        .collect();
    let interrupted_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| matches!(n.status.as_str(), "interrupted" | "failed" | "blocked"))
        .map(|n| n.node_key.as_str())
        .collect();
    let pending_approvals: Vec<&str> = approvals
        .iter()
        .filter(|a| a.status == ApprovalStatus::Pending)
        .map(|a| a.approval_id.as_str())
        .collect();
    let rulings_count = ledger
        .iter()
        .filter(|e| e.kind == LedgerEntryKind::Ruling)
        .count();
    let deferred_minors_count = ledger
        .iter()
        .filter(|e| e.kind == LedgerEntryKind::DeferredMinor)
        .count();
    let next_action =
        compute_next_recommended_action_with_artifacts(flow, nodes, artifacts, approvals, agent_sessions);

    let mut latest_art_keys = std::collections::BTreeSet::new();
    for a in artifacts {
        latest_art_keys.insert(a.artifact_key.as_str());
    }

    serde_json::json!({
        "schema": "zeroflow-state/v1",
        "flow_id": flow.flow_id,
        "workspace_id": flow.workspace_id,
        "workflow_id": flow.workflow_id,
        "workflow_version": flow.workflow_version,
        "status": flow.status,
        "active_node_key": flow.active_node_key,
        "completed_nodes": completed_nodes,
        "skipped_nodes": skipped_nodes,
        "ready_nodes": ready_nodes,
        "interrupted_nodes": interrupted_nodes,
        "pending_approvals": pending_approvals,
        "artifacts_count": latest_art_keys.len(),
        "rulings_count": rulings_count,
        "deferred_minors_count": deferred_minors_count,
        "latest_checkpoint_id": latest_checkpoint.map(|c| c.checkpoint_id.as_str()),
        "total_reworks": flow.total_reworks,
        "total_human_turns": flow.total_human_turns,
        "next_recommended_action": next_action,
        "updated_at": flow.updated_at,
    })
}

/// 渲染完整全过程开发档案 `journal/DEVELOPMENT_JOURNAL.md`，供 AI 回顾与 RSI 证据溯源。
#[allow(clippy::too_many_arguments)]
pub fn render_development_journal_md(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    spans: &[DevTraceSpan],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    threads: &[InlineCommentThread],
    ledger: &[FlowLedgerEntry],
    metrics: &[NodeMetricRecord],
) -> String {
    let total_duration_ms: u64 = metrics.iter().map(|m| m.duration_ms).sum();
    let total_in_tok: u64 = metrics.iter().map(|m| m.input_tokens).sum();
    let total_out_tok: u64 = metrics.iter().map(|m| m.output_tokens).sum();
    let total_cost: f64 = metrics.iter().map(|m| m.estimated_cost_usd).sum();
    let hook_blocks = spans
        .iter()
        .filter(|s| s.span_kind == "hook_decision" && matches!(s.status.as_str(), "blocked" | "warning"))
        .count();
    let tool_errors = spans
        .iter()
        .filter(|s| s.span_kind == "tool_call" && s.status == "error")
        .count();

    let mut out = String::new();
    out.push_str(&format!(
        "# 全过程开发档案：`{}` (`{}`)\n\n",
        flow.workflow_name, flow.flow_id
    ));
    out.push_str("> 本档案完整记录本次开发执行的每一步 Trace Span、工具耗时与报错、Hook 安全拦截、评审打回、交付件演进与关键裁决，供复盘与 RSI 自我进化引用。\n\n");

    out.push_str("## 1. 执行指标总览\n\n");
    out.push_str(&format!("- **工作流模板**：`{}@{}` | **最终状态**：`{}`\n", flow.workflow_id, flow.workflow_version, flow.status));
    out.push_str(&format!("- **累计耗时**：`{} ms` | **总 Token**：输入 `{total_in_tok}` / 输出 `{total_out_tok}` | **估算成本**：`${total_cost:.4}`\n", total_duration_ms));
    out.push_str(&format!("- **节点返工次数**：`{}` | **人工参与次数**：`{}` | **批注线程**：`{}`\n", flow.total_reworks, flow.total_human_turns, threads.len()));
    out.push_str(&format!("- **Trace Span 总数**：`{}` | **工具报错数**：`{tool_errors}` | **Hook 拦截/告警数**：`{hook_blocks}`\n\n", spans.len()));

    out.push_str("## 2. 节点执行摘要\n\n");
    out.push_str("| 节点 | 状态 | 尝试 | 返工 | Runtime / Model | 摘要 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- |\n");
    for n in nodes {
        let sum = n.last_summary.as_deref().unwrap_or("-").replace('\n', " ");
        let short_sum: String = sum.chars().take(80).collect();
        out.push_str(&format!(
            "| `{}` ({}) | `{}` | {} | {} | `{}` / `{}` | {} |\n",
            n.node_key,
            n.title,
            n.status,
            n.attempts,
            n.rework_count,
            n.runtime_id.as_deref().unwrap_or("-"),
            n.model_id.as_deref().unwrap_or("-"),
            short_sum
        ));
    }

    out.push_str("\n## 3. 执行轨迹时间线（Trace Spans）\n\n");
    if spans.is_empty() {
        out.push_str("暂无追踪 Span。\n");
    } else {
        out.push_str("| Span ID | 节点 | 类型 | 名称 | 状态 | 耗时(ms) | Tokens(In/Out) | 摘要/错误 |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for s in spans.iter().take(200) {
            let note = s
                .error_message
                .as_deref()
                .or(s.output_summary.as_deref())
                .unwrap_or("-")
                .replace(['\n', '|'], " ");
            let short_note: String = note.chars().take(60).collect();
            out.push_str(&format!(
                "| `span:{}` | `{}` | `{}` | `{}` | `{}` | {} | {}/{} | {} |\n",
                s.span_id,
                s.node_key.as_deref().unwrap_or("-"),
                s.span_kind,
                s.name,
                s.status,
                s.duration_ms,
                s.input_tokens,
                s.output_tokens,
                short_note
            ));
        }
        if spans.len() > 200 {
            out.push_str(&format!(
                "\n> 共 {} 条 Span，完整记录见 `journal/trajectory.jsonl`。\n",
                spans.len()
            ));
        }
    }

    out.push_str("\n## 4. 错误与 Hook 审计热点\n\n");
    let hotspots: Vec<&DevTraceSpan> = spans
        .iter()
        .filter(|s| matches!(s.status.as_str(), "error" | "blocked" | "warning" | "interrupted"))
        .collect();
    if hotspots.is_empty() {
        out.push_str("- 无错误或 Hook 拦截记录。\n");
    } else {
        for h in hotspots.iter().take(50) {
            out.push_str(&format!(
                "- `span:{}` `[{}]` `{}` `{}`: {}\n",
                h.span_id,
                h.status,
                h.span_kind,
                h.name,
                h.error_message
                    .as_deref()
                    .or(h.output_summary.as_deref())
                    .unwrap_or("-")
            ));
        }
    }

    out.push_str("\n## 5. 评审与批注线程\n\n");
    if threads.is_empty() && approvals.is_empty() {
        out.push_str("- 暂无评审或审批记录。\n");
    } else {
        for t in threads {
            out.push_str(&format!(
                "- `thread:{}` `{}`@v{} `{}` L{}-{} ({:?}): {:?}\n",
                t.thread_id, t.artifact_key, t.patchset_version, t.file_path, t.line_start, t.line_end, t.severity, t.status
            ));
        }
    }

    out.push_str("\n## 6. 交付件版本演进\n\n");
    for a in artifacts {
        out.push_str(&format!(
            "- `{}`@v{} (`{:?}`) -> `{}` ({} B, blake3 `{}`)\n",
            a.artifact_key,
            a.version,
            a.artifact_type,
            a.relative_path,
            a.size_bytes,
            &a.blake3[..12.min(a.blake3.len())]
        ));
    }

    out.push_str("\n## 7. 关键裁决与延后项\n\n");
    if ledger.is_empty() {
        out.push_str("- 暂无账本记录。\n");
    } else {
        for e in ledger {
            out.push_str(&format!(
                "- `[{}]` `{}`: {}\n",
                e.kind.as_str(),
                e.node_key.as_deref().unwrap_or("flow"),
                e.summary
            ));
        }
    }
    out
}

fn render_inputs_section(out: &mut String, inputs_json: &str) {
    let parsed: serde_json::Value =
        serde_json::from_str(inputs_json).unwrap_or_else(|_| serde_json::json!({}));
    let Some(obj) = parsed.as_object() else {
        let trimmed = inputs_json.trim();
        if trimmed.is_empty() || trimmed == "{}" {
            out.push_str("待编排 Agent 在 `start` 节点通过 `zf flow init` 登记用户原始需求。\n\n");
        } else {
            out.push_str(trimmed);
            out.push_str("\n\n");
        }
        return;
    };
    if obj.is_empty() {
        out.push_str("待编排 Agent 在 `start` 节点通过 `zf flow init` 登记用户原始需求。\n\n");
        return;
    }

    let primary_keys = ["user_request", "requirement", "bug_report"];
    let primary_text = primary_keys
        .iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()).map(str::trim))
        .filter(|s| !s.is_empty());

    if let Some(req) = primary_text {
        for line in req.lines() {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }

    let mut extras: Vec<(&String, &serde_json::Value)> = obj
        .iter()
        .filter(|(k, v)| {
            if primary_keys.contains(&k.as_str()) {
                // 避免 user_request 与 requirement 内容相同时重复打印
                if let (Some(p), Some(s)) = (primary_text, v.as_str()) {
                    return s.trim() != p;
                }
                return false;
            }
            true
        })
        .collect();
    extras.sort_by(|a, b| a.0.cmp(b.0));
    if !extras.is_empty() {
        out.push_str("**附加输入参数**：\n");
        for (k, v) in extras {
            let val_s = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&format!("- `{k}`: {val_s}\n"));
        }
        out.push('\n');
    }
}

fn format_span(start: Option<&str>, end: Option<&str>) -> String {
    match (start, end) {
        (Some(s), Some(e)) => format!("{} ~ {}", short_time(s), short_time(e)),
        (Some(s), None) => format!("{} ~ -", short_time(s)),
        _ => "-".into(),
    }
}

fn short_time(iso: &str) -> &str {
    iso.get(11..19).unwrap_or(iso)
}

fn summarize_payload(payload: &ApprovalPayload) -> String {
    match payload {
        ApprovalPayload::Question { .. } => payload.display_title(),
        ApprovalPayload::Permission { title, action, .. } => format!("{title} ({action})"),
        ApprovalPayload::PlanGate { title, tasks, .. } => {
            format!("{title} ({} 子任务)", tasks.len())
        }
        ApprovalPayload::ArtifactReview {
            title,
            artifact_key,
            patchset_version,
            ..
        } => format!("{title} [{artifact_key}@v{patchset_version}]"),
        ApprovalPayload::GraphPatch {
            title,
            patch,
            ..
        } => format!("{title} ({} 项图变更)", patch.ops.len()),
    }
}

fn summarize_verdict(v: &ApprovalVerdict) -> String {
    match v {
        ApprovalVerdict::Answered { .. } => "已回答 (Answered)".into(),
        ApprovalVerdict::Dismissed { .. } => "已忽略 (Dismissed)".into(),
        ApprovalVerdict::AllowOnce => "允许本次 (AllowOnce)".into(),
        ApprovalVerdict::AllowForNode => "允许本节点 (AllowForNode)".into(),
        ApprovalVerdict::AllowForFlow => "允许本 Flow (AllowForFlow)".into(),
        ApprovalVerdict::Deny { reason } => format!("拒绝: {reason}"),
        ApprovalVerdict::Approve { .. } => "通过 (Approved)".into(),
        ApprovalVerdict::ApprovePlan { tasks, .. } => {
            format!("调整并点燃子图 ({} 子任务)", tasks.len())
        }
        ApprovalVerdict::RequestChanges { summary, comments } => {
            format!("打回修改 ({} 条批注): {summary}", comments.len())
        }
        ApprovalVerdict::Comment { summary, comments } => {
            format!("评论 ({} 条批注): {summary}", comments.len())
        }
    }
}
