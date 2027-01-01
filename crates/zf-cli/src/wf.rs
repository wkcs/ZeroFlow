//! ZeroFlow 编排设计期 CLI（`zf wf *`）：
//! 离线/面向工作区辅助 AI 与工程师创建、编辑、五维静态检查和静态推演工作流 `.zf.yaml`。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use zf_contracts::dsl::{
    default_outputs_for_kind, parse_workflow_yaml, serialize_workflow_yaml, ArtifactSpec, EdgeSpec,
    NodeKind, NodeSpec, OrchestratorSpec, OutputKind, OutputPortSpec, ReviewGateSpec, SharedConfig,
    SubWorkflowSpec, WorkflowSpec, WorktreeMode, DEFAULT_CORE_ORCHESTRATOR_AGENT,
    DEFAULT_CORE_WORKER_AGENT,
};
use zf_contracts::model::ArtifactType;
use zf_market::inspect_asset_plugin_dir;

/// `zf wf init` 预置模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitPattern {
    Linear,
    Parallel,
    ReviewLoop,
}

/// `zf wf inspect` 输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectFormat {
    Json,
    Tree,
    Mermaid,
}

/// `zf wf node add` 参数。
#[derive(Debug, Clone)]
pub struct WfNodeAddArgs {
    pub id: String,
    pub name: String,
    pub kind: NodeKind,
    pub agent: Option<String>,
    pub after: Option<String>,
    pub before: Option<String>,
    pub deliverables: Vec<String>,
    pub outputs: Vec<String>,
    pub dynamic: bool,
    pub worktree: WorktreeMode,
    pub prompt_brief: Option<String>,
}

/// `zf wf node update` 参数。
#[derive(Debug, Clone)]
pub struct WfNodeUpdateArgs {
    pub id: String,
    pub name: Option<String>,
    pub agent: Option<String>,
    pub add_deliverables: Vec<String>,
    pub require_review: Vec<String>,
    pub prompt_brief: Option<String>,
    pub worktree: Option<WorktreeMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintIssue {
    /// `error` | `warning` | `info`
    pub severity: String,
    /// `schema` | `deliverable` | `connectivity` | `asset` | `harness` | `loop`
    pub dimension: String,
    pub node_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WfLintReport {
    pub path: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub passed: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
    pub issues: Vec<LintIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetEntry {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunNodeSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub dynamic: bool,
    pub agent: String,
    pub deliverables: Vec<String>,
    pub review_artifacts: Vec<String>,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunStage {
    pub stage: usize,
    pub parallel: bool,
    pub nodes: Vec<DryRunNodeSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WfDryRunReport {
    pub workflow_id: String,
    pub workflow_name: String,
    pub inputs_provided: serde_json::Value,
    pub total_stages: usize,
    pub human_review_gates: Vec<String>,
    pub stages: Vec<DryRunStage>,
}

/// 生成合法的 `zeroflow/v1` 工作流骨架。
pub fn wf_init(
    file: &Path,
    id: &str,
    name: &str,
    pattern: InitPattern,
    force: bool,
) -> Result<serde_json::Value> {
    if file.exists() && !force {
        bail!(
            "目标文件 {} 已存在；如需覆盖请追加 `--force`",
            file.display()
        );
    }
    let id = id.trim();
    if id.is_empty() {
        bail!("--id 不能为空");
    }

    let mut nodes = vec![make_control_node("start", 0, "开始", NodeKind::Start)];
    let mut edges: Vec<EdgeSpec> = Vec::new();

    match pattern {
        InitPattern::Linear => {
            nodes.push(make_task_node(
                "analyze",
                1,
                "需求分析与方案拆解",
                vec![ArtifactSpec {
                    name: "plan".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("可执行方案文档".into()),
                    template: None,
                    path: "plan.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "execute",
                2,
                "核心执行与产出",
                vec![ArtifactSpec {
                    name: "result".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("执行成果与变更说明".into()),
                    template: None,
                    path: "result.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "verify",
                3,
                "质量验证与收口",
                vec![ArtifactSpec {
                    name: "verification".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("验证测试与核对结论".into()),
                    template: None,
                    path: "verification.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_control_node("end", 4, "结束", NodeKind::End));
            edges.extend([
                edge("e-start-analyze", "start", "next", "analyze", None),
                edge("e-analyze-execute", "analyze", "next", "execute", None),
                edge("e-execute-verify", "execute", "next", "verify", None),
                edge("e-verify-end", "verify", "next", "end", None),
            ]);
        }
        InitPattern::Parallel => {
            nodes.push(make_task_node(
                "plan",
                1,
                "任务规划与分工",
                vec![ArtifactSpec {
                    name: "plan".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("并行任务拆解方案".into()),
                    template: None,
                    path: "plan.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "track-a",
                2,
                "并行分支 A",
                vec![ArtifactSpec {
                    name: "output_a".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("分支 A 交付件".into()),
                    template: None,
                    path: "output_a.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "track-b",
                3,
                "并行分支 B",
                vec![ArtifactSpec {
                    name: "output_b".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("分支 B 交付件".into()),
                    template: None,
                    path: "output_b.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "merge",
                4,
                "汇总验收",
                vec![ArtifactSpec {
                    name: "summary".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("汇总验收报告".into()),
                    template: None,
                    path: "summary.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_control_node("end", 5, "结束", NodeKind::End));
            edges.extend([
                edge("e-start-plan", "start", "next", "plan", None),
                edge("e-plan-a", "plan", "next", "track-a", None),
                edge("e-plan-b", "plan", "next", "track-b", None),
                edge("e-a-merge", "track-a", "next", "merge", None),
                edge("e-b-merge", "track-b", "next", "merge", None),
                edge("e-merge-end", "merge", "next", "end", None),
            ]);
        }
        InitPattern::ReviewLoop => {
            nodes.push(make_task_node(
                "draft",
                1,
                "方案起草与人工评审",
                vec![ArtifactSpec {
                    name: "proposal".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("待人类评审的执行方案".into()),
                    template: None,
                    path: "review/proposal.md".into(),
                    required: true,
                    review_required: true,
                }],
                Some(ReviewGateSpec {
                    required: true,
                    artifacts: vec!["proposal".into()],
                    title: Some("请评审执行方案".into()),
                    checklist: vec![
                        "范围与边界是否清晰".into(),
                        "方案是否可执行且可验证".into(),
                    ],
                }),
            ));
            nodes.push(make_task_node(
                "implement",
                2,
                "按评审方案实施",
                vec![ArtifactSpec {
                    name: "delivery".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("实施结果交付文档".into()),
                    template: None,
                    path: "delivery.md".into(),
                    required: true,
                    review_required: false,
                }],
                None,
            ));
            nodes.push(make_task_node(
                "verify",
                3,
                "终审与交付验证",
                vec![ArtifactSpec {
                    name: "report".into(),
                    artifact_type: ArtifactType::Markdown,
                    description: Some("最终验证报告".into()),
                    template: None,
                    path: "review/report.md".into(),
                    required: true,
                    review_required: true,
                }],
                Some(ReviewGateSpec {
                    required: true,
                    artifacts: vec!["report".into()],
                    title: Some("请确认最终交付验证报告".into()),
                    checklist: vec!["关键变更与测试是否均已通过验证".into()],
                }),
            ));
            nodes.push(make_control_node("end", 4, "结束", NodeKind::End));
            edges.extend([
                edge("e-start-draft", "start", "next", "draft", None),
                edge("e-draft-implement", "draft", "next", "implement", None),
                edge("e-implement-verify", "implement", "next", "verify", None),
                edge("e-verify-end", "verify", "next", "end", None),
            ]);
        }
    }

    let wf = WorkflowSpec {
        schema: "zeroflow/v1".into(),
        id: id.to_string(),
        name: name.trim().to_string(),
        version: "1.0.0".into(),
        description: Some(format!("ZeroFlow 工作流：{name}")),
        orchestration_mode: None,
        inputs: BTreeMap::new(),
        orchestrator: OrchestratorSpec {
            agent: DEFAULT_CORE_ORCHESTRATOR_AGENT.into(),
            ..Default::default()
        },
        shared: SharedConfig {
            mcp: vec![zf_contracts::CORE_UI_MCP_ID.into()],
            ..Default::default()
        },
        security_floor: Default::default(),
        session_reminders: Vec::new(),
        autonomy_profile: Default::default(),
        resilience: Default::default(),
        nodes,
        edges,
    };

    let yaml = serialize_and_verify_workflow(&wf)?;
    if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, &yaml)?;

    Ok(serde_json::json!({
        "created": true,
        "path": file.display().to_string(),
        "id": wf.id,
        "name": wf.name,
        "node_count": wf.nodes.len(),
        "edge_count": wf.edges.len(),
    }))
}

/// 查看工作流拓扑、交付件、审核点与出口。
pub fn wf_inspect(file: &Path, fmt: InspectFormat) -> Result<String> {
    let wf = load_workflow(file)?;
    match fmt {
        InspectFormat::Json => {
            let nodes_json: Vec<serde_json::Value> = wf
                .nodes
                .iter()
                .map(|n| {
                    serde_json::json!({
                        "id": n.id,
                        "name": n.name,
                        "kind": n.kind,
                        "order": n.order,
                        "dynamic": n.dynamic,
                        "agent": n.agent,
                        "worktree": n.worktree,
                        "artifacts": n.artifacts,
                        "human_review": n.review_gate,
                        "outputs": n.outputs,
                    })
                })
                .collect();
            let val = serde_json::json!({
                "id": wf.id,
                "name": wf.name,
                "version": wf.version,
                "orchestrator": wf.orchestrator,
                "nodes": nodes_json,
                "edges": wf.edges,
            });
            Ok(serde_json::to_string_pretty(&val)?)
        }
        InspectFormat::Tree => {
            let mut out = String::new();
            out.push_str(&format!(
                "工作流: {} ({}@{})\n",
                wf.name, wf.id, wf.version
            ));
            out.push_str(&format!(
                "顶层编排: {}\n",
                wf.orchestrator.agent
            ));
            out.push_str("节点拓扑:\n");
            for n in &wf.nodes {
                let kind_tag = format!("{:?}", n.kind).to_lowercase();
                let dyn_tag = if n.dynamic { " [dynamic]" } else { "" };
                out.push_str(&format!(
                    "  - [{}] {} ({}{})\n",
                    n.order, n.id, n.name, dyn_tag
                ));
                out.push_str(&format!("      类型: {kind_tag}"));
                if let Some(a) = &n.agent {
                    out.push_str(&format!(" | Agent: {a}"));
                }
                out.push('\n');
                if !n.artifacts.is_empty() {
                    let arts: Vec<String> = n
                        .artifacts
                        .iter()
                        .map(|a| {
                            let req = if a.required { "必填" } else { "可选" };
                            let rev = if a.review_required { "+人工审核" } else { "" };
                            format!("{}({:?},{}{})", a.name, a.artifact_type, req, rev)
                        })
                        .collect();
                    out.push_str(&format!("      交付件: {}\n", arts.join(", ")));
                }
                let outs: Vec<String> = n
                    .outputs
                    .iter()
                    .map(|o| format!("{}({})", o.id, o.label))
                    .collect();
                if !outs.is_empty() {
                    out.push_str(&format!("      出口: {}\n", outs.join(", ")));
                }
            }
            out.push_str("连线:\n");
            for e in &wf.edges {
                let lbl = e
                    .label
                    .as_deref()
                    .map(|l| format!(" [{l}]"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  - {}:{} -> {}{}\n",
                    e.source, e.source_output, e.target, lbl
                ));
            }
            Ok(out)
        }
        InspectFormat::Mermaid => {
            let mut out = String::new();
            out.push_str("flowchart TD\n");
            for n in &wf.nodes {
                let label = match n.kind {
                    NodeKind::Start => format!("(({}: {}))", n.id, n.name),
                    NodeKind::End => format!("((({}: {})))", n.id, n.name),
                    NodeKind::Workflow => format!("[[\"{}: {}\"]]", n.id, n.name),
                    NodeKind::Task => {
                        let rev_mark = if n.review_gate.as_ref().is_some_and(|g| g.required)
                            || n.artifacts.iter().any(|a| a.review_required)
                        {
                            " [需人工审核]"
                        } else {
                            ""
                        };
                        format!("[\"{}: {}{}\"]", n.id, n.name, rev_mark)
                    }
                };
                out.push_str(&format!("    {}{}\n", sanitize_mermaid_id(&n.id), label));
            }
            for e in &wf.edges {
                let edge_lbl = e
                    .label
                    .as_deref()
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or(e.source_output.as_str());
                out.push_str(&format!(
                    "    {} -->|\"{}\"| {}\n",
                    sanitize_mermaid_id(&e.source),
                    edge_lbl.replace('"', "'"),
                    sanitize_mermaid_id(&e.target),
                ));
            }
            Ok(out)
        }
    }
}

/// 扫描并列出当前环境与工作区中真实可用的资产（杜绝 AI 编造 ID）。
pub fn wf_assets(
    workspace: Option<&Path>,
    kind_filter: Option<&str>,
    builtins_root: Option<&Path>,
) -> Result<Vec<AssetEntry>> {
    let mut entries: Vec<AssetEntry> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let mut push_unique = |kind: &str, id: String, source: &str, detail: String| {
        if let Some(f) = kind_filter {
            if !f.eq_ignore_ascii_case("all") && !f.eq_ignore_ascii_case(kind) {
                return;
            }
        }
        if seen.insert((kind.to_string(), id.clone())) {
            entries.push(AssetEntry {
                id,
                kind: kind.to_string(),
                source: source.to_string(),
                detail,
            });
        }
    };

    // 1. 核心内置资产（始终可用）
    push_unique(
        "agent",
        "zf.core/orchestrator".into(),
        "builtin",
        "ZeroFlow 核心编排 Agent（zf-only CLI 调度）".into(),
    );
    push_unique(
        "agent",
        "zf.core/worker".into(),
        "builtin",
        "ZeroFlow 通用节点执行 Agent".into(),
    );
    push_unique(
        "agent",
        "zf.core/studio-copilot".into(),
        "builtin",
        "ZeroFlow 编排工坊设计助手".into(),
    );
    push_unique(
        "skill",
        "zf-chat".into(),
        "builtin",
        "普通对话模式统一交互与 zf 工具规范 Skill".into(),
    );
    push_unique(
        "skill",
        "zf-core".into(),
        "builtin",
        "L0 核心节点执行与交付协议 Skill".into(),
    );
    push_unique(
        "skill",
        "zf-orchestrator".into(),
        "builtin",
        "L0 层级编排调度 Skill".into(),
    );
    push_unique(
        "skill",
        "zf-plugin-creator".into(),
        "builtin",
        "AI 插件工坊与零构建全栈插件开发/热重载 Skill".into(),
    );
    push_unique(
        "skill",
        "zf-workflow-studio".into(),
        "builtin",
        "目标驱动工作流编排工坊 Skill".into(),
    );
    push_unique(
        "mcp",
        zf_contracts::CORE_UI_MCP_ID.into(),
        "builtin",
        "ZeroFlow 极简 3 工具 UI 交互 MCP（zf_ask / zf_review_request / zf_permission_request）".into(),
    );

    // 2. 运行时清单（从动态插件目录与配置发现，零厂商硬编码）
    let plugins_dir = zf_host::default_plugins_dir();
    if let Ok(discovered) = zf_host::discover_dynamic_plugins(&plugins_dir) {
        for p in discovered {
            if p.category == "runtime_adapter" {
                let rt_id = p
                    .attributes
                    .get("runtime")
                    .cloned()
                    .unwrap_or_else(|| p.name.clone());
                let desc = if p.description.is_empty() {
                    format!("动态运行时插件 `{}` (v{})", p.name, p.version)
                } else {
                    p.description.clone()
                };
                push_unique("runtime", rt_id, "plugin", desc);
            }
        }
    }

    // 3. 扫描项目/工作区/官方插件/用户主目录资产
    let mut scan_roots: Vec<(String, PathBuf)> = Vec::new();
    if let Some(br) = builtins_root {
        scan_roots.push(("builtins".into(), br.to_path_buf()));
    }
    if let Some(ws) = workspace {
        scan_roots.push(("workspace".into(), ws.to_path_buf()));
    } else if let Ok(cwd) = std::env::current_dir() {
        scan_roots.push(("cwd".into(), cwd));
    }
    if let Ok(zf_home) = std::env::var("ZEROFLOW_HOME") {
        if !zf_home.trim().is_empty() {
            scan_roots.push(("zeroflow_home".into(), PathBuf::from(zf_home)));
        }
    } else if let Ok(home) = std::env::var("HOME") {
        let default_home = PathBuf::from(home).join(".zeroflow");
        if default_home.is_dir() {
            scan_roots.push(("zeroflow_home".into(), default_home));
        }
    }

    for (src_label, root) in scan_roots {
        // 扫描 agents/*.md
        for agents_dir in [root.join("agents"), root.join("builtins/agents")] {
            if let Ok(rd) = fs::read_dir(&agents_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("md") {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            push_unique(
                                "agent",
                                stem.to_string(),
                                &src_label,
                                p.display().to_string(),
                            );
                        }
                    }
                }
            }
        }
        // 扫描 skills/*/SKILL.md
        for skills_dir in [root.join("skills"), root.join("builtins/skills")] {
            if let Ok(rd) = fs::read_dir(&skills_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() && p.join("SKILL.md").is_file() {
                        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                            push_unique(
                                "skill",
                                name.to_string(),
                                &src_label,
                                p.join("SKILL.md").display().to_string(),
                            );
                        }
                    }
                }
            }
        }
        // 扫描 templates/*.md
        for tpl_dir in [root.join("templates"), root.join("builtins/templates")] {
            if let Ok(rd) = fs::read_dir(&tpl_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() {
                        if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                            push_unique(
                                "template",
                                format!("templates/{fname}"),
                                &src_label,
                                p.display().to_string(),
                            );
                        }
                    }
                }
            }
        }
        // 扫描 official-plugins/* 与 workflows/*/* 插件包
        let official_dir = root.join("official-plugins");
        if let Ok(rd) = fs::read_dir(&official_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() && p.join("zfw.toml").is_file() {
                    if let Ok(pkg) = inspect_asset_plugin_dir(&p) {
                        let ns = &pkg.manifest.id;
                        for a in &pkg.agents {
                            push_unique(
                                "agent",
                                format!("{ns}:{}", a.definition.manifest.id),
                                &format!("plugin:{ns}"),
                                a.definition.manifest.name.clone(),
                            );
                        }
                        for s in &pkg.skills {
                            push_unique(
                                "skill",
                                format!("{ns}:{}", s.local_id),
                                &format!("plugin:{ns}"),
                                s.rel_dir.clone(),
                            );
                        }
                        for m in &pkg.mcps {
                            push_unique(
                                "mcp",
                                format!("{ns}:{}", m.local_id),
                                &format!("plugin:{ns}"),
                                m.name.clone(),
                            );
                        }
                        for t in &pkg.templates {
                            push_unique(
                                "template",
                                format!("{ns}:{t}"),
                                &format!("plugin:{ns}"),
                                t.clone(),
                            );
                        }
                    }
                }
            }
        }
        // 扫描 mcp/servers.json
        let mcp_file = root.join("mcp/servers.json");
        if let Ok(raw) = fs::read_to_string(&mcp_file) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = val
                    .get("mcpServers")
                    .and_then(|v| v.as_object())
                    .or_else(|| val.as_object())
                {
                    for (k, _) in obj {
                        if k != "zeroflow-core" {
                            push_unique("mcp", k.clone(), &src_label, mcp_file.display().to_string());
                        }
                    }
                }
            }
        }
    }

    entries.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
    Ok(entries)
}

/// 原子插入新节点并自动维护拓扑连线与 order。
pub fn wf_node_add(file: &Path, args: WfNodeAddArgs) -> Result<serde_json::Value> {
    let mut wf = load_workflow(file)?;
    let new_id = args.id.trim().to_string();
    if new_id.is_empty() {
        bail!("节点 --id 不能为空");
    }
    if wf.nodes.iter().any(|n| n.id == new_id) {
        bail!("节点 `{new_id}` 已存在");
    }

    let artifacts: Vec<ArtifactSpec> = args
        .deliverables
        .iter()
        .map(|s| parse_deliverable_spec(s))
        .collect::<Result<Vec<_>>>()?;
    let outputs = if args.outputs.is_empty() {
        default_outputs_for_kind(args.kind)
    } else {
        args.outputs
            .iter()
            .map(|s| parse_output_spec(s))
            .collect::<Result<Vec<_>>>()?
    };

    let review_arts: Vec<String> = artifacts
        .iter()
        .filter(|a| a.review_required)
        .map(|a| a.name.clone())
        .collect();
    let review_gate = if review_arts.is_empty() {
        None
    } else {
        Some(ReviewGateSpec {
            required: true,
            artifacts: review_arts,
            title: Some(format!("请评审 {} 交付件", args.name)),
            checklist: Vec::new(),
        })
    };

    let workflow = if args.kind == NodeKind::Workflow {
        Some(SubWorkflowSpec {
            orchestrator: None,
            orchestration_mode: None,
            nodes: vec![
                make_control_node("start", 0, "开始", NodeKind::Start),
                make_control_node("end", 1, "结束", NodeKind::End),
            ],
            edges: vec![edge("e-sub-start-end", "start", "next", "end", None)],
        })
    } else {
        None
    };

    let new_node = NodeSpec {
        id: new_id.clone(),
        order: wf.nodes.len() as u32,
        name: args.name.trim().to_string(),
        kind: args.kind,
        dynamic: args.dynamic,
        depends_on: Vec::new(),
        outputs,
        workflow,
        agent: args.agent.or_else(|| {
            if args.kind == NodeKind::Task {
                Some(DEFAULT_CORE_WORKER_AGENT.into())
            } else {
                None
            }
        }),
        worktree: args.worktree,
        artifacts,
        review_gate,
        prompt_brief: args.prompt_brief,
        ..Default::default()
    };

    // 将新节点插入到 end 节点之前
    if let Some(end_pos) = wf.nodes.iter().position(|n| n.kind == NodeKind::End) {
        wf.nodes.insert(end_pos, new_node);
    } else {
        wf.nodes.push(new_node);
    }
    renumber_orders(&mut wf.nodes);

    // 维护拓扑边
    let after = args.after.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let before = args.before.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(a) = after {
        if !wf.nodes.iter().any(|n| n.id == a) {
            bail!("--after 指定的节点 `{a}` 不存在");
        }
    }
    if let Some(b) = before {
        if !wf.nodes.iter().any(|n| n.id == b) {
            bail!("--before 指定的节点 `{b}` 不存在");
        }
    }

    match (after, before) {
        (Some(a), Some(b)) => {
            // 若原本存在直接边 a -> b，则断开并串联 a -> new -> b
            wf.edges.retain(|e| !(e.source == a && e.target == b));
            add_edge_unique(&mut wf.edges, a, "next", &new_id, None);
            add_edge_unique(&mut wf.edges, &new_id, "next", b, None);
        }
        (Some(a), None) => {
            add_edge_unique(&mut wf.edges, a, "next", &new_id, None);
        }
        (None, Some(b)) => {
            add_edge_unique(&mut wf.edges, &new_id, "next", b, None);
        }
        (None, None) => {
            // 未指定位置时，若存在唯一入边指向 end，则串联在 end 之前
            if let Some(end_id) = wf.nodes.iter().find(|n| n.kind == NodeKind::End).map(|n| n.id.clone()) {
                let incoming_to_end: Vec<EdgeSpec> = wf
                    .edges
                    .iter()
                    .filter(|e| e.target == end_id)
                    .cloned()
                    .collect();
                if incoming_to_end.len() == 1 {
                    let prev = &incoming_to_end[0];
                    let prev_src = prev.source.clone();
                    let prev_out = prev.source_output.clone();
                    wf.edges.retain(|e| e.id != prev.id);
                    add_edge_unique(&mut wf.edges, &prev_src, &prev_out, &new_id, None);
                    add_edge_unique(&mut wf.edges, &new_id, "next", &end_id, None);
                }
            }
        }
    }

    // 同步清空顶层冗余 depends_on（统一以 edges 为单一真相）
    for n in &mut wf.nodes {
        n.depends_on.clear();
    }

    let yaml = serialize_and_verify_workflow(&wf)?;
    fs::write(file, yaml)?;

    Ok(serde_json::json!({
        "added": true,
        "node_id": new_id,
        "path": file.display().to_string(),
        "node_count": wf.nodes.len(),
        "edge_count": wf.edges.len(),
    }))
}

/// 增量修改单节点配置。
pub fn wf_node_update(file: &Path, args: WfNodeUpdateArgs) -> Result<serde_json::Value> {
    let mut wf = load_workflow(file)?;
    let target = wf
        .nodes
        .iter_mut()
        .find(|n| n.id == args.id)
        .with_context(|| format!("未找到节点 `{}`", args.id))?;

    if let Some(name) = args.name {
        target.name = name.trim().to_string();
    }
    if let Some(agent) = args.agent {
        target.agent = Some(agent.trim().to_string());
    }
    if let Some(pb) = args.prompt_brief {
        target.prompt_brief = Some(pb);
    }
    if let Some(wt) = args.worktree {
        target.worktree = wt;
    }
    for raw_d in args.add_deliverables {
        let art = parse_deliverable_spec(&raw_d)?;
        if let Some(existing) = target.artifacts.iter_mut().find(|a| a.name == art.name) {
            *existing = art;
        } else {
            target.artifacts.push(art);
        }
    }
    for rev_art in args.require_review {
        let art_name = rev_art.trim().to_string();
        if let Some(a) = target.artifacts.iter_mut().find(|a| a.name == art_name) {
            a.review_required = true;
        } else {
            bail!(
                "节点 `{}` 中未找到交付件 `{}`，无法设置人工审核",
                args.id,
                art_name
            );
        }
        let gate = target.review_gate.get_or_insert_with(ReviewGateSpec::default);
        gate.required = true;
        if !gate.artifacts.contains(&art_name) {
            gate.artifacts.push(art_name);
        }
    }

    let yaml = serialize_and_verify_workflow(&wf)?;
    fs::write(file, yaml)?;

    Ok(serde_json::json!({
        "updated": true,
        "node_id": args.id,
        "path": file.display().to_string(),
    }))
}

/// 安全删除节点，支持 `--rewire` 自动桥接原上下游。
pub fn wf_node_remove(file: &Path, id: &str, rewire: bool) -> Result<serde_json::Value> {
    let mut wf = load_workflow(file)?;
    let pos = wf
        .nodes
        .iter()
        .position(|n| n.id == id)
        .with_context(|| format!("未找到节点 `{id}`"))?;
    if matches!(wf.nodes[pos].kind, NodeKind::Start | NodeKind::End) {
        bail!("禁止删除控制节点 `{id}`（start / end）");
    }

    let incoming: Vec<EdgeSpec> = wf.edges.iter().filter(|e| e.target == id).cloned().collect();
    let outgoing: Vec<EdgeSpec> = wf.edges.iter().filter(|e| e.source == id).cloned().collect();

    wf.nodes.remove(pos);
    wf.edges.retain(|e| e.source != id && e.target != id);

    if rewire {
        for inc in &incoming {
            for out in &outgoing {
                if inc.source != out.target {
                    add_edge_unique(
                        &mut wf.edges,
                        &inc.source,
                        &inc.source_output,
                        &out.target,
                        inc.label.clone().or_else(|| out.label.clone()),
                    );
                }
            }
        }
    }
    renumber_orders(&mut wf.nodes);
    for n in &mut wf.nodes {
        n.depends_on.clear();
    }

    let yaml = serialize_and_verify_workflow(&wf)?;
    fs::write(file, yaml)?;

    Ok(serde_json::json!({
        "removed": true,
        "node_id": id,
        "rewired": rewire,
        "path": file.display().to_string(),
        "node_count": wf.nodes.len(),
        "edge_count": wf.edges.len(),
    }))
}

/// 添加出口连线并即时执行环检测。
pub fn wf_edge_add(
    file: &Path,
    from: &str,
    to: &str,
    label: Option<String>,
) -> Result<serde_json::Value> {
    let mut wf = load_workflow(file)?;
    let (src, output) = split_from_port(from);
    let dst = to.trim();
    if !wf.nodes.iter().any(|n| n.id == src) {
        bail!("源节点 `{src}` 不存在");
    }
    if !wf.nodes.iter().any(|n| n.id == dst) {
        bail!("目标节点 `{dst}` 不存在");
    }
    add_edge_unique(&mut wf.edges, src, output, dst, label);
    for n in &mut wf.nodes {
        n.depends_on.clear();
    }
    let yaml = serialize_and_verify_workflow(&wf)?;
    fs::write(file, yaml)?;

    Ok(serde_json::json!({
        "added": true,
        "from": format!("{src}:{output}"),
        "to": dst,
        "edge_count": wf.edges.len(),
    }))
}

/// 删除指定连线。
pub fn wf_edge_remove(file: &Path, from: &str, to: &str) -> Result<serde_json::Value> {
    let mut wf = load_workflow(file)?;
    let (src, output_opt) = if let Some((s, o)) = from.split_once(':') {
        (s.trim(), Some(o.trim()))
    } else {
        (from.trim(), None)
    };
    let dst = to.trim();
    let before = wf.edges.len();
    wf.edges.retain(|e| {
        let same_src = e.source == src;
        let same_dst = e.target == dst;
        let same_out = output_opt.is_none_or(|o| e.source_output == o);
        !(same_src && same_dst && same_out)
    });
    let removed = before.saturating_sub(wf.edges.len());
    if removed == 0 {
        bail!("未找到匹配的边 `{from} -> {dst}`");
    }
    for n in &mut wf.nodes {
        n.depends_on.clear();
    }
    let yaml = serialize_and_verify_workflow(&wf)?;
    fs::write(file, yaml)?;

    Ok(serde_json::json!({
        "removed": removed,
        "from": from,
        "to": dst,
        "edge_count": wf.edges.len(),
    }))
}

/// 五维静态工程检查（Schema/DAG、目标完备性、交付件/模板/审核闭环、出口连通性、资产引用真实性）。
pub fn wf_lint(
    path: &Path,
    workspace: Option<&Path>,
    builtins_root: Option<&Path>,
) -> Result<WfLintReport> {
    let mut issues: Vec<LintIssue> = Vec::new();

    // 若传入插件包目录，先做完整插件包校验再对其中工作流做五维检查
    let (wf_path, pkg_dir) = if path.is_dir() {
        let loaded = inspect_asset_plugin_dir(path)
            .with_context(|| format!("资产插件包 {} 校验失败", path.display()))?;
        let first_wf = loaded
            .workflows
            .first()
            .map(|w| path.join(&w.rel_path))
            .unwrap_or_else(|| path.join("workflow.zf.yaml"));
        (first_wf, Some(path.to_path_buf()))
    } else if path.file_name().and_then(|f| f.to_str()) == Some("zfw.toml") {
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let loaded = inspect_asset_plugin_dir(&dir)
            .with_context(|| format!("资产插件包 {} 校验失败", dir.display()))?;
        let first_wf = loaded
            .workflows
            .first()
            .map(|w| dir.join(&w.rel_path))
            .unwrap_or_else(|| dir.join("workflow.zf.yaml"));
        (first_wf, Some(dir))
    } else {
        (path.to_path_buf(), path.parent().map(Path::to_path_buf))
    };

    let raw = fs::read_to_string(&wf_path)
        .with_context(|| format!("读取工作流文件 {} 失败", wf_path.display()))?;
    let wf = match parse_workflow_yaml(&raw) {
        Ok(w) => w,
        Err(e) => {
            issues.push(LintIssue {
                severity: "error".into(),
                dimension: "schema".into(),
                node_id: None,
                message: format!("Schema/DAG 校验失败：{e}"),
            });
            return Ok(WfLintReport {
                path: wf_path.display().to_string(),
                workflow_id: "<invalid>".into(),
                workflow_version: "-".into(),
                passed: false,
                error_count: 1,
                warning_count: 0,
                info_count: 0,
                issues,
            });
        }
    };

    // 维度 2：交付件、模板与人工审核闭环
    let tpl_base = pkg_dir.as_deref().unwrap_or(Path::new("."));
    for n in &wf.nodes {
        if matches!(n.kind, NodeKind::Start | NodeKind::End) {
            continue;
        }
        let art_names: HashSet<&str> = n.artifacts.iter().map(|a| a.name.as_str()).collect();
        for a in &n.artifacts {
            if a.review_required && a.artifact_type == ArtifactType::Binary {
                issues.push(LintIssue {
                    severity: "error".into(),
                    dimension: "deliverable".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "节点 `{}` 的二进制交付件 `{}` 不支持人工评审（仅 markdown / code 支持评审）",
                        n.id, a.name
                    ),
                });
            }
            if let Some(tpl) = &a.template {
                let found = tpl_base.join(tpl).is_file()
                    || workspace.is_some_and(|w| w.join(tpl).is_file())
                    || builtins_root.is_some_and(|b| b.join(tpl).is_file() || b.join("builtins/templates").join(tpl).is_file());
                if !found {
                    issues.push(LintIssue {
                        severity: "warning".into(),
                        dimension: "deliverable".into(),
                        node_id: Some(n.id.clone()),
                        message: format!(
                            "节点 `{}` 交付件 `{}` 引用的模板 `{}` 在本地未找到",
                            n.id, a.name, tpl
                        ),
                    });
                }
            }
        }
        if let Some(gate) = &n.review_gate {
            if gate.required && gate.artifacts.is_empty() {
                issues.push(LintIssue {
                    severity: "error".into(),
                    dimension: "deliverable".into(),
                    node_id: Some(n.id.clone()),
                    message: format!("节点 `{}` 开启了人工审核但未指定任何待审交付件", n.id),
                });
            }
            for ga in &gate.artifacts {
                if !art_names.contains(ga.as_str()) {
                    issues.push(LintIssue {
                        severity: "error".into(),
                        dimension: "deliverable".into(),
                        node_id: Some(n.id.clone()),
                        message: format!(
                            "节点 `{}` 的人工审核引用了未声明交付件 `{}`",
                            n.id, ga
                        ),
                    });
                }
            }
        }
    }

    // 维度 4：出口连通性（从 start 可达性与向 end 的收敛性）
    let mut outgoing: HashMap<&str, Vec<&EdgeSpec>> = HashMap::new();
    let mut incoming: HashMap<&str, Vec<&EdgeSpec>> = HashMap::new();
    for e in &wf.edges {
        outgoing.entry(e.source.as_str()).or_default().push(e);
        incoming.entry(e.target.as_str()).or_default().push(e);
    }
    if let Some(start_node) = wf.nodes.iter().find(|n| n.kind == NodeKind::Start) {
        let mut reachable: HashSet<&str> = HashSet::new();
        let mut q = VecDeque::new();
        reachable.insert(start_node.id.as_str());
        q.push_back(start_node.id.as_str());
        while let Some(u) = q.pop_front() {
            if let Some(es) = outgoing.get(u) {
                for e in es {
                    if reachable.insert(e.target.as_str()) {
                        q.push_back(e.target.as_str());
                    }
                }
            }
        }
        for n in &wf.nodes {
            if !reachable.contains(n.id.as_str()) {
                issues.push(LintIssue {
                    severity: "error".into(),
                    dimension: "connectivity".into(),
                    node_id: Some(n.id.clone()),
                    message: format!("节点 `{}` 从 `start` 不可达（孤立节点）", n.id),
                });
            }
        }
    }
    for n in &wf.nodes {
        if n.kind == NodeKind::End {
            if incoming.get(n.id.as_str()).is_none_or(|v| v.is_empty()) {
                issues.push(LintIssue {
                    severity: "error".into(),
                    dimension: "connectivity".into(),
                    node_id: Some(n.id.clone()),
                    message: format!("终点节点 `{}` 没有任何入边", n.id),
                });
            }
            continue;
        }
        let outs = outgoing.get(n.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        if outs.is_empty() {
            issues.push(LintIssue {
                severity: "error".into(),
                dimension: "connectivity".into(),
                node_id: Some(n.id.clone()),
                message: format!("非终点节点 `{}` 没有任何出边（死胡同）", n.id),
            });
        }
    }

    // 维度 5：资产引用真实性（对比当前已知资产表，提示潜在拼写错误）
    let assets = wf_assets(workspace.or(pkg_dir.as_deref()), None, builtins_root).unwrap_or_default();
    let known_agents: HashSet<&str> = assets
        .iter()
        .filter(|a| a.kind == "agent")
        .map(|a| a.id.as_str())
        .collect();
    let known_skills: HashSet<&str> = assets
        .iter()
        .filter(|a| a.kind == "skill")
        .map(|a| a.id.as_str())
        .collect();

    // 维度 6（Harness & Loop 工程检查）：有界返工环、动态并发 Worktree 隔离与 Skill 字节预算/CSO 规范
    let known_node_ids: HashSet<&str> = wf.nodes.iter().map(|n| n.id.as_str()).collect();
    for e in &wf.edges {
        if e.source_output == "error" && known_node_ids.contains(e.target.as_str()) {
            if let Some(src_node) = wf.nodes.iter().find(|n| n.id == e.source) {
                if src_node.on_failure.is_none() {
                    issues.push(LintIssue {
                        severity: "warning".into(),
                        dimension: "loop_boundedness".into(),
                        node_id: Some(src_node.id.clone()),
                        message: format!(
                            "节点 `{}` 存在 `error` 返工边指向 `{}`，但未显式配置 `on_failure.max_reworks`（建议设定有界上限与 `escalation_after`）",
                            src_node.id, e.target
                        ),
                    });
                }
            }
        }
    }
    for n in &wf.nodes {
        if n.dynamic && n.worktree != WorktreeMode::Isolated {
            issues.push(LintIssue {
                severity: "warning".into(),
                dimension: "harness_isolation".into(),
                node_id: Some(n.id.clone()),
                message: format!(
                    "动态并发节点 `{}` 未开启 `worktree: isolated`，并发修改同一工作区易发生文件冲突",
                    n.id
                ),
            });
        }
    }
    if let Some(pkg) = pkg_dir.as_deref() {
        let sk_root = pkg.join("skills");
        if sk_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&sk_root) {
                for ent in rd.flatten() {
                    let sk_md = ent.path().join("SKILL.md");
                    if sk_md.is_file() {
                        if let Ok(meta) = fs::metadata(&sk_md) {
                            if meta.len() > 32_768 {
                                issues.push(LintIssue {
                                    severity: "warning".into(),
                                    dimension: "context_budget".into(),
                                    node_id: None,
                                    message: format!(
                                        "Skill `{}` 体积 {} 字节超过 32,768 字节上限，建议按渐进披露拆至 `references/`",
                                        ent.file_name().to_string_lossy(),
                                        meta.len()
                                    ),
                                });
                            }
                        }
                        if let Ok(content) = fs::read_to_string(&sk_md) {
                            if !has_cso_trigger_description(&content) {
                                issues.push(LintIssue {
                                    severity: "warning".into(),
                                    dimension: "skill_cso".into(),
                                    node_id: None,
                                    message: format!(
                                        "Skill `{}` 的 frontmatter 缺少 CSO 触发规范（`description:` 须说明使用时机，例如中文“当……时使用/必须使用……”或英文 `Use when`/`Use on`/`Use before`）",
                                        ent.file_name().to_string_lossy()
                                    ),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    for n in &wf.nodes {
        if let Some(agent_ref) = &n.agent {
            let norm = zf_contracts::agent::normalize_agent_id(agent_ref);
            let exists = known_agents.contains(agent_ref.as_str())
                || known_agents.contains(norm.as_str())
                || zf_contracts::is_core_agent_ref(agent_ref)
                || pkg_dir.as_ref().is_some_and(|d| d.join(agent_ref).is_file())
                || pkg_dir
                    .as_ref()
                    .is_some_and(|d| d.join(format!("agents/{norm}.md")).is_file());
            if !exists {
                issues.push(LintIssue {
                    severity: "warning".into(),
                    dimension: "asset".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "节点 `{}` 引用的 Agent `{}` 在当前工作区/内置资产中未找到（运行 `zf wf assets --kind agent` 查看可用清单）",
                        n.id, agent_ref
                    ),
                });
            }
        }
        for sk in &n.skills {
            let exists = known_skills.contains(sk.as_str())
                || zf_contracts::is_core_skill_id(sk)
                || pkg_dir
                    .as_ref()
                    .is_some_and(|d| d.join(format!("skills/{sk}/SKILL.md")).is_file());
            if !exists {
                issues.push(LintIssue {
                    severity: "warning".into(),
                    dimension: "asset".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "节点 `{}` 引用的 Skill `{}` 在当前工作区/内置资产中未找到",
                        n.id, sk
                    ),
                });
            }
        }
    }

    // 维度 5（v7.0 静态契约）：能力-交付件一致性、consumes 引用合法性与返工环有界性
    let all_artifact_keys: HashSet<String> = wf
        .nodes
        .iter()
        .flat_map(|n| n.artifacts.iter().map(|a| format!("{}.{}", n.id, a.name)))
        .collect();
    for n in &wf.nodes {
        if matches!(n.kind, NodeKind::Start | NodeKind::End) {
            continue;
        }
        if let Some(caps) = &n.capabilities {
            if caps.write_scope == Some(zf_contracts::agent::WriteScope::None)
                && n.artifacts
                    .iter()
                    .any(|a| a.artifact_type == ArtifactType::Code || a.required)
            {
                issues.push(LintIssue {
                    severity: "warning".into(),
                    dimension: "capability".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "CAPABILITY_ARTIFACT_CONFLICT: 节点 `{}` 设置了 `write_scope: none`，但声明了必填或代码类交付件",
                        n.id
                    ),
                });
            }
        }
        for c in &n.consumes {
            let key = c.from.trim();
            if key.contains('.') && !all_artifact_keys.contains(key) {
                issues.push(LintIssue {
                    severity: "warning".into(),
                    dimension: "consumes".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "CONSUMES_REF_INVALID: 节点 `{}` 的 `consumes` 引用 `{key}` 在工作流交付件清单中不存在",
                        n.id
                    ),
                });
            }
        }
        if let Some(fail) = &n.on_failure {
            if fail.rework_to.is_some() && fail.max_reworks == 0 {
                issues.push(LintIssue {
                    severity: "warning".into(),
                    dimension: "loop_bound".into(),
                    node_id: Some(n.id.clone()),
                    message: format!(
                        "UNBOUNDED_REWORK_LOOP: 节点 `{}` 配置了 `on_failure.rework_to` 但 `max_reworks == 0`",
                        n.id
                    ),
                });
            }
        }
        for v in &n.verify {
            match &v.kind {
                zf_contracts::verifier::VerifierKind::ArtifactSchema { assertions, .. } => {
                    for expr_str in assertions {
                        if let Err(err) = zf_contracts::expr::validate_expr(expr_str) {
                            issues.push(LintIssue {
                                severity: "error".into(),
                                dimension: "verifier".into(),
                                node_id: Some(n.id.clone()),
                                message: format!(
                                    "VERIFIER_ASSERTION_INVALID: 节点 `{}` 验证器 `{}` 的断言 `{expr_str}` 语法非法: {err}",
                                    n.id, v.id
                                ),
                            });
                        }
                    }
                }
                zf_contracts::verifier::VerifierKind::CitationCheck { artifact, .. } => {
                    if artifact.trim().is_empty() {
                        issues.push(LintIssue {
                            severity: "error".into(),
                            dimension: "verifier".into(),
                            node_id: Some(n.id.clone()),
                            message: format!(
                                "VERIFIER_ARTIFACT_EMPTY: 节点 `{}` 验证器 `{}` 未指定待校验交付件",
                                n.id, v.id
                            ),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    let error_count = issues.iter().filter(|i| i.severity == "error").count();
    let warning_count = issues.iter().filter(|i| i.severity == "warning").count();
    let info_count = issues.iter().filter(|i| i.severity == "info").count();

    Ok(WfLintReport {
        path: wf_path.display().to_string(),
        workflow_id: wf.id,
        workflow_version: wf.version,
        passed: error_count == 0,
        error_count,
        warning_count,
        info_count,
        issues,
    })
}

/// 检查 Skill frontmatter 的 `description` 是否遵循 CSO 触发规范
/// （支持中文触发规范与英文 `Use when` / `Use on` / `Use before` / `You MUST use`）。
fn has_cso_trigger_description(content: &str) -> bool {
    let Some(rest) = content.strip_prefix("---") else {
        return false;
    };
    let Some(end) = rest.find("\n---") else {
        return false;
    };
    let fm = &rest[..end];
    for line in fm.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("description:") {
            let clean = val.trim().trim_matches('"').trim_matches('\'').trim();
            let lower = clean.to_ascii_lowercase();
            let en_ok = ["use when", "use on", "use before", "you must use"]
                .iter()
                .any(|prefix| lower.contains(prefix));
            let zh_ok = (clean.contains("使用") || clean.contains("加载") || clean.contains("调用"))
                && (clean.starts_with("当")
                    || clean.starts_with("在")
                    || clean.starts_with("每当")
                    || clean.starts_with("遇到")
                    || clean.starts_with("任何")
                    || clean.starts_with("使用时机")
                    || clean.contains("时使用")
                    || clean.contains("前使用")
                    || clean.contains("后使用")
                    || clean.contains("必须使用"));
            return en_ok || zh_ok;
        }
    }
    false
}

/// 静态模拟推演工作流的分层并发阶段、交付件传递与人工审核卡点。
pub fn wf_dry_run(file: &Path, inputs_json: Option<&str>) -> Result<WfDryRunReport> {
    let wf = load_workflow(file)?;
    let inputs_val: serde_json::Value = match inputs_json {
        Some(raw) if !raw.trim().is_empty() => {
            serde_json::from_str(raw).context("解析 --inputs JSON 失败")?
        }
        _ => serde_json::json!({}),
    };

    // 使用 Kahn 分层拓扑排序（忽略 error 回路边）计算并发阶段
    let mut indeg: HashMap<&str, usize> = wf.nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    let node_map: HashMap<&str, &NodeSpec> = wf.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    for e in &wf.edges {
        let is_err_edge = e.source_output == "error"
            || node_map.get(e.source.as_str()).is_some_and(|ns| {
                ns.outputs
                    .iter()
                    .any(|o| o.id == e.source_output && o.kind == OutputKind::Error)
            });
        if is_err_edge {
            continue;
        }
        if let Some(d) = indeg.get_mut(e.target.as_str()) {
            *d += 1;
        }
        adj.entry(e.source.as_str()).or_default().push(e.target.as_str());
    }

    let mut frontier: Vec<&str> = indeg
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(&id, _)| id)
        .collect();
    frontier.sort_by_key(|id| node_map.get(id).map(|n| n.order).unwrap_or(u32::MAX));

    let mut stages: Vec<DryRunStage> = Vec::new();
    let mut human_review_gates: Vec<String> = Vec::new();
    let mut visited = 0usize;

    while !frontier.is_empty() {
        let mut stage_nodes = Vec::new();
        let mut next_frontier = Vec::new();

        for id in &frontier {
            visited += 1;
            if let Some(n) = node_map.get(id) {
                let review_artifacts: Vec<String> = n
                    .artifacts
                    .iter()
                    .filter(|a| a.review_required)
                    .map(|a| {
                        let key = format!("{}.{}", n.id, a.name);
                        human_review_gates.push(key.clone());
                        key
                    })
                    .collect();
                stage_nodes.push(DryRunNodeSummary {
                    id: n.id.clone(),
                    name: n.name.clone(),
                    kind: format!("{:?}", n.kind).to_lowercase(),
                    dynamic: n.dynamic,
                    agent: n
                        .agent
                        .clone()
                        .unwrap_or_else(|| {
                            if n.kind == NodeKind::Workflow {
                                wf.orchestrator.agent.clone()
                            } else {
                                DEFAULT_CORE_WORKER_AGENT.into()
                            }
                        }),
                    deliverables: n
                        .artifacts
                        .iter()
                        .map(|a| format!("{}.{} ({:?})", n.id, a.name, a.artifact_type))
                        .collect(),
                    review_artifacts,
                    outputs: n.outputs.iter().map(|o| o.id.clone()).collect(),
                });
            }
            if let Some(neighbors) = adj.get(id) {
                for &nxt in neighbors {
                    if let Some(d) = indeg.get_mut(nxt) {
                        *d = d.saturating_sub(1);
                        if *d == 0 {
                            next_frontier.push(nxt);
                        }
                    }
                }
            }
        }

        next_frontier.sort_by_key(|id| node_map.get(id).map(|n| n.order).unwrap_or(u32::MAX));
        next_frontier.dedup();

        stages.push(DryRunStage {
            stage: stages.len() + 1,
            parallel: stage_nodes.len() > 1,
            nodes: stage_nodes,
        });
        frontier = next_frontier;
    }

    if visited < wf.nodes.len() {
        bail!("工作流正向拓扑中存在无法分层解析的环路，请先运行 `zf wf lint` 排查");
    }

    Ok(WfDryRunReport {
        workflow_id: wf.id,
        workflow_name: wf.name,
        inputs_provided: inputs_val,
        total_stages: stages.len(),
        human_review_gates,
        stages,
    })
}

fn load_workflow(file: &Path) -> Result<WorkflowSpec> {
    let raw =
        fs::read_to_string(file).with_context(|| format!("读取工作流文件 {} 失败", file.display()))?;
    parse_workflow_yaml(&raw).with_context(|| format!("解析工作流 {} 失败", file.display()))
}

fn serialize_and_verify_workflow(wf: &WorkflowSpec) -> Result<String> {
    let yaml = serialize_workflow_yaml(wf).context("序列化工作流 YAML 失败")?;
    parse_workflow_yaml(&yaml).context("写回前自检工作流合法性失败")?;
    Ok(yaml)
}

fn make_control_node(id: &str, order: u32, name: &str, kind: NodeKind) -> NodeSpec {
    NodeSpec {
        id: id.into(),
        order,
        name: name.into(),
        kind,
        outputs: default_outputs_for_kind(kind),
        ..Default::default()
    }
}

fn make_task_node(
    id: &str,
    order: u32,
    name: &str,
    artifacts: Vec<ArtifactSpec>,
    review_gate: Option<ReviewGateSpec>,
) -> NodeSpec {
    NodeSpec {
        id: id.into(),
        order,
        name: name.into(),
        kind: NodeKind::Task,
        outputs: default_outputs_for_kind(NodeKind::Task),
        agent: Some(DEFAULT_CORE_WORKER_AGENT.into()),
        artifacts,
        review_gate,
        ..Default::default()
    }
}

fn edge(id: &str, src: &str, out: &str, dst: &str, label: Option<String>) -> EdgeSpec {
    EdgeSpec {
        id: id.into(),
        source: src.into(),
        source_output: out.into(),
        target: dst.into(),
        label,
    }
}

fn add_edge_unique(
    edges: &mut Vec<EdgeSpec>,
    src: &str,
    out: &str,
    dst: &str,
    label: Option<String>,
) {
    if edges
        .iter()
        .any(|e| e.source == src && e.source_output == out && e.target == dst)
    {
        return;
    }
    let id = format!("e-{src}-{out}-{dst}");
    edges.push(edge(&id, src, out, dst, label));
}

fn renumber_orders(nodes: &mut [NodeSpec]) {
    for (idx, n) in nodes.iter_mut().enumerate() {
        n.order = idx as u32;
    }
}

fn split_from_port(from: &str) -> (&str, &str) {
    match from.split_once(':') {
        Some((s, o)) if !o.trim().is_empty() => (s.trim(), o.trim()),
        _ => (from.trim(), "next"),
    }
}

fn sanitize_mermaid_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 解析 `--deliverable <name:type:path[:req|opt][:review]>` 紧凑语法。
pub fn parse_deliverable_spec(raw: &str) -> Result<ArtifactSpec> {
    let parts: Vec<&str> = raw.split(':').map(str::trim).collect();
    if parts.len() < 2 {
        bail!(
            "交付件参数 `{raw}` 格式错误，应为 `<name>:<markdown|code|data|binary>[:<path>][:req|opt][:review][:template=<tpl>][:desc=<说明>]`"
        );
    }
    let name = parts[0];
    if name.is_empty() {
        bail!("交付件名称不能为空：`{raw}`");
    }
    let artifact_type = match parts[1].to_ascii_lowercase().as_str() {
        "markdown" | "md" => ArtifactType::Markdown,
        "code" | "patch" | "diff" => ArtifactType::Code,
        "data" | "json" | "yaml" | "csv" => ArtifactType::Data,
        "binary" | "bin" => ArtifactType::Binary,
        other => bail!("不支持的交付件类型 `{other}`（仅支持 markdown | code | data | binary）"),
    };

    let is_modifier = |s: &str| {
        let lower = s.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "" | "req" | "required" | "opt" | "optional" | "review" | "human_review"
        ) || lower.starts_with("template=")
            || lower.starts_with("desc=")
    };

    let (path, mod_start) = if parts.len() >= 3 && !is_modifier(parts[2]) {
        (parts[2].to_string(), 3)
    } else {
        let default_path = match artifact_type {
            ArtifactType::Markdown => format!("review/{name}.md"),
            ArtifactType::Code => format!("patches/{name}.diff"),
            ArtifactType::Data => format!("data/{name}.json"),
            ArtifactType::Binary => format!("files/{name}.bin"),
        };
        (default_path, 2)
    };
    if path.is_empty() {
        bail!("交付件相对路径不能为空：`{raw}`");
    }

    let mut required = true;
    let mut review_required = false;
    let mut template: Option<String> = None;
    let mut description: Option<String> = None;
    for flag in &parts[mod_start..] {
        let lower = flag.to_ascii_lowercase();
        if let Some(rest) = flag
            .strip_prefix("template=")
            .or_else(|| flag.strip_prefix("TEMPLATE="))
        {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                template = Some(trimmed.to_string());
            }
            continue;
        }
        if let Some(rest) = flag
            .strip_prefix("desc=")
            .or_else(|| flag.strip_prefix("DESC="))
        {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                description = Some(trimmed.to_string());
            }
            continue;
        }
        match lower.as_str() {
            "" | "req" | "required" => required = true,
            "opt" | "optional" => required = false,
            "review" | "human_review" => review_required = true,
            other => bail!(
                "未知交付件修饰符 `{other}`（支持 req | opt | review | template=<tpl> | desc=<说明>）"
            ),
        }
    }
    Ok(ArtifactSpec {
        name: name.to_string(),
        artifact_type,
        description,
        template,
        path,
        required,
        review_required,
    })
}

/// 解析 `--output <id:label[:next|error|branch|end]>` 紧凑语法。
pub fn parse_output_spec(raw: &str) -> Result<OutputPortSpec> {
    let parts: Vec<&str> = raw.split(':').map(str::trim).collect();
    if parts.is_empty() || parts[0].is_empty() {
        bail!("出口参数 `{raw}` 格式错误，应为 `<id>:<label>[:next|error|branch|end]`");
    }
    let id = parts[0].to_string();
    let label = parts
        .get(1)
        .filter(|s| !s.is_empty())
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| id.clone());
    let kind = match parts.get(2).map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("next") => OutputKind::Next,
        Some("error") => OutputKind::Error,
        Some("branch") => OutputKind::Branch,
        Some("end") => OutputKind::End,
        Some(other) => bail!("不支持的出口类型 `{other}`（支持 next | error | branch | end）"),
    };
    Ok(OutputPortSpec { id, label, kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wf_cli_full_authoring_lint_and_dry_run_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let wf_path = dir.path().join("demo.zf.yaml");

        // 1. init (review-loop)
        let init_out = wf_init(
            &wf_path,
            "release-prep",
            "发版准备流",
            InitPattern::ReviewLoop,
            false,
        )
        .unwrap();
        assert_eq!(init_out["created"], true);

        // 2. node add with deliverable + review
        wf_node_add(
            &wf_path,
            WfNodeAddArgs {
                id: "security-check".into(),
                name: "安全扫描".into(),
                kind: NodeKind::Task,
                agent: Some("zf.core/worker".into()),
                after: Some("implement".into()),
                before: Some("verify".into()),
                deliverables: vec!["sec_report:markdown:security/report.md:req:review".into()],
                outputs: vec![],
                dynamic: false,
                worktree: WorktreeMode::Isolated,
                prompt_brief: Some("重点扫描第三方依赖 CVE".into()),
            },
        )
        .unwrap();

        // 3. node update
        wf_node_update(
            &wf_path,
            WfNodeUpdateArgs {
                id: "security-check".into(),
                name: None,
                agent: None,
                add_deliverables: vec!["sbom:binary:security/sbom.json:opt".into()],
                require_review: vec!["sec_report".into()],
                prompt_brief: Some("重点扫描第三方依赖 CVE 与权限边界".into()),
                worktree: None,
            },
        )
        .unwrap();

        // 4. inspect (mermaid + tree + json)
        let mermaid = wf_inspect(&wf_path, InspectFormat::Mermaid).unwrap();
        assert!(mermaid.contains("security_check"));
        assert!(mermaid.contains("implement"));
        let tree = wf_inspect(&wf_path, InspectFormat::Tree).unwrap();
        assert!(tree.contains("安全扫描"));

        // 5. lint passes with 0 errors
        let lint = wf_lint(&wf_path, Some(dir.path()), None).unwrap();
        assert!(lint.passed, "lint failed: {:?}", lint.issues);
        assert_eq!(lint.error_count, 0);

        // 6. dry-run shows ordered stages and human review gates
        let dry = wf_dry_run(&wf_path, Some(r#"{"version":"2.0.0"}"#)).unwrap();
        assert!(dry.total_stages >= 5);
        assert!(dry
            .human_review_gates
            .contains(&"security-check.sec_report".to_string()));

        // 7. node remove with --rewire keeps workflow valid
        wf_node_remove(&wf_path, "security-check", true).unwrap();
        let lint_after = wf_lint(&wf_path, Some(dir.path()), None).unwrap();
        assert!(lint_after.passed, "lint after remove failed: {:?}", lint_after.issues);

        // 8. edge add cycle is rejected immediately
        let cyc = wf_edge_add(&wf_path, "verify:next", "draft", None);
        assert!(cyc.is_err(), "引入环路的边必须被拒绝");
    }
}
