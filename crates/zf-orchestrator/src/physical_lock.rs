//! 统一工作流物理锁构造模块（清债 #3）：
//! 确保 `OrchestratorIpcHandler`（Hook PreTool 挂起审批）与 `OrchestratorService`
//! （实时事件流 `LiveInteractionBridge`）两条路径对同一调用方产出 100% 一致的 `WorkflowPhysicalLock`。

use std::path::PathBuf;

use zf_contracts::agent::{
    normalize_agent_id, ResolvedCapabilityProfile, ShellMode, ToolsPolicy, WriteScope,
};
use zf_contracts::dsl::{find_node_spec, SecurityFloor, WorkflowSpec};
use zf_contracts::model::{RunRole, RunTokenClaims};
use zf_store::Store;

use crate::permission_gateway::WorkflowPhysicalLock;

/// 解析指定 IPC 调用方令牌对应的基础 `ToolsPolicy`（与 `EngineIpcHandler::resolve_caller_capabilities` 对齐）。
pub(crate) fn resolve_tools_policy_for_claims(
    store: &Store,
    wf: Option<&WorkflowSpec>,
    claims: &RunTokenClaims,
) -> ToolsPolicy {
    if matches!(claims.role, RunRole::Human) {
        return ToolsPolicy::default();
    }
    let node_spec = wf.and_then(|w| {
        claims
            .node_key
            .as_deref()
            .and_then(|nk| find_node_spec(w, nk))
    });
    let sess_agent_id = claims
        .agent_run_id
        .as_deref()
        .and_then(|rid| store.get_agent_session(rid).ok())
        .and_then(|s| s.agent_id)
        .or_else(|| {
            claims
                .node_key
                .as_deref()
                .and_then(|nk| store.get_node(&claims.flow_id, nk).ok())
                .and_then(|n| n.agent_id)
        })
        .or_else(|| {
            wf.and_then(|w| {
                if claims.role == RunRole::Orchestrator {
                    Some(w.orchestrator.agent.clone())
                } else {
                    node_spec.and_then(|ns| ns.agent.clone())
                }
            })
        });

    let mut tools_policy = ToolsPolicy::default();
    if let Some(ref aid) = sess_agent_id {
        let norm = normalize_agent_id(aid);
        if let Ok(Some(rec)) = store.get_agent(&norm).or_else(|_| store.get_agent(aid)) {
            tools_policy = rec.tools_policy;
        } else if matches!(
            norm.as_str(),
            "orchestrator" | "sub-orchestrator" | "studio-copilot"
        ) {
            tools_policy.allow_shell = false;
        }
    } else if claims.role == RunRole::Orchestrator {
        tools_policy.allow_shell = false;
    }
    tools_policy
}

/// 从工作流安全底线、角色 `ToolsPolicy` 与已解析能力矩阵严格收敛构造物理锁（只窄不宽）。
pub fn build_workflow_physical_lock(
    security_floor: &SecurityFloor,
    tools_policy: &ToolsPolicy,
    caps: &ResolvedCapabilityProfile,
    stage_dir: Option<PathBuf>,
    zf_bin: Option<String>,
) -> WorkflowPhysicalLock {
    // 节点能力高于基础 tools_policy 时必须强制收窄，禁止越权放大。
    let effective_shell_mode = if !tools_policy.allow_shell
        && !matches!(caps.shell_mode, ShellMode::None | ShellMode::ZfOnly)
    {
        ShellMode::ZfOnly
    } else {
        caps.shell_mode
    };
    let readonly_role =
        matches!(caps.write_scope, WriteScope::None) || !tools_policy.allow_file_write;
    let effective_write_scope = if readonly_role {
        WriteScope::None
    } else {
        caps.write_scope
    };
    let effective_allow_shell = !matches!(
        effective_shell_mode,
        ShellMode::None | ShellMode::ZfOnly
    );
    let allowed_write_paths = if readonly_role {
        Vec::new()
    } else {
        caps.write_paths.clone()
    };

    WorkflowPhysicalLock {
        readonly_zeroflow: security_floor.readonly_zeroflow,
        readonly_role,
        protect_secrets: security_floor.protect_secrets,
        allow_shell: effective_allow_shell,
        shell_mode: Some(effective_shell_mode),
        write_scope: Some(effective_write_scope),
        stage_dir,
        allowed_write_paths,
        forbidden_write_paths: security_floor.forbidden_write_paths.clone(),
        disallow_native_subagent: security_floor.disallow_native_subagent,
        enforce_workspace_bounds: true,
        zf_bin,
    }
}

/// 供 `OrchestratorService` 实时事件桥接构造物理锁（普通对话返回 `None`，工作流节点严格复用 `build_workflow_physical_lock`）。
pub(crate) fn build_bridge_workflow_lock(
    is_plain_chat_flow: bool,
    security_floor: &SecurityFloor,
    tools_policy: &ToolsPolicy,
    caps: &ResolvedCapabilityProfile,
    stage_dir: Option<PathBuf>,
    zf_bin: Option<String>,
) -> Option<WorkflowPhysicalLock> {
    (!is_plain_chat_flow).then(|| {
        build_workflow_physical_lock(security_floor, tools_policy, caps, stage_dir, zf_bin)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use zf_engine::WorkflowEngine;
    use zf_host::{RunTokenSigner, ZeroFlowZpfHost};
    use zf_store::{AgentProfileRecord, FlowRecord, Store, WorkspaceRecord};

    use super::*;
    use crate::ipc_handler::OrchestratorIpcHandler;
    use crate::orchestrator::OrchestratorService;

    #[tokio::test]
    async fn node_cap_higher_than_tools_policy_is_strictly_narrowed() {
        let floor = SecurityFloor::default();
        let tools_policy = ToolsPolicy {
            allow_shell: false,
            allow_file_write: false,
            ..Default::default()
        };
        let caps = ResolvedCapabilityProfile {
            shell_mode: ShellMode::Full,
            write_scope: WriteScope::Workspace,
            write_paths: vec!["src".into()],
            ..Default::default()
        };
        let lock = build_workflow_physical_lock(
            &floor,
            &tools_policy,
            &caps,
            Some(PathBuf::from("/tmp/stage")),
            Some("/usr/local/bin/zf".into()),
        );
        assert!(lock.readonly_role, "allow_file_write=false 时必须强制 readonly_role=true");
        assert_eq!(lock.write_scope, Some(WriteScope::None));
        assert!(lock.allowed_write_paths.is_empty(), "readonly_role=true 时必须清空 allowed_write_paths");
        assert_eq!(lock.shell_mode, Some(ShellMode::ZfOnly));
        assert!(!lock.allow_shell, "allow_shell=false 时必须强制禁用普通 shell");

        // 同时验证 ipc_handler 与 orchestrator 两条路径在真实引擎上下文下产出 100% 一致的物理锁
        let dir = tempfile::tempdir().unwrap();
        let ws_root = dir.path().join("ws");
        let runtime_dir = dir.path().join("runtime");
        let market_dir = dir.path().join("market");
        std::fs::create_dir_all(&ws_root).unwrap();
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let tpl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("ZeroFlow root")
            .to_path_buf();
        let store = Store::open(&dir.path().join("host.db")).unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-lock".into(),
                name: "Lock Test".into(),
                root_path: ws_root.display().to_string(),
                default_runtime: "claude".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                env: BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_agent(&AgentProfileRecord {
                id: "ro-agent".into(),
                name: "ReadOnly Agent".into(),
                description: String::new(),
                role_kind: "executor".into(),
                source: "user".into(),
                plugin_id: None,
                readonly: true,
                runtime_id: None,
                model_id: None,
                reasoning_effort: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                tools_policy: ToolsPolicy {
                    allow_shell: false,
                    allow_file_write: false,
                    ..Default::default()
                },
                env: BTreeMap::new(),
                system_prompt: String::new(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        let wf_yaml = r#"
schema: zeroflow/v1
id: lock-test
name: Lock Test
version: "1"
orchestrator:
  agent: orchestrator
nodes:
  - id: start
    name: Start
    kind: start
  - id: step_a
    kind: task
    name: Step A
    agent: ro-agent
    capabilities:
      shell_mode: full
      write_scope: workspace
  - id: end
    name: End
    kind: end
edges:
  - id: start:next->step_a
    source: start
    target: step_a
  - id: step_a:next->end
    source: step_a
    target: end
"#;
        zf_contracts::dsl::parse_workflow_yaml(wf_yaml).expect("测试工作流 YAML 必须合法");
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-lock-1".into(),
                workspace_id: "ws-lock".into(),
                workflow_id: "lock-test".into(),
                workflow_name: "Lock Test".into(),
                workflow_version: "1".into(),
                status: "running".into(),
                workflow_yaml: wf_yaml.into(),
                inputs_json: "{}".into(),
                created_at: now.clone(),
                updated_at: now,
                ..Default::default()
            })
            .unwrap();
        let engine = WorkflowEngine::new("ws-lock", "Lock Test", &ws_root, &tpl_root, store).unwrap();
        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_extra_plugins(&runtime_dir, &ws_root, &market_dir, &[])
                .await
                .unwrap(),
        );
        let signer = RunTokenSigner::random();
        let orch = OrchestratorService::new(engine.clone(), zpf_host, signer, "sock", "ws-lock");
        let ipc_handler = OrchestratorIpcHandler::new(orch);
        let stage_dir = PathBuf::from("/tmp/stage-step-a");
        engine.set_node_stage_dir("flow-lock-1", "step_a", stage_dir.clone());
        let claims = RunTokenClaims {
            token_id: "tok-1".into(),
            role: RunRole::Executor,
            workspace_id: "ws-lock".into(),
            flow_id: "flow-lock-1".into(),
            node_key: Some("step_a".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        };
        let (_, _, _, _, _, ipc_lock) = ipc_handler.build_gateway_context(&claims);
        let zf_bin_env = std::env::var("ZF_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let bridge_lock = build_bridge_workflow_lock(
            false,
            &floor,
            &tools_policy,
            &ResolvedCapabilityProfile {
                shell_mode: ShellMode::Full,
                write_scope: WriteScope::Workspace,
                write_paths: vec!["src".into()],
                ..Default::default()
            },
            Some(stage_dir),
            zf_bin_env,
        );
        assert_eq!(ipc_lock, bridge_lock);
        let ipc_lock = ipc_lock.unwrap();
        assert!(ipc_lock.readonly_role);
        assert!(ipc_lock.allowed_write_paths.is_empty());
        assert_eq!(ipc_lock.shell_mode, Some(ShellMode::ZfOnly));
        assert!(!ipc_lock.allow_shell);
    }
}
