//! ZeroFlow 无头工作台状态管理器：持有 SQLite WAL Store、ZeroPluginFW 宿主、
//! 本地工作流市场、引擎/编排缓存与广播事件总线（纯 Rust，不依赖 Tauri）。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, Mutex};
use zf_contracts::agent::{parse_agent_markdown, AgentHookConfig, AgentHookKind};
use zf_engine::WorkflowEngine;
use zf_host::{
    default_socket_endpoint, start_ipc_server, IpcServerHandle, RunTokenSigner, ZeroFlowZpfHost,
};
use zf_market::{pack_workflow_dir, LocalMarketCatalog};
use zf_orchestrator::{
    default_mandatory_agent_hooks, AgentDeltaCallback, OrchestratorIpcHandler, OrchestratorService,
};
use zf_store::{
    AgentProfileRecord, AssetPluginRecord, RuntimeConfigRecord, SharedMcpRecord, SharedSkillRecord,
    Store, WorkspaceRecord,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbenchEvent {
    pub event: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotifyEventDto {
    pub kind: String,
    pub flow_id: String,
    pub workspace_name: String,
    pub title: String,
    pub summary: String,
    pub action_id: Option<String>,
}

pub struct WorkbenchBackend {
    pub data_dir: PathBuf,
    pub builtins_root: PathBuf,
    pub store: Store,
    pub zpf_host: Arc<ZeroFlowZpfHost>,
    pub signer: RunTokenSigner,
    pub market: LocalMarketCatalog,
    engines: Mutex<HashMap<String, CachedWorkspace>>,
    pub(crate) runtime_commands_cache: Mutex<HashMap<(String, String), CachedRuntimeCommands>>,
    pub(crate) terminals: Mutex<HashMap<String, Arc<Mutex<crate::terminal::TerminalSession>>>>,
    pub(crate) studio_copilot_sessions:
        Mutex<HashMap<String, crate::copilot::StudioCopilotSessionState>>,
    pub(crate) event_tx: broadcast::Sender<WorkbenchEvent>,
    notify_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

pub(crate) struct CachedRuntimeCommands {
    pub(crate) fetched_at: Instant,
    pub(crate) commands: Vec<crate::service::SlashCommandDescriptorDto>,
    pub(crate) supports_compact: bool,
    pub(crate) scanned_at: String,
}

struct CachedWorkspace {
    engine: WorkflowEngine,
    orchestrator: OrchestratorService,
    endpoint: String,
    _ipc_guard: Arc<Mutex<IpcServerHandle>>,
}

impl WorkbenchBackend {
    pub async fn boot(data_dir: PathBuf, builtins_root: PathBuf) -> Result<Self> {
        Self::boot_with_extra_plugins(data_dir, builtins_root, &[]).await
    }

    pub async fn boot_with_extra_plugins(
        data_dir: PathBuf,
        builtins_root: PathBuf,
        extra_plugins: &[(&str, &'static zf_host::StaticPlugin)],
    ) -> Result<Self> {
        fs::create_dir_all(&data_dir)?;
        let skills_dir = data_dir.join("skills");
        let agents_dir = data_dir.join("agents");
        let mcp_dir = data_dir.join("mcp");
        let hooks_dir = data_dir.join("hooks");
        let market_dir = data_dir.join("market");
        let workflows_dir = data_dir.join("workflows");
        let zpf_rt = data_dir.join("zpf_runtime");
        for dir in [
            &skills_dir,
            &agents_dir,
            &mcp_dir,
            &hooks_dir,
            &market_dir,
            &workflows_dir,
            &zpf_rt,
        ] {
            fs::create_dir_all(dir)?;
        }

        let store = Store::open(&data_dir.join("desktop.db"))?;
        let _ = store.reconcile_orphaned_running_state();
        let market = LocalMarketCatalog::open(&market_dir)?;

        // 自动将 official-plugins/ 中的官方自包含资产插件打包发布至本地市场、持久化安装到 workflows/ 并投影命名空间资产
        seed_builtin_market(&builtins_root, &workflows_dir, &market, &store)?;
        // 幂等灌入并双向同步 ~/.zeroflow/{skills,agents,mcp,hooks} 及 ~/.agents/skills
        seed_builtin_shared_assets(&builtins_root, &data_dir, &store)?;
        seed_builtin_agents(&builtins_root, &data_dir, &store)?;
        seed_default_runtime_configs(&store)?;
        // 将所有已安装资产插件（官方 + 外部导入）的命名空间 Agent/Skill/MCP 同步至 Store 投影
        sync_all_asset_plugins_into_store(&store)?;

        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_extra_plugins(
                &zpf_rt,
                &builtins_root,
                &market_dir,
                extra_plugins,
            )
            .await?,
        );
        let signer = RunTokenSigner::random();
        let (event_tx, _) = broadcast::channel::<WorkbenchEvent>(4096);

        let notify_tx = event_tx.clone();
        let notify_store = store.clone();
        let mut rx_notify = zf_notifier_desktop::subscribe_notifications();
        let notify_task = tokio::spawn(async move {
            while let Ok(msg) = rx_notify.recv().await {
                let kind_str = format!("{:?}", msg.kind);
                let dto = NotifyEventDto {
                    kind: kind_str.clone(),
                    flow_id: msg.flow_id.clone(),
                    workspace_name: msg.workspace_name.clone(),
                    title: msg.title.clone(),
                    summary: msg.summary.clone(),
                    action_id: msg.action_id.clone(),
                };
                if let Ok(payload) = serde_json::to_value(dto) {
                    let _ = notify_tx.send(WorkbenchEvent {
                        event: "zeroflow://notification".into(),
                        payload,
                    });
                }
                // v4.0 M3: 异步转发匹配事件至已启用的外部通知通道（Webhook / 飞书 / 钉钉 / Slack / 企微）
                if let Ok(channels) = notify_store.list_notification_channels() {
                    let alert = crate::notifier::ExternalAlertPayload {
                        event_type: kind_str,
                        flow_id: msg.flow_id,
                        workspace_name: msg.workspace_name,
                        title: msg.title,
                        summary: msg.summary,
                    };
                    for ch in channels {
                        if crate::notifier::channel_matches_event(&ch, &alert.event_type) {
                            let alert_clone = alert.clone();
                            tokio::spawn(async move {
                                let _ = crate::notifier::send_channel_alert(&ch, &alert_clone).await;
                            });
                        }
                    }
                }
            }
        });

        Ok(Self {
            data_dir,
            builtins_root,
            store,
            zpf_host,
            signer,
            market,
            engines: Mutex::new(HashMap::new()),
            runtime_commands_cache: Mutex::new(HashMap::new()),
            terminals: Mutex::new(HashMap::new()),
            studio_copilot_sessions: Mutex::new(HashMap::new()),
            event_tx,
            notify_task: Mutex::new(Some(notify_task)),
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

    pub fn workflows_dir(&self) -> PathBuf {
        self.data_dir.join("workflows")
    }

    pub fn agents_home_skills_dir(&self) -> Option<PathBuf> {
        agents_home_skills_dir()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<WorkbenchEvent> {
        self.event_tx.subscribe()
    }

    pub fn emit_event<S: Serialize>(&self, event: &str, payload: S) {
        if let Ok(val) = serde_json::to_value(payload) {
            let _ = self.event_tx.send(WorkbenchEvent {
                event: event.to_string(),
                payload: val,
            });
        }
    }

    pub fn make_delta_callback(&self) -> AgentDeltaCallback {
        let tx = self.event_tx.clone();
        Arc::new(move |delta| {
            if let Ok(val) = serde_json::to_value(delta) {
                let _ = tx.send(WorkbenchEvent {
                    event: "zeroflow://agent-delta".into(),
                    payload: val,
                });
            }
        })
    }

    pub fn register_workspace(&self, name: &str, root_path: &str) -> Result<WorkspaceRecord> {
        let expanded = expand_tilde(root_path.trim());
        let canonical = expanded
            .canonicalize()
            .unwrap_or_else(|_| expanded.clone());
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
            mcps: vec![zf_contracts::CORE_UI_MCP_ID.into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: BTreeMap::new(),
            created_at: Utc::now().to_rfc3339(),
        };
        self.store.upsert_workspace(&ws)?;
        // 初始化工作空间下的 .zeroflow/workspace.toml 及宿主真相金库目录
        let truth_root = self.data_dir.join("vaults").join(&ws.id);
        let _ = WorkflowEngine::new_with_truth_root(
            &ws.id,
            &ws.name,
            &ws.root_path,
            &self.builtins_root,
            Some(truth_root),
            self.store.clone(),
        )?;
        Ok(ws)
    }

    pub(crate) async fn active_state_if_loaded(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> (bool, Vec<String>) {
        let guard = self.engines.lock().await;
        if let Some(cached) = guard.get(workspace_id) {
            (
                cached.orchestrator.is_orchestrator_running(flow_id),
                cached.orchestrator.active_node_keys(flow_id),
            )
        } else {
            (false, Vec::new())
        }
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

        let truth_root = self.data_dir.join("vaults").join(&ws.id);
        let engine = WorkflowEngine::new_with_truth_root(
            &ws.id,
            &ws.name,
            &ws.root_path,
            &self.builtins_root,
            Some(truth_root),
            self.store.clone(),
        )?;
        let endpoint = default_socket_endpoint(&ws.id);
        let flow_tx = self.event_tx.clone();
        let orchestrator = OrchestratorService::new(
            engine.clone(),
            Arc::clone(&self.zpf_host),
            self.signer.clone(),
            &endpoint,
            &ws.id,
        )
        .with_flow_updated_callback(Arc::new(move |fid| {
            let _ = flow_tx.send(WorkbenchEvent {
                event: "zeroflow://flow-updated".into(),
                payload: serde_json::Value::String(fid),
            });
        }));
        let delta_tx = self.event_tx.clone();
        let flow_upd_tx = self.event_tx.clone();
        let apr_upd_tx = self.event_tx.clone();
        let ipc_handler = OrchestratorIpcHandler::new(orchestrator.clone())
            .with_delta_callback(Arc::new(move |delta| {
                if let Ok(val) = serde_json::to_value(delta) {
                    let _ = delta_tx.send(WorkbenchEvent {
                        event: "zeroflow://agent-delta".into(),
                        payload: val,
                    });
                }
            }))
            .with_flow_updated_callback(Arc::new(move |fid| {
                let _ = flow_upd_tx.send(WorkbenchEvent {
                    event: "zeroflow://flow-updated".into(),
                    payload: serde_json::Value::String(fid),
                });
            }))
            .with_approval_updated_callback(Arc::new(move |fid| {
                let _ = apr_upd_tx.send(WorkbenchEvent {
                    event: "zeroflow://approval-updated".into(),
                    payload: serde_json::Value::String(fid),
                });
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
        if let Some(handle) = self.notify_task.lock().await.take() {
            handle.abort();
        }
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

    pub async fn shutdown_shared(&self) {
        if let Some(handle) = self.notify_task.lock().await.take() {
            handle.abort();
        }
        let mut guard = self.engines.lock().await;
        for (_, item) in guard.drain() {
            item._ipc_guard.lock().await.shutdown();
            let _ = item.endpoint;
        }
    }
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        if let Some(h) = user_home_dir() {
            return h;
        }
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        if let Some(h) = user_home_dir() {
            return h.join(rest);
        }
    }
    PathBuf::from(raw)
}

fn seed_builtin_market(
    builtins_root: &Path,
    workflows_dir: &Path,
    market: &LocalMarketCatalog,
    store: &Store,
) -> Result<()> {
    let plugins_dir = builtins_root.join("official-plugins");
    if !plugins_dir.is_dir() {
        return Ok(());
    }
    let mut pkg_dirs: Vec<PathBuf> = fs::read_dir(&plugins_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir() && p.join("zfw.toml").is_file())
        .collect();
    pkg_dirs.sort();

    let now = Utc::now().to_rfc3339();
    for pkg_dir in pkg_dirs {
        let man_raw = fs::read_to_string(pkg_dir.join("zfw.toml"))?;
        let man: zf_market::WorkflowPackageManifest = toml::from_str(&man_raw)?;
        let zfw_path = std::env::temp_dir().join(format!(
            "zf-seed-{}-{}-{}-{}.zfw",
            man.id,
            man.version,
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        pack_workflow_dir(&pkg_dir, &zfw_path)?;
        let fresh_blake3 = blake3::hash(&fs::read(&zfw_path)?).to_hex().to_string();

        let existing = market.search(&man.id)?;
        let same_ver_entry = existing
            .into_iter()
            .find(|e| e.id == man.id && e.version == man.version);
        let needs_republish = same_ver_entry
            .as_ref()
            .is_none_or(|e| e.blake3 != fresh_blake3);

        let entry = if needs_republish {
            // 内容指纹变更或版本升级时重发并覆盖旧版安装目录，确保官方插件资产实时同步至最新内嵌版本
            let published = market.publish_archive(&zfw_path)?;
            let ver_install_dir = workflows_dir.join(&man.id).join(&man.version);
            if ver_install_dir.exists() {
                let _ = fs::remove_dir_all(&ver_install_dir);
            }
            published
        } else {
            same_ver_entry.expect("已确认存在同版本且指纹一致的官方包")
        };
        let _ = fs::remove_file(&zfw_path);

        // 清理该官方插件旧版本市场条目与安装目录（例如升级至 v5.0.0 时自动移除残留 v3.0.0）
        let _ = market.prune_other_versions(&man.id, &man.version);
        let id_dir = workflows_dir.join(&man.id);
        if id_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&id_dir) {
                for ent in entries.flatten() {
                    let fname = ent.file_name();
                    if fname.to_string_lossy() != man.version && ent.path().is_dir() {
                        let _ = fs::remove_dir_all(ent.path());
                    }
                }
            }
        }

        // 确保官方插件持久化安装在 `$ZF_HOME/workflows/<id>/<version>/`，保留配套全部资产
        let (installed_man, install_dir) =
            market.ensure_installed_persistent(&man.id, Some(&man.version), workflows_dir)?;
        let prev = store.get_asset_plugin(&installed_man.id)?;
        let (enabled, installed_at) = match prev {
            Some(p) => (p.enabled, p.installed_at),
            None => (true, now.clone()),
        };
        let manifest_json = serde_json::to_string(&installed_man).unwrap_or_else(|_| "{}".into());
        let blake3 = entry.blake3;
        let archive_path = Some(entry.archive_rel_path);
        let signed = entry.signed;
        store.upsert_asset_plugin(&AssetPluginRecord {
            plugin_id: installed_man.id,
            name: installed_man.name,
            version: installed_man.version,
            publisher: installed_man.publisher,
            description: installed_man.description,
            tags: installed_man.tags,
            origin: "official".into(),
            enabled,
            install_dir: install_dir.display().to_string(),
            archive_path,
            blake3,
            signed,
            manifest_json,
            installed_at,
            updated_at: now.clone(),
        })?;
    }
    Ok(())
}

/// 将所有已登记的资产插件同步投影到 SQLite（带 `<plugin_id>:` 命名空间隔离，标记为只读）。
pub fn sync_all_asset_plugins_into_store(store: &Store) -> Result<()> {
    let plugins = store.list_asset_plugins()?;
    for plugin in plugins {
        let _ = sync_asset_plugin_into_store(store, &plugin);
    }
    Ok(())
}

/// 将单个资产插件的 Agent / Skill / MCP 投影到 SQLite（绝不向 `~/.zeroflow/agents/` 写带冒号的文件）。
pub fn sync_asset_plugin_into_store(store: &Store, plugin: &AssetPluginRecord) -> Result<()> {
    // 先清理该插件的旧投影记录（保证停用/升级/删减资产时零残留）
    let _ = store.delete_agents_by_plugin(&plugin.plugin_id);
    let _ = store.delete_shared_skills_by_plugin(&plugin.plugin_id);
    let _ = store.delete_shared_mcps_by_plugin(&plugin.plugin_id);

    if !plugin.enabled {
        return Ok(());
    }

    let pkg_dir = Path::new(&plugin.install_dir);
    if !pkg_dir.is_dir() {
        return Ok(());
    }

    let loaded = zf_market::inspect_asset_plugin_dir(pkg_dir)?;
    let now = Utc::now().to_rfc3339();
    let pid = &plugin.plugin_id;

    // 1. 同步插件 Skills（命名空间 `<plugin_id>:<skill_id>`）
    for sk in &loaded.skills {
        let qid = zf_contracts::qualify_id(pid, &sk.local_id);
        let (name, description) = parse_skill_title_and_desc(&sk.local_id, &sk.content_md);
        let mut tags = vec!["plugin".into(), pid.clone()];
        if plugin.origin == "official" {
            tags.push("official".into());
        }
        store.upsert_shared_skill(&SharedSkillRecord {
            id: qid,
            name,
            description,
            source: "plugin".into(),
            plugin_id: Some(pid.clone()),
            source_path: Some(sk.skill_md_path.display().to_string()),
            content_md: sk.content_md.clone(),
            tags,
            enabled: true,
            created_at: plugin.installed_at.clone(),
            updated_at: now.clone(),
        })?;
    }

    // 2. 同步插件 MCP Servers（命名空间 `<plugin_id>:<mcp_id>`）
    for mcp in &loaded.mcps {
        let qid = zf_contracts::qualify_id(pid, &mcp.local_id);
        let mut tags = mcp.tags.clone();
        if !tags.iter().any(|t| t == "plugin") {
            tags.push("plugin".into());
        }
        if !tags.iter().any(|t| t == pid) {
            tags.push(pid.clone());
        }
        store.upsert_shared_mcp(&SharedMcpRecord {
            id: qid,
            name: mcp.name.clone(),
            description: mcp.description.clone(),
            transport: mcp.transport.clone(),
            command: mcp.command.clone(),
            args: mcp.args.clone(),
            url: mcp.url.clone(),
            headers: mcp.headers.clone(),
            env: mcp.env.clone(),
            source: "plugin".into(),
            plugin_id: Some(pid.clone()),
            enabled: mcp.enabled,
            tags,
            created_at: plugin.installed_at.clone(),
            updated_at: now.clone(),
        })?;
    }

    // 3. 同步插件 Agents（命名空间 `<plugin_id>:<agent_id>`，强制 `source = "plugin"` 且 `readonly = true`）
    for ag in &loaded.agents {
        let qid = zf_contracts::qualify_id(pid, &ag.local_id);
        let def = &ag.definition;
        let role_kind = match def.manifest.role_kind {
            zf_contracts::model::RunRole::Orchestrator => "orchestrator",
            _ => "executor",
        }
        .to_string();

        let skills: Vec<String> = def
            .manifest
            .skills
            .iter()
            .map(|s| {
                if zf_contracts::is_core_skill_id(s) {
                    s.clone()
                } else {
                    zf_contracts::qualify_id(pid, s)
                }
            })
            .collect();

        let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
        for m in &def.manifest.mcp {
            if m == "zeroflow-core" {
                continue;
            }
            let qm = if zf_contracts::is_core_mcp_id(m) {
                m.clone()
            } else {
                zf_contracts::qualify_id(pid, m)
            };
            if !mcps.contains(&qm) {
                mcps.push(qm);
            }
        }
        // 将插件中启用的自包含 MCP 也体现在 Agent 元信息中，方便前端直观展示
        for m in &loaded.mcps {
            if m.enabled {
                let qm = zf_contracts::qualify_id(pid, &m.local_id);
                if !mcps.contains(&qm) {
                    mcps.push(qm);
                }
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
            if !hooks.iter().any(|h| h.id == ch.id) {
                hooks.push(ch.clone());
            }
        }
        for ph in &loaded.hooks.plugin_hooks {
            if !hooks.iter().any(|h| h.id == ph.id) {
                hooks.push(ph.clone());
            }
        }
        for (hk, list) in &loaded.hooks.agent_hooks {
            let (_, bare) = zf_contracts::split_namespaced_id(hk);
            if hk == &ag.local_id || bare == ag.local_id {
                for ch in list {
                    if !hooks.iter().any(|h| h.id == ch.id) {
                        hooks.push(ch.clone());
                    }
                }
            }
        }

        let mut cli_tools = vec!["zf".to_string()];
        for c in &def.manifest.cli {
            if !cli_tools.contains(c) {
                cli_tools.push(c.clone());
            }
        }

        let desc = def.manifest.description.clone().unwrap_or_else(|| {
            def.system_prompt
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string()
        });

        store.upsert_agent(&AgentProfileRecord {
            id: qid,
            name: def.manifest.name.clone(),
            description: desc,
            role_kind,
            source: "plugin".into(),
            plugin_id: Some(pid.clone()),
            readonly: true,
            runtime_id: def.manifest.default_runtime.clone(),
            model_id: def.manifest.default_model.clone(),
            reasoning_effort: def.manifest.default_reasoning_effort.clone(),
            skills,
            mcps,
            hooks,
            cli_tools,
            tools_policy: def.manifest.tools_policy.clone(),
            env: def.manifest.env.clone(),
            system_prompt: def.system_prompt.clone(),
            created_at: plugin.installed_at.clone(),
            updated_at: now.clone(),
        })?;
    }

    Ok(())
}

pub fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
}

pub fn agents_home_skills_dir() -> Option<PathBuf> {
    if let Some(override_dir) =
        std::env::var_os("ZEROFLOW_AGENTS_SKILLS_DIR").filter(|v| !v.is_empty())
    {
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
    // 清理旧版内置 `zeroflow-core` MCP 条目，迁移为极简 3 工具 `zeroflow-ui`
    if let Ok(Some(old)) = store.get_shared_mcp("zeroflow-core") {
        if old.source == "builtin" {
            let _ = store.delete_shared_mcp("zeroflow-core");
        }
    }
    if store.get_shared_mcp(zf_contracts::CORE_UI_MCP_ID)?.is_none() {
        store.upsert_shared_mcp(&SharedMcpRecord {
            id: zf_contracts::CORE_UI_MCP_ID.into(),
            name: "ZeroFlow UI MCP".into(),
            description: "ZeroFlow 极简 UI 人机交互 MCP（仅 zf_ask / zf_review_request / zf_permission_request；编排与交付已全面切换至 zf CLI）".into(),
            transport: "stdio".into(),
            command: Some("zf".into()),
            args: vec!["ui-mcp".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            source: "builtin".into(),
            plugin_id: None,
            enabled: true,
            tags: vec!["builtin".into(), "ui".into()],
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
                plugin_id: None,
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
                plugin_id: None,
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
                    plugin_id: None,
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

    // 3. 清理已从磁盘删除的非内置/非插件 Skill 记录
    if let Ok(all) = store.list_shared_skills() {
        for rec in all {
            if rec.source == "builtin" || rec.source == "plugin" {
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
        if zf_contracts::is_core_mcp_id(id) || store.get_shared_mcp(id)?.is_some() {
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
            .unwrap_or_else(|| {
                if url.is_some() {
                    "http".into()
                } else {
                    "stdio".into()
                }
            });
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
            plugin_id: None,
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
        // 插件自带 MCP 的真相源位于插件目录，绝不污染用户全局 ~/.zeroflow/mcp/servers.json
        if m.source == "plugin" || m.plugin_id.is_some() {
            continue;
        }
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
    let yaml_fm = zf_contracts::yaml::to_yaml_string(&fm)
        .map_err(|e| anyhow::anyhow!("序列化 Agent YAML Frontmatter 失败: {e}"))?;
    let md = format!(
        "---\n{}\n---\n{}\n",
        yaml_fm.trim(),
        rec.system_prompt.trim_end()
    );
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
        // 插件自带 Agent Hooks 的真相源位于插件目录，不写入全局 hooks.json
        if ag.source == "plugin" || ag.plugin_id.is_some() {
            continue;
        }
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
    if let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some((fm, body)) = rest
            .split_once("\n---")
            .or_else(|| rest.split_once("\r\n---"))
        {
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

fn agent_profile_from_builtin_def(
    def: &zf_contracts::agent::AgentDefinition,
) -> AgentProfileRecord {
    let now = Utc::now().to_rfc3339();
    let role_kind = match def.manifest.role_kind {
        zf_contracts::model::RunRole::Orchestrator => "orchestrator",
        _ => "executor",
    }
    .to_string();

    let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
    for m in &def.manifest.mcp {
        if m != "zeroflow-core" && !mcps.contains(m) {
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

    let desc = def.manifest.description.clone().unwrap_or_else(|| {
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
        plugin_id: None,
        readonly: false,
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
    const KNOWN_ADAPTERS: &[&str] = &["claude-code", "codex", "opencode", "cursor"];
    if let Ok(existing) = store.list_runtime_configs() {
        for cfg in existing {
            if !KNOWN_ADAPTERS.contains(&cfg.adapter_id.as_str()) {
                let _ = store.delete_runtime_config(&cfg.runtime_id);
            }
        }
    }

    // 清理旧库中遗留的已下线运行时标识（如 `zero`），避免工作空间/Agent 继承到无适配器的运行时
    if let Ok(workspaces) = store.list_workspaces() {
        for mut ws in workspaces {
            if !KNOWN_ADAPTERS.contains(&ws.default_runtime.as_str()) {
                ws.default_runtime = "claude-code".into();
                ws.default_model = None;
                ws.default_reasoning_effort = None;
                let _ = store.upsert_workspace(&ws);
            }
        }
    }
    if let Ok(agents) = store.list_agents() {
        for mut ag in agents {
            if ag
                .runtime_id
                .as_deref()
                .is_some_and(|rt| !rt.trim().is_empty() && !KNOWN_ADAPTERS.contains(&rt.trim()))
            {
                ag.runtime_id = None;
                ag.model_id = None;
                ag.reasoning_effort = None;
                let _ = store.upsert_agent(&ag);
            }
        }
    }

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
