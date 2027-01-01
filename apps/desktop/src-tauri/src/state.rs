//! 桌面应用多窗口路由器与向后兼容的本地 `DesktopAppState` 导出。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub use zf_workbench::state::{
    agents_home_skills_dir, copy_dir_recursive, load_mcps_from_disk, parse_skill_title_and_desc,
    remove_agent_from_disk, reset_builtin_agent_from_md, seed_builtin_agents,
    seed_builtin_shared_assets, sync_agent_to_disk, sync_loaded_runtime_configs,
    sync_disk_skills_into_store, sync_hooks_to_disk, sync_mcps_to_disk, user_home_dir,
    NotifyEventDto, WorkbenchBackend, WorkbenchEvent,
};

use crate::remote::session::RemoteSession;
use crate::remote::store::RemoteProfileStore;
use crate::remote::{OpenRemoteWindowDto, RemoteKind};

/// 保持与 `desktop_backend_e2e.rs` 等集成测试的向后兼容别名。
pub type DesktopAppState = WorkbenchBackend;

#[derive(Clone)]
pub enum WindowBackend {
    Local,
    Remote(Arc<RemoteSession>),
}

/// 多窗口后端路由器：将每个 Tauri 窗口严格绑定到本地工作台或独立的 SSH/WSL 远端会话。
pub struct AppRouter {
    pub local: Arc<WorkbenchBackend>,
    pub remote_store: Arc<RemoteProfileStore>,
    windows: RwLock<HashMap<String, WindowBackend>>,
    next_seq: AtomicU64,
}

impl AppRouter {
    pub fn new(local: Arc<WorkbenchBackend>) -> Self {
        let remote_store = Arc::new(RemoteProfileStore::new(&local.data_dir));
        let mut windows = HashMap::new();
        windows.insert("main".to_string(), WindowBackend::Local);
        Self {
            local,
            remote_store,
            windows: RwLock::new(windows),
            next_seq: AtomicU64::new(1),
        }
    }

    /// 严格按窗口标签解析后端目标：远端窗口绝不回退到本地后端，杜绝跨机器资源污染。
    pub fn resolve_backend(&self, window_label: &str) -> Result<WindowBackend, String> {
        if let Some(target) = self.windows.read().unwrap().get(window_label).cloned() {
            return Ok(target);
        }
        if window_label.starts_with("remote-") {
            return Err(format!("远端窗口 `{window_label}` 会话未就绪或已关闭"));
        }
        Ok(WindowBackend::Local)
    }

    /// 插件文档授权与加载必须命中真实窗口登记，未知标签不可回退到本地工作台。
    pub fn registered_backend(&self, label: &str) -> Option<WindowBackend> {
        self.windows.read().ok()?.get(label).cloned()
    }

    pub fn local_window_labels(&self) -> Vec<String> {
        self.windows
            .read()
            .unwrap()
            .iter()
            .filter_map(|(label, backend)| match backend {
                WindowBackend::Local => Some(label.clone()),
                WindowBackend::Remote(_) => None,
            })
            .collect()
    }

    pub fn register_local_window(&self, label: String) {
        self.windows
            .write()
            .unwrap()
            .insert(label, WindowBackend::Local);
    }

    pub fn register_remote_window(&self, label: String, session: Arc<RemoteSession>) {
        self.windows
            .write()
            .unwrap()
            .insert(label, WindowBackend::Remote(session));
    }

    pub fn find_remote_window_by_target(
        &self,
        target_id: &str,
    ) -> Option<(String, Arc<RemoteSession>)> {
        self.windows
            .read()
            .unwrap()
            .iter()
            .find_map(|(label, backend)| match backend {
                WindowBackend::Remote(sess) if sess.target().id == target_id => {
                    Some((label.clone(), Arc::clone(sess)))
                }
                _ => None,
            })
    }

    pub fn list_open_remote_windows(&self) -> Vec<OpenRemoteWindowDto> {
        let mut out: Vec<OpenRemoteWindowDto> = self
            .windows
            .read()
            .unwrap()
            .iter()
            .filter_map(|(label, backend)| match backend {
                WindowBackend::Remote(sess) => Some(OpenRemoteWindowDto {
                    window_label: label.clone(),
                    target: sess.target(),
                    status: sess.status(),
                    reused_existing: false,
                }),
                WindowBackend::Local => None,
            })
            .collect();
        out.sort_by(|a, b| a.window_label.cmp(&b.window_label));
        out
    }

    pub fn remove_window(&self, label: &str) -> Option<WindowBackend> {
        self.windows.write().unwrap().remove(label)
    }

    pub fn next_remote_window_label(&self, kind: RemoteKind) -> String {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let prefix = match kind {
            RemoteKind::Ssh => "remote-ssh",
            RemoteKind::Wsl => "remote-wsl",
        };
        format!("{prefix}-{seq}")
    }

    pub fn next_local_window_label(&self) -> String {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        format!("local-{seq}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{RemoteTarget};
    use zf_workbench::resolve_or_materialize_builtins_root;

    #[tokio::test]
    async fn remote_window_never_falls_back_to_local_backend() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("local_home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(WorkbenchBackend::boot(data_dir.clone(), builtins).await.unwrap());
        let router = AppRouter::new(Arc::clone(&backend));

        // 1. main 窗口默认绑定本地
        assert!(matches!(
            router.resolve_backend("main").unwrap(),
            WindowBackend::Local
        ));

        assert!(router.registered_backend("main").is_some());
        assert!(router.registered_backend("unknown").is_none());

        // 2. 未注册的 remote-* 窗口绝不回退本地
        assert!(router.resolve_backend("remote-ssh-999").is_err());

        // 3. 注册的 remote 窗口不会出现在 local_window_labels（保证事件完全隔离）
        let target = RemoteTarget {
            id: "ssh:dev-box".into(),
            kind: RemoteKind::Ssh,
            label: "dev-box".into(),
            ssh_host: Some("dev-box".into()),
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: vec![],
            wsl_distro: None,
            wsl_user: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
        };
        let sess = RemoteSession::new(
            "remote-ssh-1".into(),
            target,
            data_dir,
            Arc::new(|_, _, _| {}),
            None,
        );
        router.register_remote_window("remote-ssh-1".into(), sess);
        assert!(router.registered_backend("remote-ssh-1").is_some());
        assert!(matches!(
            router.resolve_backend("remote-ssh-1").unwrap(),
            WindowBackend::Remote(_)
        ));
        let locals = router.local_window_labels();
        assert_eq!(locals, vec!["main".to_string()]);
        assert_eq!(router.list_open_remote_windows().len(), 1);

        // 4. 移除远端窗口后立即隔离失败
        let _ = router.remove_window("remote-ssh-1");
        assert!(router.registered_backend("remote-ssh-1").is_none());
        assert!(router.resolve_backend("remote-ssh-1").is_err());

        backend.shutdown_shared().await;
    }
}
