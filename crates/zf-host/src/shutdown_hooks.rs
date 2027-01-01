//! 宿主停机前协调器：确保长驻资源（例如 `WarmSessionPool` 热会话）在 ZPF 内核进入 `Draining`
//! 之前主动关闭并排空活跃流，避免内核等待 30s `drain_timeout` 或遗留孤儿进程。

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

type PreShutdownHook = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// 停机前单阶段排空上限：高于单会话 5s RPC 超时，留出关闭收敛余量。
const PRE_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(8);

/// 宿主停机前协调器（不持有 `Arc<ZeroFlowZpfHost>`，零引用环）。
#[derive(Default)]
pub struct ShutdownCoordinator {
    hooks: Mutex<Vec<PreShutdownHook>>,
    pending_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl ShutdownCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个在 `EmbeddedKernel::shutdown()` 之前执行的异步清理钩子。
    pub fn register_hook<F, Fut>(&self, hook: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(Box::new(move || Box::pin(hook())));
    }

    /// 登记一个已在 `Drop` 路径中异步发起的清理任务，供停机前等待完成（自动清理已结束句柄，零泄漏）。
    pub fn track_drain_task(&self, handle: tokio::task::JoinHandle<()>) {
        let mut guard = self.pending_tasks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|h| !h.is_finished());
        guard.push(handle);
    }

    /// 在内核停机前执行全部清理钩子并等待所有在途清理任务收敛。
    pub async fn drain_before_kernel_shutdown(&self) {
        let hooks: Vec<PreShutdownHook> = {
            let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        if !hooks.is_empty() {
            let mut join_set = tokio::task::JoinSet::new();
            for hook in hooks {
                join_set.spawn(hook());
            }
            let _ = tokio::time::timeout(PRE_SHUTDOWN_DRAIN_TIMEOUT, async move {
                while join_set.join_next().await.is_some() {}
            })
            .await;
        }

        let tasks: Vec<tokio::task::JoinHandle<()>> = {
            let mut guard = self.pending_tasks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        if !tasks.is_empty() {
            let _ = tokio::time::timeout(PRE_SHUTDOWN_DRAIN_TIMEOUT, async move {
                for task in tasks {
                    let _ = task.await;
                }
            })
            .await;
        }
    }
}
