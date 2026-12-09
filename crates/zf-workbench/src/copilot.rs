//! Studio AI Flow Copilot：自然语言 -> 合法 `zeroflow/v1` 工作流编排合成与增量演化引擎。
//! 优先尝试本地就绪 Runtime CLI 推理（需显式开启 `prefer_llm`），并在离线/超时/输出非法时自动降级到
//! 确定性领域编排合成器，保证 100% 通过 `validate_workflow` 静态 DAG 校验。

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use zf_contracts::dsl::{
    default_outputs_for_kind, parse_workflow_yaml, serialize_workflow_yaml, validate_workflow,
    ArtifactSpec, AutonomyProfile, EdgeSpec, InputSpec, NodeKind, NodeSpec,
    OrchestratorSpec, ResiliencePolicy, ReviewGateSpec, SecurityFloor, SharedConfig, WorkflowSpec,
    WorktreeMode, DEFAULT_CORE_ORCHESTRATOR_AGENT, DEFAULT_CORE_WORKER_AGENT,
};
use zf_contracts::model::{ArtifactType, StudioCopilotRequest, StudioCopilotResult};
use zf_store::RuntimeConfigRecord;

/// 尝试调用已就绪的本地 Runtime CLI 生成工作流 YAML（35s 超时保护）；失败时返回 Err 供调用方回退。
pub async fn try_llm_copilot_generate(
    req: &StudioCopilotRequest,
    runtime_cfg: &RuntimeConfigRecord,
) -> Result<StudioCopilotResult, String> {
    let bin = runtime_cfg
        .binary_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("运行时 `{}` 未配置可执行文件路径", runtime_cfg.runtime_id))?;

    let mut prompt = String::from(
        "You are ZeroFlow Studio Copilot. Output ONLY one fenced ```yaml ... ``` block containing a complete, valid `schema: zeroflow/v1` workflow YAML.\n\
         Rules:\n\
         - Top-level must include: schema: zeroflow/v1, id, name, version, nodes, edges.\n\
         - Nodes MUST include exactly one kind: start node (id: start) and one kind: end node (id: end).\n\
         - All edges must form a valid DAG (acyclic) and reference existing node ids.\n\
         - Node ids must match ^[a-z0-9][a-z0-9_-]*$.\n\
         - Prefer Chinese display names matching the user's request.\n",
    );
    if let Some(cur) = req
        .current_yaml
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prompt.push_str("\nCurrent workflow YAML to modify (preserve unrelated nodes/edges/overrides):\n```yaml\n");
        prompt.push_str(cur);
        prompt.push_str("\n```\n");
    }
    prompt.push_str("\nUser instruction:\n");
    prompt.push_str(req.instruction.trim());

    let adapter = runtime_cfg.adapter_id.to_ascii_lowercase();
    let mut cmd = tokio::process::Command::new(bin);
    if adapter.contains("claude") || runtime_cfg.runtime_id.contains("claude") {
        cmd.arg("-p").arg(&prompt);
        if let Some(m) = req
            .model_id
            .as_deref()
            .or(runtime_cfg.default_model.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            cmd.arg("--model").arg(m.trim());
        }
    } else if adapter.contains("codex") || runtime_cfg.runtime_id.contains("codex") {
        cmd.arg("exec").arg(&prompt);
        if let Some(m) = req
            .model_id
            .as_deref()
            .or(runtime_cfg.default_model.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            cmd.arg("-m").arg(m.trim());
        }
    } else {
        return Err(format!(
            "运行时 `{}` 暂不支持单轮 Copilot CLI 推理",
            runtime_cfg.runtime_id
        ));
    }

    for (k, v) in &runtime_cfg.env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(35), cmd.output())
        .await
        .map_err(|_| "Runtime CLI 推理超时（35s）".to_string())?
        .map_err(|e| format!("启动 Runtime CLI 失败: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Runtime CLI 非零退出（{}）: {}",
            output.status,
            stderr.chars().take(180).collect::<String>()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let extracted = extract_yaml_block(&stdout)
        .ok_or_else(|| "模型回复中未提取到合法 YAML 代码块".to_string())?;
    let wf = parse_workflow_yaml(&extracted).map_err(|e| format!("LLM 输出 YAML 解析失败: {e}"))?;
    validate_workflow(&wf).map_err(|e| format!("LLM 输出 DAG 校验失败: {e}"))?;
    let normalized = serialize_workflow_yaml(&wf).map_err(|e| e.to_string())?;

    let changes = summarize_spec_changes(
        req.current_yaml
            .as_deref()
            .and_then(|y| parse_workflow_yaml(y).ok())
            .as_ref(),
        &wf,
    );

    Ok(StudioCopilotResult {
        proposed_yaml: normalized,
        summary: format!(
            "已由本地运行时 `{}` 生成并通过静态 DAG 校验（{} 个节点，{} 条边）",
            runtime_cfg.runtime_id,
            wf.nodes.len(),
            wf.edges.len()
        ),
        engine_used: format!("llm:{}", runtime_cfg.runtime_id),
        changes,
        warnings: Vec::new(),
    })
}

/// 确定性工程工作流编排合成器（离线可用，100% 保证合法 `zeroflow/v1` + 无环 DAG）。
pub fn synthesize_workflow_deterministic(
    req: &StudioCopilotRequest,
    extra_warnings: Vec<String>,
) -> Result<StudioCopilotResult, String> {
    let instruction = req.instruction.trim();
    if instruction.is_empty() {
        return Err("请输入编排指令，例如「新增安全边界审计与门禁节点」或「开启无人值守过夜自愈策略」".into());
    }

    let before_wf = req
        .current_yaml
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|y| parse_workflow_yaml(y).ok());

    let mut changes: Vec<String> = Vec::new();
    let mut warnings = extra_warnings;

    let mut wf = if let Some(existing) = before_wf.clone() {
        existing
    } else {
        changes.push("从零构建完整 `zeroflow/v1` 工程交付工作流骨架".into());
        build_fresh_workflow_skeleton(instruction)
    };

    let lower = instruction.to_ascii_lowercase();
    let is_fresh = before_wf.is_none();

    // 1. 介入档位与自愈容错策略调整
    if contains_any(
        &lower,
        &[
            "过夜",
            "无人值守",
            "自愈",
            "自动重试",
            "overnight",
            "unattended",
            "resilience",
            "fallback",
        ],
    ) {
        wf.autonomy_profile = AutonomyProfile::UnattendedOvernight;
        wf.resilience = ResiliencePolicy {
            max_auto_retries: wf.resilience.max_auto_retries.max(3),
            retry_backoff_secs: 15,
            stall_timeout_secs: 300,
            fallback_chain: if wf.resilience.fallback_chain.is_empty() {
                vec!["claude-code".into(), "codex".into()]
            } else {
                wf.resilience.fallback_chain.clone()
            },
            notify_on_blocker: true,
        };
        changes.push(
            "切换介入档位为 `unattended_overnight`，并配置 3 次退避重试与阻塞外部告警".into(),
        );
    } else if contains_any(&lower, &["严控", "严格", "高安全", "strict"]) {
        wf.autonomy_profile = AutonomyProfile::Strict;
        wf.resilience.max_auto_retries = 0;
        changes.push("切换介入档位为 `strict`（严控模式，所有门禁强暂停审批）".into());
    }

    // 2. 删除指定节点（仅在增量修改模式，按与删除动词距离最近精确匹配节点）
    let mut removed_ids: HashSet<String> = HashSet::new();
    let delete_kws = ["删除", "移除", "去掉", "remove", "delete"];
    if !is_fresh && contains_any(&lower, &delete_kws) {
        let candidate = find_node_near_keywords(&wf.nodes, instruction, &lower, &delete_kws)
            .map(|idx| (wf.nodes[idx].id.clone(), wf.nodes[idx].name.clone()));

        if let Some((rm_id, rm_name)) = candidate {
            remove_node_and_rewire(&mut wf, &rm_id);
            removed_ids.insert(rm_id.clone());
            changes.push(format!("移除节点 `{rm_name}` (`{rm_id}`) 并自动桥接上下游连线"));
        } else {
            warnings.push("未在当前图中精确匹配到要删除的节点 ID 或名称，已跳过删除操作".into());
        }
    }

    // 3. 动态并发裂化升级
    let dynamic_kws = [
        "动态",
        "并行",
        "并发",
        "裂化",
        "dynamic",
        "parallel",
        "fan-out",
    ];
    if contains_any(&lower, &dynamic_kws) {
        let target_idx = find_node_near_keywords(&wf.nodes, instruction, &lower, &dynamic_kws)
            .or_else(|| {
                wf.nodes.iter().position(|n| {
                    matches!(n.kind, NodeKind::Task | NodeKind::Workflow)
                        && (n.id.contains("dev")
                            || n.id.contains("impl")
                            || n.id.contains("code")
                            || n.name.contains("开发")
                            || n.name.contains("实现"))
                })
            })
            .or_else(|| {
                wf.nodes
                    .iter()
                    .position(|n| matches!(n.kind, NodeKind::Task | NodeKind::Workflow))
            });

        if let Some(idx) = target_idx {
            let n = &mut wf.nodes[idx];
            n.dynamic = true;
            n.worktree = WorktreeMode::Isolated;
            let mut c = n.constraints.clone().unwrap_or_default();
            c.max_concurrency = c.max_concurrency.max(4);
            c.approve_plan_before_expand = true;
            n.constraints = Some(c);
            changes.push(format!(
                "将节点 `{}` (`{}`) 升级为动态并发裂化（`dynamic: true`，并发度 4，Worktree 隔离 + PlanGate 预演）",
                n.name, n.id
            ));
        }
    }

    // 4. 识别并插入典型工程阶段节点
    struct StagePreset {
        keywords: &'static [&'static str],
        id: &'static str,
        name: &'static str,
        artifact_name: &'static str,
        artifact_path: &'static str,
        review_gate: bool,
        worktree: WorktreeMode,
        brief: &'static str,
    }

    let presets = [
        StagePreset {
            keywords: &["架构", "技术方案", "方案设计", "design", "arch"],
            id: "tech-design",
            name: "技术方案与架构设计",
            artifact_name: "design-doc",
            artifact_path: "design.md",
            review_gate: true,
            worktree: WorktreeMode::None,
            brief: "输出系统架构图、接口契约、数据模型与风险回滚方案。",
        },
        StagePreset {
            keywords: &["安全", "审计", "漏洞", "合规", "security", "audit"],
            id: "security-audit",
            name: "安全边界审计与合规门禁",
            artifact_name: "security-report",
            artifact_path: "security-audit.md",
            review_gate: true,
            worktree: WorktreeMode::None,
            brief: "扫描鉴权边界、输入校验、敏感凭证泄露、供应链依赖与权限提升风险，输出安全审计报告。",
        },
        StagePreset {
            keywords: &["代码审查", "code review", "cr", "评审"],
            id: "code-review",
            name: "代码审查与合入门禁",
            artifact_name: "review-report",
            artifact_path: "code-review.md",
            review_gate: true,
            worktree: WorktreeMode::None,
            brief: "检查代码可维护性、边界条件、并发安全与测试覆盖度，汇总阻塞项与改进建议。",
        },
        StagePreset {
            keywords: &["性能", "压测", "基准", "benchmark", "perf", "load"],
            id: "perf-bench",
            name: "性能压测与基准验证",
            artifact_name: "perf-report",
            artifact_path: "perf-bench.md",
            review_gate: false,
            worktree: WorktreeMode::Isolated,
            brief: "运行关键路径基准测试与吞吐/延迟对比，验证无性能回归。",
        },
        StagePreset {
            keywords: &["测试", "验收", "回归", "e2e", "qa", "test"],
            id: "qa-verify",
            name: "自动化测试与质量验收",
            artifact_name: "qa-report",
            artifact_path: "qa-report.md",
            review_gate: false,
            worktree: WorktreeMode::Isolated,
            brief: "执行单元测试、集成测试与关键回归用例，记录覆盖率与验收结论。",
        },
        StagePreset {
            keywords: &["灰度", "发布", "部署", "上线", "canary", "deploy", "release"],
            id: "canary-release",
            name: "灰度发布与回滚校验",
            artifact_name: "release-notes",
            artifact_path: "release-notes.md",
            review_gate: true,
            worktree: WorktreeMode::None,
            brief: "生成变更发布说明、灰度放量检查清单与一键回滚验证步骤。",
        },
        StagePreset {
            keywords: &["文档", "手册", "runbook", "docs"],
            id: "docs-sync",
            name: "工程文档与运维手册同步",
            artifact_name: "docs-summary",
            artifact_path: "docs-summary.md",
            review_gate: false,
            worktree: WorktreeMode::Isolated,
            brief: "同步更新 README、API 契约文档与线上故障排查 Runbook。",
        },
    ];

    let mut inserted_any_stage = false;
    let is_remove_only =
        !is_fresh && contains_any(&lower, &["删除", "移除", "去掉", "remove", "delete"])
            && !contains_any(&lower, &["新增", "添加", "增加", "插入", "加一个", "add", "insert"]);

    if !is_remove_only {
        for preset in presets {
            if contains_any(&lower, preset.keywords) {
                if removed_ids.contains(preset.id) || wf.nodes.iter().any(|n| n.id == preset.id) {
                    continue;
                }
                let node = build_task_node(
                    preset.id,
                    preset.name,
                    preset.artifact_name,
                    preset.artifact_path,
                    preset.review_gate,
                    preset.worktree,
                    preset.brief,
                );
                insert_node_before_end(&mut wf, node);
                changes.push(format!(
                    "新增节点 `{}` (`{}`){}",
                    preset.name,
                    preset.id,
                    if preset.review_gate {
                        " + 人工评审门禁"
                    } else {
                        ""
                    }
                ));
                inserted_any_stage = true;
            }
        }
    }

    // 5. 人工审批门禁增强（若用户提及审批/门禁但没有命中新节点）
    if contains_any(&lower, &["门禁", "审批", "review_gate", "approval", "gate"])
        && !inserted_any_stage
    {
        if let Some(last_task) = wf
            .nodes
            .iter_mut()
            .rev()
            .find(|n| matches!(n.kind, NodeKind::Task | NodeKind::Workflow))
        {
            if last_task.review_gate.is_none() {
                let art_names: Vec<String> = last_task
                    .artifacts
                    .iter()
                    .map(|a| a.name.clone())
                    .collect();
                last_task.review_gate = Some(ReviewGateSpec {
                    artifacts: art_names,
                    required: true,
                    title: Some(format!("{} 人工评审门禁", last_task.name)),
                });
                changes.push(format!(
                    "为节点 `{}` (`{}`) 开启强人工评审门禁 (`review_gate`)",
                    last_task.name, last_task.id
                ));
            }
        }
    }

    // 6. 若以上规则均未产生结构变化且用户显式要求新增，则按指令合成一个定制任务节点
    if changes.is_empty() {
        let custom_title = extract_custom_node_title(instruction);
        let custom_id = next_unique_node_id(&wf, "custom-stage");
        let want_gate = contains_any(&lower, &["门禁", "审批", "审核", "审查", "review", "gate"]);
        let node = build_task_node(
            &custom_id,
            &custom_title,
            "stage-output",
            "output.md",
            want_gate,
            WorktreeMode::Isolated,
            instruction,
        );
        insert_node_before_end(&mut wf, node);
        changes.push(format!("按指令新增定制阶段节点 `{custom_title}` (`{custom_id}`)"));
    }

    reindex_node_orders(&mut wf);
    validate_workflow(&wf).map_err(|e| format!("合成的工作流未通过静态校验: {e}"))?;
    let proposed_yaml = serialize_workflow_yaml(&wf).map_err(|e| e.to_string())?;

    let diff_changes = if let Some(ref orig) = before_wf {
        let mut combined = changes;
        for c in summarize_spec_changes(Some(orig), &wf) {
            if !combined.contains(&c) {
                combined.push(c);
            }
        }
        combined
    } else {
        changes
    };

    Ok(StudioCopilotResult {
        proposed_yaml,
        summary: format!(
            "已完成编排提案并 100% 通过 DAG 静态校验（共 {} 个节点、{} 条连线，{} 项变更）",
            wf.nodes.len(),
            wf.edges.len(),
            diff_changes.len()
        ),
        engine_used: "deterministic_synthesizer".into(),
        changes: diff_changes,
        warnings,
    })
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|k| haystack.contains(k))
}

/// 在用户指令中查找与指定动作词位置最近的非 start/end 节点索引，避免复合指令（如「删除 A 并升级 B」）误匹配。
fn find_node_near_keywords(
    nodes: &[NodeSpec],
    instruction: &str,
    lower: &str,
    keywords: &[&str],
) -> Option<usize> {
    let kw_positions: Vec<usize> = keywords
        .iter()
        .filter_map(|kw| lower.find(kw))
        .collect();
    if kw_positions.is_empty() {
        return None;
    }

    let mut best: Option<(usize, usize)> = None;
    for (idx, n) in nodes.iter().enumerate() {
        if matches!(n.kind, NodeKind::Start | NodeKind::End) {
            continue;
        }
        let id_pos = lower.find(&n.id.to_ascii_lowercase());
        let name_pos = if !n.name.is_empty() {
            instruction.find(&n.name)
        } else {
            None
        };
        let Some(node_pos) = id_pos.or(name_pos) else {
            continue;
        };
        let dist = kw_positions
            .iter()
            .map(|&kp| kp.abs_diff(node_pos))
            .min()
            .unwrap_or(usize::MAX);
        if best.is_none_or(|(best_dist, _)| dist < best_dist) {
            best = Some((dist, idx));
        }
    }
    best.map(|(_, idx)| idx)
}

fn build_fresh_workflow_skeleton(instruction: &str) -> WorkflowSpec {
    let mut inputs = BTreeMap::new();
    inputs.insert(
        "user_request".into(),
        InputSpec {
            input_type: "string".into(),
            required: true,
            label: Some("工程需求或任务目标".into()),
            default: None,
        },
    );

    let short_name: String = instruction
        .chars()
        .filter(|c| !c.is_control() && *c != '\n')
        .take(22)
        .collect();
    let wf_name = if short_name.trim().is_empty() {
        "AI 工程自动化交付流".to_string()
    } else {
        format!("工程流 · {}", short_name.trim())
    };

    let start = NodeSpec {
        id: "start".into(),
        order: 0,
        name: "开始与需求对齐".into(),
        kind: NodeKind::Start,
        outputs: default_outputs_for_kind(NodeKind::Start),
        ..Default::default()
    };
    let plan = build_task_node(
        "plan-spec",
        "方案规划与任务拆解",
        "plan-doc",
        "plan.md",
        true,
        WorktreeMode::None,
        "分析需求上下文，拆解可验证的工程子任务与交付验收标准。",
    );
    let implement = build_task_node(
        "implement",
        "核心工程实现",
        "impl-summary",
        "summary.md",
        false,
        WorktreeMode::Isolated,
        "在独立 Git Worktree 中完成编码、重构与基础自测，登记代码变更摘要。",
    );
    let end = NodeSpec {
        id: "end".into(),
        order: 99,
        name: "交付汇总与验收结束".into(),
        kind: NodeKind::End,
        outputs: default_outputs_for_kind(NodeKind::End),
        ..Default::default()
    };

    let edges = vec![
        EdgeSpec {
            id: "e-start-plan".into(),
            source: "start".into(),
            source_output: "next".into(),
            target: "plan-spec".into(),
            label: None,
        },
        EdgeSpec {
            id: "e-plan-implement".into(),
            source: "plan-spec".into(),
            source_output: "next".into(),
            target: "implement".into(),
            label: None,
        },
        EdgeSpec {
            id: "e-implement-end".into(),
            source: "implement".into(),
            source_output: "next".into(),
            target: "end".into(),
            label: None,
        },
    ];

    WorkflowSpec {
        schema: "zeroflow/v1".into(),
        id: "copilot-engineering-flow".into(),
        name: wf_name,
        version: "0.1.0".into(),
        description: Some(format!("由 ZeroFlow Studio Copilot 根据指令生成：{instruction}")),
        inputs,
        orchestrator: OrchestratorSpec {
            agent: DEFAULT_CORE_ORCHESTRATOR_AGENT.into(),
            ..Default::default()
        },
        shared: SharedConfig::default(),
        security_floor: SecurityFloor::default(),
        autonomy_profile: AutonomyProfile::Standard,
        resilience: ResiliencePolicy::default(),
        nodes: vec![start, plan, implement, end],
        edges,
    }
}

fn build_task_node(
    id: &str,
    name: &str,
    artifact_name: &str,
    artifact_path: &str,
    with_review_gate: bool,
    worktree: WorktreeMode,
    brief: &str,
) -> NodeSpec {
    let review_gate = if with_review_gate {
        Some(ReviewGateSpec {
            artifacts: vec![artifact_name.to_string()],
            required: true,
            title: Some(format!("{name} 人工审批门禁")),
        })
    } else {
        None
    };
    NodeSpec {
        id: id.to_string(),
        order: 10,
        name: name.to_string(),
        kind: NodeKind::Task,
        outputs: default_outputs_for_kind(NodeKind::Task),
        agent: Some(DEFAULT_CORE_WORKER_AGENT.to_string()),
        worktree,
        artifacts: vec![ArtifactSpec {
            name: artifact_name.to_string(),
            artifact_type: ArtifactType::Markdown,
            template: None,
            path: artifact_path.to_string(),
            required: true,
        }],
        review_gate,
        prompt_brief: Some(brief.to_string()),
        ..Default::default()
    }
}

fn insert_node_before_end(wf: &mut WorkflowSpec, node: NodeSpec) {
    let new_id = node.id.clone();
    let end_id = wf
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::End)
        .map(|n| n.id.clone())
        .unwrap_or_else(|| "end".to_string());

    // 将原先所有指向 end 的边重定向到新节点，再由新节点连向 end
    let mut redirected_any = false;
    for edge in &mut wf.edges {
        if edge.target == end_id && edge.source != new_id {
            edge.target = new_id.clone();
            redirected_any = true;
        }
    }
    if !redirected_any {
        if let Some(prev) = wf
            .nodes
            .iter()
            .rev()
            .find(|n| n.id != end_id && n.id != new_id)
        {
            wf.edges.push(EdgeSpec {
                id: format!("e-{}-{}", prev.id, new_id),
                source: prev.id.clone(),
                source_output: "next".into(),
                target: new_id.clone(),
                label: None,
            });
        }
    }
    wf.edges.push(EdgeSpec {
        id: format!("e-{new_id}-{end_id}"),
        source: new_id.clone(),
        source_output: "next".into(),
        target: end_id.clone(),
        label: None,
    });

    // 若节点使用 depends_on 声明，也同步维护 end 的 depends_on
    if let Some(end_node) = wf.nodes.iter_mut().find(|n| n.id == end_id) {
        if !end_node.depends_on.is_empty() {
            end_node.depends_on = vec![new_id];
        }
    }

    if let Some(end_pos) = wf.nodes.iter().position(|n| n.id == end_id) {
        wf.nodes.insert(end_pos, node);
    } else {
        wf.nodes.push(node);
    }
}

fn remove_node_and_rewire(wf: &mut WorkflowSpec, rm_id: &str) {
    let incoming_sources: Vec<(String, String)> = wf
        .edges
        .iter()
        .filter(|e| e.target == rm_id)
        .map(|e| (e.source.clone(), e.source_output.clone()))
        .collect();
    let outgoing_targets: Vec<String> = wf
        .edges
        .iter()
        .filter(|e| e.source == rm_id)
        .map(|e| e.target.clone())
        .collect();

    wf.edges.retain(|e| e.source != rm_id && e.target != rm_id);
    wf.nodes.retain(|n| n.id != rm_id);
    for n in &mut wf.nodes {
        n.depends_on.retain(|d| d != rm_id);
    }

    let mut existing_pairs: HashSet<(String, String)> = wf
        .edges
        .iter()
        .map(|e| (e.source.clone(), e.target.clone()))
        .collect();
    for (src, out_port) in &incoming_sources {
        for tgt in &outgoing_targets {
            if src != tgt && existing_pairs.insert((src.clone(), tgt.clone())) {
                wf.edges.push(EdgeSpec {
                    id: format!("e-{src}-{tgt}"),
                    source: src.clone(),
                    source_output: out_port.clone(),
                    target: tgt.clone(),
                    label: None,
                });
            }
        }
    }
}

fn reindex_node_orders(wf: &mut WorkflowSpec) {
    let len = wf.nodes.len();
    for (idx, n) in wf.nodes.iter_mut().enumerate() {
        match n.kind {
            NodeKind::Start => n.order = 0,
            NodeKind::End => n.order = (len as u32).saturating_add(1),
            _ => n.order = idx as u32,
        }
    }
}

fn next_unique_node_id(wf: &WorkflowSpec, base: &str) -> String {
    let existing: HashSet<&str> = wf.nodes.iter().map(|n| n.id.as_str()).collect();
    if !existing.contains(base) {
        return base.to_string();
    }
    for i in 2..=99 {
        let cand = format!("{base}-{i}");
        if !existing.contains(cand.as_str()) {
            return cand;
        }
    }
    format!("{base}-x")
}

fn extract_custom_node_title(instruction: &str) -> String {
    let trimmed = instruction
        .trim()
        .trim_start_matches("新增")
        .trim_start_matches("添加")
        .trim_start_matches("增加")
        .trim_start_matches("插入")
        .trim_start_matches("加一个")
        .trim_start_matches("一个")
        .trim();
    let clean: String = trimmed
        .chars()
        .filter(|c| !c.is_control() && *c != '\n')
        .take(24)
        .collect();
    if clean.is_empty() {
        "自定义工程任务节点".into()
    } else {
        clean
    }
}

fn extract_yaml_block(text: &str) -> Option<String> {
    for fence in ["```yaml", "```yml", "```"] {
        if let Some(start_idx) = text.find(fence) {
            let after = &text[start_idx + fence.len()..];
            let body = after.strip_prefix('\r').unwrap_or(after);
            let body = body.strip_prefix('\n').unwrap_or(body);
            if let Some(end_idx) = body.find("```") {
                let candidate = body[..end_idx].trim();
                if candidate.contains("schema:") && candidate.contains("nodes:") {
                    return Some(candidate.to_string());
                }
            }
        }
    }
    let trimmed = text.trim();
    if trimmed.contains("schema:") && trimmed.contains("nodes:") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn summarize_spec_changes(before: Option<&WorkflowSpec>, after: &WorkflowSpec) -> Vec<String> {
    let Some(orig) = before else {
        return vec![format!(
            "全新生成工作流 `{}`（{} 个节点，{} 条边）",
            after.name,
            after.nodes.len(),
            after.edges.len()
        )];
    };
    let mut out = Vec::new();
    let orig_ids: HashSet<&str> = orig.nodes.iter().map(|n| n.id.as_str()).collect();
    let after_ids: HashSet<&str> = after.nodes.iter().map(|n| n.id.as_str()).collect();
    for n in &after.nodes {
        if !orig_ids.contains(n.id.as_str()) {
            out.push(format!("+ 新增节点 `{}` (`{}`)", n.name, n.id));
        }
    }
    for n in &orig.nodes {
        if !after_ids.contains(n.id.as_str()) {
            out.push(format!("- 删除节点 `{}` (`{}`)", n.name, n.id));
        }
    }
    if orig.autonomy_profile != after.autonomy_profile {
        out.push(format!(
            "~ 介入档位变更：{:?} -> {:?}",
            orig.autonomy_profile, after.autonomy_profile
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_fresh_workflow_and_passes_validation() {
        let res = synthesize_workflow_deterministic(
            &StudioCopilotRequest {
                instruction: "生成微服务交付流，包含安全边界审计、性能压测与灰度发布，并开启无人值守过夜自愈".into(),
                current_yaml: None,
                runtime_id: None,
                model_id: None,
                prefer_llm: false,
            },
            Vec::new(),
        )
        .expect("fresh synthesis should succeed");
        let wf = parse_workflow_yaml(&res.proposed_yaml).expect("parse yaml");
        validate_workflow(&wf).expect("validate dag");
        assert_eq!(wf.autonomy_profile, AutonomyProfile::UnattendedOvernight);
        assert!(wf.nodes.iter().any(|n| n.id == "security-audit"));
        assert!(wf.nodes.iter().any(|n| n.id == "perf-bench"));
        assert!(wf.nodes.iter().any(|n| n.id == "canary-release"));
    }

    #[test]
    fn incrementally_mutates_existing_workflow_and_removes_node() {
        let base = synthesize_workflow_deterministic(
            &StudioCopilotRequest {
                instruction: "添加安全审计与性能压测".into(),
                current_yaml: None,
                runtime_id: None,
                model_id: None,
                prefer_llm: false,
            },
            Vec::new(),
        )
        .unwrap();

        let removed = synthesize_workflow_deterministic(
            &StudioCopilotRequest {
                instruction: "删除 perf-bench 节点并将 implement 升级为动态并行裂化".into(),
                current_yaml: Some(base.proposed_yaml),
                runtime_id: None,
                model_id: None,
                prefer_llm: false,
            },
            Vec::new(),
        )
        .unwrap();
        let wf = parse_workflow_yaml(&removed.proposed_yaml).unwrap();
        validate_workflow(&wf).unwrap();
        assert!(!wf.nodes.iter().any(|n| n.id == "perf-bench"));
        let impl_node = wf.nodes.iter().find(|n| n.id == "implement").unwrap();
        assert!(impl_node.dynamic);
    }
}
