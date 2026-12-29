//! ZeroFlow v6.0 跨会话上下文工程（账本/检查点/恢复包）、全过程开发轨迹与 RSI 正则化自进化引擎。
//!
//! 借鉴：
//! - **Darwin Gödel Machine (DGM) / SICA**：外层评估门禁与可回滚版本化演进档案；
//! - **Agentic Context Engineering (ACE)**：Generator → Reflector → Curator 增量 Playbook 更新，防止上下文坍缩；
//! - **Regularized RSI (RRSI)**：Critic/Pruner 过滤无证据、过长膨胀、单案过拟合与重复补丁；
//! - **7 维度确定性轨迹诊断**：基于执行链路日志做结构化根因分析，强制 `span:`/`event:`/`thread:`/`node:` 证据引用。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::hook_rules::{HookRuleOverlayEntry, HookRuleOverlayFile, HookRuleOverlaySpec};
use zf_contracts::model::{
    ContextCheckpointRecord, DevTraceSpan, EvolutionOverlayRecord, FlowLedgerEntry,
    LedgerEntryKind, OverlayStatus, PlaybookLesson, RsiProposalRecord,
};
use zf_store::render::compute_next_recommended_action_with_artifacts;
use zf_vault::ArtifactVault;

use crate::engine::{EngineError, WorkflowEngine};

/// RSI 提案维度受控集合（7 维度）。
pub const VALID_RSI_DIMENSIONS: &[&str] = &[
    "skill_adherence",
    "plan_adherence",
    "repeated_work",
    "stumbles_and_hooks",
    "quality_and_verification",
    "context_efficiency",
    "cost_and_latency",
];

/// RSI 改进靶点受控集合（v7.0 全靶点覆盖）。
pub const VALID_RSI_PATCH_TARGETS: &[&str] = &[
    "prompt",
    "skill",
    "workflow_dsl",
    "hook_rule",
    "memory_playbook",
    "capability",
    "artifact_template",
    "tool_cli",
];

/// RSI 根因归属受控集合。
pub const VALID_RSI_ROOT_CAUSES: &[&str] = &[
    "context_pollution",
    "under_specified_prompt",
    "tool_schema_mismatch",
    "missing_guardrail",
    "loop_bound_issue",
    "model_limitation",
];

/// 正则化编辑预算上限（字节），防止单次提案大幅重写引发漂移或坍缩。
pub const RSI_MAX_PATCH_BYTES: usize = 8192;

/// 提交 RSI 提案参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiProposeParams {
    pub flow_id: String,
    pub dimension: String,
    pub patch_target: String,
    pub target_ref: String,
    pub root_cause: String,
    pub title: String,
    pub diagnosis: String,
    pub proposed_patch: String,
    pub expected_gain: String,
    #[serde(default)]
    pub regression_risk: Option<String>,
    #[serde(default)]
    pub evidence_citations: Vec<String>,
    #[serde(default)]
    pub parent_proposal_id: Option<String>,
}

/// 解析 RSI 可写持久化根目录（严格避开工作区只读 `.zeroflow/flows/`）。
pub fn resolve_rsi_home_dir(vault: &ArtifactVault) -> PathBuf {
    if let Ok(env_home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("rsi");
        }
    }
    if let Some(truth_root) = vault.truth_root() {
        if let Some(parent) = truth_root.parent() {
            return parent.join("rsi");
        }
        return truth_root.join("rsi");
    }
    vault.workspace_root().join(".zeroflow_rsi")
}

/// 解析全靶点演化覆写根目录（与 Phase 1 `prompts.rs` 的 `$ZEROFLOW_HOME/evolution/prompts/` 严格一致）。
pub fn resolve_evolution_home_dir(vault: &ArtifactVault) -> PathBuf {
    if let Ok(env_home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("evolution");
        }
    }
    let rsi_dir = resolve_rsi_home_dir(vault);
    rsi_dir
        .parent()
        .map(|p| p.join("evolution"))
        .unwrap_or_else(|| vault.workspace_root().join(".zeroflow_evolution"))
}

fn sanitize_overlay_rel_path(raw: &str) -> Result<PathBuf, EngineError> {
    let clean = raw.trim().replace('\\', "/");
    if clean.is_empty() || clean.starts_with('/') || clean.contains(':') {
        return Err(EngineError::Rejected(format!("非法演化覆写路径 `{raw}`")));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(&clean).components() {
        match comp {
            std::path::Component::Normal(s) => out.push(s),
            std::path::Component::CurDir => {}
            _ => {
                return Err(EngineError::Rejected(format!(
                    "演化覆写路径禁止包含越界段：`{raw}`"
                )));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(EngineError::Rejected(format!("非法演化覆写路径 `{raw}`")));
    }
    Ok(out)
}

fn parse_hook_rule_overlay_spec(raw: &str) -> Result<HookRuleOverlaySpec, String> {
    serde_json::from_str::<HookRuleOverlaySpec>(raw)
        .or_else(|_| zf_contracts::yaml::from_yaml_str::<HookRuleOverlaySpec>(raw))
        .map_err(|e| format!("解析 hook_rule 覆写规格失败: {e}"))
}

fn target_overlay_file_path(evo_dir: &Path, target_kind: &str, target_ref: &str) -> Result<PathBuf, EngineError> {
    let rel = sanitize_overlay_rel_path(target_ref)?;
    let subdir = match target_kind {
        "prompt" => "prompts",
        "hook_rule" => "hook_rules",
        "capability" => "capabilities",
        "skill" => "skills",
        "workflow_dsl" => "workflows",
        "artifact_template" => "templates",
        "tool_cli" => "tool_cli",
        other => other,
    };
    Ok(evo_dir.join(subdir).join(rel))
}

/// 优先从 `<home>/evolution/workflows/`（缺省读取 `ZEROFLOW_HOME`）解析合法的 `workflow_dsl` 演化覆写。
pub fn resolve_evolution_workflow_yaml(
    home_override: Option<&Path>,
    workflow_id: &str,
) -> Option<String> {
    let clean = workflow_id.trim();
    if clean.is_empty() || clean.contains("..") || clean.starts_with('/') || clean.starts_with('\\')
    {
        return None;
    }
    let owned_root = home_override.map(PathBuf::from).or_else(|| {
        std::env::var("ZEROFLOW_HOME")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    })?;
    let wf_dir = owned_root.join("evolution").join("workflows");
    if !wf_dir.is_dir() {
        return None;
    }

    let mut candidates = Vec::new();
    if let Some((ns, local)) = clean.split_once(':') {
        let ns_clean = ns.trim();
        let local_clean = local.trim();
        if !ns_clean.is_empty()
            && !local_clean.is_empty()
            && !ns_clean.contains('/')
            && !local_clean.contains('/')
        {
            candidates.push(format!("{ns_clean}/{local_clean}.zf.yaml"));
            candidates.push(format!("{ns_clean}/{local_clean}.yaml"));
            candidates.push(format!("{ns_clean}_{local_clean}.zf.yaml"));
            candidates.push(format!("{ns_clean}_{local_clean}.yaml"));
        }
    }
    candidates.push(format!("{clean}.zf.yaml"));
    candidates.push(format!("{clean}.yaml"));
    candidates.push(clean.to_string());

    for rel in candidates {
        let Ok(safe_rel) = sanitize_overlay_rel_path(&rel) else {
            continue;
        };
        let path = wf_dir.join(safe_rel);
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if parse_workflow_yaml(&raw).is_ok() {
            return Some(raw);
        }
    }
    None
}

/// 按相关标签与预算上限筛选生效的 Playbook 经验（供 `execenv` 注入 `<zeroflow_node_contract>`）。
pub fn load_active_playbook_lessons(
    rsi_dir: &Path,
    tags: &[String],
    max_items: usize,
    max_bytes: usize,
) -> Vec<PlaybookLesson> {
    let path = rsi_dir.join("playbook.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(all) = serde_json::from_str::<Vec<PlaybookLesson>>(&raw) else {
        return Vec::new();
    };
    let lowered_tags: BTreeSet<String> = tags
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut scored: Vec<(usize, PlaybookLesson)> = all
        .into_iter()
        .filter(|l| l.active)
        .map(|l| {
            let match_score = l
                .scope_tags
                .iter()
                .filter(|t| {
                    let lt = t.trim().to_ascii_lowercase();
                    lt == "*" || lt == "global" || lowered_tags.contains(&lt)
                })
                .count();
            (match_score, l)
        })
        .collect();
    // 优先相关度高、命中次数高且更新的规则
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.hit_count.cmp(&a.1.hit_count))
            .then_with(|| b.1.created_at.cmp(&a.1.created_at))
    });

    let mut selected = Vec::new();
    let mut total_bytes = 0usize;
    for (_, lesson) in scored {
        if selected.len() >= max_items {
            break;
        }
        let est_bytes = lesson.rule_title.len() + lesson.rule_body.len() + 32;
        if total_bytes + est_bytes > max_bytes && !selected.is_empty() {
            continue;
        }
        total_bytes += est_bytes;
        selected.push(lesson);
    }
    selected
}

fn render_playbook_md(lessons: &[PlaybookLesson]) -> String {
    let mut out = String::from("# ZeroFlow RSI Playbook（增量演进经验库）\n\n");
    out.push_str("> 本文件由 `zf rsi apply`（ACE Curator 模式）增量维护，严禁无证据覆写；可随时通过 `zf rsi rollback --id <proposal_id>` 回滚。\n\n");
    let active: Vec<&PlaybookLesson> = lessons.iter().filter(|l| l.active).collect();
    if active.is_empty() {
        out.push_str("暂无生效经验条目。\n");
        return out;
    }
    for l in active {
        let tags = if l.scope_tags.is_empty() {
            "global".to_string()
        } else {
            l.scope_tags.join(", ")
        };
        let cites = l.evidence_citations.join(", ");
        out.push_str(&format!(
            "## {} (`{}`)\n- 提案：`{}` | 作用域：`{}` | 命中：`{}`\n- 证据：`{}`\n\n{}\n\n",
            l.rule_title, l.lesson_id, l.proposal_id, tags, l.hit_count, cites, l.rule_body
        ));
    }
    out
}

impl WorkflowEngine {
    /// 返回当前工作空间绑定的 RSI 持久化目录。
    pub fn rsi_dir(&self) -> PathBuf {
        resolve_rsi_home_dir(self.vault())
    }

    /// 读取工作流 YAML 时优先命中演化覆写目录中的合法 `workflow_dsl` 版本，未命中则回退原文。
    pub fn resolve_workflow_yaml_with_evolution(
        &self,
        workflow_id: &str,
        fallback_yaml: &str,
    ) -> String {
        let evo_dir = resolve_evolution_home_dir(self.vault());
        let home_opt = evo_dir.parent();
        resolve_evolution_workflow_yaml(home_opt, workflow_id)
            .unwrap_or_else(|| fallback_yaml.to_string())
    }

    /// 读取与当前节点/技能匹配的生效 Playbook 经验（供编排层注入执行提示词）。
    pub fn load_playbook_lessons_for_node(
        &self,
        workflow_id: &str,
        node_key: &str,
        skills: &[String],
    ) -> Vec<PlaybookLesson> {
        let mut tags = vec![workflow_id.to_string(), node_key.to_string(), "global".into()];
        for sk in skills {
            tags.push(sk.clone());
        }
        load_active_playbook_lessons(&self.rsi_dir(), &tags, 5, 1500)
    }

    /// 追加工作流结构化账本记录并同步刷新 `LEDGER.md` / `RESUME.md` / `STATE.json`。
    #[allow(clippy::too_many_arguments)]
    pub fn add_ledger_entry(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        kind: LedgerEntryKind,
        actor: &str,
        summary: &str,
        detail: Option<&str>,
        evidence_ref: Option<&str>,
    ) -> Result<FlowLedgerEntry, EngineError> {
        let attempt = node_key
            .and_then(|nk| self.store().get_node(flow_id, nk).ok())
            .map(|n| n.attempts.max(1))
            .unwrap_or(1);
        let entry = self.store().append_ledger_entry(
            flow_id,
            node_key,
            attempt,
            kind,
            actor,
            summary.trim(),
            detail.map(str::trim).filter(|s| !s.is_empty()),
            evidence_ref.map(str::trim).filter(|s| !s.is_empty()),
        )?;
        self.vault().append_event_and_refresh(
            flow_id,
            "ledger_entry_added",
            actor,
            node_key,
            &serde_json::json!({
                "ledger_id": entry.id,
                "kind": entry.kind.as_str(),
                "summary": entry.summary,
                "evidence_ref": entry.evidence_ref,
            }),
        )?;
        Ok(entry)
    }

    /// 创建跨会话无损恢复检查点并同步刷新 `RESUME.md` / `STATE.json`。
    pub fn create_context_checkpoint(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        trigger: &str,
        summary: Option<&str>,
        next_steps: Option<&str>,
    ) -> Result<ContextCheckpointRecord, EngineError> {
        let flow = self.store().get_flow(flow_id)?;
        let nodes = self.store().list_nodes(flow_id)?;
        let artifacts = self.store().list_artifact_versions(flow_id)?;
        let approvals = self.store().list_approvals(flow_id)?;
        let sessions = self.store().list_agent_sessions(flow_id).unwrap_or_default();
        let ledger = self
            .store()
            .list_ledger_entries(flow_id, None, None, None)
            .unwrap_or_default();

        let next_action = compute_next_recommended_action_with_artifacts(
            &flow, &nodes, &artifacts, &approvals, &sessions,
        );
        let completed_nodes: Vec<String> = nodes
            .iter()
            .filter(|n| n.status == "completed" && n.kind != "start" && n.kind != "end")
            .map(|n| n.node_key.clone())
            .collect();
        let sum_text = summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                format!(
                    "自动检查点（{trigger}）：已完成 {} 个业务节点，当前局面 `{}`",
                    completed_nodes.len(),
                    next_action.situation
                )
            });

        let cp_id = format!("cp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let snapshot_json = zf_store::render::render_state_json(
            &flow, &nodes, &artifacts, &approvals, &ledger, None, &sessions,
        );

        let mut handoff = String::new();
        handoff.push_str(&format!("# 跨会话交接检查点 `{cp_id}`\n\n"));
        handoff.push_str(&format!("- 触发原因：`{trigger}` | 时间：`{now}`\n"));
        handoff.push_str(&format!("- 交接摘要：{sum_text}\n"));
        handoff.push_str(&format!(
            "- 下一步推荐：`{}`（`{}`）\n",
            next_action.action, next_action.command
        ));
        if let Some(ns) = next_steps.map(str::trim).filter(|s| !s.is_empty()) {
            handoff.push_str(&format!("- 补充交接说明：{ns}\n"));
        }
        if !completed_nodes.is_empty() {
            handoff.push_str(&format!(
                "- 严禁重跑已完成节点：`{}`\n",
                completed_nodes.join("`, `")
            ));
        }

        let cp = ContextCheckpointRecord {
            checkpoint_id: cp_id.clone(),
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            trigger: trigger.to_string(),
            summary: sum_text,
            next_action,
            snapshot_json,
            handoff_md: handoff,
            created_at: now.clone(),
        };
        self.store().insert_context_checkpoint(&cp)?;
        self.vault().refresh_flow_docs(flow_id)?;
        let _ = self.record_dev_trace_span(&DevTraceSpan {
            span_id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            agent_run_id: None,
            attempt: 1,
            span_kind: "checkpoint".into(),
            name: format!("checkpoint:{trigger}"),
            status: "ok".into(),
            runtime_id: None,
            model_id: None,
            prompt_hash: None,
            skills: Vec::new(),
            duration_ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            estimated_cost_usd: 0.0,
            input_summary: Some(cp_id),
            output_summary: Some(cp.summary.clone()),
            error_message: None,
            evidence_json: serde_json::json!({ "trigger": trigger }),
            started_at: now.clone(),
            ended_at: now,
            ..Default::default()
        });
        Ok(cp)
    }

    /// 构建完整的跨会话一键恢复数据包（供 `zf resume`、`SessionStart` Hook 与新编排会话冷启动使用）。
    pub fn build_resume_bundle(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let flow = self.store().get_flow(flow_id)?;
        let nodes = self.store().list_nodes(flow_id)?;
        let artifacts = self.store().list_artifact_versions(flow_id)?;
        let approvals = self.store().list_approvals(flow_id)?;
        let sessions = self.store().list_agent_sessions(flow_id).unwrap_or_default();
        let ledger = self
            .store()
            .list_ledger_entries(flow_id, None, None, None)
            .unwrap_or_default();
        let latest_cp = self.store().latest_context_checkpoint(flow_id).ok().flatten();
        let next_action = compute_next_recommended_action_with_artifacts(
            &flow, &nodes, &artifacts, &approvals, &sessions,
        );

        let completed_nodes: Vec<String> = nodes
            .iter()
            .filter(|n| n.status == "completed" && n.kind != "start" && n.kind != "end")
            .map(|n| n.node_key.clone())
            .collect();
        let recent_rulings: Vec<&FlowLedgerEntry> = ledger
            .iter()
            .filter(|e| e.kind == LedgerEntryKind::Ruling)
            .rev()
            .take(5)
            .collect();
        let deferred_minors: Vec<&FlowLedgerEntry> = ledger
            .iter()
            .filter(|e| e.kind == LedgerEntryKind::DeferredMinor)
            .rev()
            .take(10)
            .collect();
        let open_blockers: Vec<&FlowLedgerEntry> = ledger
            .iter()
            .filter(|e| e.kind == LedgerEntryKind::Blocker)
            .rev()
            .take(5)
            .collect();

        let mut latest_art_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for a in artifacts {
            latest_art_map.insert(
                a.artifact_key.clone(),
                serde_json::json!({
                    "artifact_key": a.artifact_key,
                    "version": a.version,
                    "path": a.relative_path,
                    "type": a.artifact_type,
                }),
            );
        }
        let open_threads: Vec<_> = self
            .store()
            .list_review_threads(flow_id, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                format!("{:?}", t.status).eq_ignore_ascii_case("Open")
                    && node_key.is_none_or(|nk| t.artifact_key.starts_with(&format!("{nk}.")))
            })
            .collect();

        Ok(serde_json::json!({
            "schema": "zeroflow-resume-bundle/v1",
            "flow_id": flow.flow_id,
            "workflow_id": flow.workflow_id,
            "workflow_name": flow.workflow_name,
            "flow_status": flow.status,
            "focus_node": node_key.or(flow.active_node_key.as_deref()),
            "next_recommended_action": next_action,
            "completed_nodes_do_not_rerun": completed_nodes,
            "recent_rulings": recent_rulings,
            "deferred_minors": deferred_minors,
            "open_blockers": open_blockers,
            "open_review_threads_count": open_threads.len(),
            "latest_checkpoint": latest_cp,
            "artifacts_index": latest_art_map.into_values().collect::<Vec<_>>(),
            "state_json_path": self.vault().flow_dir(flow_id).join("STATE.json").display().to_string(),
            "ledger_md_path": self.vault().flow_dir(flow_id).join("LEDGER.md").display().to_string(),
            "resume_md_path": self.vault().flow_dir(flow_id).join("RESUME.md").display().to_string(),
        }))
    }

    /// 持久化一条开发追踪 Span（SQLite + `journal/trajectory.jsonl`）。
    pub fn record_dev_trace_span(&self, span: &DevTraceSpan) -> Result<(), EngineError> {
        self.store().insert_dev_trace_span(span)?;
        let _ = self.vault().append_trace_span_jsonl(&span.flow_id, span);
        Ok(())
    }

    /// 构建开发过程日志摘要 JSON。
    pub fn build_journal_summary(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
    ) -> Result<serde_json::Value, EngineError> {
        let flow = self.store().get_flow(flow_id)?;
        let spans = self
            .store()
            .list_dev_trace_spans(flow_id, node_key, None, false, 0, 5000)?;
        let metrics: Vec<_> = self
            .store()
            .list_node_metrics(Some(flow_id), 2000)?
            .into_iter()
            .filter(|m| node_key.is_none_or(|nk| m.node_key == nk))
            .collect();
        let threads = self.store().list_review_threads(flow_id, None)?;
        let ledger = self
            .store()
            .list_ledger_entries(flow_id, None, node_key, None)?;

        let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
        let mut tool_errors = 0usize;
        let mut hook_blocks = 0usize;
        for s in &spans {
            *by_kind.entry(s.span_kind.clone()).or_insert(0) += 1;
            if s.span_kind == "tool_call" && s.status == "error" {
                tool_errors += 1;
            }
            if s.span_kind == "hook_decision"
                && matches!(s.status.as_str(), "blocked" | "warning")
            {
                hook_blocks += 1;
            }
        }
        let total_duration_ms: u64 = metrics.iter().map(|m| m.duration_ms).sum();
        let total_input_tokens: u64 = metrics.iter().map(|m| m.input_tokens).sum();
        let total_output_tokens: u64 = metrics.iter().map(|m| m.output_tokens).sum();
        let total_cost_usd: f64 = metrics.iter().map(|m| m.estimated_cost_usd).sum();

        Ok(serde_json::json!({
            "schema": "zeroflow-journal-summary/v1",
            "flow_id": flow.flow_id,
            "workflow_id": flow.workflow_id,
            "node_filter": node_key,
            "status": flow.status,
            "spans_count": spans.len(),
            "spans_by_kind": by_kind,
            "tool_errors": tool_errors,
            "hook_blocks_or_warnings": hook_blocks,
            "review_threads_count": threads.len(),
            "ledger_entries_count": ledger.len(),
            "total_reworks": flow.total_reworks,
            "total_human_turns": flow.total_human_turns,
            "total_duration_ms": total_duration_ms,
            "total_input_tokens": total_input_tokens,
            "total_output_tokens": total_output_tokens,
            "total_estimated_cost_usd": total_cost_usd,
            "journal_dir": self.vault().flow_dir(flow_id).join("journal").display().to_string(),
        }))
    }

    /// 物化并可选导出完整开发过程档案（`journal/DEVELOPMENT_JOURNAL.md` 与 `summary.json`）。
    pub fn export_development_journal(
        &self,
        flow_id: &str,
        out_path: Option<&Path>,
    ) -> Result<serde_json::Value, EngineError> {
        let mat = self.vault().materialize_development_journal(flow_id)?;
        let mut copied_to = None;
        if let Some(target) = out_path {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(zf_vault::VaultError::from)?;
            }
            let truth_md = self
                .vault()
                .truth_flow_dir(flow_id)
                .join("journal/DEVELOPMENT_JOURNAL.md");
            if truth_md.is_file() {
                fs::copy(&truth_md, target).map_err(zf_vault::VaultError::from)?;
                copied_to = Some(target.display().to_string());
            }
        }
        Ok(serde_json::json!({
            "flow_id": mat.flow_id,
            "journal_md_path": mat.journal_md_path,
            "summary_json_path": mat.summary_json_path,
            "trajectory_jsonl_path": mat.trajectory_jsonl_path,
            "exported_to": copied_to,
            "spans_count": mat.spans_count,
            "summary": mat.summary,
        }))
    }

    /// 7 维度确定性 RSI 轨迹分析（所有发现强制附带真实 `span:`/`event:`/`thread:`/`node:` 证据引用）。
    pub fn run_rsi_analysis(
        &self,
        flow_id: &str,
        include_spans: bool,
    ) -> Result<serde_json::Value, EngineError> {
        let flow = self.store().get_flow(flow_id)?;
        let nodes = self.store().list_nodes(flow_id)?;
        let spans = self
            .store()
            .list_dev_trace_spans(flow_id, None, None, false, 0, 5000)?;
        let events = self.store().list_events(flow_id)?;
        let metrics = self.store().list_node_metrics(Some(flow_id), 2000)?;
        let threads = self.store().list_review_threads(flow_id, None)?;
        let ledger = self
            .store()
            .list_ledger_entries(flow_id, None, None, None)?;

        let mut findings: Vec<serde_json::Value> = Vec::new();
        let mut health_score: i32 = 100;

        // 1. skill_adherence：检查未收口退出 / 缺失交付件事件
        let incomplete_evs: Vec<String> = events
            .iter()
            .filter(|e| {
                e.event_type.contains("incomplete")
                    || e.event_type == "check_failed"
                    || (e.event_type == "hook_tool_error"
                        && e.payload.to_string().contains("zf node finish"))
            })
            .map(|e| format!("event:{}", e.seq))
            .take(5)
            .collect();
        let skill_status = if incomplete_evs.is_empty() {
            "healthy"
        } else {
            health_score -= 10;
            findings.push(serde_json::json!({
                "dimension": "skill_adherence",
                "severity": "medium",
                "title": "存在未按收口规程完成的尝试",
                "suggestion": "在提示词或 Playbook 中强化交付前自检与 `zf node finish` 收口规则",
                "evidence_citations": incomplete_evs,
            }));
            "attention"
        };

        // 2. plan_adherence：检查跳过/返工/升级节点
        let rework_nodes: Vec<String> = nodes
            .iter()
            .filter(|n| n.rework_count > 0)
            .map(|n| format!("node:{}", n.node_key))
            .collect();
        let plan_status = if rework_nodes.len() <= 1 && flow.total_reworks <= 2 {
            "healthy"
        } else {
            health_score -= 12;
            findings.push(serde_json::json!({
                "dimension": "plan_adherence",
                "severity": "medium",
                "title": format!("累计返工 {} 次，涉及 {} 个节点", flow.total_reworks, rework_nodes.len()),
                "suggestion": "检查计划拆分粒度、接口契约前置确认与验收标准清晰度",
                "evidence_citations": rework_nodes,
            }));
            "attention"
        };

        // 3. repeated_work：按 (node_key, name) 统计高频重复失败工具调用
        let mut tool_fail_map: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for s in &spans {
            if s.span_kind == "tool_call" && s.status == "error" {
                let key = (
                    s.node_key.clone().unwrap_or_else(|| "flow".into()),
                    s.name.clone(),
                );
                tool_fail_map
                    .entry(key)
                    .or_default()
                    .push(format!("span:{}", s.span_id));
            }
        }
        let mut repeated_cites = Vec::new();
        for ((nk, name), cites) in tool_fail_map {
            if cites.len() >= 2 {
                repeated_cites.extend(cites.into_iter().take(3));
                findings.push(serde_json::json!({
                    "dimension": "repeated_work",
                    "severity": "high",
                    "title": format!("节点 `{nk}` 的工具 `{name}` 连续报错出现重复试错"),
                    "suggestion": "固化排查顺序或补齐前置环境校验规则至 Playbook",
                    "evidence_citations": repeated_cites.iter().take(5).cloned().collect::<Vec<_>>(),
                }));
            }
        }
        let repeated_status = if repeated_cites.is_empty() {
            "healthy"
        } else {
            health_score -= 15;
            "hotspot"
        };

        // 4. stumbles_and_hooks：统计工具报错与 Hook 拦截/告警
        let hook_cites: Vec<String> = spans
            .iter()
            .filter(|s| {
                s.span_kind == "hook_decision"
                    && matches!(s.status.as_str(), "blocked" | "warning")
            })
            .map(|s| format!("span:{}", s.span_id))
            .take(5)
            .collect();
        let stumble_cites: Vec<String> = spans
            .iter()
            .filter(|s| s.status == "error")
            .map(|s| format!("span:{}", s.span_id))
            .take(5)
            .collect();
        let stumbles_status = if hook_cites.is_empty() && stumble_cites.is_empty() {
            "healthy"
        } else {
            health_score -= if !hook_cites.is_empty() { 10 } else { 5 };
            let mut cites = hook_cites.clone();
            cites.extend(stumble_cites.iter().take(3).cloned());
            findings.push(serde_json::json!({
                "dimension": "stumbles_and_hooks",
                "severity": if !hook_cites.is_empty() { "medium" } else { "low" },
                "title": format!("检测到 {} 次 Hook 拦截/告警与 {} 次执行报错", hook_cites.len(), stumble_cites.len()),
                "suggestion": "根据真实触发原因优化提示词边界说明或补强护栏策略",
                "evidence_citations": cites,
            }));
            "attention"
        };

        // 5. quality_and_verification：统计 Blocker 批注与未关闭线程
        let thread_cites: Vec<String> = threads
            .iter()
            .filter(|t| format!("{:?}", t.severity).eq_ignore_ascii_case("Blocker"))
            .map(|t| format!("thread:{}", t.thread_id))
            .take(5)
            .collect();
        let quality_status = if thread_cites.is_empty() {
            "healthy"
        } else {
            health_score -= 10;
            findings.push(serde_json::json!({
                "dimension": "quality_and_verification",
                "severity": "medium",
                "title": format!("评审发现 {} 条阻塞级（Blocker）问题", thread_cites.len()),
                "suggestion": "将高频 Blocker 转化为执行节点前置自检清单或 Playbook 经验",
                "evidence_citations": thread_cites,
            }));
            "attention"
        };

        // 6. context_efficiency：上下文压力事件与单回合高 Token 占比
        let pressure_evs: Vec<String> = ledger
            .iter()
            .filter(|e| e.kind == LedgerEntryKind::ContextPressure)
            .map(|e| format!("ledger:{}", e.id))
            .take(5)
            .collect();
        let total_in_tok: u64 = metrics.iter().map(|m| m.input_tokens).sum();
        let total_out_tok: u64 = metrics.iter().map(|m| m.output_tokens).sum();
        let ctx_status = if pressure_evs.is_empty() && total_in_tok < 300_000 {
            "healthy"
        } else {
            health_score -= 8;
            let mut cites = pressure_evs;
            if cites.is_empty() {
                cites.push(format!("flow:{flow_id}"));
            }
            findings.push(serde_json::json!({
                "dimension": "context_efficiency",
                "severity": "medium",
                "title": format!("累计输入 Token {total_in_tok}，存在上下文膨胀风险"),
                "suggestion": "加强渐进式读取（summary/section）、瘦编排与适时检查点切分",
                "evidence_citations": cites,
            }));
            "attention"
        };

        // 7. cost_and_latency：耗时与成本热点节点
        let total_duration_ms: u64 = metrics.iter().map(|m| m.duration_ms).sum();
        let total_cost_usd: f64 = metrics.iter().map(|m| m.estimated_cost_usd).sum();
        let slowest = metrics.iter().max_by_key(|m| m.duration_ms);
        let cost_status = if total_cost_usd < 5.0 && total_duration_ms < 600_000 {
            "healthy"
        } else {
            health_score -= 8;
            let mut cites = Vec::new();
            if let Some(m) = slowest {
                cites.push(format!("node:{}", m.node_key));
            }
            findings.push(serde_json::json!({
                "dimension": "cost_and_latency",
                "severity": "low",
                "title": format!("总耗时 {total_duration_ms}ms，估算成本 ${total_cost_usd:.4}"),
                "suggestion": "对机械化子任务考虑路由至更快/更经济模型，减少无谓上下文重读",
                "evidence_citations": cites,
            }));
            "attention"
        };

        let clamped_score = health_score.clamp(0, 100);
        let mut report = serde_json::json!({
            "schema": "zeroflow-rsi-analysis/v1",
            "flow_id": flow.flow_id,
            "workflow_id": flow.workflow_id,
            "health_score": clamped_score,
            "dimensions": {
                "skill_adherence": skill_status,
                "plan_adherence": plan_status,
                "repeated_work": repeated_status,
                "stumbles_and_hooks": stumbles_status,
                "quality_and_verification": quality_status,
                "context_efficiency": ctx_status,
                "cost_and_latency": cost_status,
            },
            "metrics": {
                "spans_count": spans.len(),
                "events_count": events.len(),
                "total_reworks": flow.total_reworks,
                "total_duration_ms": total_duration_ms,
                "total_input_tokens": total_in_tok,
                "total_output_tokens": total_out_tok,
                "total_estimated_cost_usd": total_cost_usd,
            },
            "findings": findings,
        });
        if include_spans {
            report["spans"] = serde_json::to_value(spans).unwrap_or_default();
        }
        Ok(report)
    }

    /// 提交带证据引用的 RSI 改进提案（无证据直接拒绝）。
    pub fn propose_rsi(&self, params: RsiProposeParams) -> Result<RsiProposalRecord, EngineError> {
        let citations: Vec<String> = params
            .evidence_citations
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        if citations.is_empty() {
            return Err(EngineError::Rejected(
                "RSI 提案必须至少提供 1 条真实证据引用（如 span:<id> / event:<seq> / thread:<id>）"
                    .into(),
            ));
        }
        if !VALID_RSI_DIMENSIONS.contains(&params.dimension.as_str()) {
            return Err(EngineError::Rejected(format!(
                "非法 RSI 维度 `{}`，合法值：{VALID_RSI_DIMENSIONS:?}",
                params.dimension
            )));
        }
        if !VALID_RSI_PATCH_TARGETS.contains(&params.patch_target.as_str()) {
            return Err(EngineError::Rejected(format!(
                "非法改进靶点 `{}`，合法值：{VALID_RSI_PATCH_TARGETS:?}",
                params.patch_target
            )));
        }
        if !VALID_RSI_ROOT_CAUSES.contains(&params.root_cause.as_str()) {
            return Err(EngineError::Rejected(format!(
                "非法根因归属 `{}`，合法值：{VALID_RSI_ROOT_CAUSES:?}",
                params.root_cause
            )));
        }
        let flow = self.store().get_flow(&params.flow_id)?;
        let proposal_id = format!("rsi-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let critic_notes = if params.proposed_patch.len() > RSI_MAX_PATCH_BYTES {
            Some(format!(
                "exceeds_regularized_edit_budget ({} > {RSI_MAX_PATCH_BYTES} bytes)",
                params.proposed_patch.len()
            ))
        } else {
            None
        };
        let rec = RsiProposalRecord {
            proposal_id: proposal_id.clone(),
            flow_id: flow.flow_id.clone(),
            workspace_id: flow.workspace_id,
            dimension: params.dimension,
            patch_target: params.patch_target,
            target_ref: params.target_ref,
            root_cause: params.root_cause,
            title: params.title,
            diagnosis: params.diagnosis,
            proposed_patch: params.proposed_patch,
            expected_gain: params.expected_gain,
            regression_risk: params.regression_risk.unwrap_or_default(),
            evidence_citations: citations,
            critic_verdict: "pending".into(),
            critic_notes,
            eval_status: "pending".into(),
            status: "proposed".into(),
            parent_proposal_id: params.parent_proposal_id,
            rollback_snapshot: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store().upsert_rsi_proposal(&rec)?;
        let _ = self.vault().append_event_and_refresh(
            &rec.flow_id,
            "rsi_proposed",
            "rsi",
            None,
            &serde_json::json!({
                "proposal_id": rec.proposal_id,
                "dimension": rec.dimension,
                "patch_target": rec.patch_target,
                "title": rec.title,
            }),
        );
        Ok(rec)
    }

    /// 运行 Critic/Pruner 与静态验证门禁校验（校验引用真实性、编辑预算、防过拟合、防重复与 DSL 合法性）。
    pub fn verify_rsi_proposal(&self, proposal_id: &str) -> Result<RsiProposalRecord, EngineError> {
        let mut p = self.store().get_rsi_proposal(proposal_id)?;
        let spans = self
            .store()
            .list_dev_trace_spans(&p.flow_id, None, None, false, 0, 5000)
            .unwrap_or_default();
        let events = self.store().list_events(&p.flow_id).unwrap_or_default();
        let threads = self
            .store()
            .list_review_threads(&p.flow_id, None)
            .unwrap_or_default();
        let nodes = self.store().list_nodes(&p.flow_id).unwrap_or_default();
        let artifacts = self
            .store()
            .list_artifact_versions(&p.flow_id)
            .unwrap_or_default();
        let incidents = self
            .store()
            .list_incidents(None, Some(&p.flow_id), None, None, None)
            .unwrap_or_default();

        // 1. 证据真实性核验
        let mut missing_cites = Vec::new();
        for cite in &p.evidence_citations {
            let valid = if let Some(id) = cite.strip_prefix("span:") {
                spans.iter().any(|s| s.span_id == id)
            } else if let Some(iid) = cite.strip_prefix("incident:") {
                incidents.iter().any(|i| i.incident_id == iid)
            } else if let Some(seq_s) = cite.strip_prefix("event:") {
                seq_s
                    .parse::<i64>()
                    .is_ok_and(|seq| events.iter().any(|e| e.seq == seq))
            } else if let Some(tid) = cite.strip_prefix("thread:") {
                threads.iter().any(|t| t.thread_id == tid)
            } else if let Some(nk) = cite.strip_prefix("node:") {
                nodes.iter().any(|n| n.node_key == nk)
            } else if let Some(ak) = cite.strip_prefix("artifact:") {
                artifacts.iter().any(|a| a.artifact_key == ak)
            } else if let Some(fid) = cite.strip_prefix("flow:") {
                fid == p.flow_id
            } else {
                false
            };
            if !valid {
                missing_cites.push(cite.clone());
            }
        }
        if !missing_cites.is_empty() {
            p.critic_verdict = "pruned_ungrounded".into();
            p.critic_notes = Some(format!("以下证据引用在当前工作流中不存在：{missing_cites:?}"));
            p.eval_status = "failed".into();
            p.updated_at = Utc::now().to_rfc3339();
            self.store().upsert_rsi_proposal(&p)?;
            return Ok(p);
        }

        // 2. 编辑预算检查（防膨胀 / 上下文坍缩）
        if p.proposed_patch.len() > RSI_MAX_PATCH_BYTES {
            p.critic_verdict = "pruned_bloat".into();
            p.critic_notes = Some(format!(
                "补丁体积 {} 字节超过正则化预算 {RSI_MAX_PATCH_BYTES} 字节，请拆小",
                p.proposed_patch.len()
            ));
            p.eval_status = "failed".into();
            p.updated_at = Utc::now().to_rfc3339();
            self.store().upsert_rsi_proposal(&p)?;
            return Ok(p);
        }

        // 3. 防单案过拟合检查
        if p.root_cause == "model_limitation" && p.patch_target == "memory_playbook" {
            let general_hints = ["每当", "遇到", "当", "始终", "避免", "检查", "always", "never", "when"];
            let lower = p.proposed_patch.to_ascii_lowercase();
            let has_general_trigger = general_hints.iter().any(|h| lower.contains(h));
            if !has_general_trigger {
                p.critic_verdict = "pruned_overfit".into();
                p.critic_notes = Some(
                    "根因属模型能力限制且 Playbook 补丁缺乏泛化触发条件，易造成单案过拟合".into(),
                );
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }

        // 4. 防重复补丁检查
        let applied_same = self
            .store()
            .list_rsi_proposals(None, Some("applied"), Some(&p.patch_target), 200)
            .unwrap_or_default()
            .into_iter()
            .any(|old| {
                old.proposal_id != p.proposal_id
                    && old.target_ref == p.target_ref
                    && old.proposed_patch.trim() == p.proposed_patch.trim()
            });
        if applied_same {
            p.critic_verdict = "pruned_duplicate".into();
            p.critic_notes = Some("与已应用的同目标提案内容完全重复".into());
            p.eval_status = "failed".into();
            p.updated_at = Utc::now().to_rfc3339();
            self.store().upsert_rsi_proposal(&p)?;
            return Ok(p);
        }

        // 5. 若为完整工作流 DSL 提案，执行静态语法与无环 DAG 校验
        if p.patch_target == "workflow_dsl"
            && p.proposed_patch.trim_start().starts_with("schema: zeroflow/v1")
        {
            if let Err(e) = parse_workflow_yaml(&p.proposed_patch) {
                p.critic_verdict = "pass".into();
                p.critic_notes = Some(format!("workflow_dsl 静态校验失败：{e}"));
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }
        // 5b. 若为 `prompt` 提案，执行 minijinja 预编译语法校验
        if p.patch_target == "prompt" {
            if let Err(e) = zf_contracts::prompts::validate_prompt_template_syntax(
                &p.target_ref,
                &p.proposed_patch,
            ) {
                p.critic_verdict = "pass".into();
                p.critic_notes = Some(format!("prompt 模板语法校验失败：{e}"));
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }
        // 5c. 若为 `hook_rule` 提案，校验可解析为合法 HookRuleOverlaySpec
        if p.patch_target == "hook_rule" {
            if let Err(e) = parse_hook_rule_overlay_spec(&p.proposed_patch) {
                p.critic_verdict = "pass".into();
                p.critic_notes = Some(e);
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }
        // 5d. 若为 `capability` 提案，校验 JSON 格式可解析为 CapabilityProfile
        if p.patch_target == "capability" {
            if let Err(e) = serde_json::from_str::<zf_contracts::agent::CapabilityProfile>(
                &p.proposed_patch,
            ) {
                p.critic_verdict = "pass".into();
                p.critic_notes = Some(format!("capability 演化规格 JSON 校验失败：{e}"));
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }
        // 5e. 若为 `tool_cli` 提案，校验 JSON 对象可解析为 ToolCliOverlaySpec
        if p.patch_target == "tool_cli" && p.proposed_patch.trim_start().starts_with('{') {
            if let Err(e) = serde_json::from_str::<zf_contracts::hook_rules::ToolCliOverlaySpec>(
                &p.proposed_patch,
            ) {
                p.critic_verdict = "pass".into();
                p.critic_notes = Some(format!("tool_cli 演化规格 JSON 校验失败：{e}"));
                p.eval_status = "failed".into();
                p.updated_at = Utc::now().to_rfc3339();
                self.store().upsert_rsi_proposal(&p)?;
                return Ok(p);
            }
        }

        p.critic_verdict = "pass".into();
        p.critic_notes = Some("已通过证据真实性、正则化编辑预算、防过拟合与防重复门禁".into());
        p.eval_status = "verified".into();
        p.status = "verified".into();
        p.updated_at = Utc::now().to_rfc3339();
        self.store().upsert_rsi_proposal(&p)?;
        Ok(p)
    }

    /// 执行 RSI 提案状态流转（`approve` / `reject` / `apply` / `rollback`）。
    pub fn transition_rsi_proposal(
        &self,
        proposal_id: &str,
        action: &str,
        reason: Option<&str>,
        actor: &str,
    ) -> Result<RsiProposalRecord, EngineError> {
        let mut p = self.store().get_rsi_proposal(proposal_id)?;
        let act = action.trim().to_ascii_lowercase();
        let now = Utc::now().to_rfc3339();

        match act.as_str() {
            "approve" => {
                if p.eval_status != "verified" || p.critic_verdict != "pass" {
                    return Err(EngineError::Rejected(format!(
                        "提案 `{proposal_id}` 尚未通过 verify 门禁（eval={}, critic={}），禁止批准",
                        p.eval_status, p.critic_verdict
                    )));
                }
                p.status = "approved".into();
            }
            "reject" => {
                p.status = "rejected".into();
                if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
                    p.critic_notes = Some(r.to_string());
                }
            }
            "apply" => {
                if p.status != "approved" {
                    return Err(EngineError::Rejected(format!(
                        "提案 `{proposal_id}` 当前状态为 `{}`，须先 approve 后方可 apply",
                        p.status
                    )));
                }
                let rsi_dir = self.rsi_dir();
                let evo_dir = resolve_evolution_home_dir(self.vault());
                fs::create_dir_all(&rsi_dir).map_err(zf_vault::VaultError::from)?;
                fs::create_dir_all(&evo_dir).map_err(zf_vault::VaultError::from)?;

                let content_blob_hash = self
                    .vault()
                    .put_blob(p.proposed_patch.as_bytes())
                    .map_err(EngineError::Vault)?;
                let mut prev_blob_hash: Option<String> = None;

                if p.patch_target == "memory_playbook" {
                    let pb_path = rsi_dir.join("playbook.json");
                    let prev_raw = fs::read_to_string(&pb_path).unwrap_or_else(|_| "[]".into());
                    prev_blob_hash = self.vault().put_blob(prev_raw.as_bytes()).ok();
                    p.rollback_snapshot = Some(prev_raw.clone());

                    let mut lessons: Vec<PlaybookLesson> =
                        serde_json::from_str(&prev_raw).unwrap_or_default();
                    let scope_tags: Vec<String> = p
                        .target_ref
                        .split([',', ';'])
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let lesson = PlaybookLesson {
                        lesson_id: format!(
                            "les-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        ),
                        proposal_id: p.proposal_id.clone(),
                        scope_tags: if scope_tags.is_empty() {
                            vec!["global".into()]
                        } else {
                            scope_tags
                        },
                        rule_title: p.title.clone(),
                        rule_body: p.proposed_patch.clone(),
                        evidence_citations: p.evidence_citations.clone(),
                        hit_count: 0,
                        active: true,
                        created_at: now.clone(),
                    };
                    lessons.push(lesson);
                    let next_json = serde_json::to_string_pretty(&lessons)
                        .map_err(|e| EngineError::Rejected(e.to_string()))?;
                    fs::write(&pb_path, next_json.as_bytes()).map_err(zf_vault::VaultError::from)?;
                    fs::write(
                        rsi_dir.join("PLAYBOOK.md"),
                        render_playbook_md(&lessons).as_bytes(),
                    )
                    .map_err(zf_vault::VaultError::from)?;
                } else if p.patch_target == "hook_rule" {
                    let spec = parse_hook_rule_overlay_spec(&p.proposed_patch)
                        .map_err(EngineError::Rejected)?;
                    let hr_dir = evo_dir.join("hook_rules");
                    fs::create_dir_all(&hr_dir).map_err(zf_vault::VaultError::from)?;
                    let active_path = hr_dir.join("active.json");
                    let prev_raw = fs::read_to_string(&active_path).unwrap_or_default();
                    if !prev_raw.is_empty() {
                        prev_blob_hash = self.vault().put_blob(prev_raw.as_bytes()).ok();
                    }
                    let mut file_obj: HookRuleOverlayFile = if prev_raw.trim().is_empty() {
                        HookRuleOverlayFile::default()
                    } else {
                        serde_json::from_str(&prev_raw).unwrap_or_default()
                    };
                    let ov_id_preview = format!(
                        "ov-{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..10]
                    );
                    file_obj.entries.retain(|e| e.proposal_id != p.proposal_id);
                    file_obj.entries.push(HookRuleOverlayEntry {
                        overlay_id: ov_id_preview,
                        proposal_id: p.proposal_id.clone(),
                        spec,
                    });
                    let encoded = serde_json::to_string_pretty(&file_obj)
                        .map_err(|e| EngineError::Rejected(e.to_string()))?;
                    fs::write(&active_path, encoded.as_bytes())
                        .map_err(zf_vault::VaultError::from)?;
                    p.rollback_snapshot = Some(active_path.display().to_string());
                } else {
                    // prompt / capability / skill / workflow_dsl / artifact_template / tool_cli 真实落盘至 evolution/
                    let dest = target_overlay_file_path(&evo_dir, &p.patch_target, &p.target_ref)?;
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent).map_err(zf_vault::VaultError::from)?;
                    }
                    if dest.is_file() {
                        if let Ok(old_bytes) = fs::read(&dest) {
                            prev_blob_hash = self.vault().put_blob(&old_bytes).ok();
                        }
                    }
                    fs::write(&dest, p.proposed_patch.as_bytes())
                        .map_err(zf_vault::VaultError::from)?;
                    p.rollback_snapshot = Some(dest.display().to_string());
                }

                // 同步保留 applied/<proposal_id>.json / .patch.md 索引以兼容历史记录查询
                if p.patch_target != "memory_playbook" {
                    let applied_dir = rsi_dir.join("applied");
                    fs::create_dir_all(&applied_dir).map_err(zf_vault::VaultError::from)?;
                    let meta_path = applied_dir.join(format!("{}.json", p.proposal_id));
                    let patch_path = applied_dir.join(format!("{}.patch.md", p.proposal_id));
                    fs::write(
                        &patch_path,
                        format!(
                            "# RSI 补丁：`{}` (`{}`)\n\n- 目标类型：`{}`\n- 目标引用：`{}`\n- 根因：`{}`\n- 证据：{:?}\n\n{}\n",
                            p.title,
                            p.proposal_id,
                            p.patch_target,
                            p.target_ref,
                            p.root_cause,
                            p.evidence_citations,
                            p.proposed_patch
                        )
                        .as_bytes(),
                    )
                    .map_err(zf_vault::VaultError::from)?;
                    let meta_json = serde_json::to_string_pretty(&p)
                        .map_err(|e| EngineError::Rejected(e.to_string()))?;
                    fs::write(&meta_path, meta_json.as_bytes()).map_err(zf_vault::VaultError::from)?;
                }

                let next_ver = self
                    .store()
                    .next_overlay_version(&p.patch_target, &p.target_ref)
                    .unwrap_or(1);
                let overlay = EvolutionOverlayRecord {
                    overlay_id: format!("ov-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                    proposal_id: p.proposal_id.clone(),
                    target_kind: p.patch_target.clone(),
                    target_ref: p.target_ref.clone(),
                    version: next_ver,
                    content_blob_hash,
                    prev_blob_hash,
                    status: OverlayStatus::Active,
                    injected_count: 0,
                    target_metric_before: None,
                    target_metric_after: None,
                    activated_at: Some(now.clone()),
                    updated_at: now.clone(),
                };
                let _ = self.store().upsert_evolution_overlay(&overlay);
                p.status = "applied".into();
            }
            "rollback" => {
                if p.status != "applied" {
                    return Err(EngineError::Rejected(format!(
                        "提案 `{proposal_id}` 当前状态为 `{}`，仅已 apply 的提案可回滚",
                        p.status
                    )));
                }
                let rsi_dir = self.rsi_dir();
                let evo_dir = resolve_evolution_home_dir(self.vault());
                let ov_opt = self
                    .store()
                    .get_evolution_overlay_by_proposal(&p.proposal_id)
                    .ok()
                    .flatten();

                if p.patch_target == "memory_playbook" {
                    let pb_path = rsi_dir.join("playbook.json");
                    let restored_raw = p
                        .rollback_snapshot
                        .clone()
                        .unwrap_or_else(|| "[]".into());
                    let lessons: Vec<PlaybookLesson> =
                        serde_json::from_str(&restored_raw).unwrap_or_default();
                    fs::write(
                        &pb_path,
                        serde_json::to_string_pretty(&lessons)
                            .unwrap_or_else(|_| "[]".into())
                            .as_bytes(),
                    )
                    .map_err(zf_vault::VaultError::from)?;
                    fs::write(
                        rsi_dir.join("PLAYBOOK.md"),
                        render_playbook_md(&lessons).as_bytes(),
                    )
                    .map_err(zf_vault::VaultError::from)?;
                } else if p.patch_target == "hook_rule" {
                    let active_path = evo_dir.join("hook_rules").join("active.json");
                    if active_path.is_file() {
                        let raw = fs::read_to_string(&active_path).unwrap_or_default();
                        let mut file_obj: HookRuleOverlayFile =
                            serde_json::from_str(&raw).unwrap_or_default();
                        file_obj.entries.retain(|e| e.proposal_id != p.proposal_id);
                        let encoded = serde_json::to_string_pretty(&file_obj)
                            .unwrap_or_else(|_| "{\"entries\":[]}".into());
                        let _ = fs::write(&active_path, encoded.as_bytes());
                    }
                } else if let Ok(dest) =
                    target_overlay_file_path(&evo_dir, &p.patch_target, &p.target_ref)
                {
                    if let Some(prev_hash) = ov_opt.as_ref().and_then(|o| o.prev_blob_hash.as_deref())
                    {
                        if let Ok(old_bytes) = self.vault().get_blob(prev_hash) {
                            let _ = fs::write(&dest, &old_bytes);
                        } else {
                            let _ = fs::remove_file(&dest);
                        }
                    } else {
                        let _ = fs::remove_file(&dest);
                    }
                }

                if p.patch_target != "memory_playbook" {
                    let applied_dir = rsi_dir.join("applied");
                    let _ = fs::remove_file(applied_dir.join(format!("{}.json", p.proposal_id)));
                    let _ = fs::remove_file(applied_dir.join(format!("{}.patch.md", p.proposal_id)));
                }
                if let Some(mut ov) = ov_opt {
                    ov.status = OverlayStatus::RolledBack;
                    ov.updated_at = now.clone();
                    let _ = self.store().upsert_evolution_overlay(&ov);
                }
                p.status = "rolled_back".into();
            }
            other => {
                return Err(EngineError::Rejected(format!(
                    "未知 RSI 流转动作 `{other}`，仅支持 approve / reject / apply / rollback"
                )));
            }
        }

        p.updated_at = now;
        self.store().upsert_rsi_proposal(&p)?;
        let _ = self.vault().append_event_and_refresh(
            &p.flow_id,
            &format!("rsi_{act}"),
            actor,
            None,
            &serde_json::json!({
                "proposal_id": p.proposal_id,
                "status": p.status,
                "reason": reason,
            }),
        );
        Ok(p)
    }

    /// 自然选择与防腐烂淘汰：扫描注入次数已满观察窗口的 `active` 演化覆写，
    /// 若激活后同工作空间 Incident 未改善或目标指标劣化，则自动标记为 `ineffective`。
    pub fn evaluate_overlay_natural_selection(
        &self,
        min_injected_window: u64,
    ) -> Result<Vec<EvolutionOverlayRecord>, EngineError> {
        let active = self
            .store()
            .list_evolution_overlays(Some("active"), None)?;
        let ws_id = self.workspace_id();
        let all_incidents = self
            .store()
            .list_incidents(Some(ws_id), None, None, None, None)
            .unwrap_or_default();
        let now = Utc::now().to_rfc3339();
        let mut marked = Vec::new();

        for mut ov in active {
            if ov.injected_count < min_injected_window {
                continue;
            }
            let metric_worsened = match (
                ov.target_metric_before
                    .as_deref()
                    .and_then(|s| s.parse::<f64>().ok()),
                ov.target_metric_after
                    .as_deref()
                    .and_then(|s| s.parse::<f64>().ok()),
            ) {
                (Some(before), Some(after)) => after >= before,
                _ => {
                    if let Some(ref act_at) = ov.activated_at {
                        let before_cnt = all_incidents
                            .iter()
                            .filter(|i| i.created_at < *act_at)
                            .count();
                        let after_cnt = all_incidents
                            .iter()
                            .filter(|i| i.created_at >= *act_at)
                            .count();
                        after_cnt > 0 && after_cnt >= before_cnt
                    } else {
                        false
                    }
                }
            };
            if metric_worsened {
                ov.status = OverlayStatus::Ineffective;
                ov.updated_at = now.clone();
                self.store().upsert_evolution_overlay(&ov)?;
                if let Ok(prop) = self.store().get_rsi_proposal(&ov.proposal_id) {
                    let _ = self.vault().append_event_only(
                        &prop.flow_id,
                        "evolution_overlay_ineffective",
                        "engine",
                        None,
                        &serde_json::json!({
                            "overlay_id": ov.overlay_id,
                            "proposal_id": ov.proposal_id,
                            "target_kind": ov.target_kind,
                            "injected_count": ov.injected_count,
                        }),
                    );
                }
                marked.push(ov);
            }
        }
        Ok(marked)
    }
}
