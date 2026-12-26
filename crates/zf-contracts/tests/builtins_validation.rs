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

    // 2. 严格校验 ZeroFlow Core 仅内置 3 个核心 Skill（zf-core / zf-orchestrator / zf-workflow-studio）且不含行业模板/工作流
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
                raw.contains("description: Use "),
                "Core Skill {:?} 必须遵循 CSO 触发描述规范 (Use ...)",
                sk_md
            );
            core_skill_ids.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    core_skill_ids.sort();
    assert_eq!(
        core_skill_ids,
        vec![
            "zf-core".to_string(),
            "zf-orchestrator".to_string(),
            "zf-workflow-studio".to_string(),
        ],
        "ZeroFlow Core 必须且仅内置 zf-core / zf-orchestrator / zf-workflow-studio"
    );
    assert!(
        root.join("builtins/skills/zf-orchestrator/references/plan-schema.md")
            .is_file()
    );
    assert!(
        root.join("builtins/skills/zf-workflow-studio/references/goal-to-workflow-patterns.md")
            .is_file()
    );
    assert!(!root.join("builtins/templates").exists());
    assert!(!root.join("builtins/workflows").exists());

    // 3. 校验两大官方自包含工作流插件包：official-plugins/feature-delivery 与 official-plugins/hotfix-triage
    for pkg_name in ["feature-delivery", "hotfix-triage"] {
        let pkg_dir = root.join("official-plugins").join(pkg_name);
        assert!(pkg_dir.join("zfw.toml").is_file(), "缺少 zfw.toml: {pkg_name}");
        let wf_yaml = std::fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
        let wf = parse_workflow_yaml(&wf_yaml).unwrap();
        assert_eq!(wf.id, pkg_name);
        assert_eq!(wf.orchestrator.agent, "zf.core/orchestrator");
        assert!(!wf.security_floor.disallow_native_subagent);
        assert!(wf.security_floor.readonly_zeroflow);
        assert!(wf.security_floor.disallow_native_ask);
        assert!(wf.nodes.iter().any(|n| n.kind == NodeKind::Start));
        assert!(wf.nodes.iter().any(|n| n.kind == NodeKind::End));

        // 校验包内全部 Agent 文件合法且未硬编码假模型名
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
            }
        }

        // 校验包内全部 Skill 遵循 CSO 规范且解耦 builtins/templates/
        for entry in std::fs::read_dir(pkg_dir.join("skills")).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_dir() {
                let sk_md = entry.path().join("SKILL.md");
                let raw = std::fs::read_to_string(&sk_md).unwrap();
                assert!(raw.contains("description: Use "), "Skill {:?} 缺少 CSO 描述", sk_md);
                assert!(
                    !raw.contains("builtins/templates/"),
                    "插件 Skill {:?} 不得硬编码 builtins/templates/ 路径",
                    sk_md
                );
            }
        }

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
    }

    // 4. 校验合并配置自动注入 zf-core（执行角色）与 zf-orchestrator（编排角色）
    let fd_dir = root.join("official-plugins/feature-delivery");
    let fd = parse_workflow_yaml(&std::fs::read_to_string(fd_dir.join("workflow.zf.yaml")).unwrap())
        .unwrap();
    let impl_node = find_node_spec(&fd, "dev-tasks/auth/implement").unwrap();
    let dev_agent =
        parse_agent_markdown(&std::fs::read_to_string(fd_dir.join("agents/developer.md")).unwrap())
            .unwrap();
    let eff_exec = resolve_effective_node_config(&fd, impl_node, Some(&dev_agent.manifest));
    assert!(eff_exec.skills.iter().any(|s| s == "zf-core"));
    assert!(!eff_exec.skills.iter().any(|s| s == "zf-orchestrator"));
    assert!(eff_exec.skills.iter().any(|s| s == "sp-test-driven-development"));
    assert!(eff_exec.mcp.iter().any(|m| m == "zeroflow-ui"));
    assert!(!eff_exec.mcp.iter().any(|m| m == "zeroflow-core"));
    assert!(eff_exec.hooks.iter().any(|h| h == "protect-zeroflow-dir"));

    let dev_wf_node = fd.nodes.iter().find(|n| n.id == "dev-tasks").unwrap();
    let orch_agent =
        parse_agent_markdown(&std::fs::read_to_string(root.join("builtins/agents/orchestrator.md")).unwrap())
            .unwrap();
    let eff_orch = resolve_effective_node_config(&fd, dev_wf_node, Some(&orch_agent.manifest));
    assert!(eff_orch.skills.iter().any(|s| s == "zf-core"));
    assert!(eff_orch.skills.iter().any(|s| s == "zf-orchestrator"));
}
