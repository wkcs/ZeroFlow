use std::path::{Path, PathBuf};

use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown};
use zf_contracts::dsl::{
    find_node_spec, parse_workflow_yaml, resolve_effective_node_config, NodeKind, NodeSpec,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf()
}

fn collect_referenced_assets(
    nodes: &[NodeSpec],
    agents: &mut Vec<String>,
    skills: &mut Vec<String>,
    templates: &mut Vec<String>,
) {
    for n in nodes {
        if let Some(a) = &n.agent {
            agents.push(a.clone());
        }
        for s in &n.skills {
            skills.push(s.clone());
        }
        for art in &n.artifacts {
            if let Some(tpl) = &art.template {
                templates.push(tpl.clone());
            }
        }
        if let Some(sub) = &n.workflow {
            if let Some(orch) = &sub.orchestrator {
                agents.push(orch.agent.clone());
            }
            collect_referenced_assets(&sub.nodes, agents, skills, templates);
        }
    }
}

fn asset_exists_in_pkg_or_core(root: &Path, pkg_dir: &Path, agent_ref: &str) -> bool {
    if pkg_dir.join(agent_ref).is_file() {
        return true;
    }
    let norm = normalize_agent_id(agent_ref);
    root.join("builtins")
        .join("agents")
        .join(format!("{norm}.md"))
        .is_file()
}

fn skill_exists_in_pkg_or_core(root: &Path, pkg_dir: &Path, skill_id: &str) -> bool {
    pkg_dir
        .join("skills")
        .join(skill_id)
        .join("SKILL.md")
        .is_file()
        || root
            .join("builtins")
            .join("skills")
            .join(skill_id)
            .join("SKILL.md")
            .is_file()
}

fn is_cso_trigger_description(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("---") else {
        return false;
    };
    let Some(end) = rest.find("\n---") else {
        return false;
    };
    let fm = &rest[..end];
    for line in fm.lines() {
        if let Some(val) = line.trim().strip_prefix("description:") {
            let clean = val.trim().trim_matches('"').trim_matches('\'').trim();
            let lower = clean.to_ascii_lowercase();
            let en_ok = ["use when", "use on", "use before", "you must use"]
                .iter()
                .any(|k| lower.contains(k));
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

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn validate_minimal_core_builtins_and_self_contained_official_plugins() {
    let root = repo_root();

    // 1. 严格校验 ZeroFlow Core 仅内置 3 个基础 Agent（orchestrator / studio-copilot / worker）
    let agents_dir = root.join("builtins").join("agents");
    let mut core_agent_ids = Vec::new();
    for entry in std::fs::read_dir(&agents_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
            let content = std::fs::read_to_string(entry.path()).unwrap();
            let def = parse_agent_markdown(&content)
                .unwrap_or_else(|e| panic!("解析 {:?} 失败: {e}", entry.path()));
            assert!(!def.system_prompt.is_empty());
            assert!(
                def.manifest.default_model.is_none(),
                "内置 Core Agent 不得硬编码过期模型名"
            );
            core_agent_ids.push(def.manifest.id);
        }
    }
    core_agent_ids.sort();
    assert_eq!(
        core_agent_ids,
        vec![
            "orchestrator".to_string(),
            "studio-copilot".to_string(),
            "worker".to_string(),
        ],
        "ZeroFlow Core 必须且仅内置 orchestrator / studio-copilot / worker 三个基础 Agent"
    );

    // 2. 严格校验 ZeroFlow Core 仅内置 5 个核心 Skill（zf-chat / zf-core / zf-orchestrator / zf-plugin-creator / zf-workflow-studio）且不含行业模板/工作流
    let skills_dir = root.join("builtins").join("skills");
    let mut core_skill_ids = Vec::new();
    for entry in std::fs::read_dir(&skills_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            let sk_md = entry.path().join("SKILL.md");
            assert!(sk_md.is_file(), "Core Skill 缺少 SKILL.md: {:?}", entry.path());
            let raw = std::fs::read_to_string(&sk_md).unwrap();
            assert!(raw.starts_with("---"), "Core Skill {:?} 缺少 frontmatter", sk_md);
            assert!(
                is_cso_trigger_description(&raw) && contains_cjk(&raw),
                "Core Skill {:?} 必须使用中文遵循 CSO 触发描述规范",
                sk_md
            );
            core_skill_ids.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    core_skill_ids.sort();
    assert_eq!(
        core_skill_ids,
        vec![
            "zf-chat".to_string(),
            "zf-core".to_string(),
            "zf-orchestrator".to_string(),
            "zf-plugin-creator".to_string(),
            "zf-workflow-studio".to_string(),
        ],
        "ZeroFlow Core 必须且仅内置 zf-chat / zf-core / zf-orchestrator / zf-plugin-creator / zf-workflow-studio"
    );
    assert!(
        root.join("builtins/skills/zf-orchestrator/references/plan-schema.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-orchestrator/references/loop-and-recovery.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-orchestrator/references/completion-review-recipe.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-core/references/context-and-loop.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-core/references/cli-quick-ref.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-plugin-creator/references/sdk-and-ui-patterns.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-workflow-studio/references/goal-to-workflow-patterns.md")
            .is_file()
    );
    // 校验 Core Skill 具备完整结构（不只是简短占位摘要）
    for core_id in [
        "zf-chat",
        "zf-core",
        "zf-orchestrator",
        "zf-plugin-creator",
        "zf-workflow-studio",
    ] {
        let raw = std::fs::read_to_string(skills_dir.join(core_id).join("SKILL.md")).unwrap();
        assert!(
            raw.contains("<EXTREMELY-IMPORTANT>"),
            "Core Skill `{core_id}` 应包含 <EXTREMELY-IMPORTANT> 强纪律包裹"
        );
        assert!(
            raw.contains("Rationalization Table") || raw.contains("反合理化") || raw.contains("反借口"),
            "Core Skill `{core_id}` 应包含反合理化/反借口表"
        );
        assert!(
            raw.contains("Red Flags") || raw.contains("红旗"),
            "Core Skill `{core_id}` 应包含红旗警告自检清单"
        );
        assert!(
            raw.contains("```dot"),
            "Core Skill `{core_id}` 应包含 Graphviz DOT 决策流程图"
        );
    }
    assert!(!root.join("builtins/templates").exists());
    assert!(!root.join("builtins/workflows").exists());

    // 3. 校验官方已下线旧插件不再存在于 official-plugins/，保留 superpowers v7.0 与 research-synthesis 非研发示范流
    assert!(!root.join("official-plugins/feature-delivery").exists());
    assert!(!root.join("official-plugins/hotfix-triage").exists());

    let pkg_name = "superpowers";
    let pkg_dir = root.join("official-plugins").join(pkg_name);
    assert!(pkg_dir.join("zfw.toml").is_file(), "缺少 zfw.toml: {pkg_name}");
    let wf_yaml = std::fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let wf = parse_workflow_yaml(&wf_yaml).unwrap();
    assert_eq!(wf.id, pkg_name);
    assert_eq!(wf.version, "7.0.0");
    assert_eq!(wf.orchestrator.agent, "zf.core/orchestrator");
    assert!(wf.security_floor.disallow_native_subagent);
    assert!(wf.security_floor.readonly_zeroflow);
    assert!(wf.security_floor.disallow_native_ask);
    assert!(wf.security_floor.protect_secrets);
    assert!(wf.nodes.iter().any(|n| n.kind == NodeKind::Start));
    assert!(wf.nodes.iter().any(|n| n.kind == NodeKind::End));

    // 校验包内 8 个 Agent 文件合法且未硬编码假模型名
    let mut sp_agent_count = 0usize;
    for entry in std::fs::read_dir(pkg_dir.join("agents")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
            let raw = std::fs::read_to_string(entry.path()).unwrap();
            let def = parse_agent_markdown(&raw)
                .unwrap_or_else(|e| panic!("解析插件 Agent {:?} 失败: {e}", entry.path()));
            assert!(def.manifest.default_model.is_none());
            for sk in &def.manifest.skills {
                assert!(
                    skill_exists_in_pkg_or_core(&root, &pkg_dir, sk),
                    "插件 `{pkg_name}` Agent `{}` 引用了不存在的 Skill `{sk}`",
                    def.manifest.id
                );
            }
            sp_agent_count += 1;
        }
    }
    assert_eq!(sp_agent_count, 8, "superpowers 插件必须包含 8 个专用 Agent");

    // 校验包内 6 个去壳留魂原生方法论 sp-* Skill 均遵循中文 CSO 规范且解耦 builtins/templates/
    let expected_skills = [
        "sp-brainstorming",
        "sp-code-review",
        "sp-debugging",
        "sp-planning",
        "sp-tdd",
        "sp-verification",
    ];
    let mut actual_skills = Vec::new();
    for entry in std::fs::read_dir(pkg_dir.join("skills")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            let sk_name = entry.file_name().to_string_lossy().to_string();
            let sk_md = entry.path().join("SKILL.md");
            let raw = std::fs::read_to_string(&sk_md).unwrap();
            assert!(
                is_cso_trigger_description(&raw) && contains_cjk(&raw),
                "Skill {:?} 缺少中文 CSO 触发描述",
                sk_md
            );
            let desc_line = raw
                .lines()
                .find(|l| l.trim_start().starts_with("description:"))
                .unwrap_or("");
            assert!(
                contains_cjk(desc_line),
                "Skill {:?} 的 description 必须为中文: {desc_line}",
                sk_md
            );
            assert!(
                raw.len() <= 32768,
                "Skill {:?} 超过 32KB 上下文预算 ({} 字节)",
                sk_md,
                raw.len()
            );
            assert!(
                !raw.contains("builtins/templates/"),
                "插件 Skill {:?} 不得硬编码 builtins/templates/ 路径",
                sk_md
            );
            actual_skills.push(sk_name);
        }
    }
    actual_skills.sort();
    assert_eq!(
        actual_skills, expected_skills,
        "v7.0 superpowers 插件应保留恰好 6 个 sp-* 原生方法论 Skill"
    );

    // 校验保留的配套可视化与调试辅助脚本完整存在
    for rel in [
        "skills/sp-brainstorming/scripts/start-server.sh",
        "skills/sp-brainstorming/scripts/stop-server.sh",
        "skills/sp-brainstorming/scripts/server.cjs",
        "skills/sp-brainstorming/scripts/helper.js",
        "skills/sp-brainstorming/scripts/frame-template.html",
        "skills/sp-brainstorming/visual-companion.md",
        "skills/sp-tdd/writing-good-tests.md",
        "skills/sp-debugging/find-polluter.sh",
        "skills/sp-debugging/root-cause-tracing.md",
        "skills/sp-debugging/defense-in-depth.md",
        "skills/sp-debugging/condition-based-waiting.md",
    ] {
        assert!(pkg_dir.join(rel).is_file(), "缺少 Superpowers v7.0 配套文件: {rel}");
    }

    // 校验默认产物存放规则使用 $ZF_STAGE_DIR 与 6+4 极简 CLI（zf submit）
    let bs_md = std::fs::read_to_string(pkg_dir.join("skills/sp-brainstorming/SKILL.md")).unwrap();
    assert!(bs_md.contains("ZF_STAGE_DIR") && bs_md.contains("zf submit"));
    let wp_md = std::fs::read_to_string(pkg_dir.join("skills/sp-planning/SKILL.md")).unwrap();
    assert!(wp_md.contains("ZF_STAGE_DIR") && wp_md.contains("zf submit"));
    let bs_start =
        std::fs::read_to_string(pkg_dir.join("skills/sp-brainstorming/scripts/start-server.sh"))
            .unwrap();
    assert!(bs_start.contains("ZF_STAGE_DIR"));

    let sp_tpl_count = std::fs::read_dir(pkg_dir.join("templates"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("md"))
        .count();
    assert_eq!(sp_tpl_count, 7, "superpowers 插件必须包含 7 个模板");

    // 交叉校验工作流引用的所有 Agent / Skill / Template 均在插件包内或 Core 内真实存在
    let mut ref_agents = vec![wf.orchestrator.agent.clone()];
    let mut ref_skills = wf.shared.skills.clone();
    let mut ref_templates = Vec::new();
    collect_referenced_assets(&wf.nodes, &mut ref_agents, &mut ref_skills, &mut ref_templates);
    for a in ref_agents {
        assert!(
            asset_exists_in_pkg_or_core(&root, &pkg_dir, &a),
            "插件 `{pkg_name}` 引用的 Agent 不存在: {a}"
        );
    }
    for s in ref_skills {
        assert!(
            skill_exists_in_pkg_or_core(&root, &pkg_dir, &s),
            "插件 `{pkg_name}` 引用的 Skill 不存在: {s}"
        );
    }
    for t in ref_templates {
        assert!(
            pkg_dir.join(&t).is_file(),
            "插件 `{pkg_name}` 引用的模板不存在: {t}"
        );
    }

    // 4. 校验合并配置自动注入 zf-core（执行角色）与 zf-orchestrator（编排角色）
    let impl_node = find_node_spec(&wf, "wave-execute/task/implement").unwrap();
    let dev_agent =
        parse_agent_markdown(&std::fs::read_to_string(pkg_dir.join("agents/tdd-implementer.md")).unwrap())
            .unwrap();
    let eff_exec = resolve_effective_node_config(&wf, impl_node, Some(&dev_agent.manifest));
    assert!(eff_exec.skills.iter().any(|s| s == "zf-core"));
    assert!(!eff_exec.skills.iter().any(|s| s == "zf-orchestrator"));
    assert!(eff_exec.skills.iter().any(|s| s == "sp-tdd"));
    assert!(eff_exec.mcp.iter().any(|m| m == "zeroflow-ui"));
    assert!(!eff_exec.mcp.iter().any(|m| m == "zeroflow-core"));
    assert!(eff_exec.hooks.iter().any(|h| h == "protect-zeroflow-dir"));

    let wave_wf_node = wf.nodes.iter().find(|n| n.id == "wave-execute").unwrap();
    let orch_agent =
        parse_agent_markdown(&std::fs::read_to_string(root.join("builtins/agents/orchestrator.md")).unwrap())
            .unwrap();
    let eff_orch = resolve_effective_node_config(&wf, wave_wf_node, Some(&orch_agent.manifest));
    assert!(eff_orch.skills.iter().any(|s| s == "zf-core"));
    assert!(eff_orch.skills.iter().any(|s| s == "zf-orchestrator"));

    // 5. 校验非研发示范流插件 research-synthesis 完整性（零 Git 依赖）
    let rs_dir = root.join("official-plugins/research-synthesis");
    assert!(rs_dir.join("zfw.toml").is_file(), "缺少 research-synthesis/zfw.toml");
    let rs_yaml = std::fs::read_to_string(rs_dir.join("workflow.zf.yaml")).unwrap();
    let rs_wf = parse_workflow_yaml(&rs_yaml).unwrap();
    assert_eq!(rs_wf.id, "research-synthesis");
    assert!(rs_wf.nodes.iter().any(|n| n.id == "evidence-gather"));
    let mut rs_agents = vec![rs_wf.orchestrator.agent.clone()];
    let mut rs_skills = rs_wf.shared.skills.clone();
    let mut rs_templates = Vec::new();
    collect_referenced_assets(&rs_wf.nodes, &mut rs_agents, &mut rs_skills, &mut rs_templates);
    for a in rs_agents {
        assert!(asset_exists_in_pkg_or_core(&root, &rs_dir, &a), "research-synthesis 缺少 Agent: {a}");
    }
    for s in rs_skills {
        assert!(skill_exists_in_pkg_or_core(&root, &rs_dir, &s), "research-synthesis 缺少 Skill: {s}");
    }
    for t in rs_templates {
        assert!(rs_dir.join(&t).is_file(), "research-synthesis 缺少模板: {t}");
    }
}
