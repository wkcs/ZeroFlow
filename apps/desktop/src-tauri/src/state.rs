//! 桌面应用后端状态管理器：持有 SQLite WAL Store、ZeroPluginFW 宿主、本地工作流市场与引擎映射。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use zf_contracts::agent::{parse_agent_markdown, AgentHookConfig, AgentHookKind};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::RunTokenClaims;
use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{
    default_socket_endpoint, start_ipc_server, IpcCommandHandler, IpcServerHandle, RunTokenSigner,
    ZeroFlowZpfHost, ZF_PUBLISHER,
};
use zf_market::{pack_workflow_dir, LocalMarketCatalog};
use zf_orchestrator::{default_mandatory_agent_hooks, AgentDeltaCallback, OrchestratorService};
use zf_store::{
    AgentProfileRecord, RuntimeConfigRecord, SharedMcpRecord, SharedSkillRecord, Store,
    WorkspaceRecord,
};

pub struct DesktopAppState {
    pub data_dir: PathBuf,
    pub builtins_root: PathBuf,
    pub store: Store,
    pub zpf_host: Arc<ZeroFlowZpfHost>,
    pub signer: RunTokenSigner,
    pub market: LocalMarketCatalog,
    engines: Mutex<HashMap<String, CachedWorkspace>>,
    app_handle: Arc<RwLock<Option<AppHandle>>>,
}

struct CachedWorkspace {
    engine: WorkflowEngine,
    orchestrator: OrchestratorService,
    endpoint: String,
    _ipc_guard: Arc<Mutex<IpcServerHandle>>,
}

impl DesktopAppState {
    pub async fn boot(data_dir: PathBuf, builtins_root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&data_dir)?;
        let store = Store::open(&data_dir.join("desktop.db"))?;
        let market_dir = data_dir.join("market");
        let market = LocalMarketCatalog::open(&market_dir)?;

        // 自动将仓库 builtins/workflows/ 中的示例工作流打包发布进本地市场，开箱即用
        seed_builtin_market(&builtins_root, &market)?;
        // 幂等灌入内置公共 Skills/MCP、7 类内置 Agents 与默认 Runtime 配置槽位
        seed_builtin_shared_assets(&builtins_root, &store)?;
        seed_builtin_agents(&builtins_root, &store)?;
        seed_default_runtime_configs(&store)?;

        let zpf_rt = data_dir.join("zpf_runtime");
        fs::create_dir_all(&zpf_rt)?;
        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_market_dir(&zpf_rt, &builtins_root, &market_dir).await?,
        );
        let signer = RunTokenSigner::random();

        Ok(Self {
            data_dir,
            builtins_root,
            store,
            zpf_host,
            signer,
            market,
            engines: Mutex::new(HashMap::new()),
            app_handle: Arc::new(RwLock::new(None)),
        })
    }

    pub fn attach_app_handle(&self, handle: AppHandle) {
        *self.app_handle.write().unwrap() = Some(handle);
    }

    pub fn handle_slot(&self) -> Arc<RwLock<Option<AppHandle>>> {
        Arc::clone(&self.app_handle)
    }

    pub fn emit_event<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Some(handle) = self.app_handle.read().unwrap().as_ref() {
            let _ = handle.emit(event, payload);
        }
    }

    pub fn register_workspace(&self, name: &str, root_path: &str) -> Result<WorkspaceRecord> {
        let canonical = Path::new(root_path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(root_path));
        let root_str = canonical.display().to_string();
        if let Some(existing) = self
            .store
            .list_workspaces()?
            .into_iter()
            .find(|w| w.root_path == root_str)
        {
            return Ok(existing);
        }
        let ws = WorkspaceRecord {
            id: format!("ws-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            name: name.to_string(),
            root_path: root_str,
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: vec!["zeroflow-core".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: BTreeMap::new(),
            created_at: Utc::now().to_rfc3339(),
        };
        self.store.upsert_workspace(&ws)?;
        // 初始化工作空间下的 .zeroflow/workspace.toml
        let _ = WorkflowEngine::new(
            &ws.id,
            &ws.name,
            &ws.root_path,
            &self.builtins_root,
            self.store.clone(),
        )?;
        Ok(ws)
    }

    pub async fn get_workspace_services(
        &self,
        workspace_id: &str,
    ) -> Result<(WorkflowEngine, OrchestratorService)> {
        let mut guard = self.engines.lock().await;
        if let Some(cached) = guard.get(workspace_id) {
            return Ok((cached.engine.clone(), cached.orchestrator.clone()));
        }
        let ws = self
            .store
            .get_workspace(workspace_id)?
            .ok_or_else(|| anyhow::anyhow!("工作空间 `{workspace_id}` 不存在"))?;

        let engine = WorkflowEngine::new(
            &ws.id,
            &ws.name,
            &ws.root_path,
            &self.builtins_root,
            self.store.clone(),
        )?;
        let endpoint = default_socket_endpoint(&ws.id);
        let flow_slot = Arc::clone(&self.app_handle);
        let orchestrator = OrchestratorService::new(
            engine.clone(),
            Arc::clone(&self.zpf_host),
            self.signer.clone(),
            &endpoint,
            &ws.id,
        )
        .with_flow_updated_callback(Arc::new(move |fid| {
            if let Some(handle) = flow_slot.read().unwrap().as_ref() {
                let _ = handle.emit("zeroflow://flow-updated", fid);
            }
        }));
        let ipc_srv = start_ipc_server(
            endpoint.clone(),
            self.signer.clone(),
            Arc::new(DesktopIpcHandler {
                inner: EngineIpcHandler {
                    engine: engine.clone(),
                },
                orchestrator: orchestrator.clone(),
                app_handle: Arc::clone(&self.app_handle),
            }),
        )
        .await?;
        guard.insert(
            workspace_id.to_string(),
            CachedWorkspace {
                engine: engine.clone(),
                orchestrator: orchestrator.clone(),
                endpoint,
                _ipc_guard: Arc::new(Mutex::new(ipc_srv)),
            },
        );
        Ok((engine, orchestrator))
    }

    pub async fn shutdown(self) {
        let mut guard = self.engines.lock().await;
        for (_, item) in guard.drain() {
            item._ipc_guard.lock().await.shutdown();
            let _ = item.endpoint;
        }
        drop(guard);
        if let Ok(host) = Arc::try_unwrap(self.zpf_host) {
            host.shutdown().await;
        }
    }
}

struct DesktopIpcHandler {
    inner: EngineIpcHandler,
    orchestrator: OrchestratorService,
    app_handle: Arc<RwLock<Option<AppHandle>>>,
}

#[async_trait::async_trait]
impl IpcCommandHandler for DesktopIpcHandler {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
        let dispatch_args = match &cmd {
            IpcCommand::DispatchRun { target, brief } => Some((target.clone(), brief.clone())),
            _ => None,
        };
        let is_ask = matches!(&cmd, IpcCommand::Ask { .. });
        let is_mutating = matches!(
            &cmd,
            IpcCommand::DispatchRun { .. }
                | IpcCommand::ArtifactRegister { .. }
                | IpcCommand::FlowRework { .. }
                | IpcCommand::GraphPatch { .. }
                | IpcCommand::Ask { .. }
        );

        let resp = self.inner.handle(claims, cmd).await;

        if let Some((target, brief)) = dispatch_args {
            if matches!(resp, IpcResponse::Ok { .. }) {
                let flow_id = claims.flow_id.clone();
                if let Some(handle) = self.app_handle.read().unwrap().as_ref() {
                    let _ = handle.emit("zeroflow://flow-updated", flow_id.clone());
                }
                let orch = self.orchestrator.clone();
                let slot = Arc::clone(&self.app_handle);
                tokio::spawn(async move {
                    let delta_slot = Arc::clone(&slot);
                    let delta_cb: AgentDeltaCallback = Arc::new(move |delta| {
                        if let Some(handle) = delta_slot.read().unwrap().as_ref() {
                            let _ = handle.emit("zeroflow://agent-delta", delta);
                        }
                    });
                    let exec_brief = if brief.trim().is_empty() {
                        format!("执行任务 `{target}`")
                    } else {
                        brief
                    };
                    if target.contains('.') {
                        if let Ok(step_rec) = orch.engine().store().get_step(&flow_id, &target) {
                            let _ = orch
                                .run_dispatched_step_streaming(
                                    &flow_id,
                                    step_rec,
                                    &exec_brief,
                                    None,
                                    None,
                                    None,
                                    std::time::Duration::from_secs(300),
                                    Some(delta_cb),
                                )
                                .await;
                        }
                    } else if let Ok(node_rec) = orch.engine().store().get_node(&flow_id, &target) {
                        let _ = orch
                            .run_dispatched_node_streaming(
                                &flow_id,
                                node_rec,
                                &exec_brief,
                                None,
                                None,
                                None,
                                std::time::Duration::from_secs(300),
                                Some(delta_cb),
                            )
                            .await;
                    }
                    if let Some(handle) = slot.read().unwrap().as_ref() {
                        let _ = handle.emit("zeroflow://flow-updated", flow_id.clone());
                        let _ = handle.emit("zeroflow://approval-updated", flow_id);
                    }
                });
            }
        } else if is_mutating
            && matches!(
                resp,
                IpcResponse::Ok { .. }
                    | IpcResponse::Approved { .. }
                    | IpcResponse::Suspended { .. }
            )
        {
            if let Some(handle) = self.app_handle.read().unwrap().as_ref() {
                let _ = handle.emit("zeroflow://flow-updated", claims.flow_id.clone());
                if is_ask {
                    let _ = handle.emit("zeroflow://approval-updated", claims.flow_id.clone());
                }
            }
        }

        resp
    }
}

fn seed_builtin_market(builtins_root: &Path, market: &LocalMarketCatalog) -> Result<()> {
    let wf_file = builtins_root
        .join("builtins")
        .join("workflows")
        .join("feature-delivery.zf.yaml");
    if !wf_file.is_file() {
        return Ok(());
    }
    let existing = market.search("feature-delivery")?;
    if !existing.is_empty() {
        return Ok(());
    }
    let raw = fs::read_to_string(&wf_file)?;
    let wf = parse_workflow_yaml(&raw)?;

    let stage = std::env::temp_dir().join(format!("zf-seed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage)?;
    fs::write(
        stage.join("zfw.toml"),
        format!(
            "schema = 1\nid = \"{}\"\nname = \"{}\"\nversion = \"{}\"\npublisher = \"{ZF_PUBLISHER}\"\ndescription = \"{}\"\ntags = [\"builtin\", \"dynamic-dag\", \"gerrit\"]\n",
            wf.id,
            wf.name,
            wf.version,
            wf.description.unwrap_or_default()
        ),
    )?;
    fs::write(stage.join("workflow.zf.yaml"), &raw)?;
    let zfw_path = std::env::temp_dir().join(format!("{}-{}.zfw", wf.id, wf.version));
    pack_workflow_dir(&stage, &zfw_path)?;
    market.publish_archive(&zfw_path)?;
    let _ = fs::remove_dir_all(&stage);
    let _ = fs::remove_file(&zfw_path);
    Ok(())
}

pub fn seed_builtin_shared_assets(builtins_root: &Path, store: &Store) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    if store.get_shared_mcp("zeroflow-core")?.is_none() {
        store.upsert_shared_mcp(&SharedMcpRecord {
            id: "zeroflow-core".into(),
            name: "ZeroFlow Core MCP".into(),
            description: "ZeroFlow 内置核心协议 MCP（交付件登记/召回、审批提问与工作流状态）".into(),
            transport: "stdio".into(),
            command: Some("zf".into()),
            args: vec!["mcp".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            source: "builtin".into(),
            enabled: true,
            tags: vec!["builtin".into(), "protocol".into()],
            created_at: now.clone(),
            updated_at: now.clone(),
        })?;
    }

    let skills_dir = builtins_root.join("builtins").join("skills");
    if skills_dir.is_dir() {
        for entry in fs::read_dir(&skills_dir)? {
            let entry = entry?;
            if !entry.path().is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let skill_md = entry.path().join("SKILL.md");
            if !skill_md.is_file() || store.get_shared_skill(&id)?.is_some() {
                continue;
            }
            let content = fs::read_to_string(&skill_md)?;
            let (name, description) = parse_skill_title_and_desc(&id, &content);
            store.upsert_shared_skill(&SharedSkillRecord {
                id: id.clone(),
                name,
                description,
                source: "builtin".into(),
                source_path: Some(skill_md.display().to_string()),
                content_md: content,
                tags: vec!["builtin".into(), "protocol".into()],
                enabled: true,
                created_at: now.clone(),
                updated_at: now.clone(),
            })?;
        }
    }
    Ok(())
}

pub fn parse_skill_title_and_desc(id: &str, content: &str) -> (String, String) {
    let mut name = id.to_string();
    let mut desc = String::new();
    let trimmed = content.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---\n").or_else(|| trimmed.strip_prefix("---\r\n")) {
        if let Some((fm, body)) = rest.split_once("\n---").or_else(|| rest.split_once("\r\n---")) {
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"').trim_matches('\'');
                    if key == "name" && !val.is_empty() {
                        name = val.to_string();
                    } else if key == "description" && !val.is_empty() {
                        desc = val.to_string();
                    }
                }
            }
            if desc.is_empty() {
                desc = body
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("---"))
                    .unwrap_or("")
                    .to_string();
            }
            return (name, desc);
        }
    }
    for line in content.lines() {
        let l = line.trim();
        if let Some(h) = l.strip_prefix("# ") {
            name = h.trim().to_string();
        } else if desc.is_empty() && !l.is_empty() && !l.starts_with('#') {
            desc = l.to_string();
        }
    }
    (name, desc)
}

pub fn seed_builtin_agents(builtins_root: &Path, store: &Store) -> Result<()> {
    let agents_dir = builtins_root.join("builtins").join("agents");
    if !agents_dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&agents_dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let raw = fs::read_to_string(entry.path())?;
        let Ok(def) = parse_agent_markdown(&raw) else {
            continue;
        };
        if store.get_agent(&def.manifest.id)?.is_some() {
            continue;
        }
        store.upsert_agent(&agent_profile_from_builtin_def(&def))?;
    }
    Ok(())
}

pub fn reset_builtin_agent_from_md(
    builtins_root: &Path,
    store: &Store,
    agent_id: &str,
) -> Result<AgentProfileRecord> {
    let norm = zf_contracts::agent::normalize_agent_id(agent_id);
    let path = builtins_root
        .join("builtins")
        .join("agents")
        .join(format!("{norm}.md"));
    let raw = fs::read_to_string(&path)?;
    let def = parse_agent_markdown(&raw)?;
    let rec = agent_profile_from_builtin_def(&def);
    store.upsert_agent(&rec)?;
    Ok(rec)
}

fn agent_profile_from_builtin_def(def: &zf_contracts::agent::AgentDefinition) -> AgentProfileRecord {
    let now = Utc::now().to_rfc3339();
    let role_kind = match def.manifest.role_kind {
        zf_contracts::model::RunRole::Orchestrator => "orchestrator",
        _ => "executor",
    }
    .to_string();

    let mut mcps = vec!["zeroflow-core".to_string()];
    for m in &def.manifest.mcp {
        if !mcps.contains(m) {
            mcps.push(m.clone());
        }
    }

    let mut hooks = default_mandatory_agent_hooks();
    for hid in &def.manifest.hooks {
        if !hooks.iter().any(|h| h.id == *hid) {
            hooks.push(AgentHookConfig {
                id: hid.clone(),
                kind: AgentHookKind::Builtin,
                event: "PreToolUse".into(),
                matcher: "*".into(),
                command: String::new(),
                timeout_ms: None,
                enabled: true,
            });
        }
    }
    for ch in &def.manifest.custom_hooks {
        hooks.push(ch.clone());
    }

    let mut cli_tools = vec!["zf".to_string()];
    for c in &def.manifest.cli {
        if !cli_tools.contains(c) {
            cli_tools.push(c.clone());
        }
    }

    let desc = def
        .manifest
        .description
        .clone()
        .unwrap_or_else(|| {
            def.system_prompt
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string()
        });

    AgentProfileRecord {
        id: def.manifest.id.clone(),
        name: def.manifest.name.clone(),
        description: desc,
        role_kind,
        source: "builtin".into(),
        runtime_id: def.manifest.default_runtime.clone(),
        // 内置 Agent 默认继承目标运行时真实选择的模型，避免硬编码假模型
        model_id: None,
        reasoning_effort: def.manifest.default_reasoning_effort.clone(),
        skills: def.manifest.skills.clone(),
        mcps,
        hooks,
        cli_tools,
        tools_policy: def.manifest.tools_policy.clone(),
        env: def.manifest.env.clone(),
        system_prompt: def.system_prompt.clone(),
        created_at: now.clone(),
        updated_at: now,
    }
}

pub fn seed_default_runtime_configs(store: &Store) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let defaults = [
        ("claude-code", "Claude Code CLI", "claude-code", None),
        ("codex", "OpenAI Codex CLI", "codex", None),
        ("opencode", "OpenCode CLI", "opencode", None),
        ("cursor", "Cursor Agent CLI", "cursor", None),
        (
            "zero",
            "ZeroAgent Builtin Runtime",
            "zero",
            Some("zero/deterministic-v1"),
        ),
    ];
    for (id, display, adapter, def_model) in defaults {
        if store.get_runtime_config(id)?.is_none() {
            store.upsert_runtime_config(&RuntimeConfigRecord {
                runtime_id: id.into(),
                display_name: display.into(),
                adapter_id: adapter.into(),
                enabled: true,
                binary_path: None,
                default_model: def_model.map(ToString::to_string),
                default_reasoning_effort: None,
                env: BTreeMap::new(),
                extra_args: Vec::new(),
                last_scanned_at: None,
                cached_scan_json: None,
                updated_at: now.clone(),
            })?;
        }
    }
    Ok(())
}
