//! 桌面应用后端状态管理器：持有 SQLite WAL Store、ZeroPluginFW 宿主、本地工作流市场与引擎映射。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use zf_contracts::dsl::parse_workflow_yaml;
use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{
    default_socket_endpoint, start_ipc_server, IpcServerHandle, RunTokenSigner, ZeroFlowZpfHost,
    ZF_PUBLISHER,
};
use zf_market::{pack_workflow_dir, LocalMarketCatalog};
use zf_orchestrator::OrchestratorService;
use zf_store::{Store, WorkspaceRecord};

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
            max_concurrency: 3,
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
        let ipc_srv = start_ipc_server(
            endpoint.clone(),
            self.signer.clone(),
            Arc::new(EngineIpcHandler {
                engine: engine.clone(),
            }),
        )
        .await?;
        let orchestrator = OrchestratorService::new(
            engine.clone(),
            Arc::clone(&self.zpf_host),
            self.signer.clone(),
            &endpoint,
            &ws.id,
        );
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
