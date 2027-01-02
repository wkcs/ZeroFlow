//! `WarmSessionPool` 热会话进程池：
//! - 按 `(flow_id, channel_scope, runtime_id)` 持有存活的 `AgentSession` 长驻句柄；
//! - 基于 `SessionOpenSpec` 计算确定性 `stage_fingerprint`，同指纹免冷启复用，变更时在空闲态平滑重建；
//! - 单条持久化 `events()` 流由独立泵任务多路复用至多轮连续回合，避免重复打开事件流或丢失早到事件，
//!   且在回合间隙仅缓存会话级事件，阻断上一回合晚到帧串入下一回合；
//! - 支持 `update_options` 热切、清空/回退选项强制重建，以及 `RequiresRestart` 延迟重启；
//! - 后台 Idle Reaper 按默认 10 分钟 TTL 与最多 6 个空闲槽位 LRU 回收，回收前强制 `health_check()`
//!   并在持锁复核期重验 `generation` / `busy` / `last_active_at` / `activity_seq`，保护活跃会话不被误杀。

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
/// 无活跃回合订阅时允许缓存的早到会话级事件上限（例如 `open_session` 后立即可达的 `SessionBound`）。
const PRE_TURN_BUFFER_CAP: usize = 256;
/// 最近关闭记录滑动窗口上限（超过窗口视为发生回绕，保守拒绝对在途 `opener` 入池）。
const RECENT_CLOSES_CAP: usize = 256;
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

/// 将热会话当前已生效动态选项对齐到新 `SessionOpenSpec` 所需的同步计划。
#[derive(Debug, Clone, PartialEq)]
pub enum OptionSyncPlan {
    /// 已生效选项与目标完全一致，无需变更。
    NoOp,
    /// 差异可由 `OptionPatch` 完整表达，可尝试 `update_options` 热切。
    Patch(OptionPatch),
    /// 存在 `OptionPatch` 无法表达的清空或键移除（例如 `permission_mode` / `reasoning_effort` 从 `Some`
    /// 回到 `None`、`model` 从非空清空，或移除了已设置的 `extra_options` 键），必须平滑关闭并重建，
    /// 严禁静默保留旧高权限或旧选项。
    RequiresRebuild,
}

fn norm_opt_str(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// 记录热会话当前已生效的动态选项，用于跨轮比对并决定热切或平滑重建。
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

    /// 计算从当前已生效选项变更到目标 `spec` 所需的同步计划。
    pub fn diff_to_open_spec(&self, target: &SessionOpenSpec) -> OptionSyncPlan {
        let cur_model = self.model.trim();
        let tgt_model = target.model.trim();
        if !cur_model.is_empty() && tgt_model.is_empty() {
            return OptionSyncPlan::RequiresRebuild;
        }
        let model = (cur_model != tgt_model && !tgt_model.is_empty()).then(|| target.model.clone());

        let reasoning_effort = match (
            norm_opt_str(&self.reasoning_effort),
            norm_opt_str(&target.reasoning_effort),
        ) {
            (Some(_), None) => return OptionSyncPlan::RequiresRebuild,
            (cur, Some(tgt)) if cur != Some(tgt) => {
                Some(target.reasoning_effort.clone().unwrap_or_else(|| tgt.to_string()))
            }
            _ => None,
        };

        let permission_mode = match (
            norm_opt_str(&self.permission_mode),
            norm_opt_str(&target.permission_mode),
        ) {
            (Some(_), None) => return OptionSyncPlan::RequiresRebuild,
            (cur, Some(tgt)) if cur != Some(tgt) => {
                Some(target.permission_mode.clone().unwrap_or_else(|| tgt.to_string()))
            }
            _ => None,
        };

        let interaction_mode = (self.interaction_mode != target.interaction_mode)
            .then_some(target.interaction_mode);

        let cur_extra: HashMap<&str, &str> = self
            .extra_options
            .iter()
            .map(|o| (o.id.as_str(), o.value.as_str()))
            .collect();
        let tgt_extra: HashMap<&str, &str> = target
            .extra_options
            .iter()
            .map(|o| (o.id.as_str(), o.value.as_str()))
            .collect();
        if cur_extra.keys().any(|k| !tgt_extra.contains_key(k)) {
            return OptionSyncPlan::RequiresRebuild;
        }
        let extra_options = if cur_extra != tgt_extra {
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
            return OptionSyncPlan::NoOp;
        }
        OptionSyncPlan::Patch(OptionPatch {
            model,
            reasoning_effort,
            clear_reasoning_effort: false,
            permission_mode,
            interaction_mode,
            extra_options,
        })
    }

    pub fn apply_patch(&mut self, patch: &OptionPatch) {
        if let Some(m) = &patch.model {
            self.model = m.clone();
        }
        if patch.clear_reasoning_effort {
            self.reasoning_effort = None;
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
        for opt in &patch.extra_options {
            if let Some(existing) = self.extra_options.iter_mut().find(|o| o.id == opt.id) {
                existing.value = opt.value.clone();
            } else {
                self.extra_options.push(opt.clone());
            }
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

/// 判断事件是否属于允许在回合间隙缓存的会话级元数据/生命周期事件。
/// 回合级事件（`TextDelta`、`ThinkingDelta`、`ToolStarted`、`ToolFinished`、`TurnCompleted`、
/// `TurnFailed`、`Usage` 等）在无活跃回合订阅时直接丢弃，严禁上一回合晚到帧重放污染下一回合。
fn is_session_level_event(ev: &AgentEvent) -> bool {
    matches!(
        ev,
        AgentEvent::SessionBound(_)
            | AgentEvent::SessionEnded(_)
            | AgentEvent::OptionsUpdated(_)
            | AgentEvent::PermissionModesUpdated(_)
            | AgentEvent::CommandsUpdated(_)
            | AgentEvent::CapabilityDegraded(_)
    )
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
        // 无活跃订阅者时，仅缓存会话级事件，丢弃跨回合残留的回合级帧
        if is_session_level_event(&ev) {
            if guard.pre_turn_buffer.len() >= PRE_TURN_BUFFER_CAP {
                guard.pre_turn_buffer.pop_front();
            }
            guard.pre_turn_buffer.push_back(ev);
        }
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

    /// 非阻塞尝试消费一条已入队事件，供 `compact` 等短操作收尾排空缓冲帧。
    pub fn try_recv(&mut self) -> Result<PoolSessionEvent, mpsc::error::TryRecvError> {
        self.rx.try_recv()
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
    /// 单调活跃序号：每次借出、回合开始、归还空闲或选项同步均递增，消除与 `reap_idle_once` 的时钟分辨率 TOCTOU。
    activity_seq: u64,
    bound_vendor_session_id: Option<String>,
    token_id: Option<String>,
    stage_dir: Option<PathBuf>,
    applied_options: Option<AppliedSessionOptions>,
    _resource_guard: Option<Arc<dyn Send + Sync>>,
    dispatcher: Arc<PoolEventDispatcher>,
    _pump_abort: AbortOnDrop,
}

enum CloseTarget {
    All,
    Flow(String),
    Scope {
        flow_id: String,
        channel_scope: String,
    },
    ScopeRuntimes {
        flow_id: String,
        channel_scope: String,
        runtimes: HashSet<String>,
    },
}

impl CloseTarget {
    fn matches(&self, key: &SessionPoolKey) -> bool {
        match self {
            Self::All => true,
            Self::Flow(fid) => key.flow_id == *fid,
            Self::Scope {
                flow_id,
                channel_scope,
            } => key.flow_id == *flow_id && key.channel_scope == *channel_scope,
            Self::ScopeRuntimes {
                flow_id,
                channel_scope,
                runtimes,
            } => {
                key.flow_id == *flow_id
                    && key.channel_scope == *channel_scope
                    && runtimes.contains(&key.runtime_id)
            }
        }
    }
}

struct PoolState {
    entries: HashMap<SessionPoolKey, PooledSessionEntry>,
    recent_closes: VecDeque<(u64, CloseTarget)>,
}

/// 异步路径中持有的 `busy = true` 占坑 RAII 守卫：一旦中途被取消或提前返回，自动归还空闲位。
struct BusyClaimGuard<'a> {
    state: &'a StdMutex<PoolState>,
    key: SessionPoolKey,
    generation: u64,
    armed: bool,
}

impl<'a> BusyClaimGuard<'a> {
    fn new(state: &'a StdMutex<PoolState>, key: SessionPoolKey, generation: u64) -> Self {
        Self {
            state,
            key,
            generation,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for BusyClaimGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(&self.key) {
            if entry.generation == self.generation {
                entry.busy = false;
            }
        }
    }
}

/// 尚未入池的新建 `AgentSession` 取消安全守卫：若在 `events().await` 期间被取消，自动后台发起 `close()`。
struct CloseSessionOnDrop<'a> {
    session: Option<Arc<AgentSession>>,
    coord: &'a StdMutex<Option<Arc<zf_host::ShutdownCoordinator>>>,
}

impl Drop for CloseSessionOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let task = rt.spawn(async move {
                    close_session_gracefully(&session).await;
                });
                if let Some(c) = self.coord.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    c.track_drain_task(task);
                }
            }
        }
    }
}

/// 等待后台关闭任务时的取消保护守卫：一旦调用方 Future 被 `timeout`/`select!` 丢弃，
/// 后台任务保持分离继续执行 `close()`，同时将句柄移交 `ShutdownCoordinator` 供停机前排空。
struct TrackCloseOnCancel<'a> {
    coord: &'a StdMutex<Option<Arc<zf_host::ShutdownCoordinator>>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for TrackCloseOnCancel<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            if !handle.is_finished() {
                if let Some(c) = self.coord.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    c.track_drain_task(handle);
                }
            }
        }
    }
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
    state: StdMutex<PoolState>,
    key_locks: StdMutex<HashMap<SessionPoolKey, Weak<tokio::sync::Mutex<()>>>>,
    close_epoch: AtomicU64,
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
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.record_close_under_lock(&mut guard, CloseTarget::All);
            guard.entries.drain().map(|(_, v)| v).collect()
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
            state: StdMutex::new(PoolState {
                entries: HashMap::new(),
                recent_closes: VecDeque::new(),
            }),
            key_locks: StdMutex::new(HashMap::new()),
            close_epoch: AtomicU64::new(0),
            next_generation: AtomicU64::new(1),
            shutdown_coordinator: StdMutex::new(None),
        }
    }

    fn key_lock(&self, key: &SessionPoolKey) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.key_locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(key).and_then(Weak::upgrade) {
            return existing;
        }
        // 清理已无引用方的弱键，避免长驻守护进程长期累积内存
        guard.retain(|_, w| w.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        guard.insert(key.clone(), Arc::downgrade(&lock));
        lock
    }

    fn record_close_under_lock(&self, state: &mut PoolState, target: CloseTarget) {
        let ep = self.close_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        if state.recent_closes.len() >= RECENT_CLOSES_CAP {
            state.recent_closes.pop_front();
        }
        state.recent_closes.push_back((ep, target));
    }

    fn was_key_closed_since(
        &self,
        state: &PoolState,
        key: &SessionPoolKey,
        epoch_before: u64,
    ) -> bool {
        let epoch_after = self.close_epoch.load(Ordering::SeqCst);
        if epoch_after == epoch_before {
            return false;
        }
        let truncated = state
            .recent_closes
            .front()
            .is_none_or(|(first_ep, _)| *first_ep > epoch_before + 1);
        if truncated {
            return true;
        }
        state
            .recent_closes
            .iter()
            .any(|(ep, target)| *ep > epoch_before && target.matches(key))
    }

    /// 等待已分离的后台关闭任务完成；若当前 Future 被取消，后台任务仍会继续完成 `close()` 并登记到停机协调器。
    pub(crate) async fn await_detached_close(&self, task: tokio::task::JoinHandle<()>) {
        let mut guard = TrackCloseOnCancel {
            coord: &self.shutdown_coordinator,
            handle: Some(task),
        };
        if let Some(ref mut handle) = guard.handle {
            let _ = handle.await;
        }
        guard.handle = None;
    }

    async fn close_entry_safely(&self, entry: PooledSessionEntry) {
        let task = spawn_close_entry(entry);
        self.await_detached_close(task).await;
    }

    async fn close_entries_safely(&self, entries: Vec<PooledSessionEntry>) {
        if entries.is_empty() {
            return;
        }
        let task = spawn_close_entries(entries);
        self.await_detached_close(task).await;
    }

    async fn close_session_safely(&self, session: Arc<AgentSession>) {
        let task = spawn_close_session(session);
        self.await_detached_close(task).await;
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
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 查询指定池键当前存活会话持有的真实 `stage_dir`（不存在或未登记时返回 `None`）。
    pub fn live_stage_dir(&self, key: &SessionPoolKey) -> Option<PathBuf> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(key)
            .and_then(|e| e.stage_dir.clone())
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
    /// 同一 `SessionPoolKey` 的检查与冷启序列由每键异步互斥锁串行化，杜绝并发双开与互相踩杀，
    /// 并通过 `close_epoch` 防止并发关闭期间在途 `opener` 插入孤儿会话。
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

        let _key_guard = self.key_lock(&key).lock_owned().await;

        let (epoch_before, existing) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let epoch = self.close_epoch.load(Ordering::SeqCst);
            let cand = if let Some(entry) = guard.entries.get_mut(&key) {
                if entry.busy {
                    return Err(format!(
                        "热会话 `{}:{}:{}` 正在执行中，无法并发复用或重建",
                        key.flow_id, key.channel_scope, key.runtime_id
                    ));
                }
                // 先在锁内占住 busy 位并递增活跃序号，防止并发 Idle Reaper 在 health_check 期间误回收
                entry.busy = true;
                entry.activity_seq = entry.activity_seq.wrapping_add(1);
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
            };
            (epoch, cand)
        };

        if let Some(cand) = existing {
            let mut claim_guard = BusyClaimGuard::new(&self.state, key.clone(), cand.generation);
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
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.entries.get_mut(&key) {
                        if entry.generation == cand.generation {
                            claim_guard.disarm();
                            entry.last_active_at = Instant::now();
                            entry.activity_seq = entry.activity_seq.wrapping_add(1);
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

            // 指纹变化、挂起延迟重启、底层断流或不健康：在空闲态平滑关闭旧句柄后再重建（取消安全）
            let close_task = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let removed = if guard
                    .entries
                    .get(&key)
                    .is_some_and(|e| e.generation == cand.generation)
                {
                    guard.entries.remove(&key)
                } else {
                    None
                };
                claim_guard.disarm();
                removed.map(spawn_close_entry)
            };
            if let Some(task) = close_task {
                self.await_detached_close(task).await;
            }
        }

        // 若检查或淘汰旧句柄期间该键已被并发关闭，直接中止，不再启动新进程
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.was_key_closed_since(&guard, &key, epoch_before) {
                return Err(format!(
                    "热会话 `{}:{}:{}` 在重建准备期间已被并发关闭",
                    key.flow_id, key.channel_scope, key.runtime_id
                ));
            }
        }

        let session = Arc::new(opener.await?);
        let mut uninserted_guard = CloseSessionOnDrop {
            session: Some(Arc::clone(&session)),
            coord: &self.shutdown_coordinator,
        };

        // `opener.await` 期间若发生匹配当前键的并发关闭，立即回收新会话并拒绝入池
        let closed_during_open = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.was_key_closed_since(&guard, &key, epoch_before)
        };
        if closed_during_open {
            uninserted_guard.session = None;
            self.close_session_safely(session).await;
            return Err(format!(
                "热会话 `{}:{}:{}` 在打开期间已被并发关闭，已安全回收",
                key.flow_id, key.channel_scope, key.runtime_id
            ));
        }

        let rx = match tokio::time::timeout(
            Duration::from_secs(30),
            session.events(InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(rx)) => rx,
            Ok(Err(err)) => {
                uninserted_guard.session = None;
                self.close_session_safely(session).await;
                return Err(format!("订阅热会话事件流失败: {err}"));
            }
            Err(_) => {
                uninserted_guard.session = None;
                self.close_session_safely(session).await;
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
            activity_seq: 1,
            bound_vendor_session_id: attachments.initial_bound_session_id,
            token_id: token_id.clone(),
            stage_dir: stage_dir.clone(),
            applied_options: attachments.applied_options,
            _resource_guard: attachments.resource_guard,
            dispatcher: Arc::clone(&dispatcher),
            _pump_abort: AbortOnDrop(pump_handle.abort_handle()),
        };

        // 入池前在持锁临界区再次核验 close_epoch，确保与并发 close_* 严格线性化，杜绝孤儿入池
        let insert_outcome = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.was_key_closed_since(&guard, &key, epoch_before) {
                Err(entry)
            } else {
                let replaced = guard.entries.insert(key.clone(), entry);
                Ok(replaced)
            }
        };
        uninserted_guard.session = None;

        match insert_outcome {
            Err(rejected_entry) => {
                self.close_entry_safely(rejected_entry).await;
                return Err(format!(
                    "热会话 `{}:{}:{}` 在打开期间已被并发关闭，已安全回收",
                    key.flow_id, key.channel_scope, key.runtime_id
                ));
            }
            Ok(Some(old_entry)) => {
                self.close_entry_safely(old_entry).await;
            }
            Ok(None) => {}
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
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(key)
            .and_then(|e| e.active_turn_id.clone())
    }

    /// 记录指定代际会话已启动新回合。
    pub fn mark_turn_started(&self, key: &SessionPoolKey, generation: u64, turn_id: String) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(key) {
            if entry.generation == generation {
                entry.active_turn_id = Some(turn_id);
                entry.busy = true;
                entry.last_active_at = Instant::now();
                entry.activity_seq = entry.activity_seq.wrapping_add(1);
            }
        }
    }

    fn finish_turn_detach(
        &self,
        key: &SessionPoolKey,
        expected_gen: Option<u64>,
        now: Instant,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let to_close = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let should_remove = match guard.entries.get_mut(key) {
                Some(entry) => {
                    if expected_gen.is_some_and(|g| entry.generation != g) {
                        return None;
                    }
                    entry.busy = false;
                    entry.active_turn_id = None;
                    entry.last_active_at = now;
                    entry.activity_seq = entry.activity_seq.wrapping_add(1);
                    entry.bound_vendor_session_id = entry.dispatcher.bound_vendor_session_id();
                    entry.pending_restart || entry.dispatcher.is_stream_ended()
                }
                None => return None,
            };
            if should_remove {
                guard.entries.remove(key)
            } else {
                None
            }
        };
        to_close.map(spawn_close_entry)
    }

    /// 同步按精确代际摘除槽位并派生后台关闭任务（供取消安全收口与 `StartRollback` 复用）。
    pub(crate) fn detach_generation_for_close(
        &self,
        key: &SessionPoolKey,
        generation: u64,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let removed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .entries
                .get(key)
                .is_some_and(|e| e.generation == generation)
            {
                guard.entries.remove(key)
            } else {
                None
            }
        };
        removed.map(spawn_close_entry)
    }

    /// 将指定池键的会话标记为空闲；若已挂起 `pending_restart` 或流已结束，则立即平滑回收关闭。
    pub async fn mark_idle(&self, key: &SessionPoolKey, now: Instant) -> bool {
        if let Some(task) = self.finish_turn_detach(key, None, now) {
            self.await_detached_close(task).await;
            return true;
        }
        false
    }

    /// 指定代际回合完成收口；仅当当前池项代际匹配时置为空闲并处理 `pending_restart`。
    pub async fn finish_turn(
        &self,
        key: &SessionPoolKey,
        generation: u64,
        now: Instant,
    ) -> bool {
        if let Some(task) = self.finish_turn_detach(key, Some(generation), now) {
            self.await_detached_close(task).await;
            return true;
        }
        false
    }

    async fn apply_options_on_entry(
        &self,
        key: &SessionPoolKey,
        generation: u64,
        session: Arc<AgentSession>,
        patch: OptionPatch,
        close_immediately_on_restart: bool,
    ) -> Result<OptionUpdateOutcome, String> {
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
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.entries.get_mut(key) {
                    if entry.generation == generation {
                        if let Some(applied) = entry.applied_options.as_mut() {
                            applied.apply_patch(&patch);
                        }
                    }
                }
                Ok(outcome)
            }
            OptionUpdateOutcome::RequiresRestart => {
                let close_task = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let should_remove = match guard.entries.get_mut(key) {
                        Some(entry) if entry.generation == generation => {
                            if close_immediately_on_restart || !entry.busy {
                                true
                            } else {
                                entry.pending_restart = true;
                                false
                            }
                        }
                        _ => false,
                    };
                    if should_remove {
                        guard.entries.remove(key).map(spawn_close_entry)
                    } else {
                        None
                    }
                };
                if let Some(task) = close_task {
                    self.await_detached_close(task).await;
                }
                Ok(OptionUpdateOutcome::RequiresRestart)
            }
        }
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
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .get(key)
                .map(|e| (e.generation, Arc::clone(&e.session)))
        };
        let Some((generation, session)) = target else {
            return Ok(OptionUpdateOutcome::ApplyOnNextTurn);
        };
        self.apply_options_on_entry(key, generation, session, patch, false)
            .await
    }

    /// 当存在无法用 `OptionPatch` 表达的选项重置（如清空 `permission_mode` / `reasoning_effort`）时，
    /// 若槽位存在且空闲则立即平滑摘除重建，若忙碌则标记 `pending_restart = true` 延迟至本轮结束重建。
    pub async fn mark_pending_restart_or_evict(&self, key: &SessionPoolKey) -> OptionUpdateOutcome {
        let (has_entry, close_task) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match guard.entries.get_mut(key) {
                Some(entry) => {
                    if !entry.busy {
                        let removed = guard.entries.remove(key).map(spawn_close_entry);
                        (true, removed)
                    } else {
                        entry.pending_restart = true;
                        (true, None)
                    }
                }
                None => (false, None),
            }
        };
        if let Some(task) = close_task {
            self.await_detached_close(task).await;
        }
        if has_entry {
            OptionUpdateOutcome::RequiresRestart
        } else {
            OptionUpdateOutcome::ApplyOnNextTurn
        }
    }

    /// 列出指定工作流当前仍在热池中存活的所有会话句柄（供定向 `stop_subagent` 等运维操作查找）。
    pub fn live_sessions_for_flow(&self, flow_id: &str) -> Vec<(SessionPoolKey, Arc<AgentSession>)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .filter(|(k, e)| k.flow_id == flow_id && !e.dispatcher.is_stream_ended())
            .map(|(k, e)| (k.clone(), Arc::clone(&e.session)))
            .collect()
    }

    /// 仅读取指定池键当前存活的会话句柄与代际（不改变 `busy` 标志、不抢占事件订阅，供 `/btw`、队列与 Diff 查询安全复用）。
    pub fn live_session_for_key(&self, key: &SessionPoolKey) -> Option<(Arc<AgentSession>, u64)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(key)
            .filter(|e| !e.dispatcher.is_stream_ended())
            .map(|e| (Arc::clone(&e.session), e.generation))
    }

    /// 查询指定池键当前存活会话绑定的厂商会话 ID（不存在或流已结束时返回 `None`）。
    pub fn live_session_bound_id(&self, key: &SessionPoolKey) -> Option<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(key)
            .filter(|e| !e.dispatcher.is_stream_ended())
            .and_then(|e| {
                e.dispatcher
                    .bound_vendor_session_id()
                    .or_else(|| e.bound_vendor_session_id.clone())
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// 尝试以独占方式借出指定池键上处于空闲态的存活热会话（供原生 `compact` / `rewind` 等需独占事件流的运维操作使用）。
    /// - `Ok(Some(handle))`：成功占坑（`busy = true`），调用方结束后必须调用 `finish_turn` 或 `evict_generation`；
    /// - `Ok(None)`：热池暂无该键存活条目，调用方应转入冷态暖启；
    /// - `Err(msg)`：该热会话当前正处于运行中回合，拒绝抢占。
    pub fn claim_idle_session_for_op(
        &self,
        key: &SessionPoolKey,
    ) -> Result<Option<PooledSessionHandle>, String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(key) else {
            return Ok(None);
        };
        if entry.dispatcher.is_stream_ended() {
            return Ok(None);
        }
        if entry.busy {
            return Err(format!(
                "热会话 `{}:{}:{}` 正在执行回合，请等待当前回合完成后重试",
                key.flow_id, key.channel_scope, key.runtime_id
            ));
        }
        entry.busy = true;
        entry.last_active_at = Instant::now();
        entry.activity_seq = entry.activity_seq.wrapping_add(1);
        Ok(Some(PooledSessionHandle {
            key: key.clone(),
            generation: entry.generation,
            stage_fingerprint: entry.stage_fingerprint.clone(),
            reused: true,
            session: Arc::clone(&entry.session),
            token_id: entry.token_id.clone(),
            stage_dir: entry.stage_dir.clone(),
            dispatcher: Arc::clone(&entry.dispatcher),
        }))
    }

    /// 若目标槽位存在空闲会话且其已生效选项与新 `SessionOpenSpec` 存在差异：
    /// - 若包含清空/回退选项（`RequiresRebuild`），立即精确摘除并关闭旧代际以触发冷启重建；
    /// - 若可增量热切（`Patch`），先持 `BusyClaimGuard` 占住槽位防止并发借用冲突，再调用 `update_options`；
    ///   热切出错时按精确代际 `evict_generation` 回收，绝不误删新代际。
    pub async fn sync_spec_options_if_idle(
        &self,
        key: &SessionPoolKey,
        spec: &SessionOpenSpec,
    ) -> Option<OptionUpdateOutcome> {
        enum IdleSyncAction {
            Rebuild(tokio::task::JoinHandle<()>),
            Patch {
                generation: u64,
                session: Arc<AgentSession>,
                patch: OptionPatch,
            },
        }

        let action = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.entries.get_mut(key)?;
            if entry.busy {
                return None;
            }
            match entry.applied_options.as_ref()?.diff_to_open_spec(spec) {
                OptionSyncPlan::NoOp => return None,
                OptionSyncPlan::RequiresRebuild => {
                    let removed = guard.entries.remove(key)?;
                    IdleSyncAction::Rebuild(spawn_close_entry(removed))
                }
                OptionSyncPlan::Patch(patch) => {
                    entry.busy = true;
                    entry.activity_seq = entry.activity_seq.wrapping_add(1);
                    IdleSyncAction::Patch {
                        generation: entry.generation,
                        session: Arc::clone(&entry.session),
                        patch,
                    }
                }
            }
        };

        match action {
            IdleSyncAction::Rebuild(task) => {
                self.await_detached_close(task).await;
                Some(OptionUpdateOutcome::RequiresRestart)
            }
            IdleSyncAction::Patch {
                generation,
                session,
                patch,
            } => {
                let mut claim_guard = BusyClaimGuard::new(&self.state, key.clone(), generation);
                match self
                    .apply_options_on_entry(key, generation, session, patch, true)
                    .await
                {
                    Ok(outcome) => {
                        if outcome == OptionUpdateOutcome::RequiresRestart {
                            claim_guard.disarm();
                        }
                        Some(outcome)
                    }
                    Err(_) => {
                        claim_guard.disarm();
                        let _ = self.evict_generation(key, generation).await;
                        None
                    }
                }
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
        let close_task = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mismatch = match guard.entries.get(key) {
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
                guard.entries.remove(key).map(spawn_close_entry)
            } else {
                None
            }
        };
        if let Some(task) = close_task {
            self.await_detached_close(task).await;
            return true;
        }
        false
    }

    /// 执行一次确定性空闲巡检（TTL + LRU）；回收前强制 `health_check()`，保护忙碌、待审批与活跃后台任务，
    /// 并在探测完成后持锁重验 `generation`、`!busy`、`last_active_at` 与 `activity_seq` 后重新评估 TTL/LRU，
    /// 杜绝探测窗口期刚被复用的会话被误回收。
    pub async fn reap_idle_once(&self, now: Instant) -> usize {
        struct IdleCandidate {
            key: SessionPoolKey,
            generation: u64,
            session: Arc<AgentSession>,
            last_active_at: Instant,
            activity_seq: u64,
            stream_ended: bool,
        }

        let mut candidates: Vec<IdleCandidate> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .iter()
                .filter(|(_, e)| !e.busy)
                .map(|(k, e)| IdleCandidate {
                    key: k.clone(),
                    generation: e.generation,
                    session: Arc::clone(&e.session),
                    last_active_at: e.last_active_at,
                    activity_seq: e.activity_seq,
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

        // 持锁二次核验当前最新池状态并重算 TTL/LRU，彻底消除探测窗口期 TOCTOU
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            let mut current_idle = guard.entries.values().filter(|e| !e.busy).count();

            // 1. 清理仍处于相同代际且未被重新激活（或确认流已终止）的死亡/失联条目
            for cand in dead_list {
                let still_dead = guard.entries.get(&cand.key).is_some_and(|e| {
                    e.generation == cand.generation
                        && !e.busy
                        && ((e.last_active_at == cand.last_active_at
                            && e.activity_seq == cand.activity_seq)
                            || e.dispatcher.is_stream_ended())
                });
                if still_dead {
                    if let Some(entry) = guard.entries.remove(&cand.key) {
                        out.push(entry);
                        current_idle = current_idle.saturating_sub(1);
                    }
                }
            }

            // 2. 仅保留探测前后代际、空闲态、活跃时间戳与活跃序号均未变化的候选条目
            let mut verified_evictable: Vec<IdleCandidate> = evictable
                .into_iter()
                .filter(|cand| {
                    guard.entries.get(&cand.key).is_some_and(|e| {
                        e.generation == cand.generation
                            && !e.busy
                            && e.last_active_at == cand.last_active_at
                            && e.activity_seq == cand.activity_seq
                    })
                })
                .collect();
            verified_evictable.sort_by(|a, b| {
                a.last_active_at
                    .cmp(&b.last_active_at)
                    .then_with(|| a.key.cmp(&b.key))
            });

            // 3. 按当前真实状态评估 TTL 超期回收
            let mut non_expired = Vec::new();
            for cand in verified_evictable {
                if now.saturating_duration_since(cand.last_active_at) >= self.idle_ttl {
                    if let Some(entry) = guard.entries.remove(&cand.key) {
                        out.push(entry);
                        current_idle = current_idle.saturating_sub(1);
                    }
                } else {
                    non_expired.push(cand);
                }
            }

            // 4. 按当前真实空闲总数与 LRU 顺序淘汰超额条目
            for cand in non_expired {
                if current_idle <= self.max_idle {
                    break;
                }
                if let Some(entry) = guard.entries.remove(&cand.key) {
                    out.push(entry);
                    current_idle = current_idle.saturating_sub(1);
                }
            }
            out
        };

        let reaped = removed.len();
        self.close_entries_safely(removed).await;
        reaped
    }

    /// 摘除并尝试关闭故障/失联会话句柄。
    pub async fn evict_dead(&self, key: &SessionPoolKey) -> bool {
        let close_task = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.entries.remove(key).map(spawn_close_entry)
        };
        if let Some(task) = close_task {
            self.await_detached_close(task).await;
            return true;
        }
        false
    }

    /// 按精确代际摘除故障或被中断会话句柄，防止误删已重建的新代际。
    pub async fn evict_generation(&self, key: &SessionPoolKey, generation: u64) -> bool {
        if let Some(task) = self.detach_generation_for_close(key, generation) {
            self.await_detached_close(task).await;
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
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .entries
                .get(key)
                .is_some_and(|e| e.generation == generation)
            {
                guard.entries.remove(key)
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
                        entry
                            .session
                            .interrupt_turn(tid, true, InvokeOpts::default()),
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
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.record_close_under_lock(&mut guard, CloseTarget::Flow(flow_id.to_string()));
            let keys: Vec<SessionPoolKey> = guard
                .entries
                .keys()
                .filter(|k| k.flow_id == flow_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.entries.remove(&k))
                .collect()
        };
        let count = removed.len();
        self.close_entries_safely(removed).await;
        count
    }

    /// 关闭并清理指定工作流与作用域下的全部热会话（例如 `/clear` 或节点中断）。
    pub async fn close_scope(&self, flow_id: &str, channel_scope: &str) -> usize {
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.record_close_under_lock(
                &mut guard,
                CloseTarget::Scope {
                    flow_id: flow_id.to_string(),
                    channel_scope: channel_scope.to_string(),
                },
            );
            let keys: Vec<SessionPoolKey> = guard
                .entries
                .keys()
                .filter(|k| k.flow_id == flow_id && k.channel_scope == channel_scope)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.entries.remove(&k))
                .collect()
        };
        let count = removed.len();
        self.close_entries_safely(removed).await;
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
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.record_close_under_lock(
                &mut guard,
                CloseTarget::ScopeRuntimes {
                    flow_id: flow_id.to_string(),
                    channel_scope: channel_scope.to_string(),
                    runtimes: runtimes.clone(),
                },
            );
            let keys: Vec<SessionPoolKey> = guard
                .entries
                .keys()
                .filter(|k| {
                    k.flow_id == flow_id
                        && k.channel_scope == channel_scope
                        && runtimes.contains(&k.runtime_id)
                })
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.entries.remove(&k))
                .collect()
        };
        let count = removed.len();
        self.close_entries_safely(removed).await;
        count
    }

    /// 关闭池内全部热会话（用于宿主退出清理）。
    pub async fn close_all(&self) -> usize {
        let removed: Vec<PooledSessionEntry> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.record_close_under_lock(&mut guard, CloseTarget::All);
            guard.entries.drain().map(|(_, v)| v).collect()
        };
        let count = removed.len();
        self.close_entries_safely(removed).await;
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

fn spawn_close_entry(entry: PooledSessionEntry) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        close_session_gracefully(&entry.session).await;
        drop(entry);
    })
}

fn spawn_close_entries(entries: Vec<PooledSessionEntry>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        close_entries_concurrently(entries).await;
    })
}

fn spawn_close_session(session: Arc<AgentSession>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        close_session_gracefully(&session).await;
    })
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
#[path = "session_pool_tests.rs"]
mod tests;
