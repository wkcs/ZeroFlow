//! 桌面应用单窗口多主机调度中枢（`HostHub`）与本地后端状态重导出。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use zf_remote::manager::ERR_HOST_OFFLINE;
use zf_remote::{HostEventEnvelope, HostManager, LOCAL_HOST_ID};
use zf_workbench::protocol::dispatch_rpc;

/// 冷启动 CLI 动作事件缓存上限（防止极端情况下队列无界增长）。
const MAX_PENDING_CLI_EVENTS: usize = 32;

pub use zf_workbench::state::{
    agents_home_skills_dir, copy_dir_recursive, load_mcps_from_disk, parse_skill_title_and_desc,
    remove_agent_from_disk, reset_builtin_agent_from_md, seed_builtin_agents,
    seed_builtin_shared_assets, sync_agent_to_disk, sync_disk_skills_into_store,
    sync_hooks_to_disk, sync_loaded_runtime_configs, sync_mcps_to_disk, user_home_dir,
    NotifyEventDto, WorkbenchBackend, WorkbenchEvent,
};

/// 保持与 `desktop_backend_e2e.rs` 等集成测试的向后兼容别名。
pub type DesktopAppState = WorkbenchBackend;

/// 按主机 ID 严格路由 JSON-RPC 调用（供 `HostHub` 与 `zf-plugin://` 异步协议处理器复用）。
///
/// 隔离红线：
/// - `host_id == "local"` 直接走进程内 `dispatch_rpc(local, ...)`；
/// - 其他 `host_id` 严格委托 `remote.call(host_id, ...)`，**绝不静默回退至 `local`**。
pub async fn call_host_target(
    local: &WorkbenchBackend,
    remote: &HostManager,
    host_id: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let trimmed = host_id.trim();
    if trimmed == LOCAL_HOST_ID {
        return dispatch_rpc(local, method, params).await;
    }
    if trimmed.is_empty() {
        return Err(format!("{ERR_HOST_OFFLINE}: 主机 ID 不能为空"));
    }
    remote.call(trimmed, method, params).await
}

/// 单窗口多主机调度中枢：统一持有本地 `WorkbenchBackend` 与跨机 `HostManager`。
#[derive(Clone)]
pub struct HostHub {
    pub local: Arc<WorkbenchBackend>,
    pub remote: Arc<HostManager>,
    /// 冷启动期间早于前端首帧监听挂载的 CLI 动作事件队列。
    pending_cli_events: Arc<Mutex<VecDeque<HostEventEnvelope>>>,
    /// 前端是否已调用 `hosts_drain_pending_cli_events` 宣告监听就绪。
    frontend_ready: Arc<AtomicBool>,
}

impl HostHub {
    /// 基于已启动的本地工作台后端构造单窗口 `HostHub`。
    pub fn new(local: Arc<WorkbenchBackend>) -> Self {
        let remote = HostManager::new(local.data_dir.clone());
        Self {
            local,
            remote,
            pending_cli_events: Arc::new(Mutex::new(VecDeque::new())),
            frontend_ready: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 在前端宣告就绪前缓存冷启动 CLI 动作事件；就绪后不再入队，避免二次唤醒队列堆积。
    ///
    /// 先获取队列互斥锁再检查 `frontend_ready`，杜绝与 `drain_pending_cli_events` 并发竞态。
    pub fn push_pending_cli_event(&self, event: HostEventEnvelope) {
        let mut queue = self
            .pending_cli_events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.frontend_ready.load(Ordering::Acquire) {
            return;
        }
        if queue.len() >= MAX_PENDING_CLI_EVENTS {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    /// 宣告前端已挂载事件监听并按 FIFO 一次性取出冷启动缓存事件。
    pub fn drain_pending_cli_events(&self) -> Vec<HostEventEnvelope> {
        let mut queue = self
            .pending_cli_events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.frontend_ready.store(true, Ordering::Release);
        queue.drain(..).collect()
    }

    /// 严格按 `host_id` 路由 JSON-RPC 请求；未知或离线远端立即返回含 `HOST_OFFLINE` 的错误。
    pub async fn call_host(
        &self,
        host_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        call_host_target(&self.local, &self.remote, host_id, method, params).await
    }

    /// 强类型封装的跨主机 JSON-RPC 调用。
    pub async fn call_host_typed<T: DeserializeOwned>(
        &self,
        host_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, String> {
        let val = self.call_host(host_id, method, params).await?;
        serde_json::from_value(val)
            .map_err(|e| format!("解析主机 `{host_id}` `{method}` 响应失败: {e}"))
    }

    /// 优雅关闭全部远端本地附着通道与本地共享服务（**绝不向远端发送 `shutdown` RPC**）。
    pub async fn shutdown(&self) {
        self.remote.shutdown_all().await;
        self.local.shutdown_shared().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_workbench::resolve_or_materialize_builtins_root;

    #[tokio::test]
    async fn host_hub_never_falls_back_to_local_when_remote_offline() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("local_home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir.clone(), builtins)
                .await
                .unwrap(),
        );
        let hub = HostHub::new(Arc::clone(&backend));

        // 1. local 调用正常返回
        let info = hub
            .call_host("local", "host_info", serde_json::json!({}))
            .await
            .unwrap();
        assert!(info.get("hostname").is_some());

        // 2. 未连接/不存在远端绝不回退 local
        let err = hub
            .call_host("ssh:offline-box", "list_workspaces", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            err.contains("未连接") || err.contains("不存在") || err.contains("HOST_OFFLINE"),
            "实际错误不符合预期: {err}"
        );

        // 3. 空主机 ID 同样绝不回退 local
        let empty_err = hub
            .call_host("   ", "host_info", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            empty_err.contains("HOST_OFFLINE") && empty_err.contains("不能为空"),
            "实际错误不符合预期: {empty_err}"
        );

        // 4. 即使远端已写入配置记录但尚未连接，也绝不回退 local
        let saved = hub
            .remote
            .save_ssh_or_wsl(zf_remote::HostConfigInput {
                id: Some("ssh:saved-offline".into()),
                kind: zf_remote::HostKind::Ssh,
                name: "Saved Offline".into(),
                ssh_host: Some("offline.example.internal".into()),
                ssh_user: None,
                ssh_port: None,
                ssh_identity_file: None,
                ssh_proxy_jump: None,
                ssh_extra_args: Vec::new(),
                wsl_distro: None,
                wsl_user: None,
                remote_binary_path: None,
                local_server_binary: None,
                remote_data_dir: None,
                default_workspace_path: None,
                bootstrap_command: None,
                port_forwards: None,
            })
            .unwrap();
        let saved_err = hub
            .call_host(&saved.id, "list_workspaces", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            saved_err.contains("HOST_OFFLINE") || saved_err.contains("未连接"),
            "已保存但未连接的远端绝不能回退 local: {saved_err}"
        );

        hub.shutdown().await;
    }

    #[tokio::test]
    async fn host_hub_buffers_cli_events_only_until_frontend_ready() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("local_home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir, builtins)
                .await
                .unwrap(),
        );
        let hub = HostHub::new(backend);

        let make_ev = |host_id: &str| HostEventEnvelope {
            host_id: host_id.to_string(),
            event: "zeroflow://focus-host".to_string(),
            payload: serde_json::json!({ "host_id": host_id }),
        };

        // 1. 前端未就绪前入队缓存（超过上限丢弃最旧事件，保留 FIFO 顺序）
        for i in 0..(MAX_PENDING_CLI_EVENTS + 2) {
            hub.push_pending_cli_event(make_ev(&format!("ssh:box-{i}")));
        }
        let drained = hub.drain_pending_cli_events();
        assert_eq!(drained.len(), MAX_PENDING_CLI_EVENTS);
        assert_eq!(drained.first().unwrap().host_id, "ssh:box-2");
        assert_eq!(
            drained.last().unwrap().host_id,
            format!("ssh:box-{}", MAX_PENDING_CLI_EVENTS + 1)
        );

        // 2. 再次 drain 为空，且置就绪态后新事件不再滞留队列
        assert!(hub.drain_pending_cli_events().is_empty());
        hub.push_pending_cli_event(make_ev("ssh:after-ready"));
        assert!(hub.drain_pending_cli_events().is_empty());

        hub.shutdown().await;
    }
}
