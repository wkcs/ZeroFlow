//! `WarmSessionPool` 热会话进程池：
//! - 按 `(flow_id, channel_scope, runtime_id)` 持有存活的 `AgentSession` 长驻句柄；
//! - 基于 `SessionOpenSpec` 计算确定性 `stage_fingerprint`，同指纹免冷启复用，变更时在空闲态平滑重建；
//! - 单条持久化 `events()` 流由独立泵任务多路复用至多轮连续回合，避免重复打开事件流或丢失早到事件；
//! - 支持 `update_options` 热切与 `RequiresRestart` 延迟重启（忙碌时置 `pending_restart`，本轮结束后自动回收）；
//! - 后台 Idle Reaper 按默认 10 分钟 TTL 与最多 6 个空闲槽位 LRU 回收，并在回收前强制 `health_check()`
//!   保护运行中会话、待审批会话与持有活跃后台进程（如 Dev Server）的会话不被误杀。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, HookEventKind, InteractionMode, McpTransport, OptionPatch, OptionUpdateOutcome,
    OptionValue, SessionOpenSpec,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

/// 默认空闲存活时长：10 分钟。
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(600);
/// 默认最大空闲会话常驻槽位（LRU 淘汰）。
pub const DEFAULT_MAX_IDLE: usize = 6;
/// 默认后台空闲巡检间隔：60 秒。
pub const DEFAULT_REAP_INTERVAL: Duration = Duration::from_secs(60);
/// 无活跃回合订阅时允许缓存的早到事件上限（例如 `open_session` 后立即可达的 `SessionBound`）。
const PRE_TURN_BUFFER_CAP: usize = 256;
/// 关闭或健康检查的保护超时上限，避免失联子进程阻塞池操作。
const SESSION_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// 热会话池定位键：同一 `(flow_id, channel_scope, runtime_id)` 复用同一长驻运行时会话。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionPoolKey {
    pub flow_id: String,
    pub channel_scope: String,
    pub runtime_id: String,
}

impl SessionPoolKey {
    pub fn new(
        flow_id: impl Into<String>,
        channel_scope: impl Into<String>,
        runtime_id: impl Into<String>,
    ) -> Self {
        Self {
            flow_id: flow_id.into(),
            channel_scope: channel_scope.into(),
            runtime_id: runtime_id.into(),
        }
    }
}

/// 记录热会话当前已生效的动态选项，用于跨轮比对并决定是否下发 `update_options`。
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedSessionOptions {
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub interaction_mode: InteractionMode,
    pub extra_options: Vec<OptionValue>,
}

impl AppliedSessionOptions {
    pub fn from_open_spec(spec: &SessionOpenSpec) -> Self {
        Self {
            model: spec.model.clone(),
            reasoning_effort: spec.reasoning_effort.clone(),
            permission_mode: spec.permission_mode.clone(),
            interaction_mode: spec.interaction_mode,
            extra_options: spec.extra_options.clone(),
        }
    }

    /// 计算从当前已生效选项变更到目标 `spec` 所需的增量补丁；无差异时返回 `None`。
    pub fn diff_to_open_spec(&self, target: &SessionOpenSpec) -> Option<OptionPatch> {
        let model = (self.model != target.model && !target.model.trim().is_empty())
            .then(|| target.model.clone());
        let reasoning_effort = (self.reasoning_effort != target.reasoning_effort)
            .then(|| target.reasoning_effort.clone())
            .flatten();
        let permission_mode = (self.permission_mode != target.permission_mode)
            .then(|| target.permission_mode.clone())
            .flatten();
        let interaction_mode = (self.interaction_mode != target.interaction_mode)
            .then_some(target.interaction_mode);
        let extra_options = if self.extra_options != target.extra_options {
            target.extra_options.clone()
        } else {
            Vec::new()
        };
        if model.is_none()
            && reasoning_effort.is_none()
            && permission_mode.is_none()
            && interaction_mode.is_none()
            && extra_options.is_empty()
        {
            return None;
        }
        Some(OptionPatch {
            model,
            reasoning_effort,
            permission_mode,
            interaction_mode,
            extra_options,
        })
    }

    pub fn apply_patch(&mut self, patch: &OptionPatch) {
        if let Some(m) = &patch.model {
            self.model = m.clone();
        }
        if let Some(e) = &patch.reasoning_effort {
            self.reasoning_effort = Some(e.clone());
        }
        if let Some(p) = &patch.permission_mode {
            self.permission_mode = Some(p.clone());
        }
        if let Some(im) = patch.interaction_mode {
            self.interaction_mode = im;
        }
        if !patch.extra_options.is_empty() {
            self.extra_options = patch.extra_options.clone();
        }
    }
}

/// 由热会话单一事件泵分发到当前回合消费者的多路复用事件。
#[derive(Debug, Clone)]
pub enum PoolSessionEvent {
    Event(AgentEvent),
    StreamError(String),
    Closed,
}

struct DispatcherInner {
    active_sub_id: u64,
    active_tx: Option<mpsc::UnboundedSender<PoolSessionEvent>>,
    pre_turn_buffer: VecDeque<AgentEvent>,
    bound_vendor_session_id: Option<String>,
    stream_ended: bool,
    stream_error: Option<String>,
}

/// 挂载于单条持久化 `AgentSession::events()` 流上的多路复用分发器。
pub(crate) struct PoolEventDispatcher {
    inner: StdMutex<DispatcherInner>,
    next_sub_id: AtomicU64,
    ended: AtomicBool,
}

impl PoolEventDispatcher {
    fn new(initial_bound_session_id: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(DispatcherInner {
                active_sub_id: 0,
                active_tx: None,
                pre_turn_buffer: VecDeque::new(),
                bound_vendor_session_id: initial_bound_session_id,
                stream_ended: false,
                stream_error: None,
            }),
            next_sub_id: AtomicU64::new(1),
            ended: AtomicBool::new(false),
        })
    }

    fn push_event(&self, ev: AgentEvent, is_session_ended: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let AgentEvent::SessionBound(ref sid) = ev {
            if !sid.trim().is_empty() {
                guard.bound_vendor_session_id = Some(sid.clone());
            }
        }
        if is_session_ended {
            guard.stream_ended = true;
            self.ended.store(true, Ordering::Release);
        }
        if let Some(tx) = guard.active_tx.as_ref() {
            if tx.send(PoolSessionEvent::Event(ev.clone())).is_ok() {
                if is_session_ended {
                    let _ = tx.send(PoolSessionEvent::Closed);
                    guard.active_tx = None;
                }
                return;
            }
            guard.active_tx = None;
        }
        if guard.pre_turn_buffer.len() >= PRE_TURN_BUFFER_CAP {
            guard.pre_turn_buffer.pop_front();
        }
        guard.pre_turn_buffer.push_back(ev);
    }

    fn push_error(&self, err: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.stream_ended = true;
        guard.stream_error = Some(err.clone());
        self.ended.store(true, Ordering::Release);
        if let Some(tx) = guard.active_tx.take() {
            let _ = tx.send(PoolSessionEvent::StreamError(err));
            let _ = tx.send(PoolSessionEvent::Closed);
        }
    }

    fn mark_closed(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.stream_ended = true;
        self.ended.store(true, Ordering::Release);
        if let Some(tx) = guard.active_tx.take() {
            let _ = tx.send(PoolSessionEvent::Closed);
        }
    }

    pub fn subscribe(self: &Arc<Self>) -> PoolEventSubscription {
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(ev) = guard.pre_turn_buffer.pop_front() {
            let _ = tx.send(PoolSessionEvent::Event(ev));
        }
        if guard.stream_ended {
            if let Some(ref err) = guard.stream_error {
                let _ = tx.send(PoolSessionEvent::StreamError(err.clone()));
            }
            let _ = tx.send(PoolSessionEvent::Closed);
        } else {
            guard.active_sub_id = sub_id;
            guard.active_tx = Some(tx);
        }
        PoolEventSubscription {
            sub_id,
            rx,
            dispatcher: Arc::clone(self),
        }
    }

    pub fn bound_vendor_session_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bound_vendor_session_id
            .clone()
    }

    pub fn is_stream_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }
}

/// 单回合事件订阅句柄；离开作用域时自动从分发器摘除，不影响底层会话与事件泵继续存活。
pub struct PoolEventSubscription {
    sub_id: u64,
    rx: mpsc::UnboundedReceiver<PoolSessionEvent>,
    dispatcher: Arc<PoolEventDispatcher>,
}

impl PoolEventSubscription {
    pub async fn recv(&mut self) -> Option<PoolSessionEvent> {
        self.rx.recv().await
    }
}

impl Drop for PoolEventSubscription {
    fn drop(&mut self) {
        let mut guard = self
            .dispatcher
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.active_sub_id == self.sub_id {
            guard.active_tx = None;
        }
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct PooledSessionEntry {
    session: Arc<AgentSession>,
    generation: u64,
    stage_fingerprint: String,
    active_turn_id: Option<String>,
    pending_restart: bool,
    busy: bool,
    last_active_at: Instant,
    bound_vendor_session_id: Option<String>,
    token_id: Option<String>,
    stage_dir: Option<PathBuf>,
    applied_options: Option<AppliedSessionOptions>,
    _resource_guard: Option<Arc<dyn Send + Sync>>,
    dispatcher: Arc<PoolEventDispatcher>,
    _pump_abort: AbortOnDrop,
}

/// 从 `WarmSessionPool` 借出的存活热会话句柄。
#[derive(Clone)]
pub struct PooledSessionHandle {
    pub key: SessionPoolKey,
    pub generation: u64,
    pub stage_fingerprint: String,
    pub reused: bool,
    pub session: Arc<AgentSession>,
    pub token_id: Option<String>,
    pub stage_dir: Option<PathBuf>,
    dispatcher: Arc<PoolEventDispatcher>,
}

impl PooledSessionHandle {
    /// 为本轮订阅共享事件泵输出（必须在 `start_turn` 之前调用以确保零丢事件）。
    pub fn subscribe_events(&self) -> PoolEventSubscription {
        self.dispatcher.subscribe()
    }

    /// 返回该存活会话已观测到的厂商会话 ID（多轮复用时用于保留 `session_id`）。
    pub fn bound_vendor_session_id(&self) -> Option<String> {
        self.dispatcher.bound_vendor_session_id()
    }

    /// 判断底层持久事件流是否已终止。
    pub fn is_stream_ended(&self) -> bool {
        self.dispatcher.is_stream_ended()
    }
}

/// 后台空闲巡检任务守卫；丢弃时自动发出停止信号并中止巡检任务。
pub struct IdleReaperGuard {
    stop_tx: watch::Sender<bool>,
    abort: tokio::task::AbortHandle,
}

impl IdleReaperGuard {
    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
        self.abort.abort();
    }
}

impl Drop for IdleReaperGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 打开新热会话时附带的受管生命周期资源（例如 `stage_dir` 目录守卫与 `TokenRevokeGuard`）。
#[derive(Default)]
pub struct SessionOpenAttachments {
    pub initial_bound_session_id: Option<String>,
    pub token_id: Option<String>,
    pub stage_dir: Option<PathBuf>,
    pub applied_options: Option<AppliedSessionOptions>,
    pub resource_guard: Option<Arc<dyn Send + Sync>>,
}

/// 热会话进程池。
pub struct WarmSessionPool {
    idle_ttl: Duration,
    max_idle: usize,
    entries: StdMutex<HashMap<SessionPoolKey, PooledSessionEntry>>,
    next_generation: AtomicU64,
    shutdown_coordinator: StdMutex<Option<Arc<zf_host::ShutdownCoordinator>>>,
}

impl Default for WarmSessionPool {
    fn default() -> Self {
        Self::new(DEFAULT_IDLE_TTL, DEFAULT_MAX_IDLE)
    }
}

impl Drop for WarmSessionPool {
    fn drop(&mut self) {
        let remaining: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        if remaining.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let coord = self
                .shutdown_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let task = handle.spawn(async move {
                close_entries_concurrently(remaining).await;
            });
            if let Some(c) = coord {
                c.track_drain_task(task);
            }
        }
    }
}

impl WarmSessionPool {
    pub fn new(idle_ttl: Duration, max_idle: usize) -> Self {
        Self {
            idle_ttl,
            max_idle,
            entries: StdMutex::new(HashMap::new()),
            next_generation: AtomicU64::new(1),
            shutdown_coordinator: StdMutex::new(None),
        }
    }

    /// 绑定宿主停机协调器：确保 `ZeroFlowZpfHost::shutdown` 之前主动关闭全部存活热会话，零 30s 排空等待。
    pub fn attach_shutdown_coordinator(
        self: &Arc<Self>,
        coord: Arc<zf_host::ShutdownCoordinator>,
    ) {
        *self
            .shutdown_coordinator
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&coord));
        let weak_pool = Arc::downgrade(self);
        coord.register_hook(move || async move {
            if let Some(pool) = weak_pool.upgrade() {
                let _ = pool.close_all().await;
            }
        });
    }

    pub fn idle_ttl(&self) -> Duration {
        self.idle_ttl
    }

    pub fn max_idle(&self) -> usize {
        self.max_idle
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 命中同指纹存活会话则零冷启复用；指纹变化、标记延迟重启或已死亡时平滑关闭旧句柄并新建会话。
    pub async fn acquire_or_open<Fut>(
        &self,
        key: SessionPoolKey,
        fingerprint: String,
        opener: Fut,
    ) -> Result<PooledSessionHandle, String>
    where
        Fut: Future<Output = Result<AgentSession, String>>,
    {
        self.acquire_or_open_with_attachments(
            key,
            fingerprint,
            SessionOpenAttachments::default(),
            opener,
        )
        .await
    }

    /// 带受管生命周期资源（`stage_dir`、`TokenRevokeGuard`、初始选项快照）获取或打开热会话。
    pub async fn acquire_or_open_with_attachments<Fut>(
        &self,
        key: SessionPoolKey,
        fingerprint: String,
        attachments: SessionOpenAttachments,
        opener: Fut,
    ) -> Result<PooledSessionHandle, String>
    where
        Fut: Future<Output = Result<AgentSession, String>>,
    {
        struct ExistingCandidate {
            generation: u64,
            fingerprint_matches: bool,
            pending_restart: bool,
            stream_ended: bool,
            session: Arc<AgentSession>,
            dispatcher: Arc<PoolEventDispatcher>,
            token_id: Option<String>,
            stage_dir: Option<PathBuf>,
        }

        let existing = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&key) {
                if entry.busy {
                    return Err(format!(
                        "热会话 `{}:{}:{}` 正在执行中，无法并发复用或重建",
                        key.flow_id, key.channel_scope, key.runtime_id
                    ));
                }
                // 先在锁内占住 busy 位，防止并发 Idle Reaper 在 health_check 期间误回收
                entry.busy = true;
                Some(ExistingCandidate {
                    generation: entry.generation,
                    fingerprint_matches: entry.stage_fingerprint == fingerprint,
                    pending_restart: entry.pending_restart,
                    stream_ended: entry.dispatcher.is_stream_ended(),
                    session: Arc::clone(&entry.session),
                    dispatcher: Arc::clone(&entry.dispatcher),
                    token_id: entry.token_id.clone(),
                    stage_dir: entry.stage_dir.clone(),
                })
            } else {
                None
            }
        };

        struct BusyClaimGuard<'a> {
            entries: &'a StdMutex<HashMap<SessionPoolKey, PooledSessionEntry>>,
            key: SessionPoolKey,
            generation: u64,
            armed: bool,
        }
        impl Drop for BusyClaimGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&self.key) {
                    if entry.generation == self.generation {
                        entry.busy = false;
                    }
                }
            }
        }

        if let Some(cand) = existing {
            let mut claim_guard = BusyClaimGuard {
                entries: &self.entries,
                key: key.clone(),
                generation: cand.generation,
                armed: true,
            };
            if cand.fingerprint_matches && !cand.pending_restart && !cand.stream_ended {
                let healthy = matches!(
                    tokio::time::timeout(
                        SESSION_RPC_TIMEOUT,
                        cand.session.health_check(InvokeOpts::default()),
                    )
                    .await,
                    Ok(Ok(health)) if health.alive && !health.busy
                );
                if healthy {
                    let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(&key) {
                        if entry.generation == cand.generation {
                            claim_guard.armed = false;
                            entry.last_active_at = Instant::now();
                            entry.bound_vendor_session_id =
                                entry.dispatcher.bound_vendor_session_id();
                            return Ok(PooledSessionHandle {
                                key,
                                generation: cand.generation,
                                stage_fingerprint: fingerprint,
                                reused: true,
                                session: cand.session,
                                token_id: cand.token_id,
                                stage_dir: cand.stage_dir,
                                dispatcher: cand.dispatcher,
                            });
                        }
                    }
                }
            }

            // 指纹变化、挂起延迟重启、底层断流或不健康：在空闲态平滑关闭旧句柄后再重建
            claim_guard.armed = false;
            let removed = {
                let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .get(&key)
                    .is_some_and(|e| e.generation == cand.generation)
                {
                    guard.remove(&key)
                } else {
                    None
                }
            };
            if let Some(old_entry) = removed {
                close_session_gracefully(&old_entry.session).await;
                drop(old_entry);
            }
        }

        let session = Arc::new(opener.await?);
        let rx = match tokio::time::timeout(
            Duration::from_secs(30),
            session.events(InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(rx)) => rx,
            Ok(Err(err)) => {
                close_session_gracefully(&session).await;
                return Err(format!("订阅热会话事件流失败: {err}"));
            }
            Err(_) => {
                close_session_gracefully(&session).await;
                return Err("订阅热会话事件流超时".to_string());
            }
        };

        let dispatcher = PoolEventDispatcher::new(attachments.initial_bound_session_id.clone());
        let pump_dispatcher = Arc::clone(&dispatcher);
        let pump_handle = tokio::spawn(async move {
            let mut rx = rx;
            loop {
                match rx.recv().await {
                    Some(Ok(ev)) => {
                        let is_ended = matches!(ev, AgentEvent::SessionEnded(_));
                        pump_dispatcher.push_event(ev, is_ended);
                        if is_ended {
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        pump_dispatcher.push_error(err.to_string());
                        break;
                    }
                    None => break,
                }
            }
            pump_dispatcher.mark_closed();
        });

        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        let token_id = attachments.token_id.clone();
        let stage_dir = attachments.stage_dir.clone();
        let entry = PooledSessionEntry {
            session: Arc::clone(&session),
            generation,
            stage_fingerprint: fingerprint.clone(),
            active_turn_id: None,
            pending_restart: false,
            busy: true,
            last_active_at: Instant::now(),
            bound_vendor_session_id: attachments.initial_bound_session_id,
            token_id: token_id.clone(),
            stage_dir: stage_dir.clone(),
            applied_options: attachments.applied_options,
            _resource_guard: attachments.resource_guard,
            dispatcher: Arc::clone(&dispatcher),
            _pump_abort: AbortOnDrop(pump_handle.abort_handle()),
        };

        let replaced = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), entry)
        };
        if let Some(old_entry) = replaced {
            close_session_gracefully(&old_entry.session).await;
            drop(old_entry);
        }

        Ok(PooledSessionHandle {
            key,
            generation,
            stage_fingerprint: fingerprint,
            reused: false,
            session,
            token_id,
            stage_dir,
            dispatcher,
        })
    }

    /// 查询指定热会话当前运行中的回合 ID（空闲或不存在时返回 `None`）。
    pub fn active_turn_id(&self, key: &SessionPoolKey) -> Option<String> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .and_then(|e| e.active_turn_id.clone())
    }

    /// 记录指定代际会话已启动新回合。
    pub fn mark_turn_started(&self, key: &SessionPoolKey, generation: u64, turn_id: String) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(key) {
            if entry.generation == generation {
                entry.active_turn_id = Some(turn_id);
                entry.busy = true;
                entry.last_active_at = Instant::now();
            }
        }
    }

    async fn finish_turn_inner(
        &self,
        key: &SessionPoolKey,
        expected_gen: Option<u64>,
        now: Instant,
    ) -> bool {
        let to_close = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let should_remove = match guard.get_mut(key) {
                Some(entry) => {
                    if expected_gen.is_some_and(|g| entry.generation != g) {
                        return false;
                    }
                    entry.busy = false;
                    entry.active_turn_id = None;
                    entry.last_active_at = now;
                    entry.bound_vendor_session_id = entry.dispatcher.bound_vendor_session_id();
                    entry.pending_restart || entry.dispatcher.is_stream_ended()
                }
                None => return false,
            };
            if should_remove {
                guard.remove(key)
            } else {
                None
            }
        };
        if let Some(entry) = to_close {
            close_session_gracefully(&entry.session).await;
            drop(entry);
            return true;
        }
        false
    }

    /// 将指定池键的会话标记为空闲；若已挂起 `pending_restart` 或流已结束，则立即平滑回收关闭。
    pub async fn mark_idle(&self, key: &SessionPoolKey, now: Instant) -> bool {
        self.finish_turn_inner(key, None, now).await
    }

    /// 指定代际回合完成收口；仅当当前池项代际匹配时置为空闲并处理 `pending_restart`。
    pub async fn finish_turn(
        &self,
        key: &SessionPoolKey,
        generation: u64,
        now: Instant,
    ) -> bool {
        self.finish_turn_inner(key, Some(generation), now).await
    }

    /// 向存活热会话下发动态选项补丁：
    /// - `AppliedLive` / `ApplyOnNextTurn`：立即更新快照，零重启；
    /// - `RequiresRestart`：空闲时立即关闭摘除；运行中置 `pending_restart = true` 延迟到回合结束重建。
    pub async fn apply_options(
        &self,
        key: &SessionPoolKey,
        patch: OptionPatch,
    ) -> Result<OptionUpdateOutcome, String> {
        let target = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(key)
                .map(|e| (e.generation, Arc::clone(&e.session)))
        };
        let Some((generation, session)) = target else {
            return Ok(OptionUpdateOutcome::ApplyOnNextTurn);
        };

        let outcome = match tokio::time::timeout(
            Duration::from_secs(15),
            session.update_options(patch.clone(), InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(WitResult::Ok(outcome))) => outcome,
            Ok(Ok(WitResult::Err(err))) => return Err(err),
            Ok(Err(err)) => return Err(err.to_string()),
            Err(_) => return Err("更新热会话选项超时".to_string()),
        };

        match outcome {
            OptionUpdateOutcome::AppliedLive | OptionUpdateOutcome::ApplyOnNextTurn => {
                let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(key) {
                    if entry.generation == generation {
                        if let Some(applied) = entry.applied_options.as_mut() {
                            applied.apply_patch(&patch);
                        }
                    }
                }
                Ok(outcome)
            }
            OptionUpdateOutcome::RequiresRestart => {
                let to_close = {
                    let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                    let should_remove = match guard.get_mut(key) {
                        Some(entry) if entry.generation == generation => {
                            if entry.busy {
                                entry.pending_restart = true;
                                false
                            } else {
                                true
                            }
                        }
                        _ => false,
                    };
                    if should_remove {
                        guard.remove(key)
                    } else {
                        None
                    }
                };
                if let Some(entry) = to_close {
                    close_session_gracefully(&entry.session).await;
                    drop(entry);
                }
                Ok(OptionUpdateOutcome::RequiresRestart)
            }
        }
    }

    /// 若目标槽位存在空闲会话且其已生效选项与新 `SessionOpenSpec` 存在差异，则先尝试动态热切。
    pub async fn sync_spec_options_if_idle(
        &self,
        key: &SessionPoolKey,
        spec: &SessionOpenSpec,
    ) -> Option<OptionUpdateOutcome> {
        let patch = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get(key)?;
            if entry.busy {
                return None;
            }
            entry.applied_options.as_ref()?.diff_to_open_spec(spec)?
        };
        match self.apply_options(key, patch).await {
            Ok(outcome) => Some(outcome),
            Err(_) => {
                let _ = self.evict_dead(key).await;
                None
            }
        }
    }

    /// 若池中空闲会话绑定的厂商会话 ID 与本次请求不兼容（例如需要全新会话或切换目标会话 ID），先平滑摘除。
    pub async fn evict_if_session_mismatch(
        &self,
        key: &SessionPoolKey,
        requested_resume_session_id: Option<&str>,
    ) -> bool {
        let req = requested_resume_session_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let to_close = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let mismatch = match guard.get(key) {
                Some(entry) if !entry.busy => {
                    let bound = entry
                        .dispatcher
                        .bound_vendor_session_id()
                        .or_else(|| entry.bound_vendor_session_id.clone());
                    let bound_norm = bound.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    bound_norm != req
                }
                _ => false,
            };
            if mismatch {
                guard.remove(key)
            } else {
                None
            }
        };
        if let Some(entry) = to_close {
            close_session_gracefully(&entry.session).await;
            drop(entry);
            return true;
        }
        false
    }

    /// 执行一次确定性空闲巡检（TTL + LRU）；回收前强制 `health_check()`，保护忙碌、待审批与活跃后台任务。
    pub async fn reap_idle_once(&self, now: Instant) -> usize {
        struct IdleCandidate {
            key: SessionPoolKey,
            generation: u64,
            session: Arc<AgentSession>,
            last_active_at: Instant,
            stream_ended: bool,
        }

        let mut candidates: Vec<IdleCandidate> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, e)| !e.busy)
                .map(|(k, e)| IdleCandidate {
                    key: k.clone(),
                    generation: e.generation,
                    session: Arc::clone(&e.session),
                    last_active_at: e.last_active_at,
                    stream_ended: e.dispatcher.is_stream_ended(),
                })
                .collect()
        };

        if candidates.is_empty() {
            return 0;
        }
        candidates.sort_by(|a, b| {
            a.last_active_at
                .cmp(&b.last_active_at)
                .then_with(|| a.key.cmp(&b.key))
        });

        let mut dead_list = Vec::new();
        let mut evictable = Vec::new();
        let mut remaining_idle = candidates.len();

        for cand in candidates {
            if cand.stream_ended {
                dead_list.push(cand);
                continue;
            }
            match tokio::time::timeout(
                SESSION_RPC_TIMEOUT,
                cand.session.health_check(InvokeOpts::default()),
            )
            .await
            {
                Ok(Ok(health)) => {
                    if !health.alive {
                        dead_list.push(cand);
                    } else if health.busy
                        || health.pending_permission_count > 0
                        || health.has_active_background_work
                    {
                        // 活跃任务、待审批卡片或后台子进程（如 Dev Server）绝不误杀
                        continue;
                    } else {
                        evictable.push(cand);
                    }
                }
                _ => {
                    dead_list.push(cand);
                }
            }
        }

        let mut to_reap_keys: Vec<(SessionPoolKey, u64)> = Vec::new();
        // 1. 优先清理已死亡/失联条目
        for cand in dead_list {
            to_reap_keys.push((cand.key, cand.generation));
            remaining_idle = remaining_idle.saturating_sub(1);
        }

        // 2. 按 TTL 清理超期空闲条目，保留未超期的用于第 3 步 LRU 检查
        let mut non_expired = Vec::new();
        for cand in evictable {
            if now.saturating_duration_since(cand.last_active_at) >= self.idle_ttl {
                to_reap_keys.push((cand.key, cand.generation));
                remaining_idle = remaining_idle.saturating_sub(1);
            } else {
                non_expired.push(cand);
            }
        }

        // 3. 若空闲总数仍超出 max_idle，按最久未活跃顺序（LRU）淘汰可回收条目
        for cand in non_expired {
            if remaining_idle <= self.max_idle {
                break;
            }
            to_reap_keys.push((cand.key, cand.generation));
            remaining_idle = remaining_idle.saturating_sub(1);
        }

        if to_reap_keys.is_empty() {
            return 0;
        }

        // 持锁二次校验代际与空闲态，防止并发 acquire_or_open 复用刚检查过的句柄
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (key, gen) in to_reap_keys {
                if guard
                    .get(&key)
                    .is_some_and(|e| e.generation == gen && !e.busy)
                {
                    if let Some(entry) = guard.remove(&key) {
                        out.push(entry);
                    }
                }
            }
            out
        };

        let reaped = removed.len();
        close_entries_concurrently(removed).await;
        reaped
    }

    /// 摘除并尝试关闭故障/失联会话句柄。
    pub async fn evict_dead(&self, key: &SessionPoolKey) -> bool {
        let removed = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(key)
        };
        if let Some(entry) = removed {
            close_session_gracefully(&entry.session).await;
            drop(entry);
            return true;
        }
        false
    }

    /// 按精确代际摘除故障或被中断会话句柄，防止误删已重建的新代际。
    pub async fn evict_generation(&self, key: &SessionPoolKey, generation: u64) -> bool {
        let removed = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if guard.get(key).is_some_and(|e| e.generation == generation) {
                guard.remove(key)
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            close_session_gracefully(&entry.session).await;
            drop(entry);
            return true;
        }
        false
    }

    /// 在同步 `Drop`（例如 Future 被 `timeout`/`select!` 取消）路径中立即摘除指定代际的忙碌槽位，
    /// 并在后台发起 `interrupt_turn(force=true)` 与 `close()`，杜绝槽位永久卡死在 `busy = true`。
    pub fn cancel_and_evict_generation_in_drop(
        &self,
        key: &SessionPoolKey,
        generation: u64,
        turn_id: Option<String>,
    ) -> bool {
        let removed = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if guard.get(key).is_some_and(|e| e.generation == generation) {
                guard.remove(key)
            } else {
                None
            }
        };
        let Some(entry) = removed else {
            return false;
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let coord = self
                .shutdown_coordinator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let task = rt.spawn(async move {
                if let Some(tid) = turn_id {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        entry.session.interrupt_turn(tid, true, InvokeOpts::default()),
                    )
                    .await;
                }
                close_session_gracefully(&entry.session).await;
                drop(entry);
            });
            if let Some(c) = coord {
                c.track_drain_task(task);
            }
        }
        true
    }

    /// 关闭并清理指定工作流下的全部热会话。
    pub async fn close_flow_sessions(&self, flow_id: &str) -> usize {
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<SessionPoolKey> = guard
                .keys()
                .filter(|k| k.flow_id == flow_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k))
                .collect()
        };
        let count = removed.len();
        close_entries_concurrently(removed).await;
        count
    }

    /// 关闭并清理指定工作流与作用域下的全部热会话（例如 `/clear` 或节点中断）。
    pub async fn close_scope(&self, flow_id: &str, channel_scope: &str) -> usize {
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<SessionPoolKey> = guard
                .keys()
                .filter(|k| k.flow_id == flow_id && k.channel_scope == channel_scope)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k))
                .collect()
        };
        let count = removed.len();
        close_entries_concurrently(removed).await;
        count
    }

    /// 仅关闭指定工作流作用域下受污染的运行时热会话（用于回合撤回时保留干净的其他运行时热会话）。
    pub async fn close_scope_runtimes(
        &self,
        flow_id: &str,
        channel_scope: &str,
        runtimes: &HashSet<String>,
    ) -> usize {
        if runtimes.is_empty() {
            return 0;
        }
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<SessionPoolKey> = guard
                .keys()
                .filter(|k| {
                    k.flow_id == flow_id
                        && k.channel_scope == channel_scope
                        && runtimes.contains(&k.runtime_id)
                })
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k))
                .collect()
        };
        let count = removed.len();
        close_entries_concurrently(removed).await;
        count
    }

    /// 关闭池内全部热会话（用于宿主退出清理）。
    pub async fn close_all(&self) -> usize {
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        let count = removed.len();
        close_entries_concurrently(removed).await;
        count
    }

    /// 启动后台空闲巡检任务（默认 60 秒周期），返回可取消守卫。
    pub fn spawn_idle_reaper(pool: Arc<Self>) -> IdleReaperGuard {
        Self::spawn_idle_reaper_with_interval(pool, DEFAULT_REAP_INTERVAL)
    }

    /// 启动自定义周期的后台空闲巡检任务（内部仅持有 `Weak<Self>`，绝不阻止 `WarmSessionPool` 随宿主释放）。
    pub fn spawn_idle_reaper_with_interval(
        pool: Arc<Self>,
        interval: Duration,
    ) -> IdleReaperGuard {
        let weak_pool: Weak<Self> = Arc::downgrade(&pool);
        drop(pool);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let period = interval.max(Duration::from_millis(10));
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // 跳过首次零延迟触发
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                        let Some(pool) = weak_pool.upgrade() else {
                            break;
                        };
                        let _ = pool.reap_idle_once(Instant::now()).await;
                    }
                }
            }
        });
        IdleReaperGuard {
            stop_tx,
            abort: task.abort_handle(),
        }
    }
}

async fn close_entries_concurrently(entries: Vec<PooledSessionEntry>) {
    if entries.is_empty() {
        return;
    }
    let mut join_set = tokio::task::JoinSet::new();
    for entry in entries {
        join_set.spawn(async move {
            close_session_gracefully(&entry.session).await;
            drop(entry);
        });
    }
    while join_set.join_next().await.is_some() {}
}

/// 判断环境变量键是否属于单次装配生成的易变路径或临时令牌，不参与隔离指纹比对。
fn is_ephemeral_env_key(key: &str) -> bool {
    matches!(
        key,
        "ZF_RUN_TOKEN"
            | "ZF_STAGE_DIR"
            | "ZF_SKILLS_DIR"
            | "ZF_EXECENV_DIR"
            | "ZF_CONTEXT_MANIFEST"
    )
}

fn normalize_stage_prefix<'a>(raw: &'a str, stage_dir: &str) -> Cow<'a, str> {
    if stage_dir.is_empty() || !raw.contains(stage_dir) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(raw.replace(stage_dir, "<stage_dir>"))
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(v) => {
            hasher.update(&[1]);
            hash_str(hasher, v);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

fn mcp_transport_tag(t: McpTransport) -> u8 {
    match t {
        McpTransport::Stdio => 1,
        McpTransport::Http => 2,
        McpTransport::Sse => 3,
    }
}

fn hook_event_tag(ev: HookEventKind) -> u8 {
    match ev {
        HookEventKind::PreToolUse => 1,
        HookEventKind::PostToolUse => 2,
        HookEventKind::SessionStart => 3,
        HookEventKind::PreCompact => 4,
    }
}

/// 计算 `SessionOpenSpec` 的确定性隔离指纹（BLAKE3 十六进制串）。
///
/// 覆盖：`cwd`、`binary_path`、`extra_args`、`mcp_servers`、`hooks`、`skill_roots`、
/// `tool_policy`、`system_prompt` 与关键 `env`；自动归一化单轮随机 `stage_dir` 前缀与临时令牌键，
/// 确保多轮同配置对话稳定命中热复用，同时任何核心隔离配置变化必然触发平滑重建。
pub fn compute_stage_fingerprint(spec: &SessionOpenSpec) -> String {
    let mut hasher = blake3::Hasher::new();
    let stage_dir = spec.stage_dir.as_str();

    hash_str(&mut hasher, "v1:cwd");
    hash_str(&mut hasher, &spec.cwd);

    hash_str(&mut hasher, "v1:binary");
    hash_opt_str(&mut hasher, spec.binary_path.as_deref());

    hash_str(&mut hasher, "v1:extra_args");
    hasher.update(&(spec.extra_args.len() as u64).to_le_bytes());
    for arg in &spec.extra_args {
        hash_str(&mut hasher, arg);
    }

    // MCP Servers：按规范键排序，过滤单轮临时环境变量
    hash_str(&mut hasher, "v1:mcp");
    let mut mcps: Vec<_> = spec.mcp_servers.iter().collect();
    mcps.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| mcp_transport_tag(a.transport).cmp(&mcp_transport_tag(b.transport)))
            .then_with(|| a.command.cmp(&b.command))
            .then_with(|| a.url.cmp(&b.url))
            .then_with(|| a.args.cmp(&b.args))
            .then_with(|| a.priority.cmp(&b.priority))
    });
    hasher.update(&(mcps.len() as u64).to_le_bytes());
    for m in mcps {
        hash_str(&mut hasher, &m.id);
        hasher.update(&[mcp_transport_tag(m.transport), u8::from(m.priority)]);
        hash_opt_str(&mut hasher, m.command.as_deref());
        hasher.update(&(m.args.len() as u64).to_le_bytes());
        for a in &m.args {
            hash_str(&mut hasher, a);
        }
        hash_opt_str(&mut hasher, m.url.as_deref());
        let mut headers: Vec<_> = m.headers.iter().collect();
        headers.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.value.cmp(&b.value)));
        hasher.update(&(headers.len() as u64).to_le_bytes());
        for h in headers {
            hash_str(&mut hasher, &h.key);
            hash_str(&mut hasher, &h.value);
        }
        let mut menv: Vec<_> = m
            .env
            .iter()
            .filter(|kv| !is_ephemeral_env_key(&kv.key))
            .collect();
        menv.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.value.cmp(&b.value)));
        hasher.update(&(menv.len() as u64).to_le_bytes());
        for kv in menv {
            hash_str(&mut hasher, &kv.key);
            hash_str(&mut hasher, &normalize_stage_prefix(&kv.value, stage_dir));
        }
    }

    // Hooks：规范排序
    hash_str(&mut hasher, "v1:hooks");
    let mut hooks: Vec<_> = spec.hooks.iter().collect();
    hooks.sort_by(|a, b| {
        hook_event_tag(a.event)
            .cmp(&hook_event_tag(b.event))
            .then_with(|| a.matcher.cmp(&b.matcher))
            .then_with(|| a.command.cmp(&b.command))
            .then_with(|| a.args.cmp(&b.args))
            .then_with(|| a.timeout_secs.cmp(&b.timeout_secs))
    });
    hasher.update(&(hooks.len() as u64).to_le_bytes());
    for h in hooks {
        hasher.update(&[hook_event_tag(h.event)]);
        hash_opt_str(&mut hasher, h.matcher.as_deref());
        hash_str(&mut hasher, &h.command);
        hasher.update(&(h.args.len() as u64).to_le_bytes());
        for a in &h.args {
            hash_str(&mut hasher, a);
        }
        hasher.update(&h.timeout_secs.to_le_bytes());
    }

    // Skill Roots：归一化 stage_dir 前缀并在位于 stage_dir 内时纳入已打包技能子目录名
    hash_str(&mut hasher, "v1:skills");
    let mut skill_items: Vec<(String, String, String, Vec<String>)> = spec
        .skill_roots
        .iter()
        .map(|s| {
            let norm_root = normalize_stage_prefix(&s.root_dir, stage_dir).into_owned();
            let norm_plugin = normalize_stage_prefix(&s.plugin_dir, stage_dir).into_owned();
            let mut bundled_dirs = Vec::new();
            if !stage_dir.is_empty() && s.root_dir.starts_with(stage_dir) {
                if let Ok(entries) = std::fs::read_dir(Path::new(&s.root_dir)) {
                    for entry in entries.flatten() {
                        if let Some(name) = entry.file_name().to_str() {
                            bundled_dirs.push(name.to_string());
                        }
                    }
                    bundled_dirs.sort();
                }
            }
            (s.id.clone(), norm_root, norm_plugin, bundled_dirs)
        })
        .collect();
    skill_items.sort();
    hasher.update(&(skill_items.len() as u64).to_le_bytes());
    for (id, root, plugin, dirs) in skill_items {
        hash_str(&mut hasher, &id);
        hash_str(&mut hasher, &root);
        hash_str(&mut hasher, &plugin);
        hasher.update(&(dirs.len() as u64).to_le_bytes());
        for d in dirs {
            hash_str(&mut hasher, &d);
        }
    }

    // Tool Policy
    hash_str(&mut hasher, "v1:tool_policy");
    hasher.update(&[
        u8::from(spec.tool_policy.allow_shell),
        u8::from(spec.tool_policy.allow_file_write),
    ]);
    hash_str(&mut hasher, &spec.tool_policy.zf_bin_path);
    let mut allowed = spec.tool_policy.allowed_tools.clone();
    allowed.sort();
    hasher.update(&(allowed.len() as u64).to_le_bytes());
    for t in &allowed {
        hash_str(&mut hasher, t);
    }
    let mut disallowed = spec.tool_policy.disallowed_tools.clone();
    disallowed.sort();
    hasher.update(&(disallowed.len() as u64).to_le_bytes());
    for t in &disallowed {
        hash_str(&mut hasher, t);
    }

    // System Prompt（归一化 stage_dir 路径引用）
    hash_str(&mut hasher, "v1:system_prompt");
    hash_str(
        &mut hasher,
        &normalize_stage_prefix(&spec.system_prompt, stage_dir),
    );

    // 关键环境变量（过滤单轮临时令牌与暂存路径）
    hash_str(&mut hasher, "v1:env");
    let mut env_pairs: Vec<_> = spec
        .env
        .iter()
        .filter(|kv| !is_ephemeral_env_key(&kv.key))
        .collect();
    env_pairs.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.value.cmp(&b.value)));
    hasher.update(&(env_pairs.len() as u64).to_le_bytes());
    for kv in env_pairs {
        hash_str(&mut hasher, &kv.key);
        hash_str(&mut hasher, &normalize_stage_prefix(&kv.value, stage_dir));
    }

    hasher.finalize().to_hex().to_string()
}

async fn close_session_gracefully(session: &AgentSession) {
    let _ = tokio::time::timeout(SESSION_RPC_TIMEOUT, session.close(InvokeOpts::default())).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicUsize};
    use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
    use zf_contracts::zeroflow_runtime::types::{
        AttachmentItem, EnvPair, HookSpec, McpServerSpec, PermissionReply, SessionHealth,
        SkillRootSpec, TextChunkEvent, ToolPolicySpec, TurnRequest, TurnTerminalEvent,
    };
    use zpf_sdk::contract::TypedSender;

    #[derive(Clone)]
    struct MockSessionControl {
        alive: Arc<AtomicBool>,
        busy: Arc<AtomicBool>,
        has_background_work: Arc<AtomicBool>,
        pending_permissions: Arc<AtomicU32>,
        update_outcome: Arc<StdMutex<OptionUpdateOutcome>>,
        close_count: Arc<AtomicUsize>,
        events_open_count: Arc<AtomicUsize>,
        turn_seq: Arc<AtomicU64>,
        event_tx: Arc<StdMutex<Option<mpsc::UnboundedSender<AgentEvent>>>>,
    }

    impl MockSessionControl {
        fn new(outcome: OptionUpdateOutcome) -> (Self, mpsc::UnboundedReceiver<AgentEvent>) {
            let (tx, rx) = mpsc::unbounded_channel();
            (
                Self {
                    alive: Arc::new(AtomicBool::new(true)),
                    busy: Arc::new(AtomicBool::new(false)),
                    has_background_work: Arc::new(AtomicBool::new(false)),
                    pending_permissions: Arc::new(AtomicU32::new(0)),
                    update_outcome: Arc::new(StdMutex::new(outcome)),
                    close_count: Arc::new(AtomicUsize::new(0)),
                    events_open_count: Arc::new(AtomicUsize::new(0)),
                    turn_seq: Arc::new(AtomicU64::new(0)),
                    event_tx: Arc::new(StdMutex::new(Some(tx))),
                },
                rx,
            )
        }

        fn emit(&self, ev: AgentEvent) {
            if let Some(tx) = self.event_tx.lock().unwrap().as_ref() {
                let _ = tx.send(ev);
            }
        }
    }

    struct MockWarmSession {
        ctrl: MockSessionControl,
        event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
        session_id: String,
    }

    #[zpf_sdk::async_trait]
    impl AgentSessionResource for MockWarmSession {
        async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
            self.ctrl.events_open_count.fetch_add(1, Ordering::SeqCst);
            let rx = self.event_rx.lock().unwrap().take();
            let sid = self.session_id.clone();
            out.accept();
            tokio::spawn(async move {
                let _ = out.send(&AgentEvent::SessionBound(sid)).await;
                if let Some(mut rx) = rx {
                    while let Some(ev) = rx.recv().await {
                        if out.send(&ev).await.is_err() {
                            break;
                        }
                    }
                }
                let _ = out.end();
            });
            Ok(())
        }

        async fn start_turn(
            &self,
            turn: TurnRequest,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            let seq = self.ctrl.turn_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let turn_id = format!("turn-{seq}");
            self.ctrl.emit(AgentEvent::TurnStarted(turn_id.clone()));
            self.ctrl.emit(AgentEvent::TextDelta(TextChunkEvent {
                turn_id: turn_id.clone(),
                subagent_id: None,
                delta: format!("reply:{}:{turn_id}", turn.prompt),
            }));
            self.ctrl.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                turn_id: turn_id.clone(),
                summary: Some(format!("done:{turn_id}")),
                error: None,
                interrupted: false,
            }));
            Ok(WitResult::Ok(turn_id))
        }

        async fn steer_turn(
            &self,
            _turn_id: String,
            _message: String,
            _attachments: Vec<AttachmentItem>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn interrupt_turn(
            &self,
            _turn_id: String,
            _force: bool,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn respond_permission(
            &self,
            _request_id: String,
            _reply: PermissionReply,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn respond_user_input(
            &self,
            _request_id: String,
            _answers_json: String,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn update_options(
            &self,
            _patch: OptionPatch,
        ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
            let outcome = *self.ctrl.update_outcome.lock().unwrap();
            Ok(WitResult::Ok(outcome))
        }

        async fn compact(
            &self,
            _instructions: Option<String>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn stop_subagent(
            &self,
            _subagent_id: String,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
            Ok(SessionHealth {
                alive: self.ctrl.alive.load(Ordering::SeqCst),
                busy: self.ctrl.busy.load(Ordering::SeqCst),
                has_active_background_work: self.ctrl.has_background_work.load(Ordering::SeqCst),
                pending_permission_count: self.ctrl.pending_permissions.load(Ordering::SeqCst),
            })
        }

        async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
            self.ctrl.close_count.fetch_add(1, Ordering::SeqCst);
            self.ctrl.alive.store(false, Ordering::SeqCst);
            if let Some(tx) = self.ctrl.event_tx.lock().unwrap().take() {
                let _ = tx.send(AgentEvent::SessionEnded(None));
            }
            Ok(WitResult::Ok(()))
        }
    }

    fn spawn_mock_session(
        opens: &Arc<AtomicUsize>,
        outcome: OptionUpdateOutcome,
        bg_work: bool,
    ) -> (AgentSession, MockSessionControl) {
        let idx = opens.fetch_add(1, Ordering::SeqCst) + 1;
        let (ctrl, rx) = MockSessionControl::new(outcome);
        ctrl.has_background_work.store(bg_work, Ordering::SeqCst);
        let session = AgentSession::local(MockWarmSession {
            ctrl: ctrl.clone(),
            event_rx: StdMutex::new(Some(rx)),
            session_id: format!("mock-sess-{idx}"),
        });
        (session, ctrl)
    }

    fn sample_open_spec() -> SessionOpenSpec {
        SessionOpenSpec {
            cwd: "/workspace/demo".into(),
            stage_dir: "/tmp/zf-stage-1".into(),
            model: "claude-sonnet-4-5".into(),
            reasoning_effort: Some("medium".into()),
            permission_mode: Some("default".into()),
            interaction_mode: InteractionMode::Default,
            extra_options: Vec::new(),
            binary_path: Some("/usr/local/bin/claude".into()),
            extra_args: vec!["--flag".into()],
            system_prompt: "系统提示，路径 /tmp/zf-stage-1/skills/SKILL.md".into(),
            env: vec![
                EnvPair {
                    key: "ANTHROPIC_API_KEY".into(),
                    value: "k1".into(),
                },
                EnvPair {
                    key: "ZF_RUN_TOKEN".into(),
                    value: "tok-ephemeral-1".into(),
                },
                EnvPair {
                    key: "ZF_STAGE_DIR".into(),
                    value: "/tmp/zf-stage-1".into(),
                },
            ],
            mcp_servers: vec![McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/usr/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: Vec::new(),
                env: vec![EnvPair {
                    key: "ZF_RUN_TOKEN".into(),
                    value: "tok-ephemeral-1".into(),
                }],
                priority: true,
            }],
            hooks: vec![HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("*".into()),
                command: "/usr/bin/zf".into(),
                args: vec!["hook".into(), "pre-tool".into()],
                timeout_secs: 5,
            }],
            skill_roots: vec![SkillRootSpec {
                id: "zeroflow-skills".into(),
                root_dir: "/tmp/zf-stage-1/skills/flat".into(),
                plugin_dir: "/tmp/zf-stage-1/skills/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec!["Read".into(), "Bash".into()],
                disallowed_tools: vec!["AskUserQuestion".into()],
                zf_bin_path: "/usr/bin/zf".into(),
            },
            resume_session_id: None,
        }
    }

    #[test]
    fn compute_stage_fingerprint_is_deterministic_and_sensitive_to_isolation_changes() {
        let base = sample_open_spec();
        let fp_base = compute_stage_fingerprint(&base);

        // 变更易变 temp stage_dir、ZF_RUN_TOKEN 与重排 env / allowed_tools 不应破坏指纹命中
        let mut same_logical = base.clone();
        same_logical.stage_dir = "/tmp/zf-stage-2".into();
        same_logical.system_prompt = "系统提示，路径 /tmp/zf-stage-2/skills/SKILL.md".into();
        same_logical.skill_roots[0].root_dir = "/tmp/zf-stage-2/skills/flat".into();
        same_logical.skill_roots[0].plugin_dir = "/tmp/zf-stage-2/skills/plugin".into();
        same_logical.env.reverse();
        for kv in &mut same_logical.env {
            if kv.key == "ZF_RUN_TOKEN" {
                kv.value = "tok-ephemeral-2".into();
            } else if kv.key == "ZF_STAGE_DIR" {
                kv.value = "/tmp/zf-stage-2".into();
            }
        }
        same_logical.mcp_servers[0].env[0].value = "tok-ephemeral-2".into();
        same_logical.tool_policy.allowed_tools.reverse();
        same_logical.resume_session_id = Some("vendor-sess-99".into());
        same_logical.model = "claude-opus-4-6".into();
        assert_eq!(
            compute_stage_fingerprint(&same_logical),
            fp_base,
            "易变临时路径/令牌与动态选项变化不应改变 stage_fingerprint"
        );

        // 任意核心隔离配置变动均应改变指纹
        let mut diff_cwd = base.clone();
        diff_cwd.cwd = "/workspace/other".into();
        assert_ne!(compute_stage_fingerprint(&diff_cwd), fp_base);

        let mut diff_bin = base.clone();
        diff_bin.binary_path = Some("/opt/claude".into());
        assert_ne!(compute_stage_fingerprint(&diff_bin), fp_base);

        let mut diff_mcp = base.clone();
        diff_mcp.mcp_servers.clear();
        assert_ne!(compute_stage_fingerprint(&diff_mcp), fp_base);

        let mut diff_hook = base.clone();
        diff_hook.hooks.clear();
        assert_ne!(compute_stage_fingerprint(&diff_hook), fp_base);

        let mut diff_policy = base.clone();
        diff_policy.tool_policy.allow_shell = false;
        assert_ne!(compute_stage_fingerprint(&diff_policy), fp_base);

        let mut diff_prompt = base.clone();
        diff_prompt.system_prompt = "新系统提示词".into();
        assert_ne!(compute_stage_fingerprint(&diff_prompt), fp_base);

        let mut diff_env = base.clone();
        diff_env.env[0].value = "k2".into();
        assert_ne!(compute_stage_fingerprint(&diff_env), fp_base);
    }

    #[tokio::test]
    async fn warm_pool_reuses_same_fingerprint_and_protects_background_work_from_reaping() {
        let pool = WarmSessionPool::new(Duration::from_secs(600), 2);
        let key1 = SessionPoolKey::new("f1", "orchestrator", "claude-code");
        let opens = Arc::new(AtomicUsize::new(0));
        let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        let opens_1 = Arc::clone(&opens);
        let ctrl_slot_1 = Arc::clone(&ctrl_slot);
        let h1 = pool
            .acquire_or_open(key1.clone(), "fp-a".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *ctrl_slot_1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
        assert!(!h1.reused);
        pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900))
            .await;

        // 同指纹第二次获取应零冷启复用
        let opens_2 = Arc::clone(&opens);
        let h2 = pool
            .acquire_or_open(key1.clone(), "fp-a".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
            .unwrap();
        assert!(h2.reused);
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        assert_eq!(h1.generation, h2.generation);

        // 活跃后台服务绝不被 Idle Reaper 误杀
        let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
        ctrl.has_background_work.store(true, Ordering::SeqCst);
        pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900))
            .await;
        assert_eq!(pool.reap_idle_once(Instant::now()).await, 0);
        assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 0);

        // 后台服务结束后正常回收
        ctrl.has_background_work.store(false, Ordering::SeqCst);
        assert_eq!(pool.reap_idle_once(Instant::now()).await, 1);
        assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 1);
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn warm_pool_rebuilds_cleanly_when_stage_fingerprint_changes() {
        let pool = WarmSessionPool::default();
        let key = SessionPoolKey::new("f-fp", "orchestrator", "claude-code");
        let opens = Arc::new(AtomicUsize::new(0));
        let first_ctrl: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        let opens_1 = Arc::clone(&opens);
        let ctrl_1 = Arc::clone(&first_ctrl);
        let h1 = pool
            .acquire_or_open(key.clone(), "fp-v1".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *ctrl_1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
        pool.mark_idle(&key, Instant::now()).await;

        let opens_2 = Arc::clone(&opens);
        let h2 = pool
            .acquire_or_open(key.clone(), "fp-v2".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
            .unwrap();

        assert!(!h2.reused);
        assert_ne!(h1.generation, h2.generation);
        assert_eq!(opens.load(Ordering::SeqCst), 2);
        assert_eq!(
            first_ctrl
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .close_count
                .load(Ordering::SeqCst),
            1,
            "指纹变更重建前必须平滑关闭旧句柄"
        );
    }

    #[tokio::test]
    async fn warm_pool_defers_requires_restart_while_busy_and_closes_when_idle() {
        let pool = WarmSessionPool::default();
        let key = SessionPoolKey::new("f-opt", "orchestrator", "agy");
        let opens = Arc::new(AtomicUsize::new(0));
        let ctrl_1_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        let opens_1 = Arc::clone(&opens);
        let c1 = Arc::clone(&ctrl_1_slot);
        let h1 = pool
            .acquire_or_open(key.clone(), "fp-opt".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::RequiresRestart, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();

        let patch = OptionPatch {
            model: None,
            reasoning_effort: None,
            permission_mode: Some("dangerously-skip-permissions".into()),
            interaction_mode: None,
            extra_options: Vec::new(),
        };

        // 忙碌状态下返回 RequiresRestart：不得中途强杀，应延迟到 mark_idle 自动回收
        let outcome = pool.apply_options(&key, patch.clone()).await.unwrap();
        assert_eq!(outcome, OptionUpdateOutcome::RequiresRestart);
        let ctrl1 = ctrl_1_slot.lock().unwrap().clone().unwrap();
        assert_eq!(ctrl1.close_count.load(Ordering::SeqCst), 0);

        // 回合完成进入空闲时自动平滑关闭并摘除
        let recycled = pool.mark_idle(&key, Instant::now()).await;
        assert!(recycled, "挂起 pending_restart 的会话在空闲时应自动回收");
        assert_eq!(ctrl1.close_count.load(Ordering::SeqCst), 1);
        assert!(pool.is_empty());

        // 下一轮获取自动新建第二代句柄
        let opens_2 = Arc::clone(&opens);
        let ctrl_2_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));
        let c2 = Arc::clone(&ctrl_2_slot);
        let h2 = pool
            .acquire_or_open(key.clone(), "fp-opt".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::RequiresRestart, false);
                *c2.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
        assert_ne!(h1.generation, h2.generation);
        pool.mark_idle(&key, Instant::now()).await;

        // 空闲状态下返回 RequiresRestart：立即关闭摘除
        let outcome_idle = pool.apply_options(&key, patch).await.unwrap();
        assert_eq!(outcome_idle, OptionUpdateOutcome::RequiresRestart);
        let ctrl2 = ctrl_2_slot.lock().unwrap().clone().unwrap();
        assert_eq!(ctrl2.close_count.load(Ordering::SeqCst), 1);
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn warm_pool_applies_live_and_next_turn_options_without_restart() {
        let pool = WarmSessionPool::default();
        let key = SessionPoolKey::new("f-live", "orchestrator", "claude-code");
        let opens = Arc::new(AtomicUsize::new(0));
        let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        let opens_1 = Arc::clone(&opens);
        let c1 = Arc::clone(&ctrl_slot);
        let _h1 = pool
            .acquire_or_open(key.clone(), "fp-live".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
        pool.mark_idle(&key, Instant::now()).await;

        let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
        let patch = OptionPatch {
            model: Some("claude-opus-4-6".into()),
            reasoning_effort: Some("high".into()),
            permission_mode: None,
            interaction_mode: None,
            extra_options: Vec::new(),
        };
        assert_eq!(
            pool.apply_options(&key, patch.clone()).await.unwrap(),
            OptionUpdateOutcome::AppliedLive
        );
        *ctrl.update_outcome.lock().unwrap() = OptionUpdateOutcome::ApplyOnNextTurn;
        assert_eq!(
            pool.apply_options(&key, patch).await.unwrap(),
            OptionUpdateOutcome::ApplyOnNextTurn
        );
        assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 0);
        assert_eq!(pool.len(), 1);
    }

    #[tokio::test]
    async fn warm_pool_reaps_by_lru_and_protects_pending_permissions() {
        let pool = WarmSessionPool::new(Duration::from_secs(600), 2);
        let opens = Arc::new(AtomicUsize::new(0));
        let now = Instant::now();

        let k1 = SessionPoolKey::new("f1", "orchestrator", "claude");
        let k2 = SessionPoolKey::new("f2", "orchestrator", "claude");
        let k3 = SessionPoolKey::new("f3", "orchestrator", "claude");

        let mut ctrls = Vec::new();
        for (k, age_secs) in [(&k1, 300u64), (&k2, 200u64), (&k3, 100u64)] {
            let opens_i = Arc::clone(&opens);
            let slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));
            let slot_i = Arc::clone(&slot);
            pool.acquire_or_open(k.clone(), "fp".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_i, OptionUpdateOutcome::AppliedLive, false);
                *slot_i.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
            pool.mark_idle(k, now - Duration::from_secs(age_secs)).await;
            ctrls.push(slot.lock().unwrap().clone().unwrap());
        }

        // 最老的 k1 处于待审批状态，LRU 应跳过 k1 并淘汰次老的 k2
        ctrls[0].pending_permissions.store(1, Ordering::SeqCst);
        let reaped = pool.reap_idle_once(now).await;
        assert_eq!(reaped, 1);
        assert_eq!(ctrls[0].close_count.load(Ordering::SeqCst), 0, "待审批会话绝不可被回收");
        assert_eq!(ctrls[1].close_count.load(Ordering::SeqCst), 1, "应按 LRU 淘汰次老空闲会话 k2");
        assert_eq!(ctrls[2].close_count.load(Ordering::SeqCst), 0, "最新空闲会话 k3 应保留");
        assert_eq!(pool.len(), 2);
    }

    #[tokio::test]
    async fn warm_pool_evicts_dead_and_closes_flow_sessions() {
        let pool = WarmSessionPool::default();
        let opens = Arc::new(AtomicUsize::new(0));
        let k_a = SessionPoolKey::new("flow-1", "orchestrator", "claude");
        let k_b = SessionPoolKey::new("flow-1", "node-a", "codex");
        let k_other = SessionPoolKey::new("flow-2", "orchestrator", "claude");

        for k in [&k_a, &k_b, &k_other] {
            let opens_i = Arc::clone(&opens);
            pool.acquire_or_open(k.clone(), "fp".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens_i, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
            .unwrap();
            pool.mark_idle(k, Instant::now()).await;
        }
        assert_eq!(pool.len(), 3);

        assert!(pool.evict_dead(&k_a).await);
        assert!(!pool.evict_dead(&k_a).await);
        assert_eq!(pool.len(), 2);

        let closed = pool.close_flow_sessions("flow-1").await;
        assert_eq!(closed, 1);
        assert_eq!(pool.len(), 1);
    }

    #[tokio::test]
    async fn warm_pool_multiplexes_single_events_stream_across_sequential_turns() {
        let pool = WarmSessionPool::default();
        let key = SessionPoolKey::new("f-multi", "orchestrator", "claude");
        let opens = Arc::new(AtomicUsize::new(0));
        let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        // 第 1 轮
        let opens_1 = Arc::clone(&opens);
        let c1 = Arc::clone(&ctrl_slot);
        let h1 = pool
            .acquire_or_open(key.clone(), "fp-m".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();

        let mut sub1 = h1.subscribe_events();
        let turn1 = match h1
            .session
            .start_turn(
                TurnRequest {
                    prompt: "hello-1".into(),
                    attachments: Vec::new(),
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(tid) => tid,
            WitResult::Err(e) => panic!("turn 1 failed: {e}"),
        };
        let mut text1 = String::new();
        while let Some(ev) = sub1.recv().await {
            if let PoolSessionEvent::Event(agent_ev) = ev {
                match agent_ev {
                    AgentEvent::TextDelta(c) => text1.push_str(&c.delta),
                    AgentEvent::TurnCompleted(t) if t.turn_id == turn1 => break,
                    _ => {}
                }
            }
        }
        drop(sub1);
        assert_eq!(text1, "reply:hello-1:turn-1");
        assert_eq!(h1.bound_vendor_session_id().as_deref(), Some("mock-sess-1"));
        pool.finish_turn(&key, h1.generation, Instant::now()).await;

        // 第 2 轮复用同一持久 events() 流
        let opens_2 = Arc::clone(&opens);
        let h2 = pool
            .acquire_or_open(key.clone(), "fp-m".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
            .unwrap();
        assert!(h2.reused);
        assert_eq!(h2.generation, h1.generation);
        let mut sub2 = h2.subscribe_events();
        let turn2 = match h2
            .session
            .start_turn(
                TurnRequest {
                    prompt: "hello-2".into(),
                    attachments: Vec::new(),
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(tid) => tid,
            WitResult::Err(e) => panic!("turn 2 failed: {e}"),
        };
        let mut text2 = String::new();
        while let Some(ev) = sub2.recv().await {
            if let PoolSessionEvent::Event(agent_ev) = ev {
                match agent_ev {
                    AgentEvent::TextDelta(c) => text2.push_str(&c.delta),
                    AgentEvent::TurnCompleted(t) if t.turn_id == turn2 => break,
                    _ => {}
                }
            }
        }
        assert_eq!(text2, "reply:hello-2:turn-2");
        let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
        assert_eq!(
            ctrl.events_open_count.load(Ordering::SeqCst),
            1,
            "多轮复用只允许调用一次 events() 持久化事件流"
        );
    }

    #[tokio::test]
    async fn spawn_idle_reaper_stops_cleanly_on_drop() {
        let pool = Arc::new(WarmSessionPool::default());
        let guard = WarmSessionPool::spawn_idle_reaper_with_interval(
            Arc::clone(&pool),
            Duration::from_secs(3600),
        );
        drop(guard);
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn warm_pool_cancel_in_drop_releases_busy_slot_and_mismatch_evicts_stale_binding() {
        let pool = Arc::new(WarmSessionPool::default());
        let key = SessionPoolKey::new("f-cancel", "clarify", "stub");
        let opens = Arc::new(AtomicUsize::new(0));
        let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

        let opens_1 = Arc::clone(&opens);
        let c1 = Arc::clone(&ctrl_slot);
        let h1 = pool
            .acquire_or_open(key.clone(), "fp-c".into(), async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
            .unwrap();
        pool.mark_turn_started(&key, h1.generation, "turn-stalled".into());

        // 模拟调用方 Future 被 timeout 丢弃：同步摘除忙碌槽位，允许下一次立即重新获取
        assert!(pool.cancel_and_evict_generation_in_drop(
            &key,
            h1.generation,
            Some("turn-stalled".into())
        ));
        assert!(pool.is_empty());

        let opens_2 = Arc::clone(&opens);
        let h2 = pool
            .acquire_or_open(key.clone(), "fp-c".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
            .unwrap();
        assert_ne!(h1.generation, h2.generation);
        // 消费一次事件流确保 SessionBound("mock-sess-2") 已落入 dispatcher
        let mut sub = h2.subscribe_events();
        let _ = sub.recv().await;
        drop(sub);
        pool.finish_turn(&key, h2.generation, Instant::now()).await;

        // 相同 resume_session_id 兼容保留，请求 None（FreshFullHandoff）或不同 ID 则摘除防时间倒流
        assert!(!pool.evict_if_session_mismatch(&key, Some("mock-sess-2")).await);
        assert_eq!(pool.len(), 1);
        assert!(pool.evict_if_session_mismatch(&key, None).await);
        assert!(pool.is_empty());
    }
}
