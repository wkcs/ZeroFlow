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
use zf_engine::WorkflowEngine;
use zf_host::{
    default_socket_endpoint, start_ipc_server, IpcServerHandle, RunTokenSigner, ZeroFlowZpfHost,
    ZF_PUBLISHER,
};
use zf_market::{pack_workflow_dir, LocalMarketCatalog};
use zf_orchestrator::{
    default_mandatory_agent_hooks, OrchestratorIpcHandler, OrchestratorService,
};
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
        let skills_dir = data_dir.join("skills");
        let agents_dir = data_dir.join("agents");
        let mcp_dir = data_dir.join("mcp");
        let hooks_dir = data_dir.join("hooks");
        let market_dir = data_dir.join("market");
        let zpf_rt = data_dir.join("zpf_runtime");
        for dir in [&skills_dir, &agents_dir, &mcp_dir, &hooks_dir, &market_dir, &zpf_rt] {
            fs::create_dir_all(dir)?;
        }

        let store = Store::open(&data_dir.join("desktop.db"))?;
        let market = LocalMarketCatalog::open(&market_dir)?;

        // 自动将仓库 builtins/workflows/ 中的示例工作流打包发布进本地市场，开箱即用
        seed_builtin_market(&builtins_root, &market)?;
        // 幂等灌入并双向同步 ~/.zeroflow/{skills,agents,mcp,hooks} 及 ~/.agents/skills
        seed_builtin_shared_assets(&builtins_root, &data_dir, &store)?;
        seed_builtin_agents(&builtins_root, &data_dir, &store)?;
        seed_default_runtime_configs(&store)?;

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

    pub fn skills_dir(&self) -> PathBuf {
        self.data_dir.join("skills")
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.data_dir.join("agents")
    }

    pub fn mcp_dir(&self) -> PathBuf {
        self.data_dir.join("mcp")
    }

    pub fn hooks_dir(&self) -> PathBuf {
        self.data_dir.join("hooks")
    }

    pub fn agents_home_skills_dir(&self) -> Option<PathBuf> {
        agents_home_skills_dir()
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
        let delta_slot = Arc::clone(&self.app_handle);
        let flow_upd_slot = Arc::clone(&self.app_handle);
        let apr_upd_slot = Arc::clone(&self.app_handle);
        let ipc_handler = OrchestratorIpcHandler::new(orchestrator.clone())
            .with_delta_callback(Arc::new(move |delta| {
                if let Some(handle) = delta_slot.read().unwrap().as_ref() {
                    let _ = handle.emit("zeroflow://agent-delta", delta);
                }
            }))
            .with_flow_updated_callback(Arc::new(move |fid| {
                if let Some(handle) = flow_upd_slot.read().unwrap().as_ref() {
                    let _ = handle.emit("zeroflow://flow-updated", fid);
                }
            }))
            .with_approval_updated_callback(Arc::new(move |fid| {
                if let Some(handle) = apr_upd_slot.read().unwrap().as_ref() {
                    let _ = handle.emit("zeroflow://approval-updated", fid);
                }
            }));
        let ipc_srv = start_ipc_server(
            endpoint.clone(),
            self.signer.clone(),
            Arc::new(ipc_handler),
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

fn seed_builtin_market(builtins_root: &Path, market: &LocalMarketCatalog) -> Result<()> {
    let wf_dir = builtins_root.join("builtins").join("workflows");
    if !wf_dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&wf_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".zf.yaml"))
        })
        .collect();
    files.sort();

    for wf_file in files {
        let raw = fs::read_to_string(&wf_file)?;
        let wf = parse_workflow_yaml(&raw)?;
        let existing = market.search(&wf.id)?;
        if existing
            .iter()
            .any(|e| e.id == wf.id && e.version == wf.version)
        {
            continue;
        }

        let extra_tags = match wf.id.as_str() {
            "feature-delivery" => "[\"builtin\", \"superpowers\", \"dynamic-dag\", \"gerrit\"]",
            "hotfix-triage" => "[\"builtin\", \"superpowers\", \"hotfix\", \"debugging\", \"gerrit\"]",
            _ => "[\"builtin\"]",
        };
        let stage = std::env::temp_dir().join(format!(
            "zf-seed-{}-{}",
            wf.id,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage)?;
        let desc = wf.description.unwrap_or_default().replace('"', "\\\"");
        fs::write(
            stage.join("zfw.toml"),
            format!(
                "schema = 1\nid = \"{}\"\nname = \"{}\"\nversion = \"{}\"\npublisher = \"{ZF_PUBLISHER}\"\ndescription = \"{}\"\ntags = {}\n",
                wf.id, wf.name, wf.version, desc, extra_tags
            ),
        )?;
        fs::write(stage.join("workflow.zf.yaml"), &raw)?;
        let zfw_path = std::env::temp_dir().join(format!("{}-{}.zfw", wf.id, wf.version));
        pack_workflow_dir(&stage, &zfw_path)?;
        market.publish_archive(&zfw_path)?;
        let _ = fs::remove_dir_all(&stage);
        let _ = fs::remove_file(&zfw_path);
    }
    Ok(())
}

pub fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

pub fn agents_home_skills_dir() -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("ZEROFLOW_AGENTS_SKILLS_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(override_dir));
    }
    user_home_dir().map(|h| h.join(".agents").join("skills"))
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str == ".git" || name_str == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&file_name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

pub fn seed_builtin_shared_assets(
    builtins_root: &Path,
    data_dir: &Path,
    store: &Store,
) -> Result<()> {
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

    let zf_skills_dir = data_dir.join("skills");
    fs::create_dir_all(&zf_skills_dir)?;
    let builtin_skills_dir = builtins_root.join("builtins").join("skills");
    if builtin_skills_dir.is_dir() {
        for entry in fs::read_dir(&builtin_skills_dir)? {
            let entry = entry?;
            if !entry.path().is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let src_skill_md = entry.path().join("SKILL.md");
            if !src_skill_md.is_file() {
                continue;
            }
            let content = fs::read_to_string(&src_skill_md)?;
            let dest_dir = zf_skills_dir.join(&id);
            let dest_skill_md = dest_dir.join("SKILL.md");
            if !dest_skill_md.is_file() {
                let _ = copy_dir_recursive(&entry.path(), &dest_dir);
            } else if let Ok(Some(existing)) = store.get_shared_skill(&id) {
                if existing.source == "builtin"
                    && existing.updated_at == existing.created_at
                    && existing.content_md != content
                {
                    let _ = copy_dir_recursive(&entry.path(), &dest_dir);
                }
            }
            let effective_path = if dest_skill_md.is_file() {
                dest_skill_md
            } else {
                src_skill_md
            };
            let effective_content = fs::read_to_string(&effective_path).unwrap_or(content);
            let (name, description) = parse_skill_title_and_desc(&id, &effective_content);
            let tags = if id.starts_with("sp-") {
                vec!["builtin".into(), "superpowers".into()]
            } else {
                vec!["builtin".into(), "protocol".into()]
            };
            let created_at = store
                .get_shared_skill(&id)?
                .map(|s| s.created_at)
                .unwrap_or_else(|| now.clone());
            store.upsert_shared_skill(&SharedSkillRecord {
                id: id.clone(),
                name,
                description,
                source: "builtin".into(),
                source_path: Some(effective_path.display().to_string()),
                content_md: effective_content,
                tags,
                enabled: true,
                created_at,
                updated_at: now.clone(),
            })?;
        }
    }

    // 同步 ~/.zeroflow/skills 与 ~/.agents/skills 目录下的所有 Skill
    sync_disk_skills_into_store(&zf_skills_dir, agents_home_skills_dir().as_deref(), store)?;

    // 从 ~/.zeroflow/mcp/servers.json 载入外部新增 MCP 并回写规范化配置
    let mcp_dir = data_dir.join("mcp");
    load_mcps_from_disk(&mcp_dir, store)?;
    sync_mcps_to_disk(&mcp_dir, store)?;

    Ok(())
}

/// 扫描并同步 `~/.zeroflow/skills` 与 `~/.agents/skills` 目录到 Store（零编辑、目录即真相）。
pub fn sync_disk_skills_into_store(
    zf_skills_dir: &Path,
    agents_skills_dir: Option<&Path>,
    store: &Store,
) -> Result<()> {
    fs::create_dir_all(zf_skills_dir)?;
    let now = Utc::now().to_rfc3339();
    let mut active_disk_ids = std::collections::HashSet::new();

    // 1. 先扫描 ~/.zeroflow/skills（优先级高于 ~/.agents/skills）
    if let Ok(entries) = fs::read_dir(zf_skills_dir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            if id.starts_with('.') {
                continue;
            }
            let skill_md = dir.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            active_disk_ids.insert(id.clone());
            let Ok(content) = fs::read_to_string(&skill_md) else {
                continue;
            };
            let existing = store.get_shared_skill(&id).ok().flatten();
            let is_builtin = existing
                .as_ref()
                .is_some_and(|e| e.source == "builtin");
            let (name, description) = parse_skill_title_and_desc(&id, &content);
            let tags = if is_builtin {
                existing
                    .as_ref()
                    .map(|e| e.tags.clone())
                    .unwrap_or_else(|| vec!["builtin".into()])
            } else {
                vec!["zeroflow".into()]
            };
            let _ = store.upsert_shared_skill(&SharedSkillRecord {
                id: id.clone(),
                name,
                description,
                source: if is_builtin {
                    "builtin".into()
                } else {
                    "zeroflow".into()
                },
                source_path: Some(skill_md.display().to_string()),
                content_md: content,
                tags,
                enabled: true,
                created_at: existing
                    .map(|e| e.created_at)
                    .unwrap_or_else(|| now.clone()),
                updated_at: now.clone(),
            });
        }
    }

    // 2. 扫描 ~/.agents/skills（直接原生支持，不重复拷贝）
    if let Some(agents_dir) = agents_skills_dir.filter(|d| d.is_dir()) {
        if let Ok(entries) = fs::read_dir(agents_dir) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().to_string();
                if id.starts_with('.') || active_disk_ids.contains(&id) {
                    continue;
                }
                let skill_md = dir.join("SKILL.md");
                if !skill_md.is_file() {
                    continue;
                }
                active_disk_ids.insert(id.clone());
                let Ok(content) = fs::read_to_string(&skill_md) else {
                    continue;
                };
                let existing = store.get_shared_skill(&id).ok().flatten();
                if existing.as_ref().is_some_and(|e| e.source == "builtin") {
                    continue;
                }
                let (name, description) = parse_skill_title_and_desc(&id, &content);
                let _ = store.upsert_shared_skill(&SharedSkillRecord {
                    id: id.clone(),
                    name,
                    description,
                    source: "agents_home".into(),
                    source_path: Some(skill_md.display().to_string()),
                    content_md: content,
                    tags: vec!["agents".into()],
                    enabled: true,
                    created_at: existing
                        .map(|e| e.created_at)
                        .unwrap_or_else(|| now.clone()),
                    updated_at: now.clone(),
                });
            }
        }
    }

    // 3. 清理已从磁盘删除的非内置 Skill 记录
    if let Ok(all) = store.list_shared_skills() {
        for rec in all {
            if rec.source == "builtin" {
                continue;
            }
            if !active_disk_ids.contains(&rec.id) {
                let _ = store.delete_shared_skill(&rec.id);
            }
        }
    }

    Ok(())
}

pub fn load_mcps_from_disk(mcp_dir: &Path, store: &Store) -> Result<()> {
    let path = mcp_dir.join("servers.json");
    if !path.is_file() {
        return Ok(());
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(());
    };
    let Some(map) = val.get("mcpServers").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let now = Utc::now().to_rfc3339();
    for (id, spec) in map {
        if id == "zeroflow-core" || store.get_shared_mcp(id)?.is_some() {
            continue;
        }
        let Some(obj) = spec.as_object() else {
            continue;
        };
        let command = obj
            .get("command")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let url = obj
            .get("url")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        if command.is_none() && url.is_none() {
            continue;
        }
        let transport = obj
            .get("type")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| if url.is_some() { "http".into() } else { "stdio".into() });
        let args = obj
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let env = obj
            .get("env")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let headers = obj
            .get("headers")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let enabled = obj.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string();
        let description = obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let _ = store.upsert_shared_mcp(&SharedMcpRecord {
            id: id.clone(),
            name,
            description,
            transport,
            command,
            args,
            url,
            headers,
            env,
            source: "custom".into(),
            enabled,
            tags: vec!["zeroflow".into()],
            created_at: now.clone(),
            updated_at: now.clone(),
        });
    }
    Ok(())
}

pub fn sync_mcps_to_disk(mcp_dir: &Path, store: &Store) -> Result<()> {
    fs::create_dir_all(mcp_dir)?;
    let list = store.list_shared_mcps()?;
    let mut servers = serde_json::Map::new();
    for m in list {
        servers.insert(
            m.id.clone(),
            serde_json::json!({
                "name": m.name,
                "description": m.description,
                "type": m.transport,
                "command": m.command,
                "args": m.args,
                "url": m.url,
                "headers": m.headers,
                "env": m.env,
                "source": m.source,
                "enabled": m.enabled,
                "tags": m.tags,
            }),
        );
    }
    let payload = serde_json::json!({ "mcpServers": servers });
    fs::write(
        mcp_dir.join("servers.json"),
        serde_json::to_string_pretty(&payload)?,
    )?;
    Ok(())
}

pub fn sync_agent_to_disk(agents_dir: &Path, rec: &AgentProfileRecord) -> Result<()> {
    fs::create_dir_all(agents_dir)?;
    #[derive(Serialize)]
    struct AgentFrontmatter<'a> {
        schema: &'static str,
        id: &'a str,
        name: &'a str,
        description: &'a str,
        role_kind: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_runtime: &'a Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_model: &'a Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_reasoning_effort: &'a Option<String>,
        skills: &'a [String],
        mcp: &'a [String],
        cli: &'a [String],
        hooks: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        custom_hooks: Vec<AgentHookConfig>,
        tools_policy: &'a zf_contracts::agent::ToolsPolicy,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        env: &'a BTreeMap<String, String>,
    }
    let mut builtin_hooks = Vec::new();
    let mut custom_hooks = Vec::new();
    for h in &rec.hooks {
        match h.kind {
            AgentHookKind::Builtin => builtin_hooks.push(h.id.clone()),
            AgentHookKind::Command => custom_hooks.push(h.clone()),
        }
    }
    let fm = AgentFrontmatter {
        schema: "zeroflow-agent/v1",
        id: &rec.id,
        name: &rec.name,
        description: &rec.description,
        role_kind: &rec.role_kind,
        default_runtime: &rec.runtime_id,
        default_model: &rec.model_id,
        default_reasoning_effort: &rec.reasoning_effort,
        skills: &rec.skills,
        mcp: &rec.mcps,
        cli: &rec.cli_tools,
        hooks: builtin_hooks,
        custom_hooks,
        tools_policy: &rec.tools_policy,
        env: &rec.env,
    };
    let yaml_fm = serde_json::to_string_pretty(&fm)?;
    let md = format!("---\n{yaml_fm}\n---\n{}\n", rec.system_prompt.trim_end());
    fs::write(agents_dir.join(format!("{}.md", rec.id)), md)?;
    Ok(())
}

pub fn remove_agent_from_disk(agents_dir: &Path, agent_id: &str) {
    let p = agents_dir.join(format!("{agent_id}.md"));
    if p.is_file() {
        let _ = fs::remove_file(p);
    }
}

pub fn sync_hooks_to_disk(hooks_dir: &Path, store: &Store) -> Result<()> {
    fs::create_dir_all(hooks_dir)?;
    let agents = store.list_agents()?;
    let mut by_agent = serde_json::Map::new();
    for ag in agents {
        let custom: Vec<_> = ag
            .hooks
            .iter()
            .filter(|h| h.kind == AgentHookKind::Command)
            .collect();
        if !custom.is_empty() {
            by_agent.insert(ag.id.clone(), serde_json::to_value(custom)?);
        }
    }
    let payload = serde_json::json!({
        "schema": "zeroflow-hooks/v1",
        "mandatory_hooks": default_mandatory_agent_hooks(),
        "agent_hooks": by_agent,
    });
    fs::write(
        hooks_dir.join("hooks.json"),
        serde_json::to_string_pretty(&payload)?,
    )?;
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

pub fn seed_builtin_agents(
    builtins_root: &Path,
    data_dir: &Path,
    store: &Store,
) -> Result<()> {
    let builtin_agents_dir = builtins_root.join("builtins").join("agents");
    let zf_agents_dir = data_dir.join("agents");
    fs::create_dir_all(&zf_agents_dir)?;

    if builtin_agents_dir.is_dir() {
        for entry in fs::read_dir(&builtin_agents_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let raw = fs::read_to_string(entry.path())?;
            let Ok(def) = parse_agent_markdown(&raw) else {
                continue;
            };
            if let Some(existing) = store.get_agent(&def.manifest.id)? {
                let target_md = zf_agents_dir.join(format!("{}.md", existing.id));
                if !target_md.is_file() {
                    let _ = sync_agent_to_disk(&zf_agents_dir, &existing);
                }
                continue;
            }
            let rec = agent_profile_from_builtin_def(&def);
            store.upsert_agent(&rec)?;
            let _ = sync_agent_to_disk(&zf_agents_dir, &rec);
        }
    }

    // 同步 ~/.zeroflow/agents 下的用户自定义 Agent 定义
    if let Ok(entries) = fs::read_dir(&zf_agents_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(def) = parse_agent_markdown(&raw) else {
                continue;
            };
            if store.get_agent(&def.manifest.id)?.is_none() {
                let mut rec = agent_profile_from_builtin_def(&def);
                rec.source = "custom".into();
                let _ = store.upsert_agent(&rec);
            }
        }
    }

    sync_hooks_to_disk(&data_dir.join("hooks"), store)?;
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
    // 移除已废弃的内置 zero (ZeroAgent) 运行时
    let _ = store.delete_runtime_config("zero");

    let now = Utc::now().to_rfc3339();
    let defaults = [
        ("claude-code", "Claude Code CLI", "claude-code", None::<&str>),
        ("codex", "OpenAI Codex CLI", "codex", None::<&str>),
        ("opencode", "OpenCode CLI", "opencode", None::<&str>),
        ("cursor", "Cursor Agent CLI", "cursor", None::<&str>),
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
