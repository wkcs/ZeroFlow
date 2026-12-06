use std::path::PathBuf;

use zf_contracts::agent::parse_agent_markdown;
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

#[test]
fn validate_all_builtin_agents_skills_templates_and_both_predefined_workflows() {
    let root = repo_root();

    // 1. 校验全部 9 个内置 Agent（含 sub-orchestrator 与 debugger）
    let agents_dir = root.join("builtins").join("agents");
    let mut agent_ids = Vec::new();
    for entry in std::fs::read_dir(&agents_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
            let content = std::fs::read_to_string(entry.path()).unwrap();
            let def = parse_agent_markdown(&content)
                .unwrap_or_else(|e| panic!("解析 {:?} 失败: {e}", entry.path()));
            assert!(!def.system_prompt.is_empty());
            for sk in &def.manifest.skills {
                let sk_path = root.join("builtins").join("skills").join(sk).join("SKILL.md");
                assert!(
                    sk_path.is_file(),
                    "Agent `{}` 引用的 Skill `{sk}` 不存在: {}",
                    def.manifest.id,
                    sk_path.display()
                );
            }
            agent_ids.push(def.manifest.id);
        }
    }
    assert_eq!(agent_ids.len(), 9, "应包含 9 个内置 Agent，实际: {agent_ids:?}");
    for expected in [
        "orchestrator",
        "sub-orchestrator",
        "analyst",
        "architect",
        "planner",
        "developer",
        "reviewer",
        "tester",
        "debugger",
    ] {
        assert!(
            agent_ids.iter().any(|id| id == expected),
            "缺少内置 Agent `{expected}`"
        );
    }

    // 2. 校验全部 13 个内置 Skills（6 个 ZeroFlow 协议 + 7 个 Superpowers 工程方法论）
    let skills_dir = root.join("builtins").join("skills");
    let mut skill_ids = Vec::new();
    for entry in std::fs::read_dir(&skills_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            let sk_md = entry.path().join("SKILL.md");
            assert!(sk_md.is_file(), "Skill 目录缺少 SKILL.md: {:?}", entry.path());
            let raw = std::fs::read_to_string(&sk_md).unwrap();
            assert!(raw.starts_with("---"), "Skill {:?} 缺少 frontmatter", sk_md);
            skill_ids.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    assert_eq!(skill_ids.len(), 13, "应包含 13 个内置 Skills，实际: {skill_ids:?}");

    // 3. 校验预定义工作流 1：`feature-delivery`
    let fd_yaml = std::fs::read_to_string(
        root.join("builtins/workflows/feature-delivery.zf.yaml"),
    )
    .unwrap();
    let fd = parse_workflow_yaml(&fd_yaml).unwrap();
    assert_eq!(fd.id, "feature-delivery");
    assert!(!fd.security_floor.disallow_native_subagent);
    assert!(fd.security_floor.readonly_zeroflow);
    assert!(fd.security_floor.disallow_native_ask);
    assert!(fd.nodes.iter().any(|n| n.kind == NodeKind::Start));
    assert!(fd.nodes.iter().any(|n| n.kind == NodeKind::End));

    let dev_node = fd.nodes.iter().find(|n| n.id == "dev-tasks").unwrap();
    assert_eq!(dev_node.kind, NodeKind::Workflow);
    assert!(dev_node.dynamic);
    assert_eq!(
        dev_node
            .workflow
            .as_ref()
            .and_then(|s| s.orchestrator.as_ref())
            .map(|o| o.agent.as_str()),
        Some("builtins/agents/sub-orchestrator.md")
    );
    let impl_node = find_node_spec(&fd, "dev-tasks/auth/implement").unwrap();
    let dev_agent_raw = std::fs::read_to_string(root.join("builtins/agents/developer.md")).unwrap();
    let dev_agent = parse_agent_markdown(&dev_agent_raw).unwrap();

    let eff = resolve_effective_node_config(&fd, impl_node, Some(&dev_agent.manifest));
    assert_eq!(eff.runtime, "codex");
    assert_eq!(eff.model.as_deref(), Some("gpt-5.3-codex"));
    assert!(eff.hooks.iter().any(|h| h == "protect-zeroflow-dir"));
    assert!(eff.hooks.iter().any(|h| h == "block-native-ask"));
    assert!(eff.skills.iter().any(|s| s == "zf-artifact-protocol"));
    assert!(eff.skills.iter().any(|s| s == "sp-test-driven-development"));
    assert!(!eff.disallowed_tools.iter().any(|t| t == "Agent" || t == "Task"));

    // 4. 校验预定义工作流 2：`hotfix-triage`
    let hf_yaml =
        std::fs::read_to_string(root.join("builtins/workflows/hotfix-triage.zf.yaml")).unwrap();
    let hf = parse_workflow_yaml(&hf_yaml).unwrap();
    assert_eq!(hf.id, "hotfix-triage");
    assert!(!hf.security_floor.disallow_native_subagent);
    let fix_node = hf.nodes.iter().find(|n| n.id == "fix-cycle").unwrap();
    assert_eq!(fix_node.kind, NodeKind::Workflow);
    assert!(!fix_node.dynamic);
    assert_eq!(
        fix_node
            .workflow
            .as_ref()
            .and_then(|s| s.orchestrator.as_ref())
            .map(|o| o.agent.as_str()),
        Some("builtins/agents/sub-orchestrator.md")
    );
    assert!(find_node_spec(&hf, "fix-cycle/patch").is_some());
    assert!(find_node_spec(&hf, "fix-cycle/self-review").is_some());

    // 5. 交叉检查两个预定义工作流引用的所有 Agent / Skill / Template 均真实存在
    for wf in [&fd, &hf] {
        let mut ref_agents = vec![wf.orchestrator.agent.clone()];
        let mut ref_skills = wf.shared.skills.clone();
        let mut ref_templates = Vec::new();
        collect_referenced_assets(&wf.nodes, &mut ref_agents, &mut ref_skills, &mut ref_templates);
        for a in ref_agents {
            assert!(
                root.join(&a).is_file(),
                "工作流 `{}` 引用的 Agent 不存在: {a}",
                wf.id
            );
        }
        for s in ref_skills {
            assert!(
                root.join("builtins/skills").join(&s).join("SKILL.md").is_file(),
                "工作流 `{}` 引用的 Skill 不存在: {s}",
                wf.id
            );
        }
        for t in ref_templates {
            assert!(
                root.join(&t).is_file(),
                "工作流 `{}` 引用的模板不存在: {t}",
                wf.id
            );
        }
    }
}
