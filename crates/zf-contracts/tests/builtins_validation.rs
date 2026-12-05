use std::path::PathBuf;

use zf_contracts::agent::parse_agent_markdown;
use zf_contracts::dsl::{parse_workflow_yaml, resolve_effective_step_config, NodeMode};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn validate_all_builtin_agents_and_workflows() {
    let root = repo_root();
    let agents_dir = root.join("builtins").join("agents");
    let mut agent_count = 0;
    for entry in std::fs::read_dir(&agents_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
            let content = std::fs::read_to_string(entry.path()).unwrap();
            let def = parse_agent_markdown(&content)
                .unwrap_or_else(|e| panic!("解析 {:?} 失败: {e}", entry.path()));
            assert!(!def.system_prompt.is_empty());
            agent_count += 1;
        }
    }
    assert_eq!(agent_count, 7);

    let wf_path = root
        .join("builtins")
        .join("workflows")
        .join("feature-delivery.zf.yaml");
    let wf_yaml = std::fs::read_to_string(&wf_path).unwrap();
    let wf = parse_workflow_yaml(&wf_yaml).unwrap();
    assert_eq!(wf.id, "feature-delivery");
    assert_eq!(wf.nodes.len(), 5);

    let dev_node = wf.nodes.iter().find(|n| n.id == "dev-tasks").unwrap();
    assert_eq!(dev_node.mode, NodeMode::DynamicDag);
    let tpl = dev_node.item_template.as_ref().unwrap();
    let impl_step = &tpl.steps[0];
    let dev_agent_raw = std::fs::read_to_string(root.join("builtins/agents/developer.md")).unwrap();
    let dev_agent = parse_agent_markdown(&dev_agent_raw).unwrap();

    let eff = resolve_effective_step_config(&wf, dev_node, Some(impl_step), Some(&dev_agent.manifest));
    assert_eq!(eff.runtime, "codex");
    assert_eq!(eff.model.as_deref(), Some("gpt-5.3-codex"));
    assert!(eff.hooks.iter().any(|h| h == "protect-zeroflow-dir"));
    assert!(eff.skills.iter().any(|s| s == "zf-artifact-protocol"));
}
