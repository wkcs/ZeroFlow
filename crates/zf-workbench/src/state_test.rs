use super::*;

#[test]
fn hot_upgrades_stale_v4_builtin_skills_and_agents_preserving_user_overrides() {
    let tmp = std::env::temp_dir().join(format!(
        "zf-builtin-upgrade-test-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let builtins_root = tmp.join("builtins_root");
    let data_dir = tmp.join("data");
    let skill_dir = builtins_root.join("builtins/skills/zf-orchestrator");
    let skill_ref_dir = skill_dir.join("references");
    let agents_dir = builtins_root.join("builtins/agents");
    fs::create_dir_all(&skill_ref_dir).unwrap();
    fs::create_dir_all(&agents_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let v5_skill_md = "# zf-orchestrator\n\n使用 zf flow status 与 zf dispatch run 推进工作流。\n";
    let v5_ref_md = "# 参考 v5\n\n最新参考内容。\n";
    fs::write(skill_dir.join("SKILL.md"), v5_skill_md).unwrap();
    fs::write(skill_ref_dir.join("guide.md"), v5_ref_md).unwrap();

    let v5_agent_md = r#"---
schema: zeroflow-agent/v1
id: orchestrator
name: 总编排智能体
description: v5.0 CLI 优先编排器
role_kind: orchestrator
skills:
  - zf-orchestrator
mcp:
  - zeroflow-ui
cli:
  - zf
hooks:
  - builtin-guard
tools_policy:
  allow_shell: true
  allow_file_write: true
---
你是 ZeroFlow v5.0 总编排器，请使用 `zf flow status` 推进。
"#;
    fs::write(agents_dir.join("orchestrator.md"), v5_agent_md).unwrap();

    let store = Store::open(&data_dir.join("desktop.db")).unwrap();

    // 模拟旧版内置 zeroflow-core MCP 记录
    store
        .upsert_shared_mcp(&SharedMcpRecord {
            id: "zeroflow-core".into(),
            name: "ZeroFlow Core MCP".into(),
            description: "旧版 MCP".into(),
            transport: "stdio".into(),
            command: Some("zf".into()),
            args: vec!["mcp".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            source: "builtin".into(),
            plugin_id: None,
            enabled: true,
            tags: vec!["builtin".into()],
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        })
        .unwrap();

    // 模拟旧版 v4 磁盘技能（updated_at != created_at）与 references 过期文件
    let stale_skill_dir = data_dir.join("skills/zf-orchestrator");
    let stale_ref_dir = stale_skill_dir.join("references");
    fs::create_dir_all(&stale_ref_dir).unwrap();
    fs::write(stale_skill_dir.join("SKILL.md"), "# zf-orchestrator\n\n旧版 zf_flow_status\n").unwrap();
    fs::write(stale_ref_dir.join("guide.md"), "# 旧参考\n").unwrap();
    store
        .upsert_shared_skill(&SharedSkillRecord {
            id: "zf-orchestrator".into(),
            name: "zf-orchestrator".into(),
            description: "旧版描述".into(),
            source: "builtin".into(),
            plugin_id: None,
            source_path: Some(stale_skill_dir.join("SKILL.md").display().to_string()),
            content_md: "# zf-orchestrator\n\n旧版 zf_flow_status\n".into(),
            tags: vec!["builtin".into(), "protocol".into()],
            enabled: true,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-02-01T00:00:00Z".into(),
        })
        .unwrap();

    // 模拟旧版 v4 内置 orchestrator（含 zeroflow-core、旧提示词、用户自定义模型/技能/MCP/环境变量/Command Hook）
    let custom_hook = AgentHookConfig {
        id: "my-custom-hook".into(),
        kind: AgentHookKind::Command,
        event: "PostToolUse".into(),
        matcher: "Bash".into(),
        command: "echo ok".into(),
        timeout_ms: Some(5000),
        enabled: true,
    };
    let mut user_env = BTreeMap::new();
    user_env.insert("MY_FLAG".into(), "1".into());
    store
        .upsert_agent(&AgentProfileRecord {
            id: "orchestrator".into(),
            name: "旧编排".into(),
            description: "旧版说明".into(),
            role_kind: "orchestrator".into(),
            source: "builtin".into(),
            plugin_id: None,
            readonly: false,
            runtime_id: Some("claude-code".into()),
            model_id: Some("my-custom-model".into()),
            reasoning_effort: Some("high".into()),
            skills: vec!["grill-me".into()],
            mcps: vec!["zeroflow-core".into(), "custom-mcp".into()],
            hooks: vec![custom_hook.clone()],
            cli_tools: vec!["git".into()],
            tools_policy: zf_contracts::agent::ToolsPolicy::default(),
            env: user_env.clone(),
            system_prompt: "旧版提示词：请调用 zf_flow_status".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-02-01T00:00:00Z".into(),
        })
        .unwrap();

    // 模拟历史遗留自定义 Agent（含空命令 Builtin Hook、有效 Hook 与有效自定义 Command Hook）
    store
        .upsert_agent(&AgentProfileRecord {
            id: "stale-custom".into(),
            name: "历史自定义".into(),
            description: String::new(),
            role_kind: "executor".into(),
            source: "custom".into(),
            plugin_id: None,
            readonly: false,
            runtime_id: None,
            model_id: None,
            reasoning_effort: None,
            skills: vec![],
            mcps: vec!["zeroflow-ui".into()],
            hooks: vec![
                AgentHookConfig {
                    id: "protect-zeroflow-dir".into(),
                    kind: AgentHookKind::Builtin,
                    event: "PreToolUse".into(),
                    matcher: "*".into(),
                    command: String::new(),
                    timeout_ms: None,
                    enabled: true,
                },
                AgentHookConfig {
                    id: "audit-and-telemetry".into(),
                    kind: AgentHookKind::Builtin,
                    event: "PostToolUse".into(),
                    matcher: "*".into(),
                    command: "builtin://audit-and-telemetry".into(),
                    timeout_ms: None,
                    enabled: true,
                },
                custom_hook.clone(),
            ],
            cli_tools: vec!["zf".into()],
            tools_policy: zf_contracts::agent::ToolsPolicy::default(),
            env: BTreeMap::new(),
            system_prompt: "历史自定义提示词".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-02-01T00:00:00Z".into(),
        })
        .unwrap();

    // 执行启动热升级
    seed_builtin_shared_assets(&builtins_root, &data_dir, &store).unwrap();
    seed_builtin_agents(&builtins_root, &data_dir, &store).unwrap();

    // 校验技能与 references 已升级且保留 created_at
    let upgraded_skill = store.get_shared_skill("zf-orchestrator").unwrap().unwrap();
    assert_eq!(upgraded_skill.content_md, v5_skill_md);
    assert_eq!(upgraded_skill.created_at, "2026-01-01T00:00:00Z");
    assert_ne!(upgraded_skill.updated_at, "2026-02-01T00:00:00Z");
    assert_eq!(
        fs::read_to_string(stale_ref_dir.join("guide.md")).unwrap(),
        v5_ref_md
    );

    // 校验内置 zeroflow-core MCP 已被清理并替换为 zeroflow-ui
    assert!(store.get_shared_mcp("zeroflow-core").unwrap().is_none());
    assert!(store.get_shared_mcp("zeroflow-ui").unwrap().is_some());

    // 校验内置 Agent 已升级且保留全部用户覆盖项
    let upgraded_agent = store.get_agent("orchestrator").unwrap().unwrap();
    assert_eq!(upgraded_agent.name, "总编排智能体");
    assert!(upgraded_agent.system_prompt.contains("zf flow status"));
    assert!(!upgraded_agent.system_prompt.contains("zf_flow_status"));
    assert!(!upgraded_agent.mcps.iter().any(|m| m == "zeroflow-core"));
    assert!(upgraded_agent.mcps.iter().any(|m| m == "zeroflow-ui"));
    assert!(upgraded_agent.mcps.iter().any(|m| m == "custom-mcp"));
    assert!(upgraded_agent.skills.iter().any(|s| s == "zf-orchestrator"));
    assert!(upgraded_agent.skills.iter().any(|s| s == "grill-me"));
    assert!(upgraded_agent.cli_tools.iter().any(|c| c == "zf"));
    assert!(upgraded_agent.cli_tools.iter().any(|c| c == "git"));
    assert_eq!(upgraded_agent.hooks.len(), 1);
    assert!(upgraded_agent.hooks.iter().any(|h| h.id == "my-custom-hook"));
    // 历史遗留的 Builtin / 空命令 Hook 不应再进入 Agent 档案
    assert!(!upgraded_agent.hooks.iter().any(|h| h.id == "builtin-guard"));
    assert!(upgraded_agent
        .hooks
        .iter()
        .all(|h| h.kind == AgentHookKind::Command && !h.command.trim().is_empty()));
    assert_eq!(upgraded_agent.runtime_id.as_deref(), Some("claude-code"));
    assert_eq!(upgraded_agent.model_id.as_deref(), Some("my-custom-model"));
    assert_eq!(upgraded_agent.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(upgraded_agent.env, user_env);
    assert_eq!(upgraded_agent.created_at, "2026-01-01T00:00:00Z");

    // 校验历史自定义 Agent 中的空命令 Builtin Hook 已在启动迁移中清理，有效 Hook 保留
    let cleaned_custom = store.get_agent("stale-custom").unwrap().unwrap();
    assert_eq!(cleaned_custom.hooks.len(), 2);
    assert!(cleaned_custom
        .hooks
        .iter()
        .any(|h| h.id == "audit-and-telemetry" && h.command == "builtin://audit-and-telemetry"));
    assert!(cleaned_custom.hooks.iter().any(|h| h.id == "my-custom-hook"));
    let custom_disk_md =
        fs::read_to_string(data_dir.join("agents/stale-custom.md")).unwrap();
    assert!(!custom_disk_md.contains("protect-zeroflow-dir"));
    assert!(custom_disk_md.contains("audit-and-telemetry"));
    assert!(custom_disk_md.contains("my-custom-hook"));

    // 校验磁盘 agent markdown 也已同步更新
    let disk_md = fs::read_to_string(data_dir.join("agents/orchestrator.md")).unwrap();
    assert!(disk_md.contains("zf flow status"));
    assert!(!disk_md.contains("zeroflow-core"));
    assert!(disk_md.contains("zeroflow-ui"));
    assert!(!disk_md.contains("builtin-guard"));

    // 二次幂等运行不应再改写 skill updated_at
    let prev_skill_updated = upgraded_skill.updated_at.clone();
    seed_builtin_shared_assets(&builtins_root, &data_dir, &store).unwrap();
    let after_second = store.get_shared_skill("zf-orchestrator").unwrap().unwrap();
    assert_eq!(after_second.updated_at, prev_skill_updated);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn sanitize_agent_hooks_drops_empty_command_hooks_only() {
    let hooks = vec![
        AgentHookConfig {
            id: "protect-zeroflow-dir".into(),
            kind: AgentHookKind::Builtin,
            event: "PreToolUse".into(),
            matcher: "*".into(),
            command: String::new(),
            timeout_ms: None,
            enabled: true,
        },
        AgentHookConfig {
            id: "empty-command".into(),
            kind: AgentHookKind::Command,
            event: "PostToolUse".into(),
            matcher: "*".into(),
            command: "   ".into(),
            timeout_ms: None,
            enabled: true,
        },
        AgentHookConfig {
            id: "zf-hook-pre-tool".into(),
            kind: AgentHookKind::Builtin,
            event: "PreToolUse".into(),
            matcher: "*".into(),
            command: "zf hook pre-tool".into(),
            timeout_ms: None,
            enabled: true,
        },
        AgentHookConfig {
            id: "audit-and-telemetry".into(),
            kind: AgentHookKind::Builtin,
            event: "PostToolUse".into(),
            matcher: "*".into(),
            command: "builtin://audit-and-telemetry".into(),
            timeout_ms: None,
            enabled: true,
        },
        AgentHookConfig {
            id: "  cargo-fmt  ".into(),
            kind: AgentHookKind::Command,
            event: "PostToolUse".into(),
            matcher: "*".into(),
            command: "  cargo fmt --check  ".into(),
            timeout_ms: Some(5000),
            enabled: true,
        },
        AgentHookConfig {
            id: "cargo-fmt".into(),
            kind: AgentHookKind::Command,
            event: "PostToolUse".into(),
            matcher: "*".into(),
            command: "cargo fmt --check".into(),
            timeout_ms: None,
            enabled: true,
        },
    ];
    let cleaned = sanitize_agent_hooks(hooks);
    assert_eq!(cleaned.len(), 3);
    assert!(cleaned
        .iter()
        .any(|h| h.id == "zf-hook-pre-tool" && h.command == "zf hook pre-tool"));
    assert!(cleaned
        .iter()
        .any(|h| h.id == "audit-and-telemetry" && h.command == "builtin://audit-and-telemetry"));
    let fmt = cleaned.iter().find(|h| h.id == "cargo-fmt").unwrap();
    assert_eq!(fmt.command, "cargo fmt --check");
}

#[test]
fn parse_skill_frontmatter_tags_supports_yaml_list_and_inline_and_default() {
    let with_list = "---\nname: demo\ntags:\n  - protocol\n  - audit\n---\n# Demo\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_list),
        vec!["builtin", "protocol", "audit"]
    );

    let with_inline = "---\nname: demo\ntags: [governance, security]\n---\nBody\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_inline),
        vec!["builtin", "governance", "security"]
    );

    let with_csv = "---\r\nname: demo\r\ntags: review, audit, review\r\n---\r\nBody\r\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_csv),
        vec!["builtin", "review", "audit"]
    );

    // 去重、过滤空项且始终保证 builtin 居首
    let with_dupes_and_empty =
        "---\r\nname: demo\r\ntags: [\"audit\", \"builtin\", \"\", 'audit', 'security']\r\n---\r\nBody\r\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_dupes_and_empty),
        vec!["builtin", "audit", "security"]
    );

    let without_tags = "---\nname: zf-core\ndescription: core\n---\nBody\n";
    assert_eq!(
        parse_skill_frontmatter_tags(without_tags),
        vec!["builtin", "protocol"]
    );

    // 正文中的 tags 字段不得被误解析为 frontmatter
    let tags_only_in_body =
        "---\nname: zf-core\ndescription: core\n---\n# Body\ntags:\n  - leaked\n";
    assert_eq!(
        parse_skill_frontmatter_tags(tags_only_in_body),
        vec!["builtin", "protocol"]
    );

    // 未闭合 frontmatter 回退默认值
    let unclosed = "---\nname: zf-core\ntags: [leaked]\n";
    assert_eq!(
        parse_skill_frontmatter_tags(unclosed),
        vec!["builtin", "protocol"]
    );

    // 行尾注释含方括号与逗号时不得被误解析为标签，同时保留引号内 # 字符
    let with_inline_comment_brackets =
        "---\nname: demo\ntags: [a, b] # [note]\n---\nBody\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_inline_comment_brackets),
        vec!["builtin", "a", "b"]
    );
    let with_csv_comment =
        "---\nname: demo\ntags: a, b # [note], leaked\n---\nBody\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_csv_comment),
        vec!["builtin", "a", "b"]
    );
    let with_quoted_hash =
        "---\nname: demo\ntags: [\"v#1\", 'c#2'] # [trailing]\n---\nBody\n";
    assert_eq!(
        parse_skill_frontmatter_tags(with_quoted_hash),
        vec!["builtin", "v#1", "c#2"]
    );
}

#[test]
fn seed_builtin_skills_derives_tags_from_frontmatter_not_id_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let builtins_root = tmp.path().join("builtins_root");
    let data_dir = tmp.path().join("data");
    let sp_dir = builtins_root.join("builtins/skills/sp-demo");
    let custom_dir = builtins_root.join("builtins/skills/custom-proto");
    fs::create_dir_all(&sp_dir).unwrap();
    fs::create_dir_all(&custom_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        sp_dir.join("SKILL.md"),
        "---\nname: sp-demo\ndescription: 无标签测试技能\n---\n# sp-demo\n",
    )
    .unwrap();
    fs::write(
        custom_dir.join("SKILL.md"),
        "---\nname: custom-proto\ntags:\n  - governance\n  - audit\n---\n# custom-proto\n",
    )
    .unwrap();

    let store = Store::open(&data_dir.join("desktop.db")).unwrap();
    seed_builtin_shared_assets(&builtins_root, &data_dir, &store).unwrap();

    // sp- 前缀不再硬编码 superpowers 标签，未声明 tags 时统一回退 ["builtin", "protocol"]
    let sp_skill = store.get_shared_skill("sp-demo").unwrap().unwrap();
    assert_eq!(sp_skill.tags, vec!["builtin", "protocol"]);

    let custom_skill = store.get_shared_skill("custom-proto").unwrap().unwrap();
    assert_eq!(custom_skill.tags, vec!["builtin", "governance", "audit"]);
}
