//! 确定性 `README.md` 与 `RESUME.md` 物化渲染器。

use std::collections::HashMap;

use zf_contracts::model::{ApprovalPayload, ApprovalStatus, ApprovalVerdict};

use crate::store::{
    ApprovalRecord, ArtifactVersionRecord, FlowRecord, NodeRecord, OrchestratorNoteRecord,
    StepRecord,
};

pub const NOTES_START_MARKER: &str = "<!-- ZEROFLOW:ORCHESTRATOR-NOTES:START -->";
pub const NOTES_END_MARKER: &str = "<!-- ZEROFLOW:ORCHESTRATOR-NOTES:END -->";

pub fn render_readme(
    flow: &FlowRecord,
    nodes: &[NodeRecord],
    steps: &[StepRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
    notes: &[OrchestratorNoteRecord],
) -> String {
    let mut latest_by_node: HashMap<String, Vec<String>> = HashMap::new();
    let mut latest_by_step: HashMap<String, Vec<String>> = HashMap::new();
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
    for a in best_ver.into_values() {
        let label = format!("`{}` (v{})", a.relative_path, a.version);
        if let Some(sk) = &a.step_key {
            latest_by_step.entry(sk.clone()).or_default().push(label);
        } else {
            latest_by_node
                .entry(a.node_key.clone())
                .or_default()
                .push(label);
        }
    }

    let total_runs: u32 = nodes.iter().map(|n| n.attempts).sum();
    let active_display = flow
        .active_node_key
        .as_deref()
        .unwrap_or("无");

    let mut out = String::new();
    out.push_str("<!-- ZEROFLOW:AUTO-GENERATED:HEADER -->\n");
    out.push_str(&format!(
        "# 工作流运行报告：{} (`{}`)\n\n",
        flow.workflow_name, flow.flow_id
    ));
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

    out.push_str("## 1. 节点与 Step 执行总览\n\n");
    out.push_str(
        "| 标识 | 名称 | 状态 | Agent / Runtime | 起止时间 | 运行次数 | 返工次数 | 人工次数 | 交付件 |\n",
    );
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");

    for n in nodes {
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
            "| `{}` | {} | `{}` | {} | {} | {} | {} | {} | {} |\n",
            n.node_key,
            n.title,
            n.status,
            agent_rt,
            span,
            n.attempts,
            n.rework_count,
            n.human_turns,
            arts
        ));
        for s in steps.iter().filter(|s| s.node_key == n.node_key) {
            let s_agent_rt = format!(
                "{} / {}",
                s.agent_id.as_deref().unwrap_or("-"),
                s.runtime_id.as_deref().unwrap_or("-")
            );
            let s_span = format_span(s.started_at.as_deref(), s.finished_at.as_deref());
            let s_arts = latest_by_step
                .get(&s.step_key)
                .map(|v| v.join(", "))
                .unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "| ↳ `{}` | {} | `{}` | {} | {} | {} | {} | {} | {} |\n",
                s.step_key,
                s.title,
                s.status,
                s_agent_rt,
                s_span,
                s.attempts,
                s.rework_count,
                s.human_turns,
                s_arts
            ));
        }
    }

    out.push_str("\n## 2. 人工参与与审批记录\n\n");
    if approvals.is_empty() {
        out.push_str("暂无人工参与记录。\n");
    } else {
        out.push_str("| 时间 | 节点 / Step | 类型 | 摘要 | 裁决结果 |\n");
        out.push_str("| --- | --- | --- | --- | --- |\n");
        for a in approvals {
            let target = a.step_key.as_deref().unwrap_or(&a.node_key);
            let summary = summarize_payload(&a.payload);
            let verdict_str = match (&a.status, &a.verdict) {
                (ApprovalStatus::Pending, _) => "待审批 (Pending)".to_string(),
                (ApprovalStatus::Cancelled, _) => "已取消".to_string(),
                (ApprovalStatus::Resolved, Some(v)) => summarize_verdict(v),
                (ApprovalStatus::Resolved, None) => "已处理".to_string(),
            };
            out.push_str(&format!(
                "| `{}` | `{}` | `{:?}` (`{}`) | {} | {} |\n",
                a.created_at, target, a.kind, a.approval_id, summary, verdict_str
            ));
        }
    }
    out.push_str("<!-- /ZEROFLOW:AUTO-GENERATED:HEADER -->\n\n");

    out.push_str(NOTES_START_MARKER);
    out.push_str("\n## 3. 编排决策备注（由编排 Agent 维护）\n");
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
    steps: &[StepRecord],
    artifacts: &[ArtifactVersionRecord],
    approvals: &[ApprovalRecord],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# ZeroFlow 会话恢复指南 (`{}`)\n\n", flow.flow_id));
    out.push_str("> 新会话接管本工作流时，请优先读取本文件与 `README.md`，并通过 `zf flow status` 核对实时状态。\n\n");

    out.push_str("## 1. 当前执行快照\n");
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

    let resumable_steps: Vec<&StepRecord> = steps
        .iter()
        .filter(|s| s.resume_session_id.is_some())
        .collect();
    if !resumable_steps.is_empty() {
        out.push_str("- **可复用外部 Step 会话句柄**：\n");
        for s in resumable_steps {
            out.push_str(&format!(
                "  - `{}` (`{}`): `{}`\n",
                s.step_key,
                s.status,
                s.resume_session_id.as_deref().unwrap_or("")
            ));
        }
    }

    out.push_str("\n## 2. 已登记交付件召回索引\n");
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

    let completed_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "completed")
        .map(|n| n.node_key.as_str())
        .collect();

    out.push_str("\n## 3. 新会话恢复引导指令\n");
    out.push_str(&format!(
        "1. 执行 `zf flow status --flow {}` 核对当前事件游标与实时节点状态；\n",
        flow.flow_id
    ));
    if !completed_nodes.is_empty() {
        out.push_str(&format!(
            "2. 切勿重跑已处于 `completed` 状态的节点：`{}`；\n",
            completed_nodes.join("`, `")
        ));
    } else {
        out.push_str("2. 按 DAG 就绪队列继续派发未完成节点；\n");
    }
    out.push_str(
        "3. 若存在挂起或中断的 Step，在审批解决后调用 `zf dispatch resume --target <step_key>` 唤醒续跑。\n",
    );
    out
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
        ApprovalPayload::Question { title, .. } => title.clone(),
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
    }
}

fn summarize_verdict(v: &ApprovalVerdict) -> String {
    match v {
        ApprovalVerdict::Answered { .. } => "已回答 (Answered)".into(),
        ApprovalVerdict::Dismissed { .. } => "已忽略 (Dismissed)".into(),
        ApprovalVerdict::AllowOnce => "允许本次 (AllowOnce)".into(),
        ApprovalVerdict::AllowForStep => "允许本 Step (AllowForStep)".into(),
        ApprovalVerdict::AllowForFlow => "允许本 Flow (AllowForFlow)".into(),
        ApprovalVerdict::Deny { reason } => format!("拒绝: {reason}"),
        ApprovalVerdict::Approve { .. } => "通过 (Approved)".into(),
        ApprovalVerdict::RequestChanges { summary, comments } => {
            format!("打回修改 ({} 条批注): {summary}", comments.len())
        }
        ApprovalVerdict::Comment { summary, comments } => {
            format!("评论 ({} 条批注): {summary}", comments.len())
        }
    }
}
