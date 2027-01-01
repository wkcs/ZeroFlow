//! ZeroFlow 无头工作台状态管理器：持有 SQLite WAL Store、ZeroPluginFW 宿主、
//! 本地工作流市场、引擎/编排缓存与广播事件总线（纯 Rust，不依赖 Tauri）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    UsageRecordedEvent,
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

static USAGE_DEBOUNCE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 轻量可克隆的用量记账与 1.5s 防抖日志同步派发器，用于在工作台回调与各子服务之间共享。
#[derive(Clone)]
pub(crate) struct UsageSyncDispatcher {
    usage: Arc<zf_usage::UsageManager>,
    debounce_tasks: Arc<std::sync::Mutex<HashMap<String, (u64, tokio::task::JoinHandle<()>)>>>,
    event_tx: broadcast::Sender<WorkbenchEvent>,
}

impl UsageSyncDispatcher {
    fn new(usage: Arc<zf_usage::UsageManager>, event_tx: broadcast::Sender<WorkbenchEvent>) -> Self {
        Self {
            usage,
            debounce_tasks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            event_tx,
        }
    }

    /// 同步写入 ZeroFlow 自身用量，广播更新事件，并按运行时发起 1.5s 防抖增量扫描。
    pub(crate) fn record_and_sync(&self, input: zf_usage::ZeroFlowUsageInput) {
        let runtime_id = zf_usage::normalize_runtime_id(&input.runtime_id);
        if self.usage.record_zeroflow_usage(input).is_ok() {
            let _ = self.event_tx.send(WorkbenchEvent {
                event: "zeroflow://usage-updated".into(),
                payload: serde_json::json!({}),
            });
        }
        if !runtime_id.is_empty() {
            self.schedule_debounced_scan(runtime_id);
        }
    }

    /// 为指定运行时安排 1.5 秒防抖增量日志扫描；同一运行时短时间内重复触发仅保留最后一次。
    pub(crate) fn schedule_debounced_scan(&self, runtime_id: String) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let seq = USAGE_DEBOUNCE_SEQ.fetch_add(1, Ordering::Relaxed);
        let usage = Arc::clone(&self.usage);
        let event_tx = self.event_tx.clone();
        let tasks = Arc::clone(&self.debounce_tasks);
        let rt_for_scan = runtime_id.clone();
        let rt_key = runtime_id.clone();
        let new_task = handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            if let Ok((_, committed)) = usage.scan_now_async(Some(rt_for_scan), false).await {
                if committed > 0 {
                    let _ = event_tx.send(WorkbenchEvent {
                        event: "zeroflow://usage-updated".into(),
                        payload: serde_json::json!({}),
                    });
                }
            }
            if let Ok(mut map) = tasks.lock() {
                if map.get(&rt_key).is_some_and(|(cur_seq, _)| *cur_seq == seq) {
                    map.remove(&rt_key);
                }
            }
        });
        if let Ok(mut map) = self.debounce_tasks.lock() {
            if let Some((_, prev)) = map.insert(runtime_id, (seq, new_task)) {
                prev.abort();
            }
        }
    }

    /// 关停工作台时取消全部待执行的防抖增量扫描任务。
    pub(crate) fn abort_all_debounced(&self) {
        if let Ok(mut map) = self.debounce_tasks.lock() {
            for (_, (_, handle)) in map.drain() {
                handle.abort();
            }
        }
    }
}

pub struct WorkbenchBackend {
    pub data_dir: PathBuf,
    pub builtins_root: PathBuf,
    pub store: Store,
    pub usage: Arc<zf_usage::UsageManager>,
    pub(crate) usage_sync: UsageSyncDispatcher,
    pub bots: Arc<zf_bot::BotManager>,
    pub rooms: Arc<zf_bot::RoomManager>,
    pub channels: Arc<zf_bot::ChannelGateway>,
    pub zpf_host: Arc<ZeroFlowZpfHost>,
    pub signer: RunTokenSigner,
    pub market: LocalMarketCatalog,
    engines: Mutex<HashMap<String, CachedWorkspace>>,
    pub(crate) runtime_commands_cache: Mutex<HashMap<(String, String), CachedRuntimeCommands>>,
    pub(crate) terminals: Mutex<HashMap<String, Arc<Mutex<crate::terminal::TerminalSession>>>>,
    pub worktree_setup: Arc<crate::worktree::WorktreeSetupHub>,
    pub(crate) studio_copilot_sessions:
        Mutex<HashMap<String, crate::copilot::StudioCopilotSessionState>>,
    pub(crate) studio_approval_hub: crate::copilot::StudioApprovalHub,
    pub(crate) studio_ipc_endpoint: String,
    _studio_ipc_guard: Arc<Mutex<IpcServerHandle>>,
    pub(crate) event_tx: broadcast::Sender<WorkbenchEvent>,
    /// 串行化会话标题总结的首次触发判定，避免并发首条消息重复调度
    pub(crate) title_schedule_lock: std::sync::Mutex<()>,
    notify_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    usage_scan_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    daemon_runtime: Mutex<Option<crate::daemon::DaemonRuntimeState>>,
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
        let templates_dir = data_dir.join("templates");
        let market_dir = data_dir.join("market");
        let workflows_dir = data_dir.join("workflows");
        let zpf_rt = data_dir.join("zpf_runtime");
        for dir in [
            &skills_dir,
            &agents_dir,
            &mcp_dir,
            &hooks_dir,
            &templates_dir,
            &market_dir,
            &workflows_dir,
            &zpf_rt,
        ] {
            fs::create_dir_all(dir)?;
        }

        let store = Store::open(&data_dir.join("desktop.db"))?;
        let _ = store.reconcile_orphaned_running_state();
        let usage = zf_usage::UsageManager::open(data_dir.join("usage.db"))
            .map_err(|e| anyhow::anyhow!("初始化独立用量数据库失败: {e}"))?;
        let bots = Arc::new(
            zf_bot::BotManager::new(data_dir.join("bots"), store.clone())
                .map_err(|e| anyhow::anyhow!(e))?,
        );
        let _ = bots.sync_from_disk();
        let market = LocalMarketCatalog::open(&market_dir)?;

        // 自动将 official-plugins/ 中的官方自包含资产插件打包发布至本地市场、持久化安装到 workflows/ 并投影命名空间资产
        seed_builtin_market(&builtins_root, &workflows_dir, &market, &store)?;
        // 幂等灌入并双向同步 ~/.zeroflow/{skills,agents,mcp,hooks} 及 ~/.agents/skills
        seed_builtin_shared_assets(&builtins_root, &data_dir, &store)?;
        seed_builtin_agents(&builtins_root, &data_dir, &store)?;
        // 将所有已安装资产插件（官方 + 外部导入）的命名空间 Agent/Skill/MCP 同步至 Store 投影
        sync_all_asset_plugins_into_store(&store)?;

        let plugins_dir = data_dir.join("plugins");
        fs::create_dir_all(&plugins_dir)?;

        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_options(
                &zpf_rt,
                &builtins_root,
                zf_host::HostBootOptions {
                    market_dir: Some(market_dir.clone()),
                    plugins_dir: Some(plugins_dir),
                    bundled_plugins_dir: zf_host::detect_bundled_plugins_dir(),
                    autoload_dynamic_plugins: false,
                },
                extra_plugins,
            )
            .await?,
        );
        // 必须在自动加载动态插件之前挂载 Store 与 SecretVault，使插件 init() 即可访问 zf.host.api
        let secrets_dir = data_dir.join("secrets");
        fs::create_dir_all(&secrets_dir)?;
        zpf_host.attach_host_services(
            Arc::new(store.clone()),
            zf_vault::SecretVault::new(secrets_dir),
            None,
        );
        zpf_host.autoload_enabled_dynamic_plugins().await;
        sync_loaded_runtime_configs(&store, &zpf_host)?;
        let signer = RunTokenSigner::random();
        let (event_tx, _) = broadcast::channel::<WorkbenchEvent>(4096);
        let usage_sync = UsageSyncDispatcher::new(Arc::clone(&usage), event_tx.clone());
        // 统一挂接助手（Bot）单轮推理用量上报回调，覆盖 1v1、群聊、IM 通道、Heartbeat 与定时例程
        {
            let bot_usage_sync = usage_sync.clone();
            bots.set_usage_callback(Arc::new(move |ev: zf_bot::BotUsageEvent| {
                bot_usage_sync.record_and_sync(zf_usage::ZeroFlowUsageInput {
                    key: None,
                    runtime_id: ev.runtime_id,
                    kind: zf_usage::UsageKind::Assistant,
                    session_id: ev.session_id,
                    project_path: ev.project_path,
                    model: ev.model_id.unwrap_or_default(),
                    at_ms: None,
                    input_tokens: ev.input_tokens,
                    output_tokens: ev.output_tokens,
                    reasoning_tokens: 0,
                    cache_read: ev.cache_read_tokens,
                    cache_write: 0,
                    cache_write_1h: 0,
                    turns: 1,
                    reported_cost: None,
                    usage_unknown: ev.usage_unknown,
                });
            }));
        }
        // 启动后台本机 CLI 日志增量扫描调度：冷启动延迟 5 秒后首次扫描，之后每 5 分钟增量同步
        let bg_usage = Arc::clone(&usage);
        let bg_usage_tx = event_tx.clone();
        let usage_scan_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if let Ok((_, committed)) = bg_usage.scan_now_async(None, false).await {
                if committed > 0 {
                    let _ = bg_usage_tx.send(WorkbenchEvent {
                        event: "zeroflow://usage-updated".into(),
                        payload: serde_json::json!({}),
                    });
                }
            }
            let mut interval = tokio::time::interval(Duration::from_secs(300));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                interval.tick().await;
                if let Ok((_, committed)) = bg_usage.scan_now_async(None, false).await {
                    if committed > 0 {
                        let _ = bg_usage_tx.send(WorkbenchEvent {
                            event: "zeroflow://usage-updated".into(),
                            payload: serde_json::json!({}),
                        });
                    }
                }
            }
        });
        let studio_approval_hub = crate::copilot::StudioApprovalHub::new(event_tx.clone());
        let studio_ipc_endpoint = default_socket_endpoint(&format!(
            "studio-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let studio_ipc_srv = start_ipc_server(
            studio_ipc_endpoint.clone(),
            signer.clone(),
            Arc::new(crate::copilot::StudioApprovalIpcHandler::new(
                studio_approval_hub.clone(),
            )),
        )
        .await?;

        let notify_tx = event_tx.clone();
        let notify_store = store.clone();
        let channels = Arc::new(zf_bot::ChannelGateway::new(
            store.clone(),
            Arc::clone(&bots),
            Arc::clone(&zpf_host),
        ));
        let rooms = Arc::new(zf_bot::RoomManager::new(
            store.clone(),
            Arc::clone(&bots),
            Arc::clone(&zpf_host),
        ));
        channels.set_room_manager(Arc::clone(&rooms)).await;
        let notify_channels = Arc::clone(&channels);
        let mut rx_notify = zpf_host.subscribe_notifications();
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
                // v8.0 M2: 审批/评审事件同步推送至绑定了 supervisor 模式的飞书通道
                if matches!(kind_str.as_str(), "ApprovalRequested" | "ReviewRequested") {
                    if let Some(apr_id) = msg.action_id.as_deref() {
                        if let Ok(apr) = notify_store.get_approval(apr_id) {
                            let gw = Arc::clone(&notify_channels);
                            let ws_name = msg.workspace_name.clone();
                            tokio::spawn(async move {
                                gw.dispatch_approval_cards(&apr, &ws_name).await;
                            });
                        }
                    }
                }
                // v4.0 M3 -> v8.1: 异步直发匹配事件至已启用的 IM 告警通知规则（不经过 AI，支持复用 Bot 绑定的 IM 账号）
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
                            let gw = Arc::clone(&notify_channels);
                            tokio::spawn(async move {
                                let _ = crate::notifier::send_im_channel_alert(&gw, &ch, &alert_clone).await;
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
            usage,
            usage_sync,
            bots,
            rooms,
            channels,
            zpf_host,
            signer,
            market,
            engines: Mutex::new(HashMap::new()),
            runtime_commands_cache: Mutex::new(HashMap::new()),
            terminals: Mutex::new(HashMap::new()),
            worktree_setup: Arc::new(crate::worktree::WorktreeSetupHub::new()),
            studio_copilot_sessions: Mutex::new(HashMap::new()),
            studio_approval_hub,
            studio_ipc_endpoint,
            _studio_ipc_guard: Arc::new(Mutex::new(studio_ipc_srv)),
            event_tx,
            title_schedule_lock: std::sync::Mutex::new(()),
            notify_task: Mutex::new(Some(notify_task)),
            usage_scan_task: Mutex::new(Some(usage_scan_task)),
            daemon_runtime: Mutex::new(None),
        })
    }

    /// 绑定 `zf daemon` 运行态句柄（仅由 `daemon::run_daemon` 调用）。
    pub async fn attach_daemon_runtime(&self, state: crate::daemon::DaemonRuntimeState) {
        let mut guard = self.daemon_runtime.lock().await;
        *guard = Some(state);
    }

    /// 返回当前 `zf daemon` 状态快照（若当前为进程内嵌入式运行，`running` 为 `false`）。
    pub async fn daemon_status_dto(&self) -> crate::daemon::DaemonStatusDto {
        let all_bots = self.bots.list_bots(None, false).unwrap_or_default();
        let bot_count = all_bots.len();
        let enabled_bot_count = all_bots.iter().filter(|b| b.enabled).count();
        let guard = self.daemon_runtime.lock().await;
        if let Some(st) = guard.as_ref() {
            crate::daemon::DaemonStatusDto {
                running: true,
                pid: Some(st.info.pid),
                protocol: st.info.protocol,
                version: st.info.version.clone(),
                data_dir: st.info.data_dir.clone(),
                endpoint: st.info.endpoint.clone(),
                started_at: Some(st.info.started_at.clone()),
                connected_clients: st
                    .connected_clients
                    .load(std::sync::atomic::Ordering::Relaxed),
                bot_count,
                enabled_bot_count,
                os: st.info.os.clone(),
                arch: st.info.arch.clone(),
            }
        } else {
            crate::daemon::DaemonStatusDto {
                running: false,
                pid: Some(std::process::id()),
                protocol: crate::protocol::PROTOCOL_VERSION,
                version: env!("CARGO_PKG_VERSION").to_string(),
                data_dir: self.data_dir.display().to_string(),
                endpoint: zf_host::daemon_socket_endpoint(&self.data_dir),
                started_at: None,
                connected_clients: 0,
                bot_count,
                enabled_bot_count,
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
            }
        }
    }

    /// 请求 `zf daemon` 执行优雅关停。
    pub async fn request_daemon_shutdown(&self) -> Result<(), String> {
        let guard = self.daemon_runtime.lock().await;
        let st = guard
            .as_ref()
            .ok_or_else(|| "当前工作台不是以 zf daemon 模式运行".to_string())?;
        let _ = st.shutdown_tx.send(true);
        Ok(())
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

    pub fn templates_dir(&self) -> PathBuf {
        self.data_dir.join("templates")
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

    /// 统一写入 ZeroFlow 自身用量至独立 `usage.db`，广播 `zeroflow://usage-updated` 并发起 1.5s 防抖增量扫描。
    pub fn record_zeroflow_usage_and_sync(&self, input: zf_usage::ZeroFlowUsageInput) {
        self.usage_sync.record_and_sync(input);
    }

    /// 构造供 Studio Copilot 调用的自身用量上报回调。
    pub(crate) fn make_copilot_usage_callback(&self) -> crate::copilot::CopilotUsageCallback {
        let sync = self.usage_sync.clone();
        Arc::new(move |input| {
            sync.record_and_sync(input);
        })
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
        let default_runtime = self
            .store
            .list_runtime_configs()
            .unwrap_or_default()
            .into_iter()
            .find(|c| c.enabled && self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            .map(|c| c.runtime_id)
            .or_else(|| {
                self.zpf_host
                    .list_loaded_runtime_adapters()
                    .into_iter()
                    .next()
                    .map(|(id, _)| id)
            })
            .unwrap_or_default();
        let ws = WorkspaceRecord {
            id: format!("ws-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            name: name.to_string(),
            root_path: root_str,
            default_runtime,
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: vec![zf_contracts::CORE_UI_MCP_ID.into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: BTreeMap::new(),
            worktree_config: Default::default(),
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

    /// 仅当工作空间引擎与编排服务已加载到缓存时返回克隆，不触发懒加载。
    pub async fn cached_workspace_services(
        &self,
        workspace_id: &str,
    ) -> Option<(WorkflowEngine, OrchestratorService)> {
        let guard = self.engines.lock().await;
        guard
            .get(workspace_id)
            .map(|cached| (cached.engine.clone(), cached.orchestrator.clone()))
    }

    /// 移除指定工作空间的缓存引擎与编排服务，并关闭其本地 IPC 服务。
    pub async fn evict_workspace_services(&self, workspace_id: &str) {
        let cached = {
            let mut guard = self.engines.lock().await;
            guard.remove(workspace_id)
        };
        if let Some(item) = cached {
            item._ipc_guard.lock().await.shutdown();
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
        // 注入 ZPF Checker 插件调用桥接，使 VerifierKind::PluginChecker 可直接执行外部/内置 Checker 插件
        let checker_host = Arc::clone(&self.zpf_host);
        engine.set_plugin_checker(Arc::new(move |selector, req| {
            let clients = checker_host
                .checker_clients_matching(selector)
                .map_err(|e| e.to_string())?;
            if clients.is_empty() {
                return Err(format!("未找到匹配的 Checker 插件 `{selector}`"));
            }
            let handle = tokio::runtime::Handle::try_current()
                .map_err(|_| "当前线程未处于 Tokio 运行时，无法执行异步 Checker 插件".to_string())?;
            let mut all_passed = true;
            let mut all_findings = Vec::new();
            for (plugin_name, client) in clients {
                let req_cloned = req.clone();
                let res = tokio::task::block_in_place(|| {
                    handle.block_on(client.verify(req_cloned, zpf_sdk::InvokeOpts::default()))
                })
                .map_err(|e| format!("调用 Checker 插件 `{plugin_name}` 失败: {e}"))?;
                match res {
                    zpf_codec::WitResult::Ok(cr) => {
                        if !cr.passed {
                            all_passed = false;
                        }
                        all_findings.extend(cr.findings);
                    }
                    zpf_codec::WitResult::Err(err) => {
                        return Err(format!("Checker 插件 `{plugin_name}` 返回错误: {err}"));
                    }
                }
            }
            Ok(zf_contracts::zeroflow_checker::checker::CheckResult {
                passed: all_passed,
                findings: all_findings,
            })
        }));
        // 自愈旧版本留下的“已通过 zf node finish 写完 node_reports 但状态仍停留在 running”的历史节点
        if let Ok(legacy_reported) = self
            .store
            .list_reported_running_nodes_in_workspace(&ws.id)
        {
            for (fid, nk, output) in legacy_reported {
                let _ = engine.complete_node_with_output(&fid, &nk, Some(&output), None);
            }
        }
        let endpoint = default_socket_endpoint(&ws.id);
        let flow_tx = self.event_tx.clone();
        let orch_usage_sync = self.usage_sync.clone();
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
        }))
        .with_usage_recorded_callback(Arc::new(move |ev: UsageRecordedEvent| {
            let kind = match ev.kind {
                "chat" => zf_usage::UsageKind::Chat,
                _ => zf_usage::UsageKind::Workflow,
            };
            orch_usage_sync.record_and_sync(zf_usage::ZeroFlowUsageInput {
                key: None,
                runtime_id: ev.runtime_id,
                kind,
                session_id: ev.session_id,
                project_path: ev.project_path,
                model: ev.model_id.unwrap_or_default(),
                at_ms: None,
                input_tokens: ev.input_tokens,
                output_tokens: ev.output_tokens,
                reasoning_tokens: 0,
                cache_read: ev.cache_read_tokens,
                cache_write: 0,
                cache_write_1h: 0,
                turns: 1,
                reported_cost: None,
                usage_unknown: ev.usage_unknown,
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
        if let Some(handle) = self.usage_scan_task.lock().await.take() {
            handle.abort();
        }
        self.usage_sync.abort_all_debounced();
        for wt_path in self.worktree_setup.snapshot_worktree_states().into_keys() {
            self.worktree_setup.cancel(Path::new(&wt_path));
        }
        let mut guard = self.engines.lock().await;
        for (_, item) in guard.drain() {
            item._ipc_guard.lock().await.shutdown();
            let _ = item.endpoint;
        }
        drop(guard);
        self._studio_ipc_guard.lock().await.shutdown();
        if let Ok(host) = Arc::try_unwrap(self.zpf_host) {
            host.shutdown().await;
        }
    }

    pub async fn shutdown_shared(&self) {
        if let Some(handle) = self.notify_task.lock().await.take() {
            handle.abort();
        }
        if let Some(handle) = self.usage_scan_task.lock().await.take() {
            handle.abort();
        }
        self.usage_sync.abort_all_debounced();
        for wt_path in self.worktree_setup.snapshot_worktree_states().into_keys() {
            self.worktree_setup.cancel(Path::new(&wt_path));
        }
        let mut guard = self.engines.lock().await;
        for (_, item) in guard.drain() {
            item._ipc_guard.lock().await.shutdown();
            let _ = item.endpoint;
        }
        drop(guard);
        self._studio_ipc_guard.lock().await.shutdown();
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
    let mut active_official_ids = HashSet::new();
    for pkg_dir in pkg_dirs {
        let man_raw = fs::read_to_string(pkg_dir.join("zfw.toml"))?;
        let man: zf_market::WorkflowPackageManifest = toml::from_str(&man_raw)?;
        active_official_ids.insert(man.id.clone());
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

    // 清理已下线的旧版官方预置插件（例如已移除的 feature-delivery / hotfix-triage），
    // 严格仅针对 origin == "official"，绝不触碰用户导入插件或历史 Flow 快照（vaults/）。
    for plugin in store.list_asset_plugins()? {
        if plugin.origin == "official" && !active_official_ids.contains(&plugin.plugin_id) {
            let pid = &plugin.plugin_id;
            let _ = store.delete_agents_by_plugin(pid);
            let _ = store.delete_shared_skills_by_plugin(pid);
            let _ = store.delete_shared_mcps_by_plugin(pid);
            let _ = store.delete_asset_plugin(pid);
            let _ = market.prune_other_versions(pid, "");
            let id_dir = workflows_dir.join(pid);
            if id_dir.is_dir() {
                let _ = fs::remove_dir_all(&id_dir);
            }
        }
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

        // 清理空命令的无效 Hook，保留有效的内置功能 Hook 与自定义命令型 Hook
        let mut hooks: Vec<AgentHookConfig> = Vec::new();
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
        let hooks = sanitize_agent_hooks(hooks);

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

/// 判断源目录中的所有文件（忽略 `.git` / `node_modules`）是否已在目标目录中存在且内容一致。
fn dir_contains_matching_files(src: &Path, dst: &Path) -> bool {
    if !dst.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            if !dir_contains_matching_files(&from, &to) {
                return false;
            }
        } else if from.is_file() {
            if !to.is_file() {
                return false;
            }
            let Ok(src_bytes) = fs::read(&from) else {
                return false;
            };
            let Ok(dst_bytes) = fs::read(&to) else {
                return false;
            };
            if src_bytes != dst_bytes {
                return false;
            }
        }
    }
    true
}

fn tools_policy_eq(
    a: &zf_contracts::agent::ToolsPolicy,
    b: &zf_contracts::agent::ToolsPolicy,
) -> bool {
    a.allow_shell == b.allow_shell
        && a.allow_file_write == b.allow_file_write
        && a.worktree_isolation == b.worktree_isolation
        && a.disallowed_tools == b.disallowed_tools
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
            let existing_rec = store.get_shared_skill(&id)?;
            let is_builtin_or_missing = existing_rec
                .as_ref()
                .is_none_or(|s| s.source == "builtin");
            let mut dir_updated = false;
            if !dest_skill_md.is_file() {
                copy_dir_recursive(&entry.path(), &dest_dir)?;
                dir_updated = true;
            } else if is_builtin_or_missing
                && !dir_contains_matching_files(&entry.path(), &dest_dir)
            {
                // 内置技能或其 references 有变更时无条件热更新，不再受 updated_at == created_at 限制
                copy_dir_recursive(&entry.path(), &dest_dir)?;
                dir_updated = true;
            }
            let effective_path = if dest_skill_md.is_file() {
                dest_skill_md
            } else {
                src_skill_md
            };
            let effective_path_str = effective_path.display().to_string();
            let effective_content = fs::read_to_string(&effective_path).unwrap_or(content);
            let (name, description) = parse_skill_title_and_desc(&id, &effective_content);
            let tags = parse_skill_frontmatter_tags(&effective_content);
            let needs_db_upsert = match &existing_rec {
                None => true,
                Some(existing) => {
                    dir_updated
                        || existing.name != name
                        || existing.description != description
                        || existing.source_path.as_deref() != Some(effective_path_str.as_str())
                        || existing.content_md != effective_content
                        || existing.tags != tags
                }
            };
            if needs_db_upsert {
                let created_at = existing_rec
                    .as_ref()
                    .map(|s| s.created_at.clone())
                    .unwrap_or_else(|| now.clone());
                let enabled = existing_rec.as_ref().map(|s| s.enabled).unwrap_or(true);
                store.upsert_shared_skill(&SharedSkillRecord {
                    id: id.clone(),
                    name,
                    description,
                    source: "builtin".into(),
                    plugin_id: None,
                    source_path: Some(effective_path_str),
                    content_md: effective_content,
                    tags,
                    enabled,
                    created_at,
                    updated_at: now.clone(),
                })?;
            }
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
            let source_path_str = skill_md.display().to_string();
            let source_str = if is_builtin { "builtin" } else { "zeroflow" };
            let unchanged = existing.as_ref().is_some_and(|e| {
                e.name == name
                    && e.description == description
                    && e.source == source_str
                    && e.plugin_id.is_none()
                    && e.source_path.as_deref() == Some(source_path_str.as_str())
                    && e.content_md == content
                    && e.tags == tags
            });
            if !unchanged {
                let enabled = existing.as_ref().map(|e| e.enabled).unwrap_or(true);
                let _ = store.upsert_shared_skill(&SharedSkillRecord {
                    id: id.clone(),
                    name,
                    description,
                    source: source_str.into(),
                    plugin_id: None,
                    source_path: Some(source_path_str),
                    content_md: content,
                    tags,
                    enabled,
                    created_at: existing
                        .map(|e| e.created_at)
                        .unwrap_or_else(|| now.clone()),
                    updated_at: now.clone(),
                });
            }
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
                let source_path_str = skill_md.display().to_string();
                let tags = vec!["agents".into()];
                let unchanged = existing.as_ref().is_some_and(|e| {
                    e.name == name
                        && e.description == description
                        && e.source == "agents_home"
                        && e.plugin_id.is_none()
                        && e.source_path.as_deref() == Some(source_path_str.as_str())
                        && e.content_md == content
                        && e.tags == tags
                });
                if !unchanged {
                    let enabled = existing.as_ref().map(|e| e.enabled).unwrap_or(true);
                    let _ = store.upsert_shared_skill(&SharedSkillRecord {
                        id: id.clone(),
                        name,
                        description,
                        source: "agents_home".into(),
                        plugin_id: None,
                        source_path: Some(source_path_str),
                        content_md: content,
                        tags,
                        enabled,
                        created_at: existing
                            .map(|e| e.created_at)
                            .unwrap_or_else(|| now.clone()),
                        updated_at: now.clone(),
                    });
                }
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

/// 规范化 Agent 档案中的 Hooks：清理空命令的无效 Hook（如历史遗留的内置安全占位 Hook），
/// 保留所有带有效命令的 Hook（内置功能 Hook、审计遥测 Hook 与自定义命令 Hook），
/// 按 id 去重并去除首尾空白。
pub fn sanitize_agent_hooks(
    hooks: impl IntoIterator<Item = AgentHookConfig>,
) -> Vec<AgentHookConfig> {
    let mut out: Vec<AgentHookConfig> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for mut h in hooks {
        let id = h.id.trim().to_string();
        let command = h.command.trim().to_string();
        if id.is_empty() || command.is_empty() {
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        h.id = id;
        h.command = command;
        out.push(h);
    }
    out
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
    // 仅写出有效 Hook（清理空命令占位 Hook）：内置形态写 id 列表，命令型写详细配置
    let mut builtin_hooks = Vec::new();
    let mut custom_hooks = Vec::new();
    for h in sanitize_agent_hooks(rec.hooks.iter().cloned()) {
        match h.kind {
            AgentHookKind::Builtin => builtin_hooks.push(h.id),
            AgentHookKind::Command => custom_hooks.push(h),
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
        // 仅收集有效的命令型自定义 Hook（供运行时 hooks.json 使用）
        let custom = sanitize_agent_hooks(
            ag.hooks
                .iter()
                .filter(|h| h.kind == AgentHookKind::Command)
                .cloned(),
        );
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

/// 从内置 Skill Markdown 首部的 YAML frontmatter 提取 `tags` 字段。
/// 支持多行 `- tag` 列表、行内 `[a, b]` 与逗号分隔 `a, b`；
/// 仅解析首部完整闭合的 `--- ... ---` 区块（兼容 `\r\n`），忽略正文；
/// 解析结果为空时回退 `["builtin", "protocol"]`，非空时确保 `"builtin"` 居首并按顺序去重。
pub fn parse_skill_frontmatter_tags(content: &str) -> Vec<String> {
    let trimmed = content.trim_start_matches('\u{feff}').trim_start();
    let mut lines = trimmed.lines();
    let Some(first_line) = lines.next() else {
        return vec!["builtin".into(), "protocol".into()];
    };
    if first_line.trim() != "---" {
        return vec!["builtin".into(), "protocol".into()];
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        return vec!["builtin".into(), "protocol".into()];
    }

    /// 剥离 YAML 单行值中引号外的行尾 `#` 注释（仅当 `#` 位于行首或前导为空白时视为注释起始）。
    fn strip_yaml_inline_comment(raw: &str) -> &str {
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut prev_ws = true;
        let mut chars = raw.char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if in_double {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                prev_ws = false;
                continue;
            }
            if in_single {
                if ch == '\'' {
                    if matches!(chars.peek(), Some((_, '\''))) {
                        // YAML 单引号内 `''` 转义
                        let _ = chars.next();
                    } else {
                        in_single = false;
                    }
                }
                prev_ws = false;
                continue;
            }
            match ch {
                '"' => {
                    in_double = true;
                    prev_ws = false;
                }
                '\'' => {
                    in_single = true;
                    prev_ws = false;
                }
                '#' if prev_ws => {
                    return raw[..idx].trim_end();
                }
                c if c.is_whitespace() => {
                    prev_ws = true;
                }
                _ => {
                    prev_ws = false;
                }
            }
        }
        raw.trim_end()
    }

    fn clean_yaml_tag(raw: &str) -> String {
        let s = strip_yaml_inline_comment(raw.trim()).trim();
        let unquoted = if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
            || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
        {
            &s[1..s.len() - 1]
        } else {
            s.trim().trim_matches('"').trim_matches('\'')
        };
        unquoted.trim().to_string()
    }

    let mut parsed: Vec<String> = Vec::new();
    let mut in_tags_list = false;

    for line in fm_lines {
        let ltrim = line.trim();
        if in_tags_list {
            if ltrim.is_empty() || ltrim.starts_with('#') {
                continue;
            }
            if let Some(rest) = ltrim.strip_prefix('-') {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    let item = clean_yaml_tag(rest);
                    if !item.is_empty() {
                        parsed.push(item);
                    }
                    continue;
                }
            }
            in_tags_list = false;
        }

        // 仅匹配顶层键（无前导缩进）
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if k.trim() != "tags" {
            continue;
        }

        let raw_val = v.trim();
        let val_no_comment = strip_yaml_inline_comment(raw_val).trim();

        if val_no_comment.is_empty() {
            in_tags_list = true;
            continue;
        }

        let items_src = if val_no_comment.starts_with('[') && val_no_comment.ends_with(']') {
            &val_no_comment[1..val_no_comment.len() - 1]
        } else {
            val_no_comment
        };
        for part in items_src.split(',') {
            let item = clean_yaml_tag(part);
            if !item.is_empty() {
                parsed.push(item);
            }
        }
    }

    if parsed.is_empty() {
        return vec!["builtin".into(), "protocol".into()];
    }

    let mut out = vec!["builtin".to_string()];
    for tag in parsed {
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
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
            let def_rec = agent_profile_from_builtin_def(&def);
            if let Some(mut existing) = store.get_agent(&def.manifest.id)? {
                let target_md = zf_agents_dir.join(format!("{}.md", existing.id));
                if existing.source == "builtin" {
                    let has_legacy_mcp = existing.mcps.iter().any(|m| m == "zeroflow-core");
                    let missing_ui_mcp = !existing
                        .mcps
                        .iter()
                        .any(|m| m == zf_contracts::CORE_UI_MCP_ID);
                    let prompt_changed =
                        existing.system_prompt.trim() != def_rec.system_prompt.trim();
                    let meta_changed = existing.name != def_rec.name
                        || existing.description != def_rec.description
                        || existing.role_kind != def_rec.role_kind;
                    let policy_changed =
                        !tools_policy_eq(&existing.tools_policy, &def_rec.tools_policy);
                    let missing_hook = def_rec
                        .hooks
                        .iter()
                        .any(|dh| !existing.hooks.iter().any(|eh| eh.id == dh.id));
                    let stale_hooks = existing.hooks
                        != sanitize_agent_hooks(existing.hooks.iter().cloned());
                    let missing_cli = def_rec
                        .cli_tools
                        .iter()
                        .any(|dc| !existing.cli_tools.iter().any(|ec| ec == dc));
                    let missing_skill = def_rec
                        .skills
                        .iter()
                        .any(|ds| !existing.skills.iter().any(|es| es == ds));

                    if has_legacy_mcp
                        || missing_ui_mcp
                        || prompt_changed
                        || meta_changed
                        || policy_changed
                        || missing_hook
                        || stale_hooks
                        || missing_cli
                        || missing_skill
                    {
                        // 内置 Agent 热升级：同步契约/提示词/强制 MCP 与 Hook，同时保留用户的运行配置与扩展挂载
                        existing.name = def_rec.name;
                        existing.description = def_rec.description;
                        existing.role_kind = def_rec.role_kind;
                        existing.system_prompt = def_rec.system_prompt;
                        existing.tools_policy = def_rec.tools_policy;

                        let mut next_mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
                        for m in &def_rec.mcps {
                            if m != "zeroflow-core" && !next_mcps.contains(m) {
                                next_mcps.push(m.clone());
                            }
                        }
                        for m in &existing.mcps {
                            if m != "zeroflow-core" && !next_mcps.contains(m) {
                                next_mcps.push(m.clone());
                            }
                        }
                        existing.mcps = next_mcps;

                        let mut next_hooks = def_rec.hooks.clone();
                        for eh in sanitize_agent_hooks(existing.hooks.iter().cloned()) {
                            if !next_hooks.iter().any(|h| h.id == eh.id) {
                                next_hooks.push(eh);
                            }
                        }
                        existing.hooks = sanitize_agent_hooks(next_hooks);

                        let mut next_cli = def_rec.cli_tools;
                        for ec in &existing.cli_tools {
                            if !next_cli.contains(ec) {
                                next_cli.push(ec.clone());
                            }
                        }
                        existing.cli_tools = next_cli;

                        let mut next_skills = def_rec.skills;
                        for es in &existing.skills {
                            if !next_skills.contains(es) {
                                next_skills.push(es.clone());
                            }
                        }
                        existing.skills = next_skills;

                        existing.updated_at = Utc::now().to_rfc3339();
                        store.upsert_agent(&existing)?;
                        let _ = sync_agent_to_disk(&zf_agents_dir, &existing);
                        continue;
                    }
                }
                if !target_md.is_file() {
                    let _ = sync_agent_to_disk(&zf_agents_dir, &existing);
                }
                continue;
            }
            store.upsert_agent(&def_rec)?;
            let _ = sync_agent_to_disk(&zf_agents_dir, &def_rec);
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

    // 启动迁移：集中清理所有 Agent 记录中历史遗留的空命令无效 Hook，保留有效的内置功能 Hook 与自定义命令型 Hook
    for mut ag in store.list_agents()? {
        let cleaned = sanitize_agent_hooks(ag.hooks.iter().cloned());
        if cleaned == ag.hooks {
            continue;
        }
        ag.hooks = cleaned;
        ag.updated_at = Utc::now().to_rfc3339();
        store.upsert_agent(&ag)?;
        if ag.source != "plugin" && ag.plugin_id.is_none() {
            let _ = sync_agent_to_disk(&zf_agents_dir, &ag);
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

    // 清理空命令的无效 Hook，保留有效的内置功能 Hook 与自定义命令型 Hook
    let hooks = sanitize_agent_hooks(def.manifest.custom_hooks.iter().cloned());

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

/// 按当前 ZPF 宿主实际已动态加载的 `zeroflow:runtime` 插件同步持久化运行时配置表。
/// 核心 crate 不预置、不硬编码任何具体运行时清单；所有运行时均由对应的动态插件引入。
pub fn sync_loaded_runtime_configs(
    store: &Store,
    zpf_host: &ZeroFlowZpfHost,
) -> Result<()> {
    let loaded = zpf_host.list_loaded_runtime_adapters();
    let now = Utc::now().to_rfc3339();
    for (rt_id, display_name) in loaded {
        if store.get_runtime_config(&rt_id)?.is_none() {
            store.upsert_runtime_config(&RuntimeConfigRecord {
                runtime_id: rt_id.clone(),
                display_name,
                adapter_id: rt_id,
                enabled: true,
                binary_path: None,
                default_model: None,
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

#[cfg(test)]
mod tests {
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
}
