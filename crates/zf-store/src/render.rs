//! 确定性 `README.md` 与 `RESUME.md` 物化渲染器（工作流 / 节点层级视图，已移除 Step）。

use std::collections::HashMap;

use zf_contracts::model::{ApprovalPayload, ApprovalStatus, ApprovalVerdict};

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

    let completed_nodes: Vec<&str> = nodes
        .iter()
        .filter(|n| n.status == "completed" && n.kind != "start" && n.kind != "end")
        .map(|n| n.node_key.as_str())
        .collect();

    out.push_str("\n## 4. 新会话恢复引导指令\n");
    out.push_str(
        "1. 执行 `zf flow status --include-events` 与 `zf agent list` 核对实时节点状态与派发会话记录；\n",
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
        "3. 若需唤醒既有会话或向指定 Agent 发消息，可使用 `zf agent send --to <run_id|vendor_session_id> --message \"...\"` 或 `zf dispatch resume --target <node_key> --session <run_id>`。\n",
    );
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
