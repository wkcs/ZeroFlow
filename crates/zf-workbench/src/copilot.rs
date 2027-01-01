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

/// Studio Copilot 单轮推理完成后上报给工作台用量引擎的回调。
pub type CopilotUsageCallback = Arc<dyn Fn(zf_usage::ZeroFlowUsageInput) + Send + Sync>;

/// 尝试通过 ZPF 运行时适配器契约调用任意已加载的本地 Runtime 生成工作流 YAML（35s 超时保护）；失败时返回 Err 供调用方回退。
pub async fn try_llm_copilot_generate(
    zpf_host: &ZeroFlowZpfHost,
    req: &StudioCopilotRequest,
    runtime_cfg: &RuntimeConfigRecord,
    usage_cb: Option<&CopilotUsageCallback>,
) -> Result<StudioCopilotResult, String> {
    let adapter = zpf_host
        .runtime_adapter(&runtime_cfg.adapter_id)
        .map_err(|e| format!("运行时插件 `{}` 未加载: {e}", runtime_cfg.adapter_id))?;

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

    let model = req
        .model_id
        .as_deref()
        .or(runtime_cfg.default_model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string();

    let stage_dir = std::env::temp_dir().join(format!(
        "zf-copilot-gen-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    let _ = std::fs::create_dir_all(&stage_dir);

    let model_for_usage = model.clone();
    let open_spec = SessionOpenSpec {
        cwd: stage_dir.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model,
        reasoning_effort: runtime_cfg.default_reasoning_effort.clone(),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: Vec::new(),
        binary_path: runtime_cfg.binary_path.clone(),
        extra_args: runtime_cfg.extra_args.clone(),
        system_prompt: String::new(),
        env: runtime_cfg.env.iter().map(|(k, v)| EnvPair { key: k.clone(), value: v.clone() }).collect(),
        mcp_servers: Vec::new(),
        hooks: Vec::new(),
        skill_roots: Vec::new(),
        tool_policy: ToolPolicySpec {
            allow_shell: false, allow_file_write: false, allowed_tools: Vec::new(),
            disallowed_tools: zf_orchestrator::execenv::native_ask_disallowed_tools(),
            zf_bin_path: String::new(),
        },
        resume_session_id: None,
    };
    let turn_req = TurnRequest {
        prompt, attachments: Vec::new(), model_override: None, reasoning_effort_override: None,
        permission_mode_override: None, interaction_mode_override: None, extra_options_override: Vec::new(), system_note: None,
    };

    let session = match tokio::time::timeout(Duration::from_secs(15), adapter.open_session(open_spec, InvokeOpts::default())).await {
        Ok(Ok(WitResult::Ok(s))) => s,
        Ok(Ok(WitResult::Err(err))) => { let _ = std::fs::remove_dir_all(&stage_dir); return Err(format!("启动 Runtime 适配器失败: {err}")); }
        Ok(Err(err)) => { let _ = std::fs::remove_dir_all(&stage_dir); return Err(format!("调用 Runtime 插件失败: {err}")); }
        Err(_) => { let _ = std::fs::remove_dir_all(&stage_dir); return Err("启动 Runtime 适配器超时（15s）".into()); }
    };

    let mut stream = match session.events(InvokeOpts::default()).await {
        Ok(s) => s,
        Err(e) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("打开 Runtime 事件流失败: {e}"));
        }
    };

    let turn_id = match tokio::time::timeout(Duration::from_secs(15), session.start_turn(turn_req, InvokeOpts::default())).await {
        Ok(Ok(WitResult::Ok(tid))) => tid,
        Ok(Ok(WitResult::Err(err))) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("发起 Runtime 回合失败: {err}"));
        }
        Ok(Err(err)) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("调用 Runtime 回合接口失败: {err}"));
        }
        Err(_) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err("发起 Runtime 回合超时（15s）".into());
        }
    };

    let collected = tokio::time::timeout(Duration::from_secs(35), async {
        let (mut buf, mut input_tokens, mut output_tokens, mut cache_read_tokens) = (String::new(), 0u64, 0u64, 0u64);
        while let Some(item) = stream.recv().await {
            match item {
                Ok(AgentEvent::TextDelta(chunk)) if chunk.subagent_id.is_none() => buf.push_str(&chunk.delta),
                Ok(ev @ (AgentEvent::PermissionRequested(_) | AgentEvent::UserInputRequested(_))) => {
                    zf_orchestrator::reject_headless_interaction_async(&session, &ev, "Studio Copilot 单次生成回合不支持交互式权限审批", "Studio Copilot 单次生成回合不支持交互式追问").await;
                }
                Ok(AgentEvent::Usage(u)) => {
                    input_tokens = input_tokens.saturating_add(u.input_tokens);
                    output_tokens = output_tokens.saturating_add(u.output_tokens);
                    cache_read_tokens = cache_read_tokens.saturating_add(u.cache_read_tokens);
                }
                Ok(AgentEvent::TurnCompleted(term)) if turn_id.is_empty() || term.turn_id.is_empty() || term.turn_id == turn_id => {
                    if let Some(final_text) = term.summary.filter(|_| buf.trim().is_empty()) { buf.push_str(&final_text); }
                    break;
                }
                Ok(AgentEvent::TurnFailed(term)) if turn_id.is_empty() || term.turn_id.is_empty() || term.turn_id == turn_id => {
                    return Err(format!("Runtime 推理失败: {}", term.error.unwrap_or_else(|| "未知运行时错误".into())));
                }
                Ok(AgentEvent::SessionEnded(err_opt)) => {
                    if let Some(err) = err_opt.filter(|s| !s.trim().is_empty()) { return Err(format!("Runtime 会话意外终止: {err}")); }
                    break;
                }
                Ok(_) => {}
                Err(err) => return Err(format!("Runtime 事件流异常: {err}")),
            }
        }
        Ok((buf, input_tokens, output_tokens, cache_read_tokens))
    })
    .await;

    if collected.is_err() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            session.interrupt_turn(turn_id.clone(), true, InvokeOpts::default()),
        )
        .await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
    let _ = std::fs::remove_dir_all(&stage_dir);
    let (stdout, in_tok, out_tok, cache_read_tok) = match collected {
        Ok(Ok(v)) => v,
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err("Runtime 推理超时（35s）".into()),
    };

    // 编排助手单次生成推理完成即记录自身用量（即使后续 YAML 校验未通过也已发生真实调用）
    if let Some(cb) = usage_cb {
        let has_real_usage = in_tok > 0 || out_tok > 0 || cache_read_tok > 0;
        cb(zf_usage::ZeroFlowUsageInput {
            key: None,
            runtime_id: runtime_cfg.runtime_id.clone(),
            kind: zf_usage::UsageKind::Copilot,
            session_id: None,
            project_path: None,
            model: if model_for_usage == "default" {
                String::new()
            } else {
                model_for_usage
            },
            at_ms: None,
            input_tokens: in_tok,
            output_tokens: out_tok,
            reasoning_tokens: 0,
            cache_read: cache_read_tok,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: !has_real_usage,
        });
    }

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
            fallback_chain: wf.resilience.fallback_chain.clone(),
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
                    checklist: Vec::new(),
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
        orchestration_mode: None,
        inputs,
        orchestrator: OrchestratorSpec {
            agent: DEFAULT_CORE_ORCHESTRATOR_AGENT.into(),
            ..Default::default()
        },
        shared: SharedConfig::default(),
        security_floor: SecurityFloor::default(),
        session_reminders: Vec::new(),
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
            checklist: Vec::new(),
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
            description: Some(brief.to_string()),
            template: None,
            path: artifact_path.to_string(),
            required: true,
            review_required: with_review_gate,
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

    #[test]
    fn prepares_builtin_studio_workspace_with_skill_and_draft() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let store = zf_store::Store::open(&data_dir.join("desktop.db")).unwrap();

        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let builtins_root = manifest_dir.parent().unwrap().parent().unwrap();
        let draft = "schema: zeroflow/v1\nid: demo\nname: Demo\nversion: 1.0.0\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: e1\n    source: start\n    source_output: next\n    target: end\n";

        let ws = prepare_studio_workspace(
            &data_dir,
            builtins_root,
            &store,
            "session-test/01",
            Some(draft),
        )
        .expect("prepare studio workspace");

        assert!(ws.workspace_root.join(".agents/skills/zf-workflow-studio/SKILL.md").is_file());
        assert!(ws.workspace_root.join(".claude/skills/zf-workflow-studio/SKILL.md").is_file());
        assert!(ws.session_dir.join("AGENTS.md").is_file());
        assert!(ws.session_dir.join("CLAUDE.md").is_file());
        assert!(ws.session_dir.join("reference/available-assets.json").is_file());
        assert!(ws.draft_path.is_file());
        assert_eq!(std::fs::read_to_string(&ws.draft_path).unwrap(), draft);
    }

    #[test]
    fn studio_copilot_binding_and_history_jsonl_cross_runtime_handoff_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session_dir = dir.path().join("studio_workspace").join("sessions").join("s1");
        let stage_dir = session_dir.join(".zf-stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let draft = "schema: zeroflow/v1\nid: demo\nname: Demo\nversion: 1.0.0\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: e1\n    source: start\n    source_output: next\n    target: end\n";

        // 写入 2 轮 history.jsonl 与 claude-code 绑定
        let seq1 = append_studio_copilot_history_turn(
            &session_dir,
            "添加一个安全审计节点",
            "已规划在 implement 后增加 security-audit 节点。",
            vec![],
            "claude-code",
            Some("claude-sonnet-4-6"),
        )
        .expect("append turn 1");
        let seq2 = append_studio_copilot_history_turn(
            &session_dir,
            "再补充一个性能压测节点",
            "已补充 perf-bench 节点并接入 DAG。",
            vec![zf_orchestrator::session_handoff::HandoffToolEvidence {
                call_id: Some("tc-1".into()),
                name: "Edit".into(),
                kind: Some("edit".into()),
                target: Some("draft.workflow.yaml".into()),
                input_preview: "draft.workflow.yaml".into(),
                output_preview: Some("ok".into()),
                is_error: false,
            }],
            "claude-code",
            Some("claude-sonnet-4-6"),
        )
        .expect("append turn 2");
        assert!(seq2 > seq1);

        let binding = zf_orchestrator::session_binding::apply_commit_session_turn(
            None,
            "studio_copilot",
            "s1",
            "claude-code",
            Some("claude-sonnet-4-6"),
            Some("claude-sid-100"),
            seq2,
        );
        save_studio_copilot_binding(&session_dir, &binding).expect("save binding");

        // 切换到 codex：应触发跨运行时双轨交接，resume_session_id 为 None
        let ctx_codex = prepare_copilot_launch_context(
            &session_dir,
            &stage_dir,
            "codex",
            Some("gpt-5.3-codex"),
            Some(draft),
        );
        assert!(ctx_codex.resume_session_id.is_none());
        let handoff = ctx_codex
            .handoff_block
            .as_deref()
            .expect("should produce handoff block");
        assert!(handoff.contains("安全审计节点"));
        assert!(handoff.contains("性能压测节点"));
        assert!(handoff.contains("Demo"));
        assert!(handoff.contains("[用户]"));
        assert!(!handoff.contains("[user]"));

        let sw = ctx_codex
            .runtime_switch
            .expect("should produce runtime_switch info");
        assert_eq!(sw.from_runtime, "claude-code");
        assert_eq!(sw.from_model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(sw.to_runtime, "codex");
        assert_eq!(sw.to_model.as_deref(), Some("gpt-5.3-codex"));
        assert!(sw.carried_context);

        // 未消费时切回 claude-code：应直接复用原 vendor_session_id
        let ctx_back = prepare_copilot_launch_context(
            &session_dir,
            &stage_dir,
            "claude-code",
            Some("claude-sonnet-4-6"),
            Some(draft),
        );
        assert_eq!(
            ctx_back.resume_session_id.as_deref(),
            Some("claude-sid-100")
        );
        assert!(ctx_back.handoff_block.is_none());
        assert!(ctx_back.runtime_switch.is_none());
    }

    #[test]
    fn studio_copilot_reset_cleans_binding_history_and_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let session_dir = data_dir
            .join("studio_workspace")
            .join("sessions")
            .join("reset-s1");
        let stage_dir = session_dir.join(".zf-stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        std::fs::write(session_dir.join("session-binding.json"), "{}").unwrap();
        std::fs::write(session_dir.join("history.jsonl"), "{}\n").unwrap();
        std::fs::write(stage_dir.join("handoff-transcript.md"), "# snap\n").unwrap();

        reset_studio_copilot_session_files(&data_dir, "reset-s1");

        assert!(!session_dir.join("session-binding.json").exists());
        assert!(!session_dir.join("history.jsonl").exists());
        assert!(!stage_dir.join("handoff-transcript.md").exists());
    }

    #[tokio::test]
    async fn studio_copilot_get_state_restores_legacy_and_full_history_plus_proposal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let session_dir = data_dir
            .join("studio_workspace")
            .join("sessions")
            .join("restore-s1");
        std::fs::create_dir_all(&session_dir).unwrap();

        // 1. 写入一条旧版格式 JSONL（不含 thinking/work_entries/proposed_yaml 等新字段）
        let legacy_line = serde_json::json!({
            "seq": 1,
            "user_message": "先看看现有节点",
            "assistant_reply": "当前有 start 和 end 节点。",
            "tool_calls": [{
                "call_id": "old-1",
                "name": "Read",
                "kind": "read",
                "target": "draft.workflow.yaml",
                "input_preview": "draft.workflow.yaml",
                "output_preview": "ok",
                "is_error": false
            }],
            "runtime_id": "claude-code",
            "model_id": "claude-sonnet-4-6",
            "created_at": "2026-12-30T00:00:00Z"
        });
        std::fs::write(
            session_dir.join("history.jsonl"),
            format!("{}\n", serde_json::to_string(&legacy_line).unwrap()),
        )
        .unwrap();

        // 2. 追加一条包含完整恢复字段的新版记录
        let seq2 = append_studio_copilot_history_entry(
            &session_dir,
            "加上安全审计节点",
            "已在 draft.workflow.yaml 中添加安全审计节点。",
            vec![],
            "codex",
            Some("gpt-5.3-codex"),
            StudioCopilotHistoryExtras {
                thinking: Some("分析 DAG 拓扑并插入审计门禁".into()),
                thinking_duration_s: Some(1.2),
                full_tool_calls: vec![serde_json::json!({
                    "id": "tc-2",
                    "kind": "edit",
                    "title": "Write",
                    "target": "draft.workflow.yaml",
                    "status": "done",
                    "output": "written"
                })],
                work_entries: vec![serde_json::json!({
                    "entry_kind": "text",
                    "id": "txt-1",
                    "content": "已完成"
                })],
                duration_ms: Some(2500),
                engine_used: Some("runtime:codex".into()),
                proposed_yaml: Some("schema: zeroflow/v1\nid: demo\n".into()),
                proposal_base_yaml: Some("schema: zeroflow/v1\nid: base\n".into()),
                proposal_valid: true,
                changes: vec!["新增 security-audit".into()],
                ..Default::default()
            },
        )
        .expect("append full entry");
        assert_eq!(seq2, 2);

        let sessions = tokio::sync::Mutex::new(std::collections::HashMap::new());
        // 不传 session_id，验证可自动定位最新历史会话
        let snap = get_studio_copilot_state(&data_dir, &sessions, None, None).await;
        assert_eq!(snap.session_id.as_deref(), Some("restore-s1"));
        assert!(!snap.busy);
        assert_eq!(snap.runtime_id.as_deref(), Some("codex"));
        assert_eq!(snap.model_id.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(snap.turns.len(), 2);
        // 旧记录工具证据兜底转换成功
        assert_eq!(snap.turns[0].tool_calls.len(), 1);
        assert_eq!(snap.turns[0].tool_calls[0]["title"], "Read");
        // 新记录完整字段无损还原
        assert_eq!(
            snap.turns[1].thinking.as_deref(),
            Some("分析 DAG 拓扑并插入审计门禁")
        );
        assert_eq!(snap.turns[1].tool_calls[0]["output"], "written");
        let prop = snap.latest_proposal.expect("should restore latest proposal");
        assert_eq!(prop.seq, 2);
        assert_eq!(prop.proposed_yaml, "schema: zeroflow/v1\nid: demo\n");
        assert_eq!(prop.base_yaml.as_deref(), Some("schema: zeroflow/v1\nid: base\n"));
        assert_eq!(prop.changes, vec!["新增 security-audit".to_string()]);
    }

    #[tokio::test]
    async fn studio_copilot_get_state_prefers_busy_session_and_returns_live_buffer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let buf = Arc::new(std::sync::Mutex::new(ActiveCopilotStreamBuffer {
            runtime_id: "claude-code".into(),
            model_id: Some("claude-sonnet-4-6".into()),
            thinking: "正在检查拓扑…".into(),
            content: "已分析完成一半".into(),
            tool_calls: vec![RecordedToolCall {
                id: "tc-live-1".into(),
                kind: "read".into(),
                title: "Read".into(),
                target: Some("draft.workflow.yaml".into()),
                input: None,
                status: "running".into(),
                duration_ms: None,
                output: None,
            }],
            work_entries: vec![RecordedWorkEntry::Thinking {
                id: "th-1".into(),
                content: "正在检查拓扑…".into(),
                duration_s: None,
            }],
        }));

        let mut map = std::collections::HashMap::new();
        map.insert(
            "live-s1".to_string(),
            StudioCopilotSessionState {
                runtime_id: Some("claude-code".into()),
                model_id: Some("claude-sonnet-4-6".into()),
                busy: true,
                active_user_message: Some("优化并发实现节点".into()),
                active_started_at_ms: Some(1_700_000_000_000),
                active_buffer: Some(buf),
                ..Default::default()
            },
        );
        let sessions = tokio::sync::Mutex::new(map);

        // 即使前端传入了已不存在的旧 session_id，也自动接管后台正在运行的活跃会话
        let snap = get_studio_copilot_state(&data_dir, &sessions, Some("stale-empty"), None).await;
        assert_eq!(snap.session_id.as_deref(), Some("live-s1"));
        assert!(snap.busy);
        let active = snap.active_turn.expect("active turn present");
        assert_eq!(active.user_message, "优化并发实现节点");
        assert_eq!(active.thinking, "正在检查拓扑…");
        assert_eq!(active.content, "已分析完成一半");
        assert_eq!(active.tool_calls.len(), 1);
        assert_eq!(active.tool_calls[0]["status"], "running");
        assert_eq!(active.work_entries.len(), 1);
    }

    #[tokio::test]
    async fn studio_approval_hub_roundtrip_hook_and_cancel() {
        use zf_contracts::ipc::{IpcCommand, IpcResponse};
        use zf_contracts::model::{
            ApprovalPayload, ApprovalVerdict, AskOption, AskQuestionItem, RunRole, RunTokenClaims,
        };
        use zf_host::IpcCommandHandler;

        let (tx, mut rx) = broadcast::channel::<WorkbenchEvent>(32);
        let hub = StudioApprovalHub::new(tx);
        let handler = StudioApprovalIpcHandler::new(hub.clone());
        let claims = RunTokenClaims {
            token_id: "stok-test".into(),
            role: RunRole::Orchestrator,
            workspace_id: "_studio_workspace".into(),
            flow_id: "studio-s-ask".into(),
            node_key: Some("studio-copilot".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        };

        // 1. HookPreTool：原生提问工具必须拦截，常规 Bash 放行
        let deny_ask = handler
            .handle(
                &claims,
                IpcCommand::HookPreTool {
                    tool_name: "AskUserQuestion".into(),
                    arguments_json: "{}".into(),
                    call_id: None,
                },
            )
            .await;
        match deny_ask {
            IpcResponse::Ok { data } => assert_eq!(data["decision"], "deny"),
            other => panic!("预期 deny，实际 {other:?}"),
        }
        let allow_bash = handler
            .handle(
                &claims,
                IpcCommand::HookPreTool {
                    tool_name: "Bash".into(),
                    arguments_json: r#"{"command":"zf wf lint draft.workflow.yaml"}"#.into(),
                    call_id: None,
                },
            )
            .await;
        match allow_bash {
            IpcResponse::Ok { data } => assert_eq!(data["decision"], "allow"),
            other => panic!("预期 allow，实际 {other:?}"),
        }

        // 2. Ask 挂起 -> 广播审批事件 -> 前端 submit 立即唤醒返回裁决
        let handler_arc = Arc::new(handler);
        let h_ask = Arc::clone(&handler_arc);
        let claims_ask = claims.clone();
        let ask_task = tokio::spawn(async move {
            h_ask
                .handle(
                    &claims_ask,
                    IpcCommand::Ask {
                        payload: ApprovalPayload::ask(vec![AskQuestionItem {
                            header: "审批策略".into(),
                            question: "上线前是否需要人工门禁？".into(),
                            options: vec![
                                AskOption {
                                    label: "需要（推荐）".into(),
                                    description: "关键节点人工把关".into(),
                                    preview: None,
                                },
                                AskOption {
                                    label: "全自动".into(),
                                    description: "无人工阻塞".into(),
                                    preview: None,
                                },
                            ],
                            multi_select: false,
                        }]),
                        resume_session_id: None,
                    },
                )
                .await
        });

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("应及时收到 studio-copilot-approval 事件")
            .unwrap();
        assert_eq!(ev.event, "zeroflow://studio-copilot-approval");
        let pending = hub.list_pending("studio-s-ask");
        assert_eq!(pending.len(), 1);
        let apr_id = pending[0].approval_id.clone();

        hub.submit(
            "studio-s-ask",
            &apr_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "审批策略": "需要（推荐）" }),
                notes: std::collections::BTreeMap::new(),
            },
        )
        .unwrap();

        let ask_resp = ask_task.await.unwrap();
        match ask_resp {
            IpcResponse::Approved {
                approval_id,
                verdict: ApprovalVerdict::Answered { answers, .. },
                ..
            } => {
                assert_eq!(approval_id, apr_id);
                assert_eq!(answers["审批策略"].as_str(), Some("需要（推荐）"));
            }
            other => panic!("预期 Approved::Answered，实际 {other:?}"),
        }
        assert!(hub.list_pending("studio-s-ask").is_empty());

        // 3. PermissionRequest 挂起后 cancel_session 应立即解除阻塞并返回 Deny
        let h_perm = Arc::clone(&handler_arc);
        let claims_perm = claims.clone();
        let perm_task = tokio::spawn(async move {
            h_perm
                .handle(
                    &claims_perm,
                    IpcCommand::PermissionRequest {
                        payload: ApprovalPayload::Permission {
                            title: "覆盖草稿".into(),
                            action: "file:overwrite".into(),
                            resource: "draft.workflow.yaml".into(),
                            reason: "全量重建工作流".into(),
                            is_destructive: None,
                            allow_session_grant: None,
                            subagent_id: None,
                            subagent_title: None,
                            plan_markdown: None,
                            source: None,
                        },
                        resume_session_id: None,
                    },
                )
                .await
        });
        while hub.list_pending("studio-s-ask").is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        hub.cancel_session("studio-s-ask");
        let perm_resp = perm_task.await.unwrap();
        assert!(matches!(
            perm_resp,
            IpcResponse::Approved {
                verdict: ApprovalVerdict::Deny { .. },
                ..
            }
        ));
        assert!(hub.list_pending("studio-s-ask").is_empty());
    }

    #[tokio::test]
    async fn studio_copilot_meta_list_rename_bind_and_delete_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let sessions_root = studio_sessions_root(&data_dir);
        let legacy_dir = sessions_root.join("legacy-wf-a");
        std::fs::create_dir_all(&legacy_dir).unwrap();

        // 1. 构造无 meta.json 的旧版会话目录（含 history.jsonl 与 draft.workflow.yaml）
        append_studio_copilot_history_turn(
            &legacy_dir,
            "帮我给发布流加一个灰度验证节点\n详细说明第二行",
            "已添加灰度验证节点。",
            vec![],
            "claude-code",
            Some("claude-sonnet-4-6"),
        )
        .expect("append legacy turn");
        std::fs::write(
            legacy_dir.join("draft.workflow.yaml"),
            "schema: zeroflow/v1\nid: wf-alpha\nname: 发布流 Alpha\nversion: 1.0.0\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: e1\n    source: start\n    source_output: next\n    target: end\n",
        )
        .unwrap();

        // 2. 构造第二个已写入 meta.json 的会话（绑定 wf-beta）
        let beta_dir = sessions_root.join("meta-wf-b");
        std::fs::create_dir_all(&beta_dir).unwrap();
        append_studio_copilot_history_turn(
            &beta_dir,
            "重构测试流水线",
            "完成。",
            vec![],
            "codex",
            Some("gpt-5.3-codex"),
        )
        .expect("append beta turn");
        update_studio_copilot_meta_on_commit(
            &beta_dir,
            "meta-wf-b",
            "重构测试流水线",
            "codex",
            Some("gpt-5.3-codex"),
            true,
            Some("wf-beta"),
            Some("测试流 Beta"),
            Some("wf-beta@1.0.0"),
            false,
        );

        let sessions = tokio::sync::Mutex::new(std::collections::HashMap::new());
        // 内存中加入一个首轮尚未落盘的 busy 会话，验证置顶显示
        {
            let mut map = sessions.lock().await;
            map.insert(
                "busy-new".into(),
                StudioCopilotSessionState {
                    busy: true,
                    runtime_id: Some("claude-code".into()),
                    active_user_message: Some("从零生成一个巡检流".into()),
                    active_workflow_id: Some("wf-alpha".into()),
                    active_workflow_name: Some("发布流 Alpha".into()),
                    active_started_at_ms: Some(1_700_000_000_000),
                    ..Default::default()
                },
            );
        }

        // 3. 列出全部：busy 会话置顶，旧目录自动回填标题与 workflow_id
        let all = list_studio_copilot_sessions(&data_dir, &sessions, None).await;
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].session_id, "busy-new");
        assert!(all[0].busy);

        let alpha_only = list_studio_copilot_sessions(&data_dir, &sessions, Some("wf-alpha")).await;
        assert_eq!(alpha_only.len(), 2);
        let legacy_sum = alpha_only
            .iter()
            .find(|s| s.session_id == "legacy-wf-a")
            .expect("legacy summary");
        assert_eq!(legacy_sum.title, "帮我给发布流加一个灰度验证节点");
        assert_eq!(legacy_sum.workflow_name.as_deref(), Some("发布流 Alpha"));
        assert_eq!(legacy_sum.turn_count, 1);

        // 4. 重命名后标记 title_custom = true，后续提交不覆盖自定义标题
        let renamed = rename_studio_copilot_session(&data_dir, &sessions, "meta-wf-b", "压测与回归优化")
            .await
            .expect("rename");
        assert_eq!(renamed.title, "压测与回归优化");
        assert!(renamed.title_custom);
        update_studio_copilot_meta_on_commit(
            &beta_dir,
            "meta-wf-b",
            "追加一个无关首行",
            "codex",
            Some("gpt-5.3-codex"),
            false,
            Some("wf-beta"),
            Some("测试流 Beta"),
            Some("wf-beta@1.1.0"),
            false,
        );
        let after_update = list_studio_copilot_sessions(&data_dir, &sessions, Some("wf-beta")).await;
        assert_eq!(after_update[0].title, "压测与回归优化");
        assert_eq!(after_update[0].entry_key.as_deref(), Some("wf-beta@1.1.0"));

        // 5. 重绑工作流
        let rebound = bind_studio_copilot_session_workflow(
            &data_dir,
            &sessions,
            "meta-wf-b",
            "wf-gamma",
            Some("新发布流 Gamma"),
            Some("wf-gamma@1.0.0"),
            false,
        )
        .await
        .expect("bind");
        assert_eq!(rebound.workflow_id.as_deref(), Some("wf-gamma"));
        assert!(!rebound.is_draft);

        // 6. 删除会话（含取消审批与清理内存/目录）
        let (tx, _rx) = broadcast::channel::<WorkbenchEvent>(8);
        let hub = StudioApprovalHub::new(tx);
        delete_studio_copilot_session(&data_dir, &sessions, &hub, "busy-new")
            .await
            .expect("delete busy");
        delete_studio_copilot_session(&data_dir, &sessions, &hub, "meta-wf-b")
            .await
            .expect("delete disk");
        assert!(!beta_dir.exists());
        let remaining = list_studio_copilot_sessions(&data_dir, &sessions, None).await;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].session_id, "legacy-wf-a");
    }

    #[tokio::test]
    async fn studio_copilot_chat_rejects_cross_workflow_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let builtins_root = dir.path().join("builtins");
        let session_dir = studio_sessions_root(&data_dir).join("bound-s1");
        std::fs::create_dir_all(&session_dir).unwrap();
        update_studio_copilot_meta_on_commit(
            &session_dir,
            "bound-s1",
            "优化工作流 A",
            "claude-code",
            None,
            false,
            Some("wf-a"),
            Some("工作流 A"),
            Some("wf-a@1.0.0"),
            false,
        );

        let store = Store::open_in_memory().expect("store");
        let zpf_dir = dir.path().join("zpf");
        std::fs::create_dir_all(&zpf_dir).unwrap();
        std::fs::create_dir_all(&builtins_root).unwrap();
        let zpf_host = ZeroFlowZpfHost::boot(&zpf_dir, &builtins_root)
            .await
            .expect("host");
        let signer = zf_host::RunTokenSigner::random();
        let (tx, _rx) = broadcast::channel::<WorkbenchEvent>(8);
        let hub = StudioApprovalHub::new(tx.clone());
        let sessions = tokio::sync::Mutex::new(std::collections::HashMap::new());

        let err = run_studio_copilot_chat(
            &data_dir,
            &builtins_root,
            &store,
            &zpf_host,
            &signer,
            "127.0.0.1:0",
            &hub,
            &tx,
            &sessions,
            None,
            &StudioCopilotChatRequest {
                session_id: "bound-s1".into(),
                message: "误发给工作流 B".into(),
                current_yaml: None,
                runtime_id: None,
                model_id: None,
                reasoning_effort: None,
                attachments: vec![],
                workflow_id: Some("wf-b".into()),
                workflow_name: Some("工作流 B".into()),
                entry_key: Some("wf-b@1.0.0".into()),
                is_draft: false,
            },
        )
        .await
        .expect_err("must reject cross-workflow write");
        assert!(err.contains("wf-a"));
        assert!(err.contains("wf-b"));
    }
}

// ============================================================================
// 内置编排工作区 + 多轮流式 Studio Copilot 会话引擎
// ============================================================================

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, InteractionMode, SessionOpenSpec, ToolPolicySpec,
    TurnRequest,
};
use zf_host::ZeroFlowZpfHost;
use zf_orchestrator::execenv::resolve_runtime_capability;
use zf_orchestrator::session_binding::{
    apply_commit_session_turn, apply_invalidate_runtime_handle, resolve_session_launch_v2,
    sanitize_cross_runtime_options, SessionLaunchDecision, SessionLaunchOptions,
};
use zf_orchestrator::session_handoff::{
    build_handoff_payload, compute_gap_summary, materialize_handoff_persistent,
    remove_scope_handoff_snapshot, BuildHandoffInput, HandoffToolEvidence, HandoffTurn,
    ManifestHandoffInfo,
};
use zf_orchestrator::watchdog::drain_events_with_watchdog_cancelable;
use zf_orchestrator::{RecordedToolCall, RecordedWorkEntry, WatchdogError};
use zf_store::{HandoffReason, SessionRuntimeBindingRecord, Store};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::state::{copy_dir_recursive, WorkbenchEvent};

/// 编排助手跨运行时切换或原生 Resume 失败降级的结构化提示信息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioCopilotRuntimeSwitchInfo {
    pub from_runtime: String,
    #[serde(default)]
    pub from_model: Option<String>,
    pub to_runtime: String,
    #[serde(default)]
    pub to_model: Option<String>,
    pub reason: String,
    pub carried_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns_carried: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_evidence_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_files_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intervening_runtimes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_preview: Option<String>,
}

impl StudioCopilotRuntimeSwitchInfo {
    fn from_manifest(
        from_runtime: String,
        from_model: Option<String>,
        to_runtime: String,
        to_model: Option<String>,
        reason: HandoffReason,
        carried_context: bool,
        info: Option<&ManifestHandoffInfo>,
        intervening_runtimes: Vec<String>,
    ) -> Self {
        Self {
            from_runtime,
            from_model,
            to_runtime,
            to_model,
            reason: reason.as_str().to_string(),
            carried_context,
            handoff_mode: info.map(|i| i.handoff_kind.clone()).filter(|s| !s.is_empty()),
            turns_carried: info.map(|i| i.turns_carried),
            total_turns: info.map(|i| i.total_turns),
            tool_evidence_count: info.map(|i| i.tool_evidence_count),
            stale_files_count: info.map(|i| i.stale_files_count),
            truncated: info.map(|i| i.truncated),
            snapshot_path: info.and_then(|i| i.snapshot_path.clone()),
            intervening_runtimes: (!intervening_runtimes.is_empty()).then_some(intervening_runtimes),
            handoff_preview: info.and_then(|i| i.preview_excerpt.clone()),
        }
    }
}

/// 编排助手对话历史持久化条目（写入 `<session_dir>/history.jsonl`）。
///
/// 新增的恢复字段全部使用 `#[serde(default)]`，保持对历史版本 JSONL 文件的向后兼容。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StudioCopilotHistoryEntry {
    seq: i64,
    user_message: String,
    assistant_reply: String,
    #[serde(default)]
    tool_calls: Vec<HandoffToolEvidence>,
    runtime_id: String,
    #[serde(default)]
    model_id: Option<String>,
    created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thinking_duration_s: Option<f64>,
    /// 完整工具调用记录（含 `output` / `input` / `duration_ms`），区别于交接摘要 `tool_calls`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    full_tool_calls: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    work_entries: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt_trace: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposed_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposal_base_yaml: Option<String>,
    #[serde(default = "default_proposal_valid")]
    proposal_valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposal_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

fn default_proposal_valid() -> bool {
    true
}

/// 编排助手历史轮次对外快照（供前端刷新或重启后无损还原对话记录）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotHistoryRecord {
    pub seq: i64,
    pub user_message: String,
    pub assistant_reply: String,
    pub runtime_id: String,
    #[serde(default)]
    pub model_id: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub thinking_duration_s: Option<f64>,
    #[serde(default)]
    pub tool_calls: Vec<serde_json::Value>,
    #[serde(default)]
    pub work_entries: Vec<serde_json::Value>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub engine_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_trace: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_base_yaml: Option<String>,
    #[serde(default = "default_proposal_valid")]
    pub proposal_valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_error: Option<String>,
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// 编排助手正在执行中的轮次实时快照（供 WebView 刷新后即时恢复流式输出）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotActiveTurnSnapshot {
    pub user_message: String,
    pub runtime_id: String,
    #[serde(default)]
    pub model_id: Option<String>,
    pub started_at_ms: i64,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<serde_json::Value>,
    #[serde(default)]
    pub work_entries: Vec<serde_json::Value>,
}

/// 编排助手最近一次工作流变更提案快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotProposalSnapshot {
    pub seq: i64,
    pub proposed_yaml: String,
    #[serde(default)]
    pub base_yaml: Option<String>,
    pub valid: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub engine_used: String,
}

/// 编排助手会话逻辑归属与列表元数据（写入 `<session_dir>/meta.json`）。
///
/// 物理工作目录保持扁平隔离在 `$ZEROFLOW_HOME/studio_workspace/sessions/<session_id>/`，
/// 通过 `workflow_id` 建立逻辑绑定，避免工作流改名或版本升级时搬迁目录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotSessionMeta {
    pub session_id: String,
    pub title: String,
    /// 用户是否手动重命名过；为 `true` 时后续轮次不再自动覆盖标题
    #[serde(default)]
    pub title_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_key: Option<String>,
    #[serde(default)]
    pub is_draft: bool,
    /// 预留：可选关联的只读参考项目 ID（本期不绑定外部工作目录，保持前向兼容）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_workspace_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub turn_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model_id: Option<String>,
    #[serde(default)]
    pub has_proposal: bool,
}

/// 编排助手会话列表摘要（合并磁盘元数据与内存实时运行态）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotSessionSummary {
    pub session_id: String,
    pub title: String,
    #[serde(default)]
    pub title_custom: bool,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub entry_key: Option<String>,
    #[serde(default)]
    pub is_draft: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub turn_count: usize,
    #[serde(default)]
    pub last_runtime_id: Option<String>,
    #[serde(default)]
    pub last_model_id: Option<String>,
    #[serde(default)]
    pub has_proposal: bool,
    #[serde(default)]
    pub busy: bool,
}

impl StudioCopilotSessionMeta {
    fn into_summary(self, busy: bool) -> StudioCopilotSessionSummary {
        StudioCopilotSessionSummary {
            session_id: self.session_id,
            title: self.title,
            title_custom: self.title_custom,
            workflow_id: self.workflow_id,
            workflow_name: self.workflow_name,
            entry_key: self.entry_key,
            is_draft: self.is_draft,
            created_at: self.created_at,
            updated_at: self.updated_at,
            turn_count: self.turn_count,
            last_runtime_id: self.last_runtime_id,
            last_model_id: self.last_model_id,
            has_proposal: self.has_proposal,
            busy,
        }
    }
}

/// 编排助手完整会话状态快照（支持跨切页、刷新 WebView 与应用重启后恢复）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotSessionSnapshot {
    #[serde(default)]
    pub session_id: Option<String>,
    pub workspace_dir: String,
    pub busy: bool,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub turns: Vec<StudioCopilotHistoryRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<StudioCopilotActiveTurnSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_proposal: Option<StudioCopilotProposalSnapshot>,
    #[serde(default)]
    pub pending_approvals: Vec<zf_store::ApprovalRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<StudioCopilotSessionSummary>,
}

/// 编排助手独立审批通道状态变更事件载荷（事件名：`zeroflow://studio-copilot-approval`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotApprovalEventPayload {
    pub session_id: String,
    pub approvals: Vec<zf_store::ApprovalRecord>,
}

struct StudioApprovalEntry {
    record: zf_store::ApprovalRecord,
    waiter: Option<tokio::sync::oneshot::Sender<zf_contracts::model::ApprovalVerdict>>,
}

/// 编排助手专属轻量内存审批中心（仅服务编排助手抽屉内的 `zf_ask` / `zf_permission_request`，
/// 不写入业务工作区 SQLite `approvals` 表，也不污染全局决策收件箱）。
#[derive(Clone)]
pub struct StudioApprovalHub {
    entries: Arc<std::sync::Mutex<std::collections::HashMap<String, StudioApprovalEntry>>>,
    event_tx: broadcast::Sender<WorkbenchEvent>,
}

impl StudioApprovalHub {
    pub fn new(event_tx: broadcast::Sender<WorkbenchEvent>) -> Self {
        Self {
            entries: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            event_tx,
        }
    }

    /// 列出指定编排助手会话当前待处理的全部提问与权限申请（按创建时间升序）。
    pub fn list_pending(&self, session_id: &str) -> Vec<zf_store::ApprovalRecord> {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut list: Vec<zf_store::ApprovalRecord> = guard
            .values()
            .filter(|e| {
                e.record.flow_id == session_id
                    && e.record.status == zf_contracts::model::ApprovalStatus::Pending
            })
            .map(|e| e.record.clone())
            .collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        list
    }

    fn emit_session_approvals(&self, session_id: &str) {
        let payload = StudioCopilotApprovalEventPayload {
            session_id: session_id.to_string(),
            approvals: self.list_pending(session_id),
        };
        if let Ok(val) = serde_json::to_value(payload) {
            let _ = self.event_tx.send(WorkbenchEvent {
                event: "zeroflow://studio-copilot-approval".into(),
                payload: val,
            });
        }
    }

    /// 创建一条编排助手待审批项并阻塞等待前端抽屉提交裁决（或会话中止取消）。
    pub async fn request_blocking(
        &self,
        session_id: &str,
        node_key: &str,
        kind: zf_contracts::model::ApprovalKind,
        payload: zf_contracts::model::ApprovalPayload,
        resume_session_id: Option<&str>,
    ) -> Result<(String, zf_contracts::model::ApprovalVerdict), String> {
        let approval_id = format!(
            "sapr-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        );
        let record = zf_store::ApprovalRecord {
            approval_id: approval_id.clone(),
            flow_id: session_id.to_string(),
            node_key: node_key.to_string(),
            kind,
            status: zf_contracts::model::ApprovalStatus::Pending,
            payload,
            verdict: None,
            resume_session_id: resume_session_id.map(ToString::to_string),
            created_at: chrono::Utc::now().to_rfc3339(),
            resolved_at: None,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut guard = match self.entries.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.insert(
                approval_id.clone(),
                StudioApprovalEntry {
                    record,
                    waiter: Some(tx),
                },
            );
        }
        self.emit_session_approvals(session_id);

        match rx.await {
            Ok(verdict) => Ok((approval_id, verdict)),
            Err(_) => {
                // 等待者被意外丢弃时确保清理条目并通知前端
                let mut guard = match self.entries.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard.remove(&approval_id);
                drop(guard);
                self.emit_session_approvals(session_id);
                Err("编排助手会话已中止或重置，提问/审批已取消".into())
            }
        }
    }

    /// 由前端抽屉提交提问回答或权限裁决，立即唤醒挂起的 `zf_ask` / `zf_permission_request`。
    pub fn submit(
        &self,
        session_id: &str,
        approval_id: &str,
        verdict: zf_contracts::model::ApprovalVerdict,
    ) -> Result<zf_store::ApprovalRecord, String> {
        let mut entry = {
            let mut guard = match self.entries.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let matched = guard
                .get(approval_id)
                .is_some_and(|e| session_id.is_empty() || e.record.flow_id == session_id);
            if !matched {
                return Err(format!("编排助手待审批项 `{approval_id}` 不存在或已处理"));
            }
            guard
                .remove(approval_id)
                .ok_or_else(|| format!("编排助手待审批项 `{approval_id}` 不存在或已处理"))?
        };
        let target_sid = entry.record.flow_id.clone();
        entry.record.status = zf_contracts::model::ApprovalStatus::Resolved;
        entry.record.verdict = Some(verdict.clone());
        entry.record.resolved_at = Some(chrono::Utc::now().to_rfc3339());
        if let Some(tx) = entry.waiter.take() {
            let _ = tx.send(verdict);
        }
        self.emit_session_approvals(&target_sid);
        Ok(entry.record)
    }

    /// 中止、重置或退出编排助手会话时取消该会话全部挂起的提问/审批，避免子进程阻塞泄漏。
    pub fn cancel_session(&self, session_id: &str) {
        let removed: Vec<StudioApprovalEntry> = {
            let mut guard = match self.entries.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, e)| e.record.flow_id == session_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        if removed.is_empty() {
            return;
        }
        for mut entry in removed {
            if let Some(tx) = entry.waiter.take() {
                let fallback = match entry.record.kind {
                    zf_contracts::model::ApprovalKind::Permission => {
                        zf_contracts::model::ApprovalVerdict::Deny {
                            reason: "编排助手会话已中止".into(),
                        }
                    }
                    _ => zf_contracts::model::ApprovalVerdict::Dismissed {
                        reason: Some("编排助手会话已中止".into()),
                    },
                };
                let _ = tx.send(fallback);
            }
        }
        self.emit_session_approvals(session_id);
    }
}

/// 编排助手专属 IPC 处理器（仅承接 `zf_ask`、`zf_permission_request` 与原生提问拦截 Hook）。
pub struct StudioApprovalIpcHandler {
    hub: StudioApprovalHub,
}

impl StudioApprovalIpcHandler {
    pub fn new(hub: StudioApprovalHub) -> Self {
        Self { hub }
    }
}

#[async_trait::async_trait]
impl zf_host::IpcCommandHandler for StudioApprovalIpcHandler {
    async fn handle(
        &self,
        claims: &zf_contracts::model::RunTokenClaims,
        cmd: zf_contracts::ipc::IpcCommand,
    ) -> zf_contracts::ipc::IpcResponse {
        use zf_contracts::ipc::{IpcCommand, IpcResponse};
        use zf_contracts::model::ApprovalKind;

        let node_key = claims.node_key.as_deref().unwrap_or("studio-copilot");
        match cmd {
            IpcCommand::Ask {
                payload,
                resume_session_id,
            } => match self
                .hub
                .request_blocking(
                    &claims.flow_id,
                    node_key,
                    ApprovalKind::Question,
                    payload,
                    resume_session_id.as_deref(),
                )
                .await
            {
                Ok((approval_id, verdict)) => IpcResponse::Approved {
                    approval_id,
                    verdict,
                    threads: Vec::new(),
                },
                Err(message) => IpcResponse::Err {
                    code: "STUDIO_ASK_CANCELLED".into(),
                    message,
                },
            },
            IpcCommand::PermissionRequest {
                payload,
                resume_session_id,
            } => match self
                .hub
                .request_blocking(
                    &claims.flow_id,
                    node_key,
                    ApprovalKind::Permission,
                    payload,
                    resume_session_id.as_deref(),
                )
                .await
            {
                Ok((approval_id, verdict)) => IpcResponse::Approved {
                    approval_id,
                    verdict,
                    threads: Vec::new(),
                },
                Err(message) => IpcResponse::Err {
                    code: "STUDIO_PERMISSION_CANCELLED".into(),
                    message,
                },
            },
            IpcCommand::HookPreTool {
                tool_name,
                arguments_json,
                ..
            } => {
                let opts = zf_contracts::hook_rules::PreToolRuleOptions {
                    workspace_root: None,
                    disallow_native_ask: true,
                    disallow_native_subagent: false,
                    readonly_zeroflow: false,
                    allow_shell: true,
                    zf_bin: None,
                    protect_secrets: false,
                    forbidden_write_paths: Vec::new(),
                    shell_mode: Some(zf_contracts::agent::ShellMode::Full),
                    write_scope: Some(zf_contracts::agent::WriteScope::Workspace),
                    stage_dir: None,
                    allowed_write_paths: Vec::new(),
                    extra_denied_shell_patterns: Vec::new(),
                };
                match zf_contracts::hook_rules::evaluate_pre_tool(
                    &tool_name,
                    &arguments_json,
                    &opts,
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
                }
            }
            _ => IpcResponse::Err {
                code: "STUDIO_UNSUPPORTED".into(),
                message: "编排工坊内置助手仅支持 `zf_ask`、`zf_permission_request` 与 `zf wf lint/dry-run` 等本地工作流工具，不支持运行期节点编排命令".into(),
            },
        }
    }
}

struct StudioTokenRevokeGuard {
    signer: zf_host::RunTokenSigner,
    token_id: String,
}

impl Drop for StudioTokenRevokeGuard {
    fn drop(&mut self) {
        self.signer.revoke_token_id(&self.token_id);
    }
}

/// 单个活跃轮次的内存流式缓冲（使用短锁 `std::sync::Mutex`，绝不跨 `.await` 持有）。
#[derive(Debug, Clone, Default)]
pub struct ActiveCopilotStreamBuffer {
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub thinking: String,
    pub content: String,
    pub tool_calls: Vec<RecordedToolCall>,
    pub work_entries: Vec<RecordedWorkEntry>,
}

impl ActiveCopilotStreamBuffer {
    fn reset_for_attempt(&mut self, runtime_id: &str, model_id: Option<String>) {
        self.runtime_id = runtime_id.to_string();
        self.model_id = model_id;
        self.thinking.clear();
        self.content.clear();
        self.tool_calls.clear();
        self.work_entries.clear();
    }
}

/// 编排助手单次启动的会话恢复与交接上下文。
struct CopilotLaunchContext {
    resume_session_id: Option<String>,
    handoff_block: Option<String>,
    runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>,
    binding: Option<SessionRuntimeBindingRecord>,
    turns: Vec<HandoffTurn>,
    switched_runtime: bool,
}

/// 编排助手对话附件输入。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StudioCopilotAttachment {
    pub name: String,
    pub mime_type: String,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub text_preview: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

/// 编排助手多轮流式对话请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotChatRequest {
    pub session_id: String,
    pub message: String,
    #[serde(default)]
    pub current_yaml: Option<String>,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub attachments: Vec<StudioCopilotAttachment>,
    /// 当前画布绑定的工作流 ID（不含 `@version`）；用于逻辑归属与防串线保护
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub entry_key: Option<String>,
    #[serde(default)]
    pub is_draft: bool,
}

/// 编排助手实时流式增量事件载荷（事件名：`zeroflow://studio-copilot-delta`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotDeltaPayload {
    pub session_id: String,
    pub role: String,
    pub runtime_id: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    /// 工具调用原始输入（仅 role == "tool_call" 时透传，用于流式阶段即时展示编辑内容）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<String>,
    #[serde(default)]
    pub is_error: Option<bool>,
    pub content: String,
}

/// 编排助手单轮对话响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotChatResponse {
    pub session_id: String,
    pub reply_markdown: String,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub thinking_duration_s: Option<f64>,
    #[serde(default)]
    pub tool_calls: Vec<serde_json::Value>,
    #[serde(default)]
    pub work_entries: Vec<serde_json::Value>,
    pub runtime_id: String,
    #[serde(default)]
    pub model_id: Option<String>,
    pub duration_ms: u64,
    pub interrupted: bool,
    pub workspace_dir: String,
    #[serde(default)]
    pub proposed_yaml: Option<String>,
    pub proposal_valid: bool,
    #[serde(default)]
    pub proposal_error: Option<String>,
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub engine_used: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_trace: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>,
}

/// 单个编排助手会话的运行时状态（支持真正多轮上下文续接、实时中断与刷新后状态接管）。
#[derive(Default)]
pub struct StudioCopilotSessionState {
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub vendor_session_id: Option<String>,
    pub active_cancel: Option<Arc<watch::Sender<bool>>>,
    pub active_runtime_session: Option<(Arc<AgentSession>, String)>,
    pub busy: bool,
    pub active_user_message: Option<String>,
    pub active_base_yaml: Option<String>,
    pub active_started_at_ms: Option<i64>,
    pub active_workflow_id: Option<String>,
    pub active_workflow_name: Option<String>,
    pub active_entry_key: Option<String>,
    pub active_is_draft: bool,
    pub active_buffer: Option<Arc<std::sync::Mutex<ActiveCopilotStreamBuffer>>>,
}

/// 已准备好的 ZeroFlow 内置编排工作区上下文。
pub struct PreparedStudioWorkspace {
    pub workspace_root: PathBuf,
    pub session_dir: PathBuf,
    pub skills_root: PathBuf,
    pub draft_path: PathBuf,
    pub before_yaml: Option<String>,
    pub before_hash: Option<String>,
    pub system_prompt: String,
}

pub fn sanitize_session_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "default".into()
    } else {
        cleaned
    }
}

/// 清理指定 Studio Copilot 会话在磁盘上的绑定文件、历史记录与交接快照。
pub fn reset_studio_copilot_session_files(data_dir: &Path, session_id: &str) {
    let safe_sid = sanitize_session_id(session_id);
    let session_dir = data_dir
        .join("studio_workspace")
        .join("sessions")
        .join(&safe_sid);
    for path in [
        session_dir.join("meta.json"),
        session_dir.join("session-binding.json"),
        session_dir.join("history.jsonl"),
        session_dir.join(".zf-stage").join("handoff-transcript.md"),
    ] {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }
    remove_scope_handoff_snapshot("studio_copilot", &safe_sid);
}

fn studio_sessions_root(data_dir: &Path) -> PathBuf {
    data_dir.join("studio_workspace").join("sessions")
}

/// 解析并校验指定会话目录严格位于 `sessions` 根目录下，杜绝路径穿越。
fn resolve_studio_session_dir(data_dir: &Path, session_id: &str) -> (String, PathBuf) {
    let safe_sid = sanitize_session_id(session_id);
    let root = studio_sessions_root(data_dir);
    (safe_sid.clone(), root.join(safe_sid))
}

/// 根据首条用户消息生成简洁会话标题（UTF-8 安全截断至 36 个字符）。
fn derive_studio_session_title(raw: &str) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if first_line.is_empty() {
        return "新对话".into();
    }
    let char_count = first_line.chars().count();
    if char_count <= 36 {
        first_line.to_string()
    } else {
        let mut out: String = first_line.chars().take(36).collect();
        out.push('…');
        out
    }
}

/// 从 `<session_dir>/meta.json` 读取会话元数据。
fn load_studio_copilot_meta(session_dir: &Path) -> Option<StudioCopilotSessionMeta> {
    let path = session_dir.join("meta.json");
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 将会话元数据原子写入 `<session_dir>/meta.json`（POSIX `0o600`）。
fn save_studio_copilot_meta(
    session_dir: &Path,
    meta: &StudioCopilotSessionMeta,
) -> std::io::Result<()> {
    fs::create_dir_all(session_dir)?;
    let target = session_dir.join("meta.json");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = session_dir.join(format!("meta.json.tmp.{}.{}", std::process::id(), nanos));
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(&bytes)?;
    file.flush()?;
    drop(file);
    fs::rename(&tmp, &target)?;
    Ok(())
}

/// 从磁盘 `meta.json` 或回退由 `history.jsonl` + `draft.workflow.yaml` 推导会话元数据（兼容旧目录）。
fn derive_studio_copilot_meta(
    session_dir: &Path,
    session_id: &str,
    preloaded_entries: Option<&[StudioCopilotHistoryEntry]>,
) -> Option<StudioCopilotSessionMeta> {
    let owned_entries;
    let entries = if let Some(slice) = preloaded_entries {
        slice
    } else {
        owned_entries = load_studio_copilot_history_entries(session_dir).0;
        &owned_entries
    };

    let existing = load_studio_copilot_meta(session_dir);
    if existing.is_none() && entries.is_empty() {
        return None;
    }

    let first_entry = entries.first();
    let last_entry = entries.last();
    let has_proposal = entries.iter().any(|e| e.proposed_yaml.is_some());
    let now_rfc = chrono::Utc::now().to_rfc3339();

    if let Some(mut meta) = existing {
        if meta.session_id.trim().is_empty() {
            meta.session_id = session_id.to_string();
        }
        if !meta.title_custom && (meta.title.trim().is_empty() || meta.title == "新对话") {
            if let Some(first) = first_entry {
                meta.title = derive_studio_session_title(&first.user_message);
            }
        }
        if !entries.is_empty() {
            meta.turn_count = entries.len();
            if has_proposal {
                meta.has_proposal = true;
            }
            if let Some(last) = last_entry {
                if meta.last_runtime_id.is_none() {
                    meta.last_runtime_id = Some(last.runtime_id.clone());
                }
                if meta.last_model_id.is_none() {
                    meta.last_model_id = last.model_id.clone();
                }
                if last.created_at > meta.updated_at {
                    meta.updated_at = last.created_at.clone();
                }
            }
        }
        return Some(meta);
    }

    // 兼容旧版无 `meta.json` 目录：从 `history.jsonl` 与 `draft.workflow.yaml` 自动推导
    let (draft_wf_id, draft_wf_name) = fs::read_to_string(session_dir.join("draft.workflow.yaml"))
        .ok()
        .and_then(|raw| parse_workflow_yaml(&raw).ok())
        .map(|wf| {
            let id = (!wf.id.trim().is_empty()).then_some(wf.id);
            let name = (!wf.name.trim().is_empty()).then_some(wf.name);
            (id, name)
        })
        .unwrap_or((None, None));

    let title = first_entry
        .map(|e| derive_studio_session_title(&e.user_message))
        .unwrap_or_else(|| "新对话".into());
    let created_at = first_entry
        .map(|e| e.created_at.clone())
        .unwrap_or_else(|| now_rfc.clone());
    let updated_at = last_entry
        .map(|e| e.created_at.clone())
        .unwrap_or_else(|| created_at.clone());

    Some(StudioCopilotSessionMeta {
        session_id: session_id.to_string(),
        title,
        title_custom: false,
        workflow_id: draft_wf_id,
        workflow_name: draft_wf_name,
        entry_key: None,
        is_draft: false,
        reference_workspace_id: None,
        created_at,
        updated_at,
        turn_count: entries.len(),
        last_runtime_id: last_entry.map(|e| e.runtime_id.clone()),
        last_model_id: last_entry.and_then(|e| e.model_id.clone()),
        has_proposal,
    })
}

fn clean_opt_string(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// 在成功提交一轮对话后原子更新 `meta.json`。
#[allow(clippy::too_many_arguments)]
fn update_studio_copilot_meta_on_commit(
    session_dir: &Path,
    session_id: &str,
    user_message: &str,
    runtime_id: &str,
    model_id: Option<&str>,
    has_proposal_this_turn: bool,
    workflow_id: Option<&str>,
    workflow_name: Option<&str>,
    entry_key: Option<&str>,
    is_draft: bool,
) {
    let now_rfc = chrono::Utc::now().to_rfc3339();
    let (entries, _) = load_studio_copilot_history_entries(session_dir);
    let mut meta = derive_studio_copilot_meta(session_dir, session_id, Some(&entries)).unwrap_or(
        StudioCopilotSessionMeta {
            session_id: session_id.to_string(),
            title: derive_studio_session_title(user_message),
            title_custom: false,
            workflow_id: None,
            workflow_name: None,
            entry_key: None,
            is_draft,
            reference_workspace_id: None,
            created_at: now_rfc.clone(),
            updated_at: now_rfc.clone(),
            turn_count: entries.len(),
            last_runtime_id: None,
            last_model_id: None,
            has_proposal: false,
        },
    );

    if !meta.title_custom && (meta.title.trim().is_empty() || meta.title == "新对话") {
        meta.title = derive_studio_session_title(user_message);
    }
    if let Some(wf_id) = clean_opt_string(workflow_id) {
        meta.workflow_id = Some(wf_id);
        meta.is_draft = is_draft;
    }
    if let Some(wf_name) = clean_opt_string(workflow_name) {
        meta.workflow_name = Some(wf_name);
    }
    if let Some(ek) = clean_opt_string(entry_key) {
        meta.entry_key = Some(ek);
    }
    meta.updated_at = now_rfc;
    meta.turn_count = entries.len().max(meta.turn_count);
    meta.last_runtime_id = Some(runtime_id.to_string());
    meta.last_model_id = clean_opt_string(model_id);
    if has_proposal_this_turn {
        meta.has_proposal = true;
    }
    let _ = save_studio_copilot_meta(session_dir, &meta);
}

/// 列出编排助手历史会话摘要（合并磁盘目录与内存中尚未落盘的 `busy` 会话）。
pub async fn list_studio_copilot_sessions(
    data_dir: &Path,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    workflow_id_filter: Option<&str>,
) -> Vec<StudioCopilotSessionSummary> {
    let sessions_root = studio_sessions_root(data_dir);
    let filter_wf = clean_opt_string(workflow_id_filter);

    let mut by_sid: std::collections::HashMap<String, StudioCopilotSessionSummary> =
        std::collections::HashMap::new();

    if let Ok(dir_iter) = fs::read_dir(&sessions_root) {
        for entry in dir_iter.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(meta) = derive_studio_copilot_meta(&path, name, None) {
                by_sid.insert(meta.session_id.clone(), meta.into_summary(false));
            }
        }
    }

    // 合并内存中的实时运行态（含首轮尚未落盘的 `busy` 会话）
    {
        let map = sessions.lock().await;
        for (sid, st) in map.iter() {
            let safe_sid = sanitize_session_id(sid);
            let existing_key = if by_sid.contains_key(sid) {
                Some(sid.clone())
            } else if by_sid.contains_key(&safe_sid) {
                Some(safe_sid.clone())
            } else {
                None
            };
            if let Some(k) = existing_key {
                if let Some(sum) = by_sid.get_mut(&k) {
                    sum.busy = st.busy;
                    if st.busy {
                        if let Some(rt) = st.runtime_id.as_ref() {
                            sum.last_runtime_id = Some(rt.clone());
                        }
                        if let Some(m) = st.model_id.as_ref() {
                            sum.last_model_id = Some(m.clone());
                        }
                    }
                }
            } else if st.busy {
                let ts = st
                    .active_started_at_ms
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
                let title = st
                    .active_user_message
                    .as_deref()
                    .map(derive_studio_session_title)
                    .unwrap_or_else(|| "新对话".into());
                by_sid.insert(
                    safe_sid.clone(),
                    StudioCopilotSessionSummary {
                        session_id: safe_sid,
                        title,
                        title_custom: false,
                        workflow_id: st.active_workflow_id.clone(),
                        workflow_name: st.active_workflow_name.clone(),
                        entry_key: st.active_entry_key.clone(),
                        is_draft: st.active_is_draft,
                        created_at: ts.clone(),
                        updated_at: ts,
                        turn_count: 0,
                        last_runtime_id: st.runtime_id.clone(),
                        last_model_id: st.model_id.clone(),
                        has_proposal: false,
                        busy: true,
                    },
                );
            }
        }
    }

    let mut list: Vec<StudioCopilotSessionSummary> = by_sid
        .into_values()
        .filter(|s| match filter_wf.as_deref() {
            Some(wf) => s.workflow_id.as_deref() == Some(wf),
            None => true,
        })
        .collect();

    list.sort_by(|a, b| {
        b.busy
            .cmp(&a.busy)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    list
}

/// 重命名指定编排助手会话（写入 `title_custom = true`）。
pub async fn rename_studio_copilot_session(
    data_dir: &Path,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    session_id: &str,
    new_title: &str,
) -> Result<StudioCopilotSessionSummary, String> {
    let cleaned = new_title.trim();
    if cleaned.is_empty() {
        return Err("会话标题不能为空".into());
    }
    let capped: String = cleaned.chars().take(80).collect();
    let (safe_sid, session_dir) = resolve_studio_session_dir(data_dir, session_id);
    if !session_dir.is_dir() {
        return Err("未找到对应的历史会话".into());
    }
    let mut meta = derive_studio_copilot_meta(&session_dir, &safe_sid, None)
        .ok_or_else(|| "未找到对应的历史会话".to_string())?;
    meta.title = capped;
    meta.title_custom = true;
    meta.updated_at = chrono::Utc::now().to_rfc3339();
    save_studio_copilot_meta(&session_dir, &meta)
        .map_err(|e| format!("保存会话标题失败: {e}"))?;

    let busy = {
        let map = sessions.lock().await;
        map.get(session_id)
            .or_else(|| map.get(&safe_sid))
            .is_some_and(|st| st.busy)
    };
    Ok(meta.into_summary(busy))
}

/// 将指定会话重绑到目标工作流（如草稿发布或提案应用到具体工作流后）。
pub async fn bind_studio_copilot_session_workflow(
    data_dir: &Path,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    session_id: &str,
    workflow_id: &str,
    workflow_name: Option<&str>,
    entry_key: Option<&str>,
    is_draft: bool,
) -> Result<StudioCopilotSessionSummary, String> {
    let clean_wf_id = workflow_id.trim();
    if clean_wf_id.is_empty() {
        return Err("工作流 ID 不能为空".into());
    }
    let (safe_sid, session_dir) = resolve_studio_session_dir(data_dir, session_id);
    if !session_dir.is_dir() {
        return Err("未找到对应的历史会话".into());
    }
    let mut meta = derive_studio_copilot_meta(&session_dir, &safe_sid, None)
        .ok_or_else(|| "未找到对应的历史会话".to_string())?;
    meta.workflow_id = Some(clean_wf_id.to_string());
    if let Some(name) = clean_opt_string(workflow_name) {
        meta.workflow_name = Some(name);
    }
    if let Some(ek) = clean_opt_string(entry_key) {
        meta.entry_key = Some(ek);
    }
    meta.is_draft = is_draft;
    meta.updated_at = chrono::Utc::now().to_rfc3339();
    save_studio_copilot_meta(&session_dir, &meta)
        .map_err(|e| format!("更新会话工作流绑定失败: {e}"))?;

    let busy = {
        let map = sessions.lock().await;
        map.get(session_id)
            .or_else(|| map.get(&safe_sid))
            .is_some_and(|st| st.busy)
    };
    Ok(meta.into_summary(busy))
}

/// 删除指定编排助手会话（若正在运行则先中止并取消挂起审批，再清理磁盘目录与快照）。
pub async fn delete_studio_copilot_session(
    data_dir: &Path,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    approval_hub: &StudioApprovalHub,
    session_id: &str,
) -> Result<(), String> {
    let (safe_sid, session_dir) = resolve_studio_session_dir(data_dir, session_id);
    approval_hub.cancel_session(session_id);
    if safe_sid != session_id {
        approval_hub.cancel_session(&safe_sid);
    }

    let (cancel_opt, rt_opt) = {
        let mut map = sessions.lock().await;
        let removed = map.remove(session_id).or_else(|| map.remove(&safe_sid));
        match removed {
            Some(st) => (st.active_cancel, st.active_runtime_session),
            None => (None, None),
        }
    };
    if let Some(cancel) = cancel_opt {
        let _ = cancel.send(true);
    }
    if let Some((rt, turn_id)) = rt_opt {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            rt.interrupt_turn(turn_id, false, zpf_sdk::InvokeOpts::default()),
        )
        .await;
    }

    remove_scope_handoff_snapshot("studio_copilot", &safe_sid);
    if session_dir.is_dir() {
        fs::remove_dir_all(&session_dir).map_err(|e| format!("删除会话目录失败: {e}"))?;
    }
    Ok(())
}

/// 从 `<session_dir>/session-binding.json` 加载会话运行时绑定记录。
fn load_studio_copilot_binding(session_dir: &Path) -> Option<SessionRuntimeBindingRecord> {
    let path = session_dir.join("session-binding.json");
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 将会话运行时绑定记录原子写入 `<session_dir>/session-binding.json`（POSIX `0o600`）。
fn save_studio_copilot_binding(
    session_dir: &Path,
    binding: &SessionRuntimeBindingRecord,
) -> std::io::Result<()> {
    fs::create_dir_all(session_dir)?;
    let target = session_dir.join("session-binding.json");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = session_dir.join(format!(
        "session-binding.json.tmp.{}.{}",
        std::process::id(),
        nanos
    ));
    let bytes = serde_json::to_vec_pretty(binding)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(&bytes)?;
    file.flush()?;
    drop(file);
    fs::rename(&tmp, &target)?;
    Ok(())
}

/// 从 `<session_dir>/history.jsonl` 读取原始历史条目列表。
fn load_studio_copilot_history_entries(session_dir: &Path) -> (Vec<StudioCopilotHistoryEntry>, i64) {
    let path = session_dir.join("history.jsonl");
    let Ok(raw) = fs::read_to_string(&path) else {
        return (Vec::new(), 0);
    };
    let mut entries = Vec::new();
    let mut latest_seq = 0_i64;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<StudioCopilotHistoryEntry>(trimmed) else {
            continue;
        };
        if entry.seq > latest_seq {
            latest_seq = entry.seq;
        }
        entries.push(entry);
    }
    (entries, latest_seq)
}

/// 从 `<session_dir>/history.jsonl` 读取历史对话并转换为 `(Vec<HandoffTurn>, latest_seq)`。
fn load_studio_copilot_history(session_dir: &Path) -> (Vec<HandoffTurn>, i64) {
    let (entries, latest_seq) = load_studio_copilot_history_entries(session_dir);
    let mut turns = Vec::new();
    for entry in entries {
        if !entry.user_message.trim().is_empty() {
            turns.push(HandoffTurn {
                seq: entry.seq,
                role: zf_orchestrator::session_handoff::HANDOFF_ROLE_HUMAN.into(),
                text: entry.user_message,
                attachments: Vec::new(),
                tools: Vec::new(),
                runtime_id: Some(entry.runtime_id.clone()),
                model_id: entry.model_id.clone(),
                interrupted: false,
            });
        }
        if !entry.assistant_reply.trim().is_empty() || !entry.tool_calls.is_empty() {
            turns.push(HandoffTurn {
                seq: entry.seq,
                role: zf_orchestrator::session_handoff::HANDOFF_ROLE_ASSISTANT.into(),
                text: entry.assistant_reply,
                attachments: Vec::new(),
                tools: entry.tool_calls,
                runtime_id: Some(entry.runtime_id),
                model_id: entry.model_id,
                interrupted: false,
            });
        }
    }
    (turns, latest_seq)
}

/// 构造用于持久化写入 `history.jsonl` 的完整轮次扩展载荷。
#[derive(Debug, Clone, Default)]
struct StudioCopilotHistoryExtras {
    thinking: Option<String>,
    thinking_duration_s: Option<f64>,
    full_tool_calls: Vec<serde_json::Value>,
    work_entries: Vec<serde_json::Value>,
    duration_ms: Option<u64>,
    engine_used: Option<String>,
    prompt_trace: Option<serde_json::Value>,
    runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>,
    proposed_yaml: Option<String>,
    proposal_base_yaml: Option<String>,
    proposal_valid: bool,
    proposal_error: Option<String>,
    changes: Vec<String>,
    warnings: Vec<String>,
}

/// 向 `<session_dir>/history.jsonl` 追加一轮完整对话并返回新写入的递增 `seq`。
fn append_studio_copilot_history_entry(
    session_dir: &Path,
    user_message: &str,
    assistant_reply: &str,
    tool_calls: Vec<HandoffToolEvidence>,
    runtime_id: &str,
    model_id: Option<&str>,
    extras: StudioCopilotHistoryExtras,
) -> std::io::Result<i64> {
    fs::create_dir_all(session_dir)?;
    let (_, latest_seq) = load_studio_copilot_history_entries(session_dir);
    let next_seq = latest_seq + 1;
    let entry = StudioCopilotHistoryEntry {
        seq: next_seq,
        user_message: user_message.to_string(),
        assistant_reply: assistant_reply.to_string(),
        tool_calls,
        runtime_id: runtime_id.to_string(),
        model_id: model_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        created_at: chrono::Utc::now().to_rfc3339(),
        thinking: extras.thinking,
        thinking_duration_s: extras.thinking_duration_s,
        full_tool_calls: extras.full_tool_calls,
        work_entries: extras.work_entries,
        duration_ms: extras.duration_ms,
        engine_used: extras.engine_used,
        prompt_trace: extras.prompt_trace,
        runtime_switch: extras.runtime_switch,
        proposed_yaml: extras.proposed_yaml,
        proposal_base_yaml: extras.proposal_base_yaml,
        proposal_valid: extras.proposal_valid,
        proposal_error: extras.proposal_error,
        changes: extras.changes,
        warnings: extras.warnings,
    };
    let line = serde_json::to_string(&entry)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let path = session_dir.join("history.jsonl");
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    writeln!(file, "{line}")?;
    file.flush()?;
    Ok(next_seq)
}

/// 向 `<session_dir>/history.jsonl` 追加一轮基础对话（供精简调用点与单元测试复用）。
#[allow(dead_code)]
fn append_studio_copilot_history_turn(
    session_dir: &Path,
    user_message: &str,
    assistant_reply: &str,
    tool_calls: Vec<HandoffToolEvidence>,
    runtime_id: &str,
    model_id: Option<&str>,
) -> std::io::Result<i64> {
    append_studio_copilot_history_entry(
        session_dir,
        user_message,
        assistant_reply,
        tool_calls,
        runtime_id,
        model_id,
        StudioCopilotHistoryExtras {
            proposal_valid: true,
            ..Default::default()
        },
    )
}

/// 将 `HandoffToolEvidence` 兜底转换为前端时间线兼容的工具记录 JSON（兼容旧版 `history.jsonl`）。
fn handoff_evidence_to_tool_json(ev: &HandoffToolEvidence, idx: usize) -> serde_json::Value {
    serde_json::json!({
        "id": ev.call_id.clone().unwrap_or_else(|| format!("hist-tool-{}", idx + 1)),
        "kind": ev.kind.clone().unwrap_or_else(|| "command".into()),
        "title": ev.name,
        "target": ev.target,
        "status": if ev.is_error { "error" } else { "done" },
        "output": ev.output_preview,
    })
}

/// 查询编排助手会话状态（支持按指定 `session_id` 查询，未指定时自动优先挑选正在运行的会话或最近有历史的会话）。
pub async fn get_studio_copilot_state(
    data_dir: &Path,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    requested_session_id: Option<&str>,
    approval_hub: Option<&StudioApprovalHub>,
) -> StudioCopilotSessionSnapshot {
    let sessions_root = data_dir.join("studio_workspace").join("sessions");
    let cleaned_req = requested_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    // 1. 决定目标 session_id：优先使用调用方指定值，其次挑内存正在运行的会话，最后挑磁盘最近修改的历史会话
    let (target_sid, mem_snapshot) = {
        let map = sessions.lock().await;
        let pick_busy = || {
            map.iter()
                .filter(|(_, st)| st.busy)
                .max_by_key(|(_, st)| st.active_started_at_ms.unwrap_or(0))
                .map(|(k, _)| k.clone())
        };
        let resolved_sid = if let Some(req_sid) = cleaned_req.clone() {
            let safe_req = sanitize_session_id(&req_sid);
            let exists_mem = map.contains_key(&req_sid);
            let exists_disk = sessions_root.join(&safe_req).join("history.jsonl").is_file();
            if exists_mem || exists_disk {
                Some(req_sid)
            } else if let Some(busy_sid) = pick_busy() {
                // 若前端缓存的旧 ID 已无记录且后台有另一活跃会话，自动接管活跃会话
                Some(busy_sid)
            } else {
                Some(req_sid)
            }
        } else if let Some(busy_sid) = pick_busy() {
            Some(busy_sid)
        } else {
            find_latest_studio_copilot_session_id(&sessions_root)
        };

        let snap = resolved_sid.as_ref().and_then(|sid| {
            map.get(sid).map(|st| {
                (
                    st.busy,
                    st.runtime_id.clone(),
                    st.model_id.clone(),
                    st.active_user_message.clone(),
                    st.active_started_at_ms,
                    st.active_buffer.clone(),
                )
            })
        });
        (resolved_sid, snap)
    };

    let Some(sid) = target_sid else {
        return StudioCopilotSessionSnapshot {
            session_id: None,
            workspace_dir: sessions_root.display().to_string(),
            busy: false,
            runtime_id: None,
            model_id: None,
            turns: Vec::new(),
            active_turn: None,
            latest_proposal: None,
            pending_approvals: Vec::new(),
            meta: None,
        };
    };

    let safe_sid = sanitize_session_id(&sid);
    let session_dir = sessions_root.join(&safe_sid);
    let (entries, _) = load_studio_copilot_history_entries(&session_dir);
    let derived_meta = derive_studio_copilot_meta(&session_dir, &safe_sid, Some(&entries));

    let mut latest_proposal: Option<StudioCopilotProposalSnapshot> = None;
    let mut last_runtime_id: Option<String> = None;
    let mut last_model_id: Option<String> = None;
    let mut turns: Vec<StudioCopilotHistoryRecord> = Vec::with_capacity(entries.len());

    for entry in entries {
        last_runtime_id = Some(entry.runtime_id.clone());
        last_model_id = entry.model_id.clone();

        if let Some(ref pyaml) = entry.proposed_yaml {
            latest_proposal = Some(StudioCopilotProposalSnapshot {
                seq: entry.seq,
                proposed_yaml: pyaml.clone(),
                base_yaml: entry.proposal_base_yaml.clone(),
                valid: entry.proposal_valid,
                error: entry.proposal_error.clone(),
                changes: entry.changes.clone(),
                warnings: entry.warnings.clone(),
                engine_used: entry
                    .engine_used
                    .clone()
                    .unwrap_or_else(|| format!("runtime:{}", entry.runtime_id)),
            });
        }

        let tool_calls_json = if !entry.full_tool_calls.is_empty() {
            entry.full_tool_calls
        } else {
            entry
                .tool_calls
                .iter()
                .enumerate()
                .map(|(i, ev)| handoff_evidence_to_tool_json(ev, i))
                .collect()
        };

        turns.push(StudioCopilotHistoryRecord {
            seq: entry.seq,
            user_message: entry.user_message,
            assistant_reply: entry.assistant_reply,
            runtime_id: entry.runtime_id,
            model_id: entry.model_id,
            created_at: entry.created_at,
            thinking: entry.thinking,
            thinking_duration_s: entry.thinking_duration_s,
            tool_calls: tool_calls_json,
            work_entries: entry.work_entries,
            duration_ms: entry.duration_ms,
            engine_used: entry.engine_used,
            prompt_trace: entry.prompt_trace,
            runtime_switch: entry.runtime_switch,
            proposed_yaml: entry.proposed_yaml,
            proposal_base_yaml: entry.proposal_base_yaml,
            proposal_valid: entry.proposal_valid,
            proposal_error: entry.proposal_error,
            changes: entry.changes,
            warnings: entry.warnings,
        });
    }

    let (busy, mem_rt, mem_model, active_turn) = match mem_snapshot {
        Some((true, rt, model, user_msg, started_at, buf_opt)) => {
            let (buf_rt, buf_model, thinking, content, tool_calls, work_entries) = match buf_opt {
                Some(buf_arc) => {
                    if let Ok(guard) = buf_arc.lock() {
                        (
                            if guard.runtime_id.is_empty() {
                                rt.clone()
                            } else {
                                Some(guard.runtime_id.clone())
                            },
                            guard.model_id.clone().or_else(|| model.clone()),
                            guard.thinking.clone(),
                            guard.content.clone(),
                            guard
                                .tool_calls
                                .iter()
                                .filter_map(|t| serde_json::to_value(t).ok())
                                .collect::<Vec<_>>(),
                            guard
                                .work_entries
                                .iter()
                                .filter_map(|w| serde_json::to_value(w).ok())
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        (rt.clone(), model.clone(), String::new(), String::new(), Vec::new(), Vec::new())
                    }
                }
                None => (rt.clone(), model.clone(), String::new(), String::new(), Vec::new(), Vec::new()),
            };
            let active = StudioCopilotActiveTurnSnapshot {
                user_message: user_msg.unwrap_or_default(),
                runtime_id: buf_rt
                    .clone()
                    .or_else(|| last_runtime_id.clone())
                    .unwrap_or_else(|| "studio-copilot".into()),
                model_id: buf_model.clone().or_else(|| last_model_id.clone()),
                started_at_ms: started_at.unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
                thinking,
                content,
                tool_calls,
                work_entries,
            };
            (true, buf_rt.or(rt), buf_model.or(model), Some(active))
        }
        Some((false, rt, model, _, _, _)) => (false, rt, model, None),
        None => (false, None, None, None),
    };

    let pending_approvals = approval_hub
        .map(|h| h.list_pending(&sid))
        .unwrap_or_default();

    let meta_summary = derived_meta.map(|m| m.into_summary(busy));

    StudioCopilotSessionSnapshot {
        session_id: Some(sid),
        workspace_dir: session_dir.display().to_string(),
        busy,
        runtime_id: mem_rt.or(last_runtime_id),
        model_id: mem_model.or(last_model_id),
        turns,
        active_turn,
        latest_proposal,
        pending_approvals,
        meta: meta_summary,
    }
}

/// 扫描 `$ZEROFLOW_HOME/studio_workspace/sessions/` 下最近更新的带 `history.jsonl` 的会话目录名。
fn find_latest_studio_copilot_session_id(sessions_root: &Path) -> Option<String> {
    let dir_iter = fs::read_dir(sessions_root).ok()?;
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for entry in dir_iter.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let history_path = path.join("history.jsonl");
        let Ok(meta) = fs::metadata(&history_path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, name.to_string()));
        }
    }
    best.map(|(_, name)| name)
}

/// 为 Studio Copilot 交接块构建当前工作流草稿概况状态头。
fn build_copilot_state_header(current_yaml: Option<&str>) -> Option<String> {
    let raw = current_yaml.map(str::trim).filter(|s| !s.is_empty())?;
    if let Ok(wf) = parse_workflow_yaml(raw) {
        let node_ids: Vec<&str> = wf.nodes.iter().map(|n| n.id.as_str()).collect();
        Some(format!(
            "- 当前编排工作流：`{}`（id: `{}`，版本: `{}`）\n- 拓扑规模：{} 个节点（{}），{} 条边\n- 介入档位：`{:?}`\n- 实时草稿文件：`draft.workflow.yaml`",
            wf.name,
            wf.id,
            wf.version,
            wf.nodes.len(),
            node_ids.join(", "),
            wf.edges.len(),
            wf.autonomy_profile,
        ))
    } else {
        Some(format!(
            "- 当前会话存在 `draft.workflow.yaml` 草稿（{} 字节，待校验）",
            raw.len()
        ))
    }
}

/// 准备 Studio Copilot 启动上下文：加载绑定与历史、执行四分支会话决策，并在需要时物化持久化交接快照。
fn prepare_copilot_launch_context(
    session_dir: &Path,
    _stage_dir: &Path,
    target_runtime: &str,
    target_model: Option<&str>,
    current_yaml: Option<&str>,
) -> CopilotLaunchContext {
    let binding = load_studio_copilot_binding(session_dir);
    let (turns, latest_seq) = load_studio_copilot_history(session_dir);
    let scope_key = session_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("default");
    let (gap_turn_count, intervening_runtimes) = binding
        .as_ref()
        .and_then(|b| b.handles.get(target_runtime))
        .filter(|h| h.synced_transcript_id > 0 && h.synced_transcript_id < latest_seq)
        .map(|h| compute_gap_summary(&turns, h.synced_transcript_id, target_runtime))
        .unwrap_or((0, Vec::new()));
    let launch_opts = SessionLaunchOptions {
        target_supports_resume: true,
        gap_turn_count,
        intervening_runtimes,
        ..Default::default()
    };
    let decision = resolve_session_launch_v2(
        binding.as_ref(),
        None,
        target_runtime,
        target_model,
        latest_seq,
        HandoffReason::ManualSwitch,
        &launch_opts,
    );
    let to_model_clean = target_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    match decision {
        SessionLaunchDecision::NativeResume { vendor_session_id } => CopilotLaunchContext {
            resume_session_id: Some(vendor_session_id),
            handoff_block: None,
            runtime_switch: None,
            binding,
            turns,
            switched_runtime: false,
        },
        SessionLaunchDecision::FreshColdStart => CopilotLaunchContext {
            resume_session_id: None,
            handoff_block: None,
            runtime_switch: None,
            binding,
            turns,
            switched_runtime: false,
        },
        SessionLaunchDecision::DeltaResumeHandoff {
            vendor_session_id,
            from_seq,
            from_runtime,
            from_model,
            intervening_runtimes,
            reason,
            ..
        } => {
            let state_header = build_copilot_state_header(current_yaml);
            let payload = build_handoff_payload(&BuildHandoffInput {
                mode: "delta_resume",
                from_runtime: from_runtime.as_deref(),
                to_runtime: target_runtime,
                reason,
                state_header: state_header.as_deref(),
                turns: &turns,
                allow_snapshot_file: true,
                delta_from_seq: Some(from_seq),
                intervening_runtimes: &intervening_runtimes,
                neutral_style: false,
                workspace_root: None,
                context_window: None,
                runtime_display_names: None,
            });
            let (handoff_block, manifest_info) = match payload {
                Some(p) => match materialize_handoff_persistent(&p, "studio_copilot", scope_key) {
                    Ok((rendered, info)) => (Some(rendered), Some(info)),
                    Err(_) => (Some(p.inline_template), Some(p.manifest_info)),
                },
                None => (None, None),
            };
            let runtime_switch = Some(StudioCopilotRuntimeSwitchInfo::from_manifest(
                from_runtime.unwrap_or_else(|| target_runtime.to_string()),
                from_model,
                target_runtime.to_string(),
                to_model_clean,
                reason,
                !turns.is_empty(),
                manifest_info.as_ref(),
                intervening_runtimes,
            ));
            CopilotLaunchContext {
                resume_session_id: Some(vendor_session_id),
                handoff_block,
                runtime_switch,
                binding,
                turns,
                switched_runtime: true,
            }
        }
        SessionLaunchDecision::CrossRuntimeHandoff {
            from_runtime,
            from_model,
            reason,
            ..
        } => {
            let state_header = build_copilot_state_header(current_yaml);
            let payload = build_handoff_payload(&BuildHandoffInput::standard(
                "cross_runtime_handoff",
                from_runtime.as_deref(),
                target_runtime,
                reason,
                state_header.as_deref(),
                &turns,
                true,
            ));
            let (handoff_block, manifest_info) = match payload {
                Some(p) => match materialize_handoff_persistent(&p, "studio_copilot", scope_key) {
                    Ok((rendered, info)) => (Some(rendered), Some(info)),
                    Err(_) => (Some(p.inline_template), Some(p.manifest_info)),
                },
                None => (None, None),
            };
            let switched_runtime = from_runtime.as_deref() != Some(target_runtime);
            let runtime_switch = Some(StudioCopilotRuntimeSwitchInfo::from_manifest(
                from_runtime.unwrap_or_else(|| target_runtime.to_string()),
                from_model,
                target_runtime.to_string(),
                to_model_clean,
                reason,
                !turns.is_empty(),
                manifest_info.as_ref(),
                Vec::new(),
            ));
            CopilotLaunchContext {
                resume_session_id: None,
                handoff_block,
                runtime_switch,
                binding,
                turns,
                switched_runtime,
            }
        }
    }
}

/// 在 `$ZEROFLOW_HOME/studio_workspace/` 幂等准备 ZeroFlow 内置编排工作区、
/// 内置工作流编排技能（`zf-workflow-studio`）、资产清单快照与当前会话的 `draft.workflow.yaml`。
pub fn prepare_studio_workspace(
    data_dir: &Path,
    builtins_root: &Path,
    store: &Store,
    session_id: &str,
    current_yaml: Option<&str>,
) -> Result<PreparedStudioWorkspace, String> {
    let ws_root = data_dir.join("studio_workspace");
    let safe_sid = sanitize_session_id(session_id);
    let session_dir = ws_root.join("sessions").join(&safe_sid);
    let skills_root = ws_root.join(".agents").join("skills");
    let claude_skills_root = ws_root.join(".claude").join("skills");
    let session_ref_dir = session_dir.join("reference");
    let root_ref_dir = ws_root.join("reference");
    let session_agents_skills = session_dir.join(".agents").join("skills");
    let session_claude_skills = session_dir.join(".claude").join("skills");

    for dir in [
        &ws_root,
        &session_dir,
        &skills_root,
        &claude_skills_root,
        &session_ref_dir,
        &root_ref_dir,
        &session_agents_skills,
        &session_claude_skills,
    ] {
        fs::create_dir_all(dir).map_err(|e| format!("创建内置编排工作区目录失败: {e}"))?;
    }

    // 同步内置 zf-workflow-studio 技能到工作区根目录与会话目录（兼容 Claude / Codex / OpenCode / Cursor）
    let src_skill_dir = builtins_root
        .join("builtins")
        .join("skills")
        .join("zf-workflow-studio");
    if src_skill_dir.is_dir() {
        for dst in [
            skills_root.join("zf-workflow-studio"),
            claude_skills_root.join("zf-workflow-studio"),
            session_agents_skills.join("zf-workflow-studio"),
            session_claude_skills.join("zf-workflow-studio"),
        ] {
            let _ = copy_dir_recursive(&src_skill_dir, &dst);
        }
        let spec_src = src_skill_dir.join("references").join("dsl-spec.md");
        if spec_src.is_file() {
            let _ = fs::copy(&spec_src, root_ref_dir.join("dsl-spec.md"));
            let _ = fs::copy(&spec_src, session_ref_dir.join("dsl-spec.md"));
        }
    }

    // 导出当前环境真实可用的 Agent / Skill / MCP / Runtime 清单快照
    let assets_json = build_available_assets_snapshot(store);
    let assets_bytes = serde_json::to_string_pretty(&assets_json).unwrap_or_else(|_| "{}".into());
    let _ = fs::write(root_ref_dir.join("available-assets.json"), &assets_bytes);
    let _ = fs::write(session_ref_dir.join("available-assets.json"), &assets_bytes);

    // 写入 AGENTS.md 与 CLAUDE.md 工作区引导
    let guide_md = "\
# ZeroFlow 内置编排工作区\n\n\
你是 ZeroFlow 编排工坊内置的智能体助手，当前目录是 ZeroFlow 专用工作区（不是用户的业务代码仓库）。\n\n\
## 文件说明\n\
- `draft.workflow.yaml`：当前编排工坊画布的实时草稿文件，可直接读取和编辑。\n\
- `reference/dsl-spec.md`：`zeroflow/v1` DSL 字段规范与示例。\n\
- `reference/available-assets.json`：当前 ZeroFlow 环境中真实可用的 Agent、Skill、MCP、Runtime 清单。\n\
- `.agents/skills/zf-workflow-studio/SKILL.md`：内置工作流编排技能。\n\n\
## 修改规范\n\
1. 优先读取 `draft.workflow.yaml`，修改时保留无关节点、连线、门禁与配置。\n\
2. 需要改动画布时，直接更新 `draft.workflow.yaml`；若无文件写入权限，请在回复中给出唯一一个完整的 ```yaml 代码块。\n\
3. 严禁调用原生提问工具（`AskUserQuestion` / `ask_user` / `request_user_input`）；需向用户提问确认或申请高风险操作权限时，统一调用 `zeroflow-ui` MCP 的 `zf_ask` / `zf_permission_request`（或同源 CLI `zf ask` / `zf permission request`）。\n\
4. `zf` 已预置在当前环境 `PATH` 与 `$ZF_BIN` 中，修改草稿后必须运行 `zf wf lint draft.workflow.yaml` 与 `zf wf dry-run draft.workflow.yaml` 验证。\n\
5. 严禁修改工作区外的文件，使用清晰的中文回复。\n";
    for target_dir in [&ws_root, &session_dir] {
        let _ = fs::write(target_dir.join("AGENTS.md"), guide_md);
        let _ = fs::write(target_dir.join("CLAUDE.md"), guide_md);
    }

    // 同步前端当前画布 YAML 到会话专属 draft.workflow.yaml
    let draft_path = session_dir.join("draft.workflow.yaml");
    let before_yaml = current_yaml
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let before_hash = if let Some(ref y) = before_yaml {
        let full = format!("{y}\n");
        fs::write(&draft_path, &full).map_err(|e| format!("写入草稿 YAML 失败: {e}"))?;
        Some(blake3::hash(full.as_bytes()).to_hex().to_string())
    } else {
        if draft_path.is_file() {
            let _ = fs::remove_file(&draft_path);
        }
        None
    };

    // 组装系统提示词：内置 Agent 档案 + 内置 zf-workflow-studio 技能
    let agent_md = fs::read_to_string(
        builtins_root
            .join("builtins")
            .join("agents")
            .join("studio-copilot.md"),
    )
    .unwrap_or_default();
    let skill_md = fs::read_to_string(src_skill_dir.join("SKILL.md")).unwrap_or_default();
    let system_prompt = format!(
        "{}\n\n---\n\n{}\n\n---\n当前会话工作区：{}\n实时草稿文件：{}\n",
        strip_frontmatter(&agent_md).trim(),
        strip_frontmatter(&skill_md).trim(),
        session_dir.display(),
        draft_path.display()
    );

    Ok(PreparedStudioWorkspace {
        workspace_root: ws_root,
        session_dir,
        skills_root: session_agents_skills,
        draft_path,
        before_yaml,
        before_hash,
        system_prompt,
    })
}

fn strip_frontmatter(md: &str) -> &str {
    let trimmed = md.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let after = &rest[end + 4..];
            return after.strip_prefix('\r').unwrap_or(after);
        }
    }
    md
}

fn build_available_assets_snapshot(store: &Store) -> serde_json::Value {
    let agents: Vec<serde_json::Value> = store
        .list_agents()
        .unwrap_or_default()
        .into_iter()
        .map(|a| {
            serde_json::json!({
                "id": a.id,
                "name": a.name,
                "role_kind": a.role_kind,
                "description": a.description,
                "skills": a.skills,
                "mcps": a.mcps,
            })
        })
        .collect();
    let skills: Vec<serde_json::Value> = store
        .list_shared_skills()
        .unwrap_or_default()
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "id": s.id,
                "name": s.name,
                "description": s.description,
            })
        })
        .collect();
    let mcps: Vec<serde_json::Value> = store
        .list_shared_mcps()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.enabled)
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "name": m.name,
                "transport": m.transport,
            })
        })
        .collect();
    let runtimes: Vec<serde_json::Value> = store
        .list_runtime_configs()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.enabled)
        .map(|r| {
            serde_json::json!({
                "runtime_id": r.runtime_id,
                "adapter_id": r.adapter_id,
                "default_model": r.default_model,
            })
        })
        .collect();
    serde_json::json!({
        "agents": agents,
        "skills": skills,
        "mcps": mcps,
        "runtimes": runtimes,
    })
}

/// 按 UTF-8 字符边界安全截断文本
fn truncate_copilot_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const SUFFIX: &str = "\n…（已截断）";
    let budget = max_bytes.saturating_sub(SUFFIX.len());
    let mut end = budget.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_string();
    out.push_str(SUFFIX);
    out
}

fn cap_copilot_json_strings(v: &mut serde_json::Value, per_str_max: usize) {
    match v {
        serde_json::Value::String(s) => {
            if s.len() > per_str_max {
                *s = truncate_copilot_utf8_bytes(s, per_str_max);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                cap_copilot_json_strings(item, per_str_max);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, val) in map.iter_mut() {
                cap_copilot_json_strings(val, per_str_max);
            }
        }
        _ => {}
    }
}

fn cap_copilot_tool_input(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    if raw.trim_start().starts_with('{') || raw.trim_start().starts_with('[') {
        if let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(raw) {
            for per_str_max in [24_576usize, 12_288, 6_144, 3_072, 1_536, 512, 256] {
                let mut cloned = parsed.clone();
                cap_copilot_json_strings(&mut cloned, per_str_max);
                if let Ok(s) = serde_json::to_string(&cloned) {
                    if s.len() <= max_bytes {
                        return s;
                    }
                }
            }
            cap_copilot_json_strings(&mut parsed, 128);
            if let Ok(s) = serde_json::to_string(&parsed) {
                if s.len() <= max_bytes {
                    return s;
                }
            }
        }
    }
    truncate_copilot_utf8_bytes(raw, max_bytes)
}

fn parse_copilot_tool_spec(spec: &str) -> (String, String, Option<String>, Option<String>) {
    let (raw_title, raw_rest) = match spec.split_once(':') {
        Some((t, r)) => (t.trim(), Some(r.trim())),
        None => (spec.trim(), None),
    };
    let lower = raw_title.to_ascii_lowercase();
    let kind = if lower.contains("read") || lower.contains("view") || lower.contains("cat") {
        "read"
    } else if lower.contains("edit")
        || lower.contains("write")
        || lower.contains("patch")
        || lower.contains("file_change")
        || lower.contains("filechange")
        || lower.contains("notebookedit")
        || lower.contains("create_file")
        || lower.contains("delete_file")
        || lower.contains("replace_file")
    {
        "edit"
    } else if lower.contains("grep")
        || lower.contains("glob")
        || lower.contains("search")
        || lower.contains("find")
    {
        "search"
    } else {
        "command"
    };
    let target = raw_rest.and_then(|rest| {
        if rest.is_empty() || rest == "{}" {
            return None;
        }
        if rest.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(rest) {
                for key in [
                    "file_path",
                    "filePath",
                    "notebook_path",
                    "path",
                    "command",
                    "cmd",
                    "script",
                    "pattern",
                    "query",
                    "url",
                ] {
                    if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                        return Some(s.to_string());
                    }
                }
                if let Some(first_path) = v
                    .get("changes")
                    .and_then(|c| c.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|item| item.get("path"))
                    .and_then(|x| x.as_str())
                {
                    return Some(first_path.to_string());
                }
            }
        }
        Some(rest.to_string())
    });
    let input = raw_rest.and_then(|rest| {
        if rest.is_empty() || rest == "{}" {
            return None;
        }
        if target.as_deref() == Some(rest) {
            return None;
        }
        let max_bytes = if kind == "edit" { 65_536 } else { 8_192 };
        Some(cap_copilot_tool_input(rest, max_bytes))
    });
    (kind.to_string(), raw_title.to_string(), target, input)
}

fn emit_copilot_delta(
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    payload: StudioCopilotDeltaPayload,
) {
    if let Ok(val) = serde_json::to_value(payload) {
        let _ = event_tx.send(WorkbenchEvent {
            event: "zeroflow://studio-copilot-delta".into(),
            payload: val,
        });
    }
}

/// 在轮次结束（完成、中止、失败或降级）时广播统一的 `turn_end` 事件，
/// 便于刷新 WebView 后重连的前端及时感知结束并同步已落盘历史与提案。
fn emit_copilot_turn_end(
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    session_id: &str,
    runtime_id: &str,
    model_id: Option<String>,
    is_error: bool,
) {
    emit_copilot_delta(
        event_tx,
        StudioCopilotDeltaPayload {
            session_id: session_id.to_string(),
            role: "turn_end".into(),
            runtime_id: runtime_id.to_string(),
            model_id,
            call_id: None,
            tool_name: None,
            tool_input: None,
            is_error: Some(is_error),
            content: String::new(),
        },
    );
}

/// 解析候选 YAML（优先检测草稿文件是否被 Agent 改写，否则提取回复中的 ```yaml 代码块）。
fn resolve_candidate_yaml(
    ws: &PreparedStudioWorkspace,
    reply_markdown: &str,
) -> (Option<String>, bool, Option<String>, Vec<String>) {
    let file_candidate = fs::read_to_string(&ws.draft_path).ok().and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let hash = blake3::hash(raw.as_bytes()).to_hex().to_string();
        if ws.before_hash.as_deref() == Some(hash.as_str()) {
            None
        } else {
            Some(trimmed.to_string())
        }
    });

    let candidate = file_candidate.or_else(|| extract_yaml_block(reply_markdown));
    let Some(raw_yaml) = candidate else {
        return (None, true, None, Vec::new());
    };

    match parse_workflow_yaml(&raw_yaml) {
        Ok(wf) => match validate_workflow(&wf) {
            Ok(()) => {
                let normalized = serialize_workflow_yaml(&wf).unwrap_or(raw_yaml);
                let before_wf = ws
                    .before_yaml
                    .as_deref()
                    .and_then(|y| parse_workflow_yaml(y).ok());
                let changes = summarize_spec_changes(before_wf.as_ref(), &wf);
                (Some(normalized), true, None, changes)
            }
            Err(e) => (Some(raw_yaml), false, Some(e.to_string()), Vec::new()),
        },
        Err(e) => (Some(raw_yaml), false, Some(e.to_string()), Vec::new()),
    }
}

/// 单次 Studio Copilot 运行时执行结果。
struct CopilotRuntimeAttemptOutcome {
    reply_buf: String,
    final_summary: Option<String>,
    thinking_buf: String,
    thinking_duration_s: Option<f64>,
    recorded_tools: Vec<RecordedToolCall>,
    recorded_work: Vec<RecordedWorkEntry>,
    new_vendor_sid: Option<String>,
    interrupted: bool,
    drain_error: Option<String>,
    runtime_failure: Option<String>,
    launch_error: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
}

impl CopilotRuntimeAttemptOutcome {
    /// 是否发生了非取消类失败。
    fn has_failure(&self) -> bool {
        !self.interrupted
            && (self.launch_error.is_some()
                || self.drain_error.is_some()
                || self.runtime_failure.is_some())
    }

    /// 是否零副作用（无工具调用且无文本输出）。
    fn is_zero_side_effect(&self) -> bool {
        self.recorded_tools.is_empty() && self.reply_buf.trim().is_empty()
    }
}

fn copilot_launch_err(msg: String) -> CopilotRuntimeAttemptOutcome {
    CopilotRuntimeAttemptOutcome {
        reply_buf: String::new(), final_summary: None, thinking_buf: String::new(),
        thinking_duration_s: None, recorded_tools: Vec::new(), recorded_work: Vec::new(),
        new_vendor_sid: None, interrupted: false, drain_error: None, runtime_failure: None,
        launch_error: Some(msg), input_tokens: 0, output_tokens: 0, cache_read_tokens: 0,
    }
}

/// 执行单次 Studio Copilot 运行时调用并消费流式事件，同时实时同步活跃内存缓冲。
#[allow(clippy::too_many_arguments)]
async fn execute_copilot_runtime_once(
    adapter: &zf_contracts::zeroflow_runtime::adapter::AdapterClient,
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    active_buffer: &Arc<std::sync::Mutex<ActiveCopilotStreamBuffer>>,
    session_id: &str,
    runtime_id: &str,
    model_id_opt: Option<String>,
    open_spec: SessionOpenSpec,
    turn_req: TurnRequest,
) -> CopilotRuntimeAttemptOutcome {
    if let Ok(mut guard) = active_buffer.lock() {
        guard.reset_for_attempt(runtime_id, model_id_opt.clone());
    }
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_tx = Arc::new(cancel_tx);

    let session = match adapter.open_session(open_spec, InvokeOpts::default()).await {
        Ok(WitResult::Ok(s)) => Arc::new(s),
        Ok(WitResult::Err(err)) => {
            return copilot_launch_err(format!("运行时 `{runtime_id}` 执行失败，已降级为确定性引擎（{err}）"));
        }
        Err(err) => {
            return copilot_launch_err(format!("启动运行时 `{runtime_id}` 失败，已降级为确定性引擎（{err}）"));
        }
    };

    let rx = match session.events(InvokeOpts::default()).await {
        Ok(r) => r,
        Err(err) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            return copilot_launch_err(format!("订阅运行时事件流失败: {err}"));
        }
    };

    let turn_id = match session.start_turn(turn_req, InvokeOpts::default()).await {
        Ok(WitResult::Ok(tid)) => tid,
        Ok(WitResult::Err(err)) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            return copilot_launch_err(format!("运行时 `{runtime_id}` 启动回合失败，已降级为确定性引擎（{err}）"));
        }
        Err(err) => {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;
            return copilot_launch_err(format!("调用运行时 `{runtime_id}` 回合失败，已降级为确定性引擎（{err}）"));
        }
    };

    // 注册活跃会话以支持中断
    {
        let mut map = sessions.lock().await;
        let entry = map.entry(session_id.to_string()).or_default();
        entry.runtime_id = Some(runtime_id.to_string());
        entry.active_cancel = Some(Arc::clone(&cancel_tx));
        entry.active_runtime_session = Some((Arc::clone(&session), turn_id.clone()));
    }

    let mut reply_buf = String::new();
    let mut final_summary: Option<String> = None;
    let mut thinking_buf = String::new();
    let mut thinking_started_at: Option<Instant> = None;
    let mut thinking_ended_at: Option<Instant> = None;
    let mut active_work_thinking_started: Option<Instant> = None;
    let mut recorded_tools: Vec<RecordedToolCall> = Vec::new();
    let mut recorded_work: Vec<RecordedWorkEntry> = Vec::new();
    let mut tool_start_times: std::collections::HashMap<String, Instant> =
        std::collections::HashMap::new();
    let mut new_vendor_sid: Option<String> = None;
    let mut runtime_failure: Option<String> = None;
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut cache_read_tokens: u64 = 0;

    let session_id_owned = session_id.to_string();
    let runtime_id_owned = runtime_id.to_string();

    let drain_res = drain_events_with_watchdog_cancelable(
        &session,
        &turn_id,
        rx,
        cancel_rx.clone(),
        |ev| match ev {
            AgentEvent::SessionBound(sid) => {
                new_vendor_sid = Some(sid.clone());
            }
            AgentEvent::PermissionRequested(_) | AgentEvent::UserInputRequested(_) => {
                zf_orchestrator::spawn_reject_headless_interaction(&session, ev, "Studio Copilot 会话不支持交互式权限审批，已按 fail-closed 拒绝", "Studio Copilot 会话不支持交互式追问弹窗，请直接用文字提问");
            }
            AgentEvent::ThinkingDelta(chunk) if chunk.subagent_id.is_none() => {
                let t = &chunk.delta;
                if thinking_started_at.is_none() {
                    thinking_started_at = Some(Instant::now());
                }
                thinking_buf.push_str(t);
                if let Some(RecordedWorkEntry::Thinking { content, .. }) = recorded_work.last_mut()
                {
                    content.push_str(t);
                } else {
                    active_work_thinking_started = Some(Instant::now());
                    recorded_work.push(RecordedWorkEntry::Thinking {
                        id: format!("th-{}", recorded_work.len() + 1),
                        content: t.clone(),
                        duration_s: None,
                    });
                }
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.thinking.push_str(t);
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "thinking".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: None,
                        tool_name: None,
                        tool_input: None,
                        is_error: None,
                        content: t.clone(),
                    },
                );
            }
            AgentEvent::TextDelta(chunk) if chunk.subagent_id.is_none() => {
                let t = &chunk.delta;
                if thinking_started_at.is_some() && thinking_ended_at.is_none() {
                    thinking_ended_at = Some(Instant::now());
                }
                if let Some(RecordedWorkEntry::Thinking { duration_s, .. }) =
                    recorded_work.last_mut()
                {
                    if duration_s.is_none() {
                        if let Some(st) = active_work_thinking_started.take() {
                            *duration_s = Some(st.elapsed().as_secs_f64());
                        }
                    }
                }
                reply_buf.push_str(t);
                if let Some(RecordedWorkEntry::Text { content, .. }) = recorded_work.last_mut() {
                    content.push_str(t);
                } else {
                    recorded_work.push(RecordedWorkEntry::Text {
                        id: format!("txt-{}", recorded_work.len() + 1),
                        content: t.clone(),
                    });
                }
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.content.push_str(t);
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "assistant".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: None,
                        tool_name: None,
                        tool_input: None,
                        is_error: None,
                        content: t.clone(),
                    },
                );
            }
            AgentEvent::ToolStarted(ev) if ev.subagent_id.is_none() => {
                let (cid, spec) = (&ev.call_id, &ev.spec_json);
                if let Some(RecordedWorkEntry::Thinking { duration_s, .. }) =
                    recorded_work.last_mut()
                {
                    if duration_s.is_none() {
                        if let Some(st) = active_work_thinking_started.take() {
                            *duration_s = Some(st.elapsed().as_secs_f64());
                        }
                    }
                }
                let (kind, title, target_str, input_str) = parse_copilot_tool_spec(spec);
                tool_start_times.insert(cid.clone(), Instant::now());
                let tc = RecordedToolCall {
                    id: cid.clone(),
                    kind,
                    title: title.clone(),
                    target: target_str.clone(),
                    input: input_str.clone(),
                    status: "running".into(),
                    duration_ms: None,
                    output: None,
                };
                recorded_tools.push(tc.clone());
                recorded_work.push(RecordedWorkEntry::Tool { tool: tc });
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.tool_calls = recorded_tools.clone();
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "tool_call".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: Some(cid.clone()),
                        tool_name: Some(title),
                        tool_input: input_str,
                        is_error: None,
                        content: target_str.unwrap_or_else(|| spec.clone()),
                    },
                );
            }
            AgentEvent::ToolFinished(ev) if ev.subagent_id.is_none() => {
                let (cid, is_err, out) = (&ev.call_id, &ev.is_error, &ev.output);
                let dur_ms = tool_start_times
                    .remove(cid.as_str())
                    .map(|t| t.elapsed().as_millis() as u64);
                let full_out = out.clone();
                let status = if *is_err { "error" } else { "done" }.to_string();
                if let Some(tc) = recorded_tools.iter_mut().rev().find(|t| t.id == *cid) {
                    tc.status = status.clone();
                    tc.duration_ms = dur_ms;
                    if !full_out.trim().is_empty() {
                        tc.output = Some(full_out.clone());
                    }
                }
                if let Some(RecordedWorkEntry::Tool { tool: tc }) = recorded_work
                    .iter_mut()
                    .rev()
                    .find(|w| matches!(w, RecordedWorkEntry::Tool { tool } if tool.id == *cid))
                {
                    tc.status = status;
                    tc.duration_ms = dur_ms;
                    if !full_out.trim().is_empty() {
                        tc.output = Some(full_out.clone());
                    }
                }
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.tool_calls = recorded_tools.clone();
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "tool_result".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: Some(cid.clone()),
                        tool_name: None,
                        tool_input: None,
                        is_error: Some(*is_err),
                        content: full_out,
                    },
                );
            }
            AgentEvent::Warning(w) => {
                let msg = format!("[WARN] {w}");
                recorded_work.push(RecordedWorkEntry::System {
                    id: format!("sys-{}", recorded_work.len() + 1),
                    content: msg.clone(),
                    is_error: false,
                });
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "system".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: None,
                        tool_name: Some("warning".into()),
                        tool_input: None,
                        is_error: Some(false),
                        content: msg,
                    },
                );
            }
            AgentEvent::CapabilityDegraded(reason) => {
                let msg = format!("[能力降级] {reason}");
                recorded_work.push(RecordedWorkEntry::System {
                    id: format!("sys-{}", recorded_work.len() + 1),
                    content: msg.clone(),
                    is_error: false,
                });
                if let Ok(mut guard) = active_buffer.lock() {
                    guard.work_entries = recorded_work.clone();
                }
                emit_copilot_delta(
                    event_tx,
                    StudioCopilotDeltaPayload {
                        session_id: session_id_owned.clone(),
                        role: "system".into(),
                        runtime_id: runtime_id_owned.clone(),
                        model_id: model_id_opt.clone(),
                        call_id: None,
                        tool_name: Some("warning".into()),
                        tool_input: None,
                        is_error: Some(false),
                        content: msg,
                    },
                );
            }
            AgentEvent::Usage(u) => {
                input_tokens = input_tokens.saturating_add(u.input_tokens);
                output_tokens = output_tokens.saturating_add(u.output_tokens);
                cache_read_tokens = cache_read_tokens.saturating_add(u.cache_read_tokens);
            }
            AgentEvent::TurnCompleted(term)
                if turn_id.is_empty() || term.turn_id.is_empty() || term.turn_id == turn_id =>
            {
                final_summary = term.summary.clone();
            }
            AgentEvent::TurnFailed(term)
                if turn_id.is_empty() || term.turn_id.is_empty() || term.turn_id == turn_id =>
            {
                runtime_failure = Some(term.error.clone().unwrap_or_else(|| "未知运行时错误".into()));
            }
            AgentEvent::SessionEnded(Some(err)) if !err.trim().is_empty() => {
                runtime_failure.get_or_insert_with(|| format!("Runtime 会话意外终止: {err}"));
            }
            _ => {}
        },
    )
    .await;

    let _ = tokio::time::timeout(Duration::from_secs(3), session.close(InvokeOpts::default())).await;

    let interrupted = matches!(drain_res, Err(WatchdogError::Cancelled)) || *cancel_rx.borrow();
    let drain_error = match drain_res {
        Ok(()) => None,
        Err(e) if !interrupted => Some(e.to_string()),
        Err(_) => None,
    };

    // 清理活跃句柄；仅在本轮正常完成时回写内存 vendor_session_id，与磁盘 Consume-on-Accept 语义一致
    {
        let mut map = sessions.lock().await;
        if let Some(entry) = map.get_mut(session_id) {
            entry.active_cancel = None;
            entry.active_runtime_session = None;
            if !interrupted && drain_error.is_none() && runtime_failure.is_none() {
                if let Some(ref sid) = new_vendor_sid {
                    entry.vendor_session_id = Some(sid.clone());
                }
            }
        }
    }

    let thinking_duration_s = thinking_started_at.map(|st| {
        let end = thinking_ended_at.unwrap_or_else(Instant::now);
        end.saturating_duration_since(st).as_secs_f64()
    });

    CopilotRuntimeAttemptOutcome {
        reply_buf,
        final_summary,
        thinking_buf,
        thinking_duration_s,
        recorded_tools,
        recorded_work,
        new_vendor_sid,
        interrupted,
        drain_error,
        runtime_failure,
        launch_error: None,
        input_tokens,
        output_tokens,
        cache_read_tokens,
    }
}

/// 使用 ZeroFlow 内置编排工作区与流式 Runtime 执行一轮编排助手对话；
/// 支持跨运行时持久化绑定与双轨上下文恢复；若当前无可用 Runtime CLI 或启动失败，自动降级为确定性工程编排引擎。
#[allow(clippy::too_many_arguments)]
pub async fn run_studio_copilot_chat(
    data_dir: &Path,
    builtins_root: &Path,
    store: &Store,
    zpf_host: &ZeroFlowZpfHost,
    signer: &zf_host::RunTokenSigner,
    studio_ipc_endpoint: &str,
    approval_hub: &StudioApprovalHub,
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    usage_cb: Option<&CopilotUsageCallback>,
    req: &StudioCopilotChatRequest,
) -> Result<StudioCopilotChatResponse, String> {
    let t0 = Instant::now();
    let msg = req.message.trim();
    if msg.is_empty() {
        return Err("请输入编排需求或问题".into());
    }

    // 防串线校验：若该会话已正式绑定工作流 A，拒绝直接覆写到另一个工作流 B
    let (safe_sid_check, session_dir_check) = resolve_studio_session_dir(data_dir, &req.session_id);
    if let Some(req_wf_id) = clean_opt_string(req.workflow_id.as_deref()) {
        if let Some(existing_meta) =
            derive_studio_copilot_meta(&session_dir_check, &safe_sid_check, None)
        {
            if !existing_meta.is_draft {
                if let Some(bound_wf_id) = existing_meta.workflow_id.as_deref() {
                    if bound_wf_id != req_wf_id {
                        return Err(format!(
                            "当前编排助手会话已绑定工作流 `{bound_wf_id}`，无法直接修改 `{req_wf_id}`；请新建对话或切回原工作流"
                        ));
                    }
                }
            }
        }
    }

    // 注册本轮活跃态与内存流式缓冲；防止同会话并发重入覆盖状态
    let active_buffer = Arc::new(std::sync::Mutex::new(ActiveCopilotStreamBuffer {
        runtime_id: req
            .runtime_id
            .clone()
            .unwrap_or_else(|| "studio-copilot".into()),
        model_id: req.model_id.clone(),
        ..Default::default()
    }));
    {
        let mut map = sessions.lock().await;
        let entry = map.entry(req.session_id.clone()).or_default();
        if entry.busy {
            return Err("当前编排助手会话正在处理上一轮请求，请稍候或先中止".into());
        }
        entry.busy = true;
        entry.runtime_id = req.runtime_id.clone().or_else(|| entry.runtime_id.clone());
        entry.model_id = req.model_id.clone().or_else(|| entry.model_id.clone());
        entry.active_user_message = Some(msg.to_string());
        entry.active_base_yaml = req.current_yaml.clone();
        entry.active_started_at_ms = Some(chrono::Utc::now().timestamp_millis());
        entry.active_workflow_id = clean_opt_string(req.workflow_id.as_deref());
        entry.active_workflow_name = clean_opt_string(req.workflow_name.as_deref());
        entry.active_entry_key = clean_opt_string(req.entry_key.as_deref());
        entry.active_is_draft = req.is_draft;
        entry.active_buffer = Some(Arc::clone(&active_buffer));
    }

    let result = run_studio_copilot_chat_inner(
        data_dir,
        builtins_root,
        store,
        zpf_host,
        signer,
        studio_ipc_endpoint,
        approval_hub,
        event_tx,
        sessions,
        &active_buffer,
        usage_cb,
        req,
        msg,
        t0,
    )
    .await;

    // 退出时兜底清理可能残留的挂起审批，避免异常/中断路径下前端残留无效提问卡片
    approval_hub.cancel_session(&req.session_id);

    // 统一在所有退出路径清理活跃态并广播 turn_end，确保刷新重连的前端可靠收尾
    let (end_rt, end_model, is_err) = match &result {
        Ok(resp) => (
            resp.runtime_id.clone(),
            resp.model_id.clone(),
            resp.interrupted && resp.reply_markdown.trim().is_empty(),
        ),
        Err(_) => (
            req.runtime_id
                .clone()
                .unwrap_or_else(|| "studio-copilot".into()),
            req.model_id.clone(),
            true,
        ),
    };
    {
        let mut map = sessions.lock().await;
        if let Some(entry) = map.get_mut(&req.session_id) {
            entry.busy = false;
            entry.active_cancel = None;
            entry.active_runtime_session = None;
            entry.active_user_message = None;
            entry.active_base_yaml = None;
            entry.active_started_at_ms = None;
            entry.active_workflow_id = None;
            entry.active_workflow_name = None;
            entry.active_entry_key = None;
            entry.active_is_draft = false;
            entry.active_buffer = None;
            if let Ok(ref resp) = result {
                entry.runtime_id = Some(resp.runtime_id.clone());
                entry.model_id = resp.model_id.clone();
            }
        }
    }
    emit_copilot_turn_end(event_tx, &req.session_id, &end_rt, end_model, is_err);

    result
}

#[allow(clippy::too_many_arguments)]
async fn run_studio_copilot_chat_inner(
    data_dir: &Path,
    builtins_root: &Path,
    store: &Store,
    zpf_host: &ZeroFlowZpfHost,
    signer: &zf_host::RunTokenSigner,
    studio_ipc_endpoint: &str,
    _approval_hub: &StudioApprovalHub,
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    sessions: &tokio::sync::Mutex<std::collections::HashMap<String, StudioCopilotSessionState>>,
    active_buffer: &Arc<std::sync::Mutex<ActiveCopilotStreamBuffer>>,
    usage_cb: Option<&CopilotUsageCallback>,
    req: &StudioCopilotChatRequest,
    msg: &str,
    t0: Instant,
) -> Result<StudioCopilotChatResponse, String> {
    let ws = prepare_studio_workspace(
        data_dir,
        builtins_root,
        store,
        &req.session_id,
        req.current_yaml.as_deref(),
    )?;

    // 选取可用 Runtime 配置
    let rt_cfg = if let Some(ref rid) = req.runtime_id {
        store
            .get_runtime_config(rid)
            .ok()
            .flatten()
            .filter(|c| c.enabled && zpf_host.runtime_adapter(&c.adapter_id).is_ok())
    } else {
        store
            .list_runtime_configs()
            .unwrap_or_default()
            .into_iter()
            .find(|c| {
                c.enabled
                    && c.binary_path.as_deref().is_some_and(|b| !b.trim().is_empty())
                    && zpf_host.runtime_adapter(&c.adapter_id).is_ok()
            })
    };

    let Some(cfg) = rt_cfg else {
        return fallback_deterministic_chat(event_tx, &ws, req, t0, "未检测到已就绪且启用的本地运行时，已使用内置确定性工作流编排引擎生成建议".into()).await;
    };

    let adapter = match zpf_host.runtime_adapter(&cfg.adapter_id) {
        Ok(a) => a,
        Err(err) => {
            return fallback_deterministic_chat(
                event_tx,
                &ws,
                req,
                t0,
                format!("运行时适配器 `{}` 不可用，已降级为确定性引擎（{err}）", cfg.adapter_id),
            )
            .await;
        }
    };

    // 在独立暂存目录准备双轨交接快照与 Skill 挂载包
    let stage_dir = ws.session_dir.join(".zf-stage");
    if let Err(err) = fs::create_dir_all(&stage_dir) {
        eprintln!(
            "[zf-copilot] 警告: 创建 Studio 暂存目录失败（{}）: {err}",
            stage_dir.display()
        );
    }

    // 加载持久化绑定与历史，完成会话启动决策
    let raw_target_model = req.model_id.as_deref().or(cfg.default_model.as_deref());
    let mut launch_ctx = prepare_copilot_launch_context(
        &ws.session_dir,
        &stage_dir,
        &cfg.runtime_id,
        raw_target_model,
        ws.before_yaml.as_deref(),
    );

    // 跨运行时选项清洗：避免串带旧运行时的模型或目标运行时不支持的思考等级
    let target_caps =
        resolve_runtime_capability(&cfg.adapter_id, cfg.cached_scan_json.as_deref());
    let (sanitized_model, effort) = sanitize_cross_runtime_options(
        launch_ctx.switched_runtime,
        req.model_id.as_deref(),
        cfg.default_model.as_deref(),
        cfg.default_model.clone(),
        req.reasoning_effort
            .clone()
            .or_else(|| cfg.default_reasoning_effort.clone()),
        &target_caps,
    );
    let model = sanitized_model.unwrap_or_default();
    let model_id_opt = if model.is_empty() {
        None
    } else {
        Some(model.clone())
    };
    if let Some(ref mut sw) = launch_ctx.runtime_switch {
        sw.to_model = model_id_opt.clone();
    }

    // 若磁盘尚无绑定但内存缓存有同运行时句柄，允许兼容兜底复用
    let mut resume_session_id = launch_ctx.resume_session_id.clone();
    if resume_session_id.is_none() && launch_ctx.binding.is_none() && launch_ctx.turns.is_empty() {
        let map = sessions.lock().await;
        resume_session_id = map.get(&req.session_id).and_then(|s| {
            if s.runtime_id.as_deref() == Some(cfg.runtime_id.as_str()) {
                s.vendor_session_id.clone()
            } else {
                None
            }
        });
    }

    // 将附件写入会话 attachments 目录并在 prompt 中提供路径引用
    let mut base_prompt_text = msg.to_string();
    let mut exec_attachments = Vec::new();
    if !req.attachments.is_empty() {
        let att_dir = ws.session_dir.join("attachments");
        let _ = fs::create_dir_all(&att_dir);
        base_prompt_text.push_str("\n\n附件：\n");
        for (idx, att) in req.attachments.iter().enumerate() {
            let safe_name: String = att
                .name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            if let Some(ref b64) = att.content_base64 {
                if let Ok(bytes) = base64_decode_simple(b64) {
                    let size_bytes = bytes.len() as u64;
                    let target = att_dir.join(format!("{}-{safe_name}", idx + 1));
                    let _ = fs::write(&target, bytes);
                    base_prompt_text.push_str(&format!("- {} ({})\n", att.name, target.display()));
                    exec_attachments.push(AttachmentItem {
                        path: target.display().to_string(),
                        mime: att.mime_type.clone(),
                        name: att.name.clone(),
                        is_image: att.mime_type.starts_with("image/"),
                        size_bytes,
                    });
                    continue;
                }
            }
            if let Some(ref txt) = att.text_preview {
                let target = att_dir.join(format!("{}-{safe_name}", idx + 1));
                let _ = fs::write(&target, txt);
                base_prompt_text.push_str(&format!("- {} ({})\n", att.name, target.display()));
            } else if let Some(ref p) = att.path {
                base_prompt_text.push_str(&format!("- {} ({p})\n", att.name));
            }
        }
    }

    // 解析同版本 `zf` 二进制并签发编排助手专属 RunToken（退出自动吊销）
    let zf_bin = zf_orchestrator::execenv::resolve_zf_binary(builtins_root);
    let token_id = format!("stok-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let run_token = signer
        .sign(&zf_contracts::model::RunTokenClaims {
            token_id: token_id.clone(),
            role: zf_contracts::model::RunRole::Orchestrator,
            workspace_id: "_studio_workspace".to_string(),
            flow_id: req.session_id.clone(),
            node_key: Some("studio-copilot".to_string()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(24),
        })
        .map_err(|e| format!("签发编排助手会话令牌失败: {e}"))?;
    let _token_guard = StudioTokenRevokeGuard {
        signer: signer.clone(),
        token_id,
    };

    // 在独立暂存目录构建无污染双形态 Skill 挂载包（flat/ + plugin/），避免把工作区 CLAUDE.md/AGENTS.md 混入 --add-dir
    let copilot_skill_ids = vec!["zf-workflow-studio".to_string()];
    let (skill_roots, skills_flat_dir) =
        match zf_orchestrator::execenv::skill_bundle::build_skill_bundle(
            &stage_dir,
            &copilot_skill_ids,
            &[],
            None,
            &ws.session_dir,
            builtins_root,
        ) {
            Ok(bundle) if !bundle.skills.is_empty() => {
                let flat_dir = bundle.root_spec.root_dir.clone();
                (vec![bundle.root_spec], Some(flat_dir))
            }
            Ok(_) => (Vec::new(), None),
            Err(err) => {
                eprintln!("[zf-copilot] 警告: 构建 Studio 技能挂载包失败，将降级为空 skill_roots: {err}");
                (Vec::new(), None)
            }
        };

    let mcp_servers = if target_caps.supports_mcp {
        vec![zf_orchestrator::execenv::build_zeroflow_ui_mcp_spec(
            &zf_bin,
            studio_ipc_endpoint,
            &run_token,
            &req.session_id,
            "studio-copilot",
            &stage_dir,
            &ws.session_dir,
            Some("ask,permission"),
        )]
    } else {
        Vec::new()
    };
    let hooks = zf_orchestrator::execenv::build_native_ask_guard_hooks(&target_caps.hooks, &zf_bin);
    let disallowed_tools = zf_orchestrator::execenv::native_ask_disallowed_tools();
    let env = zf_orchestrator::execenv::build_non_workflow_zf_env(
        &cfg.env,
        &zf_bin,
        studio_ipc_endpoint,
        &run_token,
        &req.session_id,
        "studio-copilot",
        &stage_dir,
        &ws.session_dir,
        skills_flat_dir.as_deref(),
    );

    let build_turn = |handoff: Option<&str>, resume_sid: Option<String>| -> (SessionOpenSpec, TurnRequest) {
        let prompt = match handoff {
            Some(block) if !block.trim().is_empty() => format!("{block}\n\n{base_prompt_text}"),
            _ => base_prompt_text.clone(),
        };
        let open_spec = SessionOpenSpec {
            cwd: ws.session_dir.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: model.clone(),
            reasoning_effort: effort.clone(),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: Vec::new(),
            binary_path: cfg.binary_path.clone(),
            extra_args: cfg.extra_args.clone(),
            system_prompt: ws.system_prompt.clone(),
            env: env.clone(),
            mcp_servers: mcp_servers.clone(),
            hooks: hooks.clone(),
            skill_roots: skill_roots.clone(),
            // Studio Copilot 运行于独立内置工作区 `ws.session_dir`：保持允许 Shell 与文件读写，同时禁用原生提问工具并注入 `zf` 路径
            tool_policy: ToolPolicySpec {
                allow_shell: true, allow_file_write: true, allowed_tools: Vec::new(),
                disallowed_tools: disallowed_tools.clone(), zf_bin_path: zf_bin.clone(),
            },
            resume_session_id: resume_sid,
        };
        let turn_req = TurnRequest {
            prompt, attachments: exec_attachments.clone(), model_override: None,
            reasoning_effort_override: None, permission_mode_override: None,
            interaction_mode_override: None, extra_options_override: Vec::new(), system_note: None,
        };
        (open_spec, turn_req)
    };

    let (first_open, first_turn) = build_turn(launch_ctx.handoff_block.as_deref(), resume_session_id.clone());
    let mut active_prompt_text = first_turn.prompt.clone();
    let mut used_resume_sid = resume_session_id.clone();
    let mut runtime_switch = launch_ctx.runtime_switch.clone();

    let mut outcome = execute_copilot_runtime_once(
        &adapter, event_tx, sessions, active_buffer, &req.session_id,
        &cfg.runtime_id, model_id_opt.clone(), first_open, first_turn,
    )
    .await;

    // 同运行时原生 Resume 失败且零副作用未取消时：作废失效句柄并用交接上下文自动重试 1 次
    if used_resume_sid.is_some() && outcome.has_failure() && outcome.is_zero_side_effect() {
        if let Some(mut binding) = launch_ctx.binding.clone() {
            if apply_invalidate_runtime_handle(&mut binding, &cfg.runtime_id) {
                let _ = save_studio_copilot_binding(&ws.session_dir, &binding);
                launch_ctx.binding = Some(binding);
            }
        }
        {
            let mut map = sessions.lock().await;
            if let Some(entry) = map.get_mut(&req.session_id) {
                entry.vendor_session_id = None;
            }
        }

        let state_header = build_copilot_state_header(ws.before_yaml.as_deref());
        let safe_scope_for_fb = sanitize_session_id(&req.session_id);
        let fallback_payload = build_handoff_payload(&BuildHandoffInput::standard(
            "native_resume_fallback",
            Some(cfg.runtime_id.as_str()),
            cfg.runtime_id.as_str(),
            HandoffReason::NativeResumeFailed,
            state_header.as_deref(),
            &launch_ctx.turns,
            true,
        ));
        let (fallback_handoff, fallback_info) = match fallback_payload {
            Some(p) => match materialize_handoff_persistent(&p, "studio_copilot", &safe_scope_for_fb) {
                Ok((rendered, info)) => (Some(rendered), Some(info)),
                Err(_) => (Some(p.inline_template), Some(p.manifest_info)),
            },
            None => (None, None),
        };

        let (retry_open, retry_turn) = build_turn(fallback_handoff.as_deref(), None);
        active_prompt_text = retry_turn.prompt.clone();
        used_resume_sid = None;

        let retry_outcome = execute_copilot_runtime_once(
            &adapter, event_tx, sessions, active_buffer, &req.session_id,
            &cfg.runtime_id, model_id_opt.clone(), retry_open, retry_turn,
        )
        .await;

        if !retry_outcome.has_failure() {
            runtime_switch = Some(StudioCopilotRuntimeSwitchInfo::from_manifest(
                cfg.runtime_id.clone(),
                model_id_opt.clone(),
                cfg.runtime_id.clone(),
                model_id_opt.clone(),
                HandoffReason::NativeResumeFailed,
                !launch_ctx.turns.is_empty(),
                fallback_info.as_ref(),
                Vec::new(),
            ));
        }
        outcome = retry_outcome;
    }

    // 若运行时启动/订阅失败（含降级重试后仍失败），回退到确定性引擎
    if let Some(launch_err) = outcome.launch_error {
        return fallback_deterministic_chat(event_tx, &ws, req, t0, launch_err).await;
    }

    let prompt_trace_val = serde_json::json!({
        "user_prompt": active_prompt_text,
        "user_prompt_bytes": active_prompt_text.len(),
    });

    let mut reply_buf = outcome.reply_buf;
    let mut recorded_work = outcome.recorded_work;
    let recorded_tools = outcome.recorded_tools;
    let interrupted = outcome.interrupted;

    if reply_buf.trim().is_empty() {
        if let Some(sum) = outcome
            .final_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            reply_buf = sum.to_string();
            recorded_work.push(RecordedWorkEntry::Text {
                id: format!("txt-{}", recorded_work.len() + 1),
                content: reply_buf.clone(),
            });
        }
    }

    let mut warnings = Vec::new();
    let has_runtime_err = outcome.drain_error.is_some() || outcome.runtime_failure.is_some();
    if let Some(e) = outcome.drain_error {
        warnings.push(e);
    }
    if let Some(f) = outcome.runtime_failure {
        warnings.push(format!("运行时返回错误: {f}"));
    }

    // 编排助手流式对话轮次完成：存在真实用量或正常结束时上报至独立用量引擎（kind = "copilot"）
    if let Some(cb) = usage_cb {
        let has_real_usage = outcome.input_tokens > 0
            || outcome.output_tokens > 0
            || outcome.cache_read_tokens > 0;
        if has_real_usage || (!interrupted && !has_runtime_err) {
            cb(zf_usage::ZeroFlowUsageInput {
                key: None,
                runtime_id: cfg.runtime_id.clone(),
                kind: zf_usage::UsageKind::Copilot,
                session_id: outcome
                    .new_vendor_sid
                    .clone()
                    .or_else(|| used_resume_sid.clone())
                    .or_else(|| Some(req.session_id.clone())),
                project_path: None,
                model: model_id_opt.clone().unwrap_or_default(),
                at_ms: None,
                input_tokens: outcome.input_tokens,
                output_tokens: outcome.output_tokens,
                reasoning_tokens: 0,
                cache_read: outcome.cache_read_tokens,
                cache_write: 0,
                cache_write_1h: 0,
                turns: 1,
                reported_cost: None,
                usage_unknown: !has_real_usage,
            });
        }
    }

    let (proposed_yaml, proposal_valid, proposal_error, changes) =
        resolve_candidate_yaml(&ws, &reply_buf);

    if reply_buf.trim().is_empty() && proposed_yaml.is_some() {
        reply_buf = if proposal_valid {
            "已直接更新内置工作区草稿 `draft.workflow.yaml`，并通过静态 DAG 校验。".into()
        } else {
            "已更新 `draft.workflow.yaml`，但校验发现问题，请点击「让助手修复」。".into()
        };
    }

    let tool_calls_json: Vec<serde_json::Value> = recorded_tools
        .iter()
        .filter_map(|t| serde_json::to_value(t).ok())
        .collect();
    let work_entries_json: Vec<serde_json::Value> = recorded_work
        .iter()
        .filter_map(|w| serde_json::to_value(w).ok())
        .collect();
    let thinking_opt = if outcome.thinking_buf.trim().is_empty() {
        None
    } else {
        Some(outcome.thinking_buf)
    };
    let duration_ms = t0.elapsed().as_millis() as u64;
    let engine_used = format!("runtime:{}", cfg.runtime_id);

    // 成功交付才消账（Consume-on-Accept）：仅在未取消且无运行时错误时追加完整 history.jsonl 并落盘 session-binding.json
    if !interrupted && !has_runtime_err {
        let tool_evidences: Vec<HandoffToolEvidence> = recorded_tools
            .iter()
            .map(|t| HandoffToolEvidence {
                call_id: Some(t.id.clone()),
                name: t.title.clone(),
                kind: Some(t.kind.clone()),
                target: t.target.clone(),
                input_preview: t.target.clone().unwrap_or_default(),
                output_preview: t.output.clone(),
                is_error: t.status == "error",
            })
            .collect();
        let extras = StudioCopilotHistoryExtras {
            thinking: thinking_opt.clone(),
            thinking_duration_s: outcome.thinking_duration_s,
            full_tool_calls: tool_calls_json.clone(),
            work_entries: work_entries_json.clone(),
            duration_ms: Some(duration_ms),
            engine_used: Some(engine_used.clone()),
            prompt_trace: Some(prompt_trace_val.clone()),
            runtime_switch: runtime_switch.clone(),
            proposed_yaml: proposed_yaml.clone(),
            proposal_base_yaml: req.current_yaml.clone(),
            proposal_valid,
            proposal_error: proposal_error.clone(),
            changes: changes.clone(),
            warnings: warnings.clone(),
        };
        if let Ok(turn_end_seq) = append_studio_copilot_history_entry(
            &ws.session_dir,
            msg,
            &reply_buf,
            tool_evidences,
            &cfg.runtime_id,
            model_id_opt.as_deref(),
            extras,
        ) {
            let effective_vendor_sid = outcome.new_vendor_sid.clone().or(used_resume_sid);
            let safe_scope = sanitize_session_id(&req.session_id);
            let committed = apply_commit_session_turn(
                launch_ctx.binding.take(),
                "studio_copilot",
                &safe_scope,
                &cfg.runtime_id,
                model_id_opt.as_deref(),
                effective_vendor_sid.as_deref(),
                turn_end_seq,
            );
            let _ = save_studio_copilot_binding(&ws.session_dir, &committed);
            update_studio_copilot_meta_on_commit(
                &ws.session_dir,
                &safe_scope,
                msg,
                &cfg.runtime_id,
                model_id_opt.as_deref(),
                proposed_yaml.is_some(),
                req.workflow_id.as_deref(),
                req.workflow_name.as_deref(),
                req.entry_key.as_deref(),
                req.is_draft,
            );
            let mut map = sessions.lock().await;
            let entry = map.entry(req.session_id.clone()).or_default();
            entry.runtime_id = Some(cfg.runtime_id.clone());
            if let Some(sid) = effective_vendor_sid {
                entry.vendor_session_id = Some(sid);
            }
        }
    }

    Ok(StudioCopilotChatResponse {
        session_id: req.session_id.clone(),
        reply_markdown: reply_buf,
        thinking: thinking_opt,
        thinking_duration_s: outcome.thinking_duration_s,
        tool_calls: tool_calls_json,
        work_entries: work_entries_json,
        runtime_id: cfg.runtime_id.clone(),
        model_id: model_id_opt,
        duration_ms,
        interrupted,
        workspace_dir: ws.session_dir.display().to_string(),
        proposed_yaml,
        proposal_valid,
        proposal_error,
        changes,
        warnings,
        engine_used,
        prompt_trace: Some(prompt_trace_val),
        runtime_switch,
    })
}

async fn fallback_deterministic_chat(
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    ws: &PreparedStudioWorkspace,
    req: &StudioCopilotChatRequest,
    t0: Instant,
    warning_msg: String,
) -> Result<StudioCopilotChatResponse, String> {
    let synth_req = StudioCopilotRequest {
        instruction: req.message.clone(),
        current_yaml: req.current_yaml.clone(),
        runtime_id: req.runtime_id.clone(),
        model_id: req.model_id.clone(),
        prefer_llm: false,
    };
    let det = synthesize_workflow_deterministic(&synth_req, vec![warning_msg])?;
    let _ = fs::write(&ws.draft_path, &det.proposed_yaml);

    let mut reply = format!("{}。\n", det.summary);
    if !det.changes.is_empty() {
        reply.push_str("\n**主要变更：**\n");
        for c in &det.changes {
            reply.push_str(&format!("- {c}\n"));
        }
    }

    let work_entries = vec![serde_json::json!({
        "entry_kind": "text",
        "id": "txt-1",
        "content": reply,
    })];
    let prompt_trace = serde_json::json!({
        "user_prompt": req.message,
        "user_prompt_bytes": req.message.len(),
    });
    let duration_ms = t0.elapsed().as_millis() as u64;

    // 确定性引擎回复同样落盘到 history.jsonl 与 meta.json，确保刷新/重启后完整还原回复与提案
    if append_studio_copilot_history_entry(
        &ws.session_dir,
        req.message.trim(),
        &reply,
        Vec::new(),
        "deterministic",
        None,
        StudioCopilotHistoryExtras {
            work_entries: work_entries.clone(),
            duration_ms: Some(duration_ms),
            engine_used: Some(det.engine_used.clone()),
            prompt_trace: Some(prompt_trace.clone()),
            proposed_yaml: Some(det.proposed_yaml.clone()),
            proposal_base_yaml: req.current_yaml.clone(),
            proposal_valid: true,
            changes: det.changes.clone(),
            warnings: det.warnings.clone(),
            ..Default::default()
        },
    )
    .is_ok()
    {
        let safe_scope = sanitize_session_id(&req.session_id);
        update_studio_copilot_meta_on_commit(
            &ws.session_dir,
            &safe_scope,
            req.message.trim(),
            "deterministic",
            None,
            true,
            req.workflow_id.as_deref(),
            req.workflow_name.as_deref(),
            req.entry_key.as_deref(),
            req.is_draft,
        );
    }

    emit_copilot_delta(
        event_tx,
        StudioCopilotDeltaPayload {
            session_id: req.session_id.clone(),
            role: "assistant".into(),
            runtime_id: "deterministic".into(),
            model_id: None,
            call_id: None,
            tool_name: None,
            tool_input: None,
            is_error: None,
            content: reply.clone(),
        },
    );

    Ok(StudioCopilotChatResponse {
        session_id: req.session_id.clone(),
        reply_markdown: reply,
        thinking: None,
        thinking_duration_s: None,
        tool_calls: Vec::new(),
        work_entries,
        runtime_id: "deterministic".into(),
        model_id: None,
        duration_ms,
        interrupted: false,
        workspace_dir: ws.session_dir.display().to_string(),
        proposed_yaml: Some(det.proposed_yaml),
        proposal_valid: true,
        proposal_error: None,
        changes: det.changes,
        warnings: det.warnings,
        engine_used: det.engine_used,
        prompt_trace: Some(prompt_trace),
        runtime_switch: None,
    })
}

fn base64_decode_simple(input: &str) -> Result<Vec<u8>, ()> {
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err(());
    }
    let val = |b: u8| -> Result<u8, ()> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(()),
        }
    };
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}
