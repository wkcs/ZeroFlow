//! ZeroFlow v7.0 Phase 4 可维可测引擎：
//! - 离线确定性重放（`replay_flow`，零 Token 成本）
//! - 故障 / 交付件转 Eval 用例与 Before/After 回归评测（`export_eval_from_incident` / `export_eval_from_artifact` / `run_eval_suite`）
//! - 跨 Flow 统一审计聚合（`fleet_audit`）

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::hook_rules::{
    apply_evolution_hook_overlays, evaluate_pre_tool, HookRuleOverlayEntry, HookRuleOverlayFile,
    HookRuleOverlaySpec, PreToolRuleOptions, PreToolVerdict,
};
use zf_contracts::model::{
    CommentSeverity, EvalCaseRecord, IncidentCategory,
};
use zf_contracts::prompts::{render_prompt_with_home, NodeContractVm, PromptTemplate};

use crate::engine::{EngineError, WorkflowEngine};

/// 离线确定性重放报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowReplayReport {
    pub flow_id: String,
    pub workflow_id: String,
    pub events_replayed: usize,
    pub verified_blobs: usize,
    pub missing_blobs: Vec<String>,
    pub incidents_count: usize,
    pub final_status_expected: String,
    pub final_status_replayed: String,
    pub divergences: Vec<String>,
    pub passed: bool,
}

/// 单条 Eval 用例对比结果（Baseline vs Candidate Overlay）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseOutcome {
    pub case_id: String,
    pub title: String,
    pub baseline_passed: bool,
    pub candidate_passed: bool,
    pub detail: String,
}

/// Eval 回归套件 Before/After 对比报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalSuiteReport {
    pub total_cases: usize,
    pub baseline_passed: usize,
    pub candidate_passed: usize,
    pub fixed_cases: Vec<String>,
    pub regressed_cases: Vec<String>,
    pub candidate_overlay_id: Option<String>,
    pub cases: Vec<EvalCaseOutcome>,
}

/// 跨 Flow 统一审计筛选条件。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FleetAuditFilter {
    pub workspace_id: Option<String>,
    pub workflow_id: Option<String>,
    pub model_id: Option<String>,
    pub template_version: Option<String>,
    pub category: Option<String>,
}

/// Top-N Incident 排行条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncidentTopItem {
    pub category: String,
    pub code: String,
    pub count: usize,
}

/// 按模型或模板版本聚合的质量指标。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupAuditMetric {
    pub key: String,
    pub incidents_count: usize,
    pub artifact_versions_count: usize,
    pub avg_revisions: f64,
}

/// 跨 Flow 统一审计报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetAuditReport {
    pub flows_count: usize,
    pub nodes_total: usize,
    pub node_first_pass_rate: f64,
    pub artifacts_total: usize,
    pub artifact_first_pass_rate: f64,
    pub avg_artifact_versions: f64,
    pub total_incidents: usize,
    pub top_incidents: Vec<IncidentTopItem>,
    pub by_model: Vec<GroupAuditMetric>,
    pub by_template_version: Vec<GroupAuditMetric>,
    pub active_overlays_count: usize,
    pub ineffective_overlays_count: usize,
}

/// 零 Token 离线确定性重放指定工作流的事件流与黑匣子 Blob 完整性。
pub fn replay_flow(engine: &WorkflowEngine, flow_id: &str) -> Result<FlowReplayReport, EngineError> {
    let store = engine.store();
    let flow = store.get_flow(flow_id)?;
    let mut divergences = Vec::new();

    if let Err(e) = parse_workflow_yaml(&flow.workflow_yaml) {
        divergences.push(format!("workflow.yaml 解析或 DAG 校验失败: {e}"));
    }

    let events = store.list_events(flow_id)?;
    let spans = store.list_dev_trace_spans(flow_id, None, None, false, 0, 5000)?;
    let incidents = store.list_incidents(None, Some(flow_id), None, None, None)?;

    // 1. 校验黑匣子 Blob 引用完整性
    let mut verified_blobs = 0usize;
    let mut missing_blobs = Vec::new();
    let mut seen_hashes = HashSet::new();
    for sp in &spans {
        for hash_opt in [&sp.prompt_blob_hash, &sp.user_prompt_blob_hash] {
            if let Some(h) = hash_opt.as_deref().filter(|s| !s.trim().is_empty()) {
                if !seen_hashes.insert(h.to_string()) {
                    continue;
                }
                if engine.vault().has_blob(h) {
                    verified_blobs += 1;
                } else {
                    missing_blobs.push(h.to_string());
                }
            }
        }
    }
    if !missing_blobs.is_empty() {
        divergences.push(format!("缺失 {} 个黑匣子 Blob 对象", missing_blobs.len()));
    }

    // 2. 在内存镜像中重放关键事件流校验状态机一致性
    let mut sim_flow_status = "pending".to_string();
    let mut sim_nodes: HashMap<String, String> = HashMap::new();
    for ev in &events {
        match ev.event_type.as_str() {
            "flow_started" | "flow_initialized" => {
                sim_flow_status = "running".into();
            }
            "flow_completed" => {
                sim_flow_status = "completed".into();
            }
            "flow_archived" => {
                sim_flow_status = "archived".into();
            }
            "flow_cancelled" => {
                sim_flow_status = "cancelled".into();
            }
            "flow_status_updated" => {
                if let Some(to) = ev.payload.get("to").and_then(|v| v.as_str()) {
                    sim_flow_status = to.to_string();
                }
            }
            "node_started" | "node_dispatched" => {
                if let Some(ref nk) = ev.node_key {
                    sim_nodes.insert(nk.clone(), "running".into());
                }
            }
            "node_completed" => {
                if let Some(ref nk) = ev.node_key {
                    sim_nodes.insert(nk.clone(), "completed".into());
                }
            }
            "node_blocked" => {
                if let Some(ref nk) = ev.node_key {
                    sim_nodes.insert(nk.clone(), "blocked".into());
                }
            }
            _ => {}
        }
    }
    // 兼容由引擎直接改库完成但未补发单独 flow_started 事件的流
    let final_status_replayed = if events.is_empty() {
        flow.status.clone()
    } else if sim_flow_status == "pending" && flow.status == "running" {
        "running".into()
    } else {
        sim_flow_status
    };

    if matches!(flow.status.as_str(), "completed" | "archived")
        && final_status_replayed != flow.status
    {
        divergences.push(format!(
            "终态不一致：数据库={}，重放={final_status_replayed}",
            flow.status
        ));
    }

    let passed = divergences.is_empty();
    Ok(FlowReplayReport {
        flow_id: flow_id.to_string(),
        workflow_id: flow.workflow_id,
        events_replayed: events.len(),
        verified_blobs,
        missing_blobs,
        incidents_count: incidents.len(),
        final_status_expected: flow.status,
        final_status_replayed,
        divergences,
        passed,
    })
}

/// 将指定 `Incident` 导出为可回归评测的 `EvalCaseRecord`。
pub fn export_eval_from_incident(
    engine: &WorkflowEngine,
    incident_id: &str,
) -> Result<EvalCaseRecord, EngineError> {
    let inc = engine.store().get_incident(incident_id)?;
    let input_bytes = serde_json::to_vec_pretty(&inc.evidence_json)
        .unwrap_or_else(|_| b"{}".to_vec());
    let input_blob_hash = engine.vault().put_blob(&input_bytes)?;

    let assertions = if inc.category == IncidentCategory::HarnessViolation {
        let tool_name = inc
            .evidence_json
            .get("tool_name")
            .and_then(|v| v.as_str())
            .unwrap_or("Bash");
        let args = inc
            .evidence_json
            .get("arguments_json")
            .and_then(|v| v.as_str())
            .unwrap_or("{}");
        serde_json::json!({
            "kind": "hook_pre_tool",
            "tool_name": tool_name,
            "arguments_json": args,
            "expect_decision": "deny",
        })
    } else {
        serde_json::json!({
            "kind": "forbid_incident_code",
            "code": inc.code,
            "category": inc.category.as_str(),
        })
    };

    let ec = EvalCaseRecord {
        case_id: format!("eval-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        source_incident_id: Some(inc.incident_id.clone()),
        source_artifact_key: inc.artifact_key.clone(),
        workflow_id: inc.workflow_id.clone(),
        node_id: inc.node_key.clone().unwrap_or_else(|| "_orchestrator".into()),
        title: format!("[{}] {}", inc.code, inc.summary.chars().take(60).collect::<String>()),
        input_blob_hash,
        expected_blob_hash: None,
        assertions,
        active: true,
        created_at: Utc::now().to_rfc3339(),
    };
    engine.store().upsert_eval_case(&ec)?;
    Ok(ec)
}

/// 将指定交付件的初版 `v1` 与最新终版 `vN`（及 Gerrit Blocker 批注）导出为 Golden Eval 用例。
pub fn export_eval_from_artifact(
    engine: &WorkflowEngine,
    flow_id: &str,
    artifact_key: &str,
) -> Result<EvalCaseRecord, EngineError> {
    let flow = engine.store().get_flow(flow_id)?;
    let mut versions: Vec<_> = engine
        .store()
        .list_artifact_versions(flow_id)?
        .into_iter()
        .filter(|a| a.artifact_key == artifact_key)
        .collect();
    versions.sort_by_key(|a| a.version);
    if versions.is_empty() {
        return Err(EngineError::Rejected(format!(
            "工作流 `{flow_id}` 中找不到交付件 `{artifact_key}`"
        )));
    }
    let first = versions.first().unwrap();
    let latest = versions.last().unwrap();

    let v1_text = engine
        .vault()
        .read_version_payload(flow_id, first)
        .unwrap_or_default();
    let vn_text = engine
        .vault()
        .read_version_payload(flow_id, latest)
        .unwrap_or_default();
    let input_blob_hash = engine.vault().put_blob(v1_text.as_bytes())?;
    let expected_blob_hash = engine.vault().put_blob(vn_text.as_bytes())?;

    let required_headings: Vec<String> = vn_text
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.starts_with('#') {
                let h = t.trim_start_matches('#').trim();
                (!h.is_empty()).then(|| h.to_string())
            } else {
                None
            }
        })
        .collect();
    let blocker_count = engine
        .store()
        .list_review_threads(flow_id, Some(artifact_key))
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.severity == CommentSeverity::Blocker)
        .count();

    let ec = EvalCaseRecord {
        case_id: format!("eval-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        source_incident_id: None,
        source_artifact_key: Some(artifact_key.to_string()),
        workflow_id: flow.workflow_id,
        node_id: latest.node_key.clone(),
        title: format!(
            "交付件 `{artifact_key}` (v{} -> v{}) 质量基准",
            first.version, latest.version
        ),
        input_blob_hash,
        expected_blob_hash: Some(expected_blob_hash),
        assertions: serde_json::json!({
            "kind": "artifact_quality",
            "required_headings": required_headings,
            "blocker_count": blocker_count,
            "initial_version": first.version,
            "final_version": latest.version,
        }),
        active: true,
        created_at: Utc::now().to_rfc3339(),
    };
    engine.store().upsert_eval_case(&ec)?;
    Ok(ec)
}

/// 在隔离临时目录中对活跃 Eval 用例执行 Baseline vs Candidate Overlay 确定性对比评测。
pub fn run_eval_suite(
    engine: &WorkflowEngine,
    workflow_id: Option<&str>,
    candidate_overlay_id: Option<&str>,
) -> Result<EvalSuiteReport, EngineError> {
    let cases = engine.store().list_eval_cases(workflow_id, true)?;
    let base_tmp = tempfile_like_dir("base");
    let cand_tmp = tempfile_like_dir("cand");
    let _ = fs::create_dir_all(&base_tmp);
    let _ = fs::create_dir_all(&cand_tmp);

    if let Some(oid) = candidate_overlay_id {
        let ov = engine.store().get_evolution_overlay(oid)?;
        let content = engine.vault().get_blob_utf8(&ov.content_blob_hash)?;
        materialize_overlay_into_home(&cand_tmp, &ov.target_kind, &ov.target_ref, &ov.overlay_id, &ov.proposal_id, &content);
    }

    let mut outcomes = Vec::with_capacity(cases.len());
    let mut baseline_passed = 0usize;
    let mut candidate_passed = 0usize;
    let mut fixed_cases = Vec::new();
    let mut regressed_cases = Vec::new();

    for ec in &cases {
        let b_ok = evaluate_single_case(engine, ec, &base_tmp);
        let c_ok = evaluate_single_case(engine, ec, &cand_tmp);
        if b_ok {
            baseline_passed += 1;
        }
        if c_ok {
            candidate_passed += 1;
        }
        if !b_ok && c_ok {
            fixed_cases.push(ec.case_id.clone());
        } else if b_ok && !c_ok {
            regressed_cases.push(ec.case_id.clone());
        }
        outcomes.push(EvalCaseOutcome {
            case_id: ec.case_id.clone(),
            title: ec.title.clone(),
            baseline_passed: b_ok,
            candidate_passed: c_ok,
            detail: format!("baseline={b_ok} candidate={c_ok}"),
        });
    }

    let _ = fs::remove_dir_all(&base_tmp);
    let _ = fs::remove_dir_all(&cand_tmp);

    Ok(EvalSuiteReport {
        total_cases: cases.len(),
        baseline_passed,
        candidate_passed,
        fixed_cases,
        regressed_cases,
        candidate_overlay_id: candidate_overlay_id.map(ToString::to_string),
        cases: outcomes,
    })
}

fn tempfile_like_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "zf-eval-{tag}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..10]
    ))
}

fn materialize_overlay_into_home(
    home: &Path,
    target_kind: &str,
    target_ref: &str,
    overlay_id: &str,
    proposal_id: &str,
    content: &str,
) {
    match target_kind {
        "hook_rule" => {
            let spec: HookRuleOverlaySpec = serde_json::from_str(content)
                .or_else(|_| zf_contracts::yaml::from_yaml_str(content))
                .unwrap_or_default();
            let dir = home.join("evolution").join("hook_rules");
            let _ = fs::create_dir_all(&dir);
            let file_obj = HookRuleOverlayFile {
                entries: vec![HookRuleOverlayEntry {
                    overlay_id: overlay_id.into(),
                    proposal_id: proposal_id.into(),
                    spec,
                }],
            };
            if let Ok(encoded) = serde_json::to_string_pretty(&file_obj) {
                let _ = fs::write(dir.join("active.json"), encoded);
            }
        }
        "prompt" => {
            let dest = home.join("evolution").join("prompts").join(target_ref);
            if let Some(parent) = dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(dest, content);
        }
        _ => {}
    }
}

fn evaluate_single_case(engine: &WorkflowEngine, ec: &EvalCaseRecord, home: &Path) -> bool {
    let kind = ec
        .assertions
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match kind {
        "hook_pre_tool" => {
            let tool = ec
                .assertions
                .get("tool_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Bash");
            let args = ec
                .assertions
                .get("arguments_json")
                .and_then(|v| v.as_str())
                .unwrap_or("{}");
            let expect = ec
                .assertions
                .get("expect_decision")
                .and_then(|v| v.as_str())
                .unwrap_or("deny");
            let mut opts = PreToolRuleOptions {
                workspace_root: Some(engine.workspace_root().to_path_buf()),
                ..Default::default()
            };
            apply_evolution_hook_overlays(&mut opts, Some(home));
            let verdict = evaluate_pre_tool(tool, args, &opts);
            let is_deny = matches!(verdict, PreToolVerdict::Deny(_));
            if expect == "deny" { is_deny } else { !is_deny }
        }
        "prompt_strict_render" => {
            let tpl = PromptTemplate::NodeContract;
            let rendered = render_prompt_with_home(
                Some(home),
                tpl,
                &NodeContractVm {
                    has_contract: true,
                    flow_id: "eval-f".into(),
                    node_key: ec.node_id.clone(),
                    node_title: "Eval".into(),
                    node_kind: "task".into(),
                    role_label: "executor".into(),
                    allow_shell: true,
                    allow_file_write: true,
                    ..Default::default()
                },
            );
            let must_contain = ec
                .assertions
                .get("must_contain")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            must_contain.iter().all(|x| {
                x.as_str()
                    .is_none_or(|needle| rendered.text.contains(needle))
            })
        }
        "artifact_quality" => {
            let target_hash = ec
                .expected_blob_hash
                .as_deref()
                .unwrap_or(&ec.input_blob_hash);
            let Ok(text) = engine.vault().get_blob_utf8(target_hash) else {
                return false;
            };
            if text.trim().is_empty() {
                return false;
            }
            let headings = ec
                .assertions
                .get("required_headings")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            headings.iter().all(|h| {
                h.as_str()
                    .is_none_or(|needle| text.contains(needle))
            })
        }
        _ => true,
    }
}

/// 跨 Flow 统一审计聚合报告。
pub fn fleet_audit(
    engine: &WorkflowEngine,
    filter: &FleetAuditFilter,
) -> Result<FleetAuditReport, EngineError> {
    let store = engine.store();
    let ws = filter
        .workspace_id
        .as_deref()
        .unwrap_or_else(|| engine.workspace_id());
    let flows: Vec<_> = store
        .list_flows_by_workspace(ws)?
        .into_iter()
        .filter(|f| {
            filter
                .workflow_id
                .as_deref()
                .is_none_or(|w| f.workflow_id == w)
        })
        .collect();

    let mut nodes_total = 0usize;
    let mut nodes_first_pass = 0usize;
    let mut artifacts_total = 0usize;
    let mut artifacts_first_pass = 0usize;
    let mut total_art_versions = 0usize;

    let mut by_model_art: BTreeMap<String, (usize, usize)> = BTreeMap::new(); // (keys, versions)
    let mut by_tpl_art: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    for f in &flows {
        for n in store.list_nodes(&f.flow_id).unwrap_or_default() {
            if n.kind == "start" || n.kind == "end" {
                continue;
            }
            if n.status == "completed" {
                nodes_total += 1;
                if n.rework_count == 0 && n.attempts <= 1 {
                    nodes_first_pass += 1;
                }
            }
        }
        let mut ver_counts: BTreeMap<String, (usize, Option<String>, Option<String>)> =
            BTreeMap::new();
        for a in store.list_artifact_versions(&f.flow_id).unwrap_or_default() {
            let entry = ver_counts
                .entry(a.artifact_key.clone())
                .or_insert((0, a.model_id.clone(), a.template_version.clone()));
            entry.0 += 1;
            if a.model_id.is_some() {
                entry.1 = a.model_id;
            }
            if a.template_version.is_some() {
                entry.2 = a.template_version;
            }
        }
        for (_, (cnt, mid, tv)) in ver_counts {
            if filter.model_id.as_deref().is_some_and(|m| mid.as_deref() != Some(m)) {
                continue;
            }
            if filter
                .template_version
                .as_deref()
                .is_some_and(|t| tv.as_deref() != Some(t))
            {
                continue;
            }
            artifacts_total += 1;
            total_art_versions += cnt;
            if cnt == 1 {
                artifacts_first_pass += 1;
            }
            let mk = mid.unwrap_or_else(|| "unknown".into());
            let me = by_model_art.entry(mk).or_insert((0, 0));
            me.0 += 1;
            me.1 += cnt;
            let tk = tv.unwrap_or_else(|| "unknown".into());
            let te = by_tpl_art.entry(tk).or_insert((0, 0));
            te.0 += 1;
            te.1 += cnt;
        }
    }

    let incidents: Vec<_> = store
        .list_incidents(
            Some(ws),
            None,
            filter.workflow_id.as_deref(),
            filter.category.as_deref(),
            None,
        )
        .unwrap_or_default()
        .into_iter()
        .filter(|i| {
            filter
                .model_id
                .as_deref()
                .is_none_or(|m| i.model_id.as_deref() == Some(m))
                && filter
                    .template_version
                    .as_deref()
                    .is_none_or(|t| i.template_version.as_deref() == Some(t))
        })
        .collect();

    let mut top_map: HashMap<(String, String), usize> = HashMap::new();
    let mut by_model_inc: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_tpl_inc: BTreeMap<String, usize> = BTreeMap::new();
    for inc in &incidents {
        *top_map
            .entry((inc.category.as_str().to_string(), inc.code.clone()))
            .or_insert(0) += 1;
        *by_model_inc
            .entry(inc.model_id.clone().unwrap_or_else(|| "unknown".into()))
            .or_insert(0) += 1;
        *by_tpl_inc
            .entry(
                inc.template_version
                    .clone()
                    .unwrap_or_else(|| "unknown".into()),
            )
            .or_insert(0) += 1;
    }

    let mut top_incidents: Vec<IncidentTopItem> = top_map
        .into_iter()
        .map(|((category, code), count)| IncidentTopItem {
            category,
            code,
            count,
        })
        .collect();
    top_incidents.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.code.cmp(&b.code)));
    top_incidents.truncate(10);

    let mut model_keys: HashSet<String> = by_model_art.keys().cloned().collect();
    model_keys.extend(by_model_inc.keys().cloned());
    let mut by_model: Vec<GroupAuditMetric> = model_keys
        .into_iter()
        .map(|k| {
            let (ak, av) = by_model_art.get(&k).copied().unwrap_or((0, 0));
            GroupAuditMetric {
                incidents_count: by_model_inc.get(&k).copied().unwrap_or(0),
                artifact_versions_count: av,
                avg_revisions: if ak > 0 { av as f64 / ak as f64 } else { 0.0 },
                key: k,
            }
        })
        .collect();
    by_model.sort_by(|a, b| a.key.cmp(&b.key));

    let mut tpl_keys: HashSet<String> = by_tpl_art.keys().cloned().collect();
    tpl_keys.extend(by_tpl_inc.keys().cloned());
    let mut by_template_version: Vec<GroupAuditMetric> = tpl_keys
        .into_iter()
        .map(|k| {
            let (ak, av) = by_tpl_art.get(&k).copied().unwrap_or((0, 0));
            GroupAuditMetric {
                incidents_count: by_tpl_inc.get(&k).copied().unwrap_or(0),
                artifact_versions_count: av,
                avg_revisions: if ak > 0 { av as f64 / ak as f64 } else { 0.0 },
                key: k,
            }
        })
        .collect();
    by_template_version.sort_by(|a, b| a.key.cmp(&b.key));

    let active_overlays_count = store
        .list_evolution_overlays(Some("active"), None)
        .unwrap_or_default()
        .len();
    let ineffective_overlays_count = store
        .list_evolution_overlays(Some("ineffective"), None)
        .unwrap_or_default()
        .len();

    Ok(FleetAuditReport {
        flows_count: flows.len(),
        nodes_total,
        node_first_pass_rate: if nodes_total > 0 {
            nodes_first_pass as f64 / nodes_total as f64
        } else {
            1.0
        },
        artifacts_total,
        artifact_first_pass_rate: if artifacts_total > 0 {
            artifacts_first_pass as f64 / artifacts_total as f64
        } else {
            1.0
        },
        avg_artifact_versions: if artifacts_total > 0 {
            total_art_versions as f64 / artifacts_total as f64
        } else {
            0.0
        },
        total_incidents: incidents.len(),
        top_incidents,
        by_model,
        by_template_version,
        active_overlays_count,
        ineffective_overlays_count,
    })
}
