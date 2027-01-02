//! Pi Coding Agent v3 长驻热会话（`pi --mode rpc` JSONL 长连接）：
//! 跨轮保持子进程与 stdin 存活，支持 `prompt` / `steer` / `compact` / `abort`、
//! 运行期热切 `set_model` / `set_thinking_level`、基于 `zf_contracts::command_safety` 的符号链接与 `.git` 写物理锁、
//! `extension_ui_request` 双向实时审批与 `pi-subagents` 嵌套 Subagent 解析。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::command_safety::{is_path_within_workspace, touches_dot_git};
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, CompactionPhase, CompactionStatusEvent, ContextUsageSnapshot,
    EnvPair, ForkRequest, ForkResult, OptionPatch, OptionUpdateOutcome, PermissionEnforcement,
    PermissionModeDescriptor, PermissionReply, PermissionReplyDecision, PermissionRequestEvent,
    QueueDeliveryMode, RewindRequest, RewindResult, SessionHealth, SessionOpenSpec,
    SideQuestionRequest, SideQuestionResult, TextChunkEvent, TokenUsage, ToolFinishedEvent,
    ToolPolicySpec, ToolStartedEvent, TurnDiffEvent, TurnRequest, TurnTerminalEvent,
    UserInputRequestEvent,
};
use zf_runtime_kit::acp_v3::{pump_event_receiver_to_typed_sender, EventHub};
use zf_runtime_kit::proc::{
    configure_isolated_command, kill_process_tree, process_group_has_descendants,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::subagent::PiSubagentTracker;
use crate::{
    extract_pi_tool_result_text, merge_pi_slash_commands, parse_pi_rpc_commands,
    prepare_pi_launch, prepare_pi_message_and_images, scan_pi_local_prompts, PreparedPiLaunch,
};

/// Pi ZeroFlow 托管守护模式常量（均通过 HookEnforced 物理锁强制，诚实不虚标 `auto`/`plan`）。
pub const PI_MODE_DEFAULT: &str = "default";
pub const PI_MODE_ACCEPT_EDITS: &str = "accept-edits";
pub const PI_MODE_FULL_ACCESS: &str = "full-access";
/// `zf-hook-ext.mjs` 通过 `ctx.ui.confirm` 发往宿主的权限审批标记常量。
pub const PI_PERMISSION_UI_MARKER: &str = "__zf_permission__";

/// 返回 Pi 诚实声明的 ZeroFlow Hook 托管权限模式列表及默认安全模式。
pub fn pi_permission_modes() -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let modes = vec![
        PermissionModeDescriptor {
            id: PI_MODE_DEFAULT.into(),
            label: "Default".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::HookEnforced,
            requires_restart: false,
        },
        PermissionModeDescriptor {
            id: PI_MODE_ACCEPT_EDITS.into(),
            label: "Accept Edits".into(),
            description: None,
            rank: 2,
            is_plan: false,
            enforcement: PermissionEnforcement::HookEnforced,
            requires_restart: false,
        },
        PermissionModeDescriptor {
            id: PI_MODE_FULL_ACCESS.into(),
            label: "Full Access".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::HookEnforced,
            requires_restart: false,
        },
    ];
    (modes, Some(PI_MODE_DEFAULT.into()))
}

static MODE_FILE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// 原子写入 Pi 动态权限模式文件（同目录临时文件 + rename 覆盖），避免 Hook 读到半截 JSON。
pub(crate) fn write_mode_file_atomic(path: &Path, mode: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("创建 Pi 权限模式目录 `{}` 失败: {e}", parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zf-pi-mode.json");
    let seq = MODE_FILE_TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    let tmp_path = parent.join(format!("{file_name}.tmp.{}.{}", std::process::id(), seq));
    let content = json!({ "mode": mode }).to_string();
    if let Err(e) = std::fs::write(&tmp_path, content.as_bytes()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "写入 Pi 权限模式临时文件 `{}` 失败: {e}",
            tmp_path.display()
        ));
    }
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "原子替换 Pi 权限模式文件 `{}` 失败: {e}",
            path.display()
        ));
    }
    Ok(())
}

pub(crate) fn normalize_pi_permission_mode(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("") {
        PI_MODE_ACCEPT_EDITS => PI_MODE_ACCEPT_EDITS,
        PI_MODE_FULL_ACCESS => PI_MODE_FULL_ACCESS,
        _ => PI_MODE_DEFAULT,
    }
}

fn is_pi_file_write_tool(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "multi_edit"
            | "write_file"
            | "edit_file"
            | "apply_patch"
            | "create_file"
            | "delete_file"
            | "delete"
            | "notebookedit"
            | "notebook_edit"
    )
}

fn is_pi_shell_tool(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "bash" | "shell" | "sh" | "zsh" | "powershell" | "pwsh" | "cmd" | "execute" | "run_command"
    )
}

fn extract_pi_candidate_paths(args: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    let Some(obj) = args.as_object() else {
        return paths;
    };
    for key in [
        "path",
        "file_path",
        "filePath",
        "target_path",
        "targetPath",
        "target_file",
        "targetFile",
        "new_path",
        "old_path",
        "file",
        "filename",
        "notebook_path",
    ] {
        if let Some(s) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !paths.iter().any(|p| p == s) {
                paths.push(s.to_string());
            }
        }
    }
    paths
}

fn extract_pi_command(args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    for key in ["command", "cmd", "script"] {
        if let Some(s) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

/// Rust 侧物理锁校验：复用 `zf_contracts::command_safety` 阻断符号链接逃逸、`.git` 写入及违反 `tool_policy` 的调用。
pub fn validate_pi_tool_call(
    workspace_root: &Path,
    tool_name: &str,
    args: &Value,
    policy: &ToolPolicySpec,
) -> Option<String> {
    let name = tool_name.trim();
    if !name.is_empty()
        && policy
            .disallowed_tools
            .iter()
            .any(|d| !d.trim().is_empty() && d.trim().eq_ignore_ascii_case(name))
    {
        return Some(format!("工具 `{name}` 已被 tool_policy 显式禁用"));
    }

    if is_pi_file_write_tool(name) {
        if !policy.allow_file_write {
            return Some("工具策略禁止文件写入或修改".into());
        }
        for p in extract_pi_candidate_paths(args) {
            if touches_dot_git(workspace_root, &p) {
                return Some(format!("禁止写入或篡改 .git 目录: {p}"));
            }
            if !is_path_within_workspace(workspace_root, &p) {
                return Some(format!("目标路径越出工作区或存在符号链接逃逸: {p}"));
            }
        }
    }

    if is_pi_shell_tool(name) && !policy.allow_shell {
        let zf_bin_trimmed = policy.zf_bin_path.trim();
        let zf_bin_opt = (!zf_bin_trimmed.is_empty()).then_some(zf_bin_trimmed);
        let allowed_zf = extract_pi_command(args).is_some_and(|cmd| {
            zf_contracts::hook_rules::shell_is_zf_only_command(&cmd, zf_bin_opt)
        });
        if !allowed_zf {
            return Some("工具策略禁止执行非 zf Shell 命令".into());
        }
    }

    None
}

struct PendingRpcWaiter {
    tx: oneshot::Sender<Result<Value, String>>,
    skip_session_rebind: bool,
}

struct PendingRpcState {
    closed: bool,
    close_reason: Option<String>,
    waiters: HashMap<String, PendingRpcWaiter>,
}

impl PendingRpcState {
    fn new() -> Self {
        Self {
            closed: false,
            close_reason: None,
            waiters: HashMap::new(),
        }
    }

    fn close_and_drain(&mut self, reason: String) {
        self.closed = true;
        self.close_reason = Some(reason.clone());
        for (_, waiter) in self.waiters.drain() {
            let _ = waiter.tx.send(Err(reason.clone()));
        }
    }
}

pub(crate) struct ActiveTurnState {
    pub(crate) turn_id: String,
    pub(crate) interrupted: bool,
    pub(crate) force_killed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) checkpoint_recorded: bool,
    pub(crate) is_compact_turn: bool,
}

impl ActiveTurnState {
    fn new(turn_id: String, is_compact_turn: bool) -> Self {
        Self {
            turn_id,
            interrupted: false,
            force_killed: false,
            last_error: None,
            checkpoint_recorded: false,
            is_compact_turn,
        }
    }
}

struct PendingPermissionEntry {
    turn_id: String,
    tx: oneshot::Sender<PermissionReply>,
}

struct PendingUserInputEntry {
    turn_id: String,
    tx: oneshot::Sender<String>,
}

#[derive(Debug, Clone)]
enum TurnOutcome {
    Completed {
        summary: Option<String>,
        interrupted: bool,
    },
    Failed {
        error: String,
        interrupted: bool,
    },
}

pub(crate) struct PiWarmCore {
    workspace_root: PathBuf,
    tool_policy: ToolPolicySpec,
    mode_file_path: PathBuf,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Mutex<Option<Child>>,
    pending_rpc: Arc<Mutex<PendingRpcState>>,
    next_rpc_seq: AtomicU64,
    next_turn_seq: AtomicU64,
    next_perm_seq: AtomicU64,
    next_input_seq: AtomicU64,
    pub(crate) hub: Arc<EventHub>,
    pub(crate) alive: AtomicBool,
    pub(crate) busy: AtomicBool,
    pub(crate) finishing_turn: AtomicBool,
    pub(crate) compacting: AtomicBool,
    pub(crate) rewinding: AtomicBool,
    pub(crate) closing: AtomicBool,
    pub(crate) context_epoch: AtomicU64,
    pub(crate) last_stats_refresh_epoch: AtomicU64,
    pub(crate) known_context_window: AtomicU64,
    pub(crate) supports_get_entries: AtomicBool,
    recorded_checkpoints: std::sync::Mutex<HashSet<String>>,
    bound_session_id: std::sync::Mutex<Option<String>>,
    pub(crate) active_turn: std::sync::Mutex<Option<ActiveTurnState>>,
    pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pending_user_inputs: Mutex<HashMap<String, PendingUserInputEntry>>,
    pending_permission_count: AtomicU32,
    subagent_tracker: std::sync::Mutex<PiSubagentTracker>,
    current_permission_mode: Mutex<String>,
    stderr_handle: Mutex<Option<tokio::task::JoinHandle<String>>>,
    reader_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    close_gate: Mutex<()>,
    /// 受管 Overlay 与兜底临时目录守卫：严禁在子进程存活期间释放！
    launch_guard: std::sync::Mutex<Option<PreparedPiLaunch>>,
}

/// 轮次收尾期守卫：确保 `finish_active_turn` 异步清理期间阻断新轮次/压缩/回退交错，并在退出或取消时原子复位 `finishing_turn` 与 `busy`。
struct PiFinishingTurnGuard<'a> {
    core: &'a PiWarmCore,
    released: bool,
}

impl<'a> PiFinishingTurnGuard<'a> {
    fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let active = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.core.finishing_turn.store(false, Ordering::SeqCst);
        if active.is_none()
            && !self.core.compacting.load(Ordering::SeqCst)
            && !self.core.rewinding.load(Ordering::SeqCst)
        {
            self.core.busy.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for PiFinishingTurnGuard<'_> {
    fn drop(&mut self) {
        self.release_now();
    }
}

impl PiWarmCore {
    pub(crate) fn bump_context_epoch(&self) -> u64 {
        self.context_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn current_context_epoch(&self) -> u64 {
        self.context_epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn current_bound_session_id(&self) -> Option<String> {
        self.bound_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn record_checkpoint_once(&self, checkpoint_id: &str) -> bool {
        let trimmed = checkpoint_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.recorded_checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(trimmed.to_string())
    }

    pub(crate) fn clear_recorded_checkpoints(&self) {
        self.recorded_checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    fn current_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.turn_id.clone())
            .unwrap_or_default()
    }

    fn alloc_rpc_id(&self) -> String {
        format!(
            "pi-req-{}",
            self.next_rpc_seq.fetch_add(1, Ordering::SeqCst)
        )
    }

    fn bind_session_id_if_changed(&self, sid: &str) {
        let trimmed = sid.trim();
        if trimmed.is_empty() {
            return;
        }
        let emit = {
            let mut guard = self
                .bound_session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.as_deref() == Some(trimmed) {
                false
            } else {
                *guard = Some(trimmed.to_string());
                true
            }
        };
        if emit {
            self.hub.emit(AgentEvent::SessionBound(trimmed.to_string()));
        }
    }

    async fn write_json_line(&self, payload: &Value) -> Result<(), String> {
        let mut bytes =
            serde_json::to_vec(payload).map_err(|e| format!("序列化 Pi RPC JSON 失败: {e}"))?;
        bytes.push(b'\n');
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("Pi RPC stdin 已关闭".into());
        };
        stdin
            .write_all(&bytes)
            .await
            .map_err(|e| format!("写入 Pi stdin 失败: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("刷新 Pi stdin 失败: {e}"))?;
        Ok(())
    }

    pub(crate) async fn send_rpc_command(
        &self,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.send_rpc_command_with_options(payload, timeout, false)
            .await
    }

    pub(crate) async fn send_rpc_command_with_options(
        &self,
        mut payload: Value,
        timeout: Duration,
        skip_session_rebind: bool,
    ) -> Result<Value, String> {
        let req_id = self.alloc_rpc_id();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("id".into(), Value::String(req_id.clone()));
        }
        let rx = {
            let mut pending = self.pending_rpc.lock().await;
            if pending.closed {
                return Err(pending
                    .close_reason
                    .clone()
                    .unwrap_or_else(|| "Pi RPC 会话已关闭".into()));
            }
            let (tx, rx) = oneshot::channel();
            pending.waiters.insert(
                req_id.clone(),
                PendingRpcWaiter {
                    tx,
                    skip_session_rebind,
                },
            );
            rx
        };

        if let Err(err) = self.write_json_line(&payload).await {
            self.pending_rpc.lock().await.waiters.remove(&req_id);
            return Err(err);
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("Pi RPC 响应通道已关闭".into()),
            Err(_) => {
                self.pending_rpc.lock().await.waiters.remove(&req_id);
                Err("等待 Pi RPC 响应超时".into())
            }
        }
    }

    fn decrement_pending_perm_count(&self) {
        let _ = self
            .pending_permission_count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            });
    }

    async fn withdraw_pending_interactions(&self, only_turn_id: Option<&str>) {
        let removed_perms: Vec<String> = {
            let mut map = self.pending_permissions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| only_turn_id.is_none_or(|tid| e.turn_id == tid))
                .map(|(k, _)| k.clone())
                .collect();
            for k in &keys {
                if map.remove(k).is_some() {
                    self.decrement_pending_perm_count();
                }
            }
            keys
        };
        for req_id in removed_perms {
            self.hub.emit(AgentEvent::PermissionWithdrawn(req_id));
        }

        let removed_inputs: Vec<String> = {
            let mut map = self.pending_user_inputs.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| only_turn_id.is_none_or(|tid| e.turn_id == tid))
                .map(|(k, _)| k.clone())
                .collect();
            for k in &keys {
                if map.remove(k).is_some() {
                    self.decrement_pending_perm_count();
                }
            }
            keys
        };
        for req_id in removed_inputs {
            self.hub.emit(AgentEvent::PermissionWithdrawn(req_id));
        }
    }

    async fn finish_active_turn(&self, expected_turn_id: Option<&str>, outcome: TurnOutcome) {
        let taken = {
            let mut guard = self.active_turn.lock().unwrap_or_else(|e| e.into_inner());
            let matches = match (guard.as_ref(), expected_turn_id) {
                (Some(cur), Some(tid)) => cur.turn_id == tid,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if matches {
                self.finishing_turn.store(true, Ordering::SeqCst);
                guard.take()
            } else {
                None
            }
        };
        let Some(turn) = taken else {
            return;
        };
        let mut finishing_guard = PiFinishingTurnGuard {
            core: self,
            released: false,
        };

        self.withdraw_pending_interactions(Some(&turn.turn_id)).await;

        let (summary, error_msg, interrupted) = match outcome {
            TurnOutcome::Completed {
                summary,
                interrupted,
            } => (
                summary,
                None,
                interrupted || turn.interrupted || turn.force_killed,
            ),
            TurnOutcome::Failed { error, interrupted } => {
                let is_int = interrupted || turn.interrupted || turn.force_killed;
                if is_int {
                    (None, None, true)
                } else {
                    (None, Some(error), false)
                }
            }
        };

        let failed = error_msg.is_some();
        let orphan_events = {
            let mut tracker = self
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.finalize_turn_orphans(&turn.turn_id, interrupted, failed)
        };
        for ev in orphan_events {
            self.hub.emit(ev);
        }

        // 先在 active_turn 锁下原子复位 finishing_turn 并收敛 busy，保证调用方收到终态后 health_check 零竞态
        finishing_guard.release_now();

        if let Some(err) = error_msg {
            self.hub.emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                turn_id: turn.turn_id,
                summary: None,
                error: Some(err),
                interrupted,
            }));
        } else {
            self.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                turn_id: turn.turn_id,
                summary,
                error: None,
                interrupted,
            }));
        }
    }

    async fn shutdown_all(&self, end_reason: Option<String>, graceful_abort: bool) {
        let _gate = self.close_gate.lock().await;
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        if graceful_abort && self.alive.load(Ordering::SeqCst) {
            let _ = self
                .write_json_line(&json!({ "type": "abort" }))
                .await;
        }
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.stdin.lock().await.take();

        if let Some(mut child) = self.child.lock().await.take() {
            if graceful_abort {
                if tokio::time::timeout(Duration::from_millis(200), child.wait())
                    .await
                    .is_err()
                {
                    kill_process_tree(&mut child).await;
                }
            } else {
                kill_process_tree(&mut child).await;
            }
        }

        if let Some(handle) = self.reader_handle.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_millis(400), handle).await;
        }
        if let Some(handle) = self.stderr_handle.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
        }

        self.pending_rpc
            .lock()
            .await
            .close_and_drain("Pi RPC 会话已关闭".into());
        self.finish_active_turn(
            None,
            TurnOutcome::Completed {
                summary: None,
                interrupted: true,
            },
        )
        .await;
        self.withdraw_pending_interactions(None).await;
        self.hub.end_session(end_reason);

        // 严禁在子进程彻底退出前释放 MCP Overlay 与临时目录守卫
        let guard = self
            .launch_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }
}

async fn run_pi_stdout_loop(core: Arc<PiWarmCore>, stdout: tokio::process::ChildStdout) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if core.closing.load(Ordering::SeqCst) {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "response" => {
                let rid = v.get("id").and_then(Value::as_str).unwrap_or("");
                let success = v.get("success").and_then(Value::as_bool).unwrap_or(false);
                let waiter = if !rid.is_empty() {
                    core.pending_rpc.lock().await.waiters.remove(rid)
                } else {
                    None
                };
                // 仅当存在匹配的未跳过重绑 waiter 且未被取消时才更新父会话绑定，
                // 防止超时迟到且缺省 command 字段或被取消的 fork 响应污染父会话 ID
                let allow_rebind = waiter.as_ref().is_some_and(|w| !w.skip_session_rebind)
                    && v.get("command").and_then(Value::as_str) != Some("fork")
                    && v.pointer("/data/cancelled") != Some(&Value::Bool(true));
                if success && allow_rebind {
                    if let Some(sf) = v
                        .pointer("/data/sessionFile")
                        .or_else(|| v.pointer("/data/sessionId"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        core.bind_session_id_if_changed(sf);
                    }
                }
                if let Some(waiter) = waiter {
                    if success {
                        let data = v.get("data").cloned().unwrap_or(Value::Null);
                        let _ = waiter.tx.send(Ok(data));
                    } else {
                        let err = v
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Pi RPC 请求被拒绝")
                            .to_string();
                        let _ = waiter.tx.send(Err(err));
                    }
                }
            }
            "message_start" | "message_end" => {
                if v.pointer("/message/role").and_then(Value::as_str) == Some("user") {
                    let turn_id = core.current_turn_id();
                    crate::native_ops::record_pi_checkpoint(&core, &v, &turn_id);
                }
            }
            "message_update" => {
                let turn_id = core.current_turn_id();
                if let Some(ame) = v.get("assistantMessageEvent") {
                    match ame.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                if !delta.is_empty() {
                                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id: None,
                                        delta: delta.to_string(),
                                    }));
                                }
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                if !delta.is_empty() {
                                    core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id: None,
                                        delta: delta.to_string(),
                                    }));
                                }
                            }
                        }
                        Some("error") => {
                            if let Some(reason) = ame
                                .pointer("/error/errorMessage")
                                .or_else(|| ame.get("reason"))
                                .and_then(Value::as_str)
                            {
                                if let Some(cur) = core
                                    .active_turn
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .as_mut()
                                {
                                    cur.last_error = Some(reason.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "tool_execution_start" => {
                let turn_id = core.current_turn_id();
                let cid = v
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                let args = v.get("args").cloned().unwrap_or_else(|| json!({}));

                let sub_evs = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle_tool_start(&cid, name, &args, &turn_id);
                for ev in sub_evs {
                    core.hub.emit(ev);
                }

                core.hub.emit(AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id,
                    subagent_id: None,
                    call_id: cid,
                    spec_json: format!("{name}:{args}"),
                }));
            }
            "tool_execution_update" => {
                let turn_id = core.current_turn_id();
                let cid = v
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                let partial = v
                    .get("partialResult")
                    .or_else(|| v.get("result"))
                    .unwrap_or(&Value::Null);
                let sub_evs = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle_tool_update(cid, name, partial, &turn_id);
                for ev in sub_evs {
                    core.hub.emit(ev);
                }
            }
            "tool_execution_end" => {
                let turn_id = core.current_turn_id();
                let cid = v
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                let is_err = v.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let result_val = v.get("result").unwrap_or(&Value::Null);
                let output_txt = extract_pi_tool_result_text(result_val);

                let sub_evs = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle_tool_end(&cid, name, is_err, result_val, &turn_id);
                for ev in sub_evs {
                    core.hub.emit(ev);
                }

                core.hub.emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id,
                    subagent_id: None,
                    call_id: cid,
                    is_error: is_err,
                    output: output_txt,
                }));
            }
            "extension_ui_request" => {
                handle_pi_extension_ui_request(&core, &v).await;
            }
            "custom_message" => {
                let turn_id = core.current_turn_id();
                let text = v
                    .get("content")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("message").and_then(Value::as_str))
                    .unwrap_or("");
                if !text.is_empty() {
                    let sub_evs = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .handle_structured_text_or_widget(text, &turn_id);
                    for ev in sub_evs {
                        core.hub.emit(ev);
                    }
                }
            }
            "turn_end" => {
                let turn_id = core.current_turn_id();
                if let Some(u) = v.pointer("/message/usage") {
                    let input_tokens = u.get("input").and_then(Value::as_u64).unwrap_or(0);
                    let output_tokens = u.get("output").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read_tokens = u.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
                    let cache_write_tokens =
                        u.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
                    if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                        core.hub.emit(AgentEvent::Usage(TokenUsage {
                            input_tokens,
                            output_tokens,
                            cache_read_tokens,
                        }));
                    }
                    if let Some(ctx_win) = v
                        .pointer("/message/contextWindow")
                        .or_else(|| u.get("contextWindow"))
                        .and_then(Value::as_u64)
                        .filter(|&w| w > 0)
                    {
                        core.known_context_window.store(ctx_win, Ordering::SeqCst);
                        core.hub.emit(AgentEvent::ContextUsage(ContextUsageSnapshot {
                            used_tokens: input_tokens
                                .saturating_add(output_tokens)
                                .saturating_add(cache_read_tokens)
                                .saturating_add(cache_write_tokens),
                            context_window: ctx_win,
                            auto_compact_window: None,
                            cache_read_tokens,
                            cache_write_tokens,
                            breakdown_json: None,
                        }));
                    }
                }
                if v.pointer("/message/stopReason").and_then(Value::as_str) == Some("error") {
                    if let Some(err) = v
                        .pointer("/message/errorMessage")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        if let Some(cur) = core
                            .active_turn
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            cur.last_error = Some(err.to_string());
                        }
                    }
                }
                let recorded_now = crate::native_ops::record_pi_checkpoint(&core, &v, &turn_id);
                let has_cp = recorded_now
                    || core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .is_some_and(|cur| cur.checkpoint_recorded);
                let missing_cp_turn_id = (!has_cp && !turn_id.is_empty()).then_some(turn_id);
                let stats_epoch = core.bump_context_epoch();
                crate::native_ops::spawn_refresh_session_stats(
                    Arc::clone(&core),
                    stats_epoch,
                    missing_cp_turn_id,
                );
            }
            "auto_compaction_start" => {
                crate::native_ops::handle_auto_compaction_start(&core, &v);
            }
            "auto_compaction_end" => {
                crate::native_ops::handle_auto_compaction_end(&core, &v);
            }
            "auto_retry_start" => {
                if let Some(cur) = core
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    cur.last_error = None;
                }
            }
            "auto_retry_end" => {
                if v.get("success").and_then(Value::as_bool) == Some(false) {
                    if let Some(err) = v.get("finalError").and_then(Value::as_str) {
                        if let Some(cur) = core
                            .active_turn
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            cur.last_error = Some(err.to_string());
                        }
                    }
                }
            }
            "agent_settled" => {
                let err_opt = core
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                    .and_then(|t| t.last_error.take());
                let outcome = match err_opt {
                    Some(err) => TurnOutcome::Failed {
                        error: err,
                        interrupted: false,
                    },
                    None => TurnOutcome::Completed {
                        summary: None,
                        interrupted: false,
                    },
                };
                core.finish_active_turn(None, outcome).await;
            }
            "agent_end" => {
                let will_retry = v.get("willRetry").and_then(Value::as_bool).unwrap_or(false);
                if !will_retry {
                    let err_opt = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                        .and_then(|t| t.last_error.take());
                    let outcome = match err_opt {
                        Some(err) => TurnOutcome::Failed {
                            error: err,
                            interrupted: false,
                        },
                        None => TurnOutcome::Completed {
                            summary: None,
                            interrupted: false,
                        },
                    };
                    core.finish_active_turn(None, outcome).await;
                }
            }
            _ => {}
        }
    }

    // stdout EOF：若非主动关闭则收口活跃轮次并发射 SessionEnded
    if !core.closing.load(Ordering::SeqCst) {
        core.alive.store(false, Ordering::SeqCst);
        let stderr_note = {
            let h = core.stderr_handle.lock().await.take();
            match h {
                Some(handle) => tokio::time::timeout(Duration::from_millis(400), handle)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default(),
                None => String::new(),
            }
        };
        let reason = if stderr_note.is_empty() {
            "Pi RPC 进程意外退出".to_string()
        } else {
            format!("Pi RPC 进程退出: {stderr_note}")
        };
        core.pending_rpc
            .lock()
            .await
            .close_and_drain(reason.clone());
        core.finish_active_turn(
            None,
            TurnOutcome::Failed {
                error: reason.clone(),
                interrupted: false,
            },
        )
        .await;
        core.withdraw_pending_interactions(None).await;
        core.hub.end_session(Some(reason));
    }
}

async fn handle_pi_extension_ui_request(core: &Arc<PiWarmCore>, v: &Value) {
    let method = v.get("method").and_then(Value::as_str).unwrap_or("");
    let turn_id = core.current_turn_id();

    // 1. Fire-and-forget Widget / Status / Notify：解析 pi-subagents 结构化事件
    if matches!(
        method,
        "setWidget" | "setStatus" | "notify" | "set_widget" | "set_status"
    ) {
        let mut texts = Vec::new();
        for key in ["widget", "status", "message", "text", "title"] {
            match v.get(key) {
                Some(Value::String(s)) if !s.trim().is_empty() => texts.push(s.clone()),
                Some(Value::Array(arr)) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            texts.push(s.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(lines) = v.get("lines").and_then(Value::as_array) {
            for item in lines {
                if let Some(s) = item.as_str() {
                    texts.push(s.to_string());
                }
            }
        }
        let combined = texts.join("\n");
        if !combined.is_empty() {
            let sub_evs = core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .handle_structured_text_or_widget(&combined, &turn_id);
            for ev in sub_evs {
                core.hub.emit(ev);
            }
        }
        return;
    }

    let Some(ui_id) = v
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    else {
        return;
    };

    // 2. 确认/权限类交互 -> 解析 `__zf_permission__` 标记并经 Rust 物理锁预检后发射 PermissionRequested 并等待 respond_permission
    if matches!(method, "confirm" | "permission" | "select") {
        let raw_title = v.get("title").and_then(Value::as_str).map(str::trim);
        let raw_message = v.get("message").and_then(Value::as_str).map(str::trim);
        let is_zf_permission_marker = raw_title == Some(PI_PERMISSION_UI_MARKER)
            || raw_message == Some(PI_PERMISSION_UI_MARKER);
        let marker_payload: Option<Value> = if is_zf_permission_marker {
            let json_candidate = if raw_title == Some(PI_PERMISSION_UI_MARKER) {
                raw_message
            } else {
                raw_title
            };
            json_candidate
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .or_else(|| v.get("payload").cloned())
                .or_else(|| v.get("data").cloned())
        } else {
            None
        };

        let tool_name = marker_payload
            .as_ref()
            .and_then(|p| {
                p.get("tool")
                    .or_else(|| p.get("toolName"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                v.get("toolName")
                    .or_else(|| v.get("tool"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tool")
            .to_string();
        let tool_input = marker_payload
            .as_ref()
            .and_then(|p| p.get("args").or_else(|| p.get("input")).cloned())
            .or_else(|| v.get("input").or_else(|| v.get("args")).cloned())
            .unwrap_or_else(|| json!({}));

        if validate_pi_tool_call(&core.workspace_root, &tool_name, &tool_input, &core.tool_policy)
            .is_some()
        {
            let core_clone = Arc::clone(core);
            tokio::spawn(async move {
                let _ = core_clone
                    .write_json_line(&json!({
                        "type": "extension_ui_response",
                        "id": ui_id,
                        "confirmed": false,
                        "cancelled": true,
                    }))
                    .await;
            });
            return;
        }

        let req_id = format!(
            "pi-perm-{}",
            core.next_perm_seq.fetch_add(1, Ordering::SeqCst)
        );
        let command = extract_pi_command(&tool_input);
        let target_paths = extract_pi_candidate_paths(&tool_input);
        let tool_kind = if is_pi_shell_tool(&tool_name) {
            "execute"
        } else if is_pi_file_write_tool(&tool_name) {
            "edit"
        } else {
            "other"
        };
        let title = if is_zf_permission_marker {
            if let Some(cmd) = command.as_deref() {
                format!("{tool_name}: {cmd}")
            } else if let Some(first_path) = target_paths.first() {
                format!("{tool_name}: {first_path}")
            } else if let Some(reason) = marker_payload
                .as_ref()
                .and_then(|p| p.get("reason").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("{tool_name}: {reason}")
            } else {
                tool_name.clone()
            }
        } else {
            raw_title
                .filter(|s| !s.is_empty())
                .or_else(|| raw_message.filter(|s| !s.is_empty()))
                .unwrap_or(&tool_name)
                .to_string()
        };

        let (tx, rx) = oneshot::channel::<PermissionReply>();
        {
            let mut map = core.pending_permissions.lock().await;
            map.insert(
                req_id.clone(),
                PendingPermissionEntry {
                    turn_id: turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }

        core.hub
            .emit(AgentEvent::PermissionRequested(PermissionRequestEvent {
                request_id: req_id,
                turn_id,
                subagent_id: None,
                tool_name,
                tool_kind: tool_kind.to_string(),
                title,
                arguments_json: tool_input.to_string(),
                target_paths,
                command,
                plan_markdown: None,
                native_options_json: v
                    .get("options")
                    .cloned()
                    .unwrap_or_else(|| json!(["allow", "deny"]))
                    .to_string(),
            }));

        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let payload = match rx.await {
                Ok(reply) => match reply.decision {
                    PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
                        json!({
                            "type": "extension_ui_response",
                            "id": ui_id,
                            "confirmed": true,
                        })
                    }
                    PermissionReplyDecision::Deny => {
                        let mut obj = json!({
                            "type": "extension_ui_response",
                            "id": ui_id,
                            "confirmed": false,
                        });
                        if let Some(fb) = reply
                            .feedback
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            obj["value"] = json!(fb);
                        }
                        obj
                    }
                    PermissionReplyDecision::Cancel => json!({
                        "type": "extension_ui_response",
                        "id": ui_id,
                        "confirmed": false,
                        "cancelled": true,
                    }),
                },
                Err(_) => json!({
                    "type": "extension_ui_response",
                    "id": ui_id,
                    "confirmed": false,
                    "cancelled": true,
                }),
            };
            let _ = core_clone.write_json_line(&payload).await;
        });
        return;
    }

    // 3. 输入/编辑类交互 -> 走 UserInputRequested / respond_user_input
    if matches!(method, "input" | "editor") {
        let req_id = format!(
            "pi-input-{}",
            core.next_input_seq.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = oneshot::channel::<String>();
        {
            let mut map = core.pending_user_inputs.lock().await;
            map.insert(
                req_id.clone(),
                PendingUserInputEntry {
                    turn_id: turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }
        core.hub
            .emit(AgentEvent::UserInputRequested(UserInputRequestEvent {
                request_id: req_id,
                turn_id,
                subagent_id: None,
                payload_json: v.to_string(),
            }));

        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let payload = match rx.await {
                Ok(answer) => json!({
                    "type": "extension_ui_response",
                    "id": ui_id,
                    "value": answer,
                }),
                Err(_) => json!({
                    "type": "extension_ui_response",
                    "id": ui_id,
                    "cancelled": true,
                }),
            };
            let _ = core_clone.write_json_line(&payload).await;
        });
        return;
    }

    // 4. 其他未支持交互立即取消，避免 Pi 挂起
    let core_clone = Arc::clone(core);
    tokio::spawn(async move {
        let _ = core_clone
            .write_json_line(&json!({
                "type": "extension_ui_response",
                "id": ui_id,
                "cancelled": true,
            }))
            .await;
    });
}

fn split_pi_provider_and_model(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim();
    match trimmed.split_once('/') {
        Some((prov, rest)) if !prov.is_empty() && !rest.is_empty() => (Some(prov), rest),
        _ => (None, trimmed),
    }
}

/// Pi v3 长驻热会话。
pub struct PiWarmSession {
    core: Arc<PiWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl PiWarmSession {
    pub async fn open(spec: SessionOpenSpec, binary: PathBuf) -> Result<Self, String> {
        let launch = prepare_pi_launch(&spec)?;
        let mode_file_path = launch.mode_file_path.clone();
        let initial_mode = normalize_pi_permission_mode(spec.permission_mode.as_deref()).to_string();

        let mut cmd = Command::new(&binary);
        cmd.args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !spec.cwd.trim().is_empty() && Path::new(spec.cwd.trim()).is_dir() {
            cmd.current_dir(spec.cwd.trim());
        }
        configure_isolated_command(&mut cmd);
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 `pi --mode rpc` 失败: {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "pi stdin 管道不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "pi stdout 管道不可用".to_string())?;
        let stderr_handle = child.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });

        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(PiWarmCore {
            workspace_root: PathBuf::from(&spec.cwd),
            tool_policy: spec.tool_policy,
            mode_file_path,
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child: Mutex::new(Some(child)),
            pending_rpc: Arc::new(Mutex::new(PendingRpcState::new())),
            next_rpc_seq: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            finishing_turn: AtomicBool::new(false),
            compacting: AtomicBool::new(false),
            rewinding: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            context_epoch: AtomicU64::new(0),
            last_stats_refresh_epoch: AtomicU64::new(0),
            known_context_window: AtomicU64::new(0),
            supports_get_entries: AtomicBool::new(true),
            recorded_checkpoints: std::sync::Mutex::new(HashSet::new()),
            bound_session_id: std::sync::Mutex::new(None),
            active_turn: std::sync::Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(PiSubagentTracker::new()),
            current_permission_mode: Mutex::new(initial_mode),
            stderr_handle: Mutex::new(stderr_handle),
            reader_handle: Mutex::new(None),
            close_gate: Mutex::new(()),
            launch_guard: std::sync::Mutex::new(Some(launch)),
        });

        let reader_core = Arc::clone(&core);
        let reader_handle = tokio::spawn(run_pi_stdout_loop(reader_core, stdout));
        *core.reader_handle.lock().await = Some(reader_handle);

        // 启动时探测 get_state 获取持久化 sessionFile，若无则兜底稳定绑定会话 ID
        match core
            .send_rpc_command(json!({ "type": "get_state" }), Duration::from_secs(10))
            .await
        {
            Ok(data) => {
                crate::native_ops::record_known_context_window(&core, &data);
                if let Some(sf) = data
                    .get("sessionFile")
                    .or_else(|| data.get("sessionId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    core.bind_session_id_if_changed(sf);
                } else {
                    let fallback_id = spec
                        .resume_session_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("pi-session-{}", uuid::Uuid::new_v4().simple()));
                    core.bind_session_id_if_changed(&fallback_id);
                }
            }
            Err(err) => {
                core.shutdown_all(Some(err.clone()), false).await;
                return Err(format!("Pi RPC 初始化 get_state 失败: {err}"));
            }
        }

        // 会话打开后异步拉取最新 get_commands 并合并本地 `.pi/prompts`，发射 CommandsUpdated（含 mcp_prompt 分类）。
        let cmd_core = Arc::clone(&core);
        let refresh_cwd = spec.cwd.clone();
        let refresh_env: Vec<EnvPair> = spec.env.clone();
        tokio::spawn(async move {
            let rpc_cmds = cmd_core
                .send_rpc_command(json!({ "type": "get_commands" }), Duration::from_secs(2))
                .await
                .map(|data| parse_pi_rpc_commands(&data))
                .unwrap_or_default();
            if cmd_core.closing.load(Ordering::SeqCst) {
                return;
            }
            let local_prompts = scan_pi_local_prompts(Some(&refresh_cwd), &refresh_env);
            let merged = merge_pi_slash_commands(rpc_cmds, local_prompts);
            if !merged.is_empty() {
                cmd_core.hub.emit(AgentEvent::CommandsUpdated(merged));
            }
        });

        Ok(Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        })
    }

    async fn apply_model_live(&self, model: &str) -> Result<OptionUpdateOutcome, String> {
        let (provider, model_id) = split_pi_provider_and_model(model);
        let mut payload = json!({
            "type": "set_model",
            "modelId": model_id,
        });
        if let Some(p) = provider {
            payload["provider"] = json!(p);
        }
        match self
            .core
            .send_rpc_command(payload, Duration::from_secs(10))
            .await
        {
            Ok(data) => {
                crate::native_ops::record_known_context_window(&self.core, &data);
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                if lower.contains("unknown")
                    || lower.contains("unsupported")
                    || lower.contains("not found")
                {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn apply_thinking_level_live(&self, effort: &str) -> Result<OptionUpdateOutcome, String> {
        match self
            .core
            .send_rpc_command(
                json!({
                    "type": "set_thinking_level",
                    "level": effort,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => Ok(OptionUpdateOutcome::AppliedLive),
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                if lower.contains("unknown")
                    || lower.contains("unsupported")
                    || lower.contains("not found")
                {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                } else {
                    Err(err)
                }
            }
        }
    }

    fn rollback_turn_reservation(&self, turn_id: &str) {
        let mut active = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active.as_ref().is_some_and(|cur| cur.turn_id == turn_id) {
            *active = None;
            if !self.core.finishing_turn.load(Ordering::SeqCst)
                && !self.core.compacting.load(Ordering::SeqCst)
                && !self.core.rewinding.load(Ordering::SeqCst)
            {
                self.core.busy.store(false, Ordering::SeqCst);
            }
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for PiWarmSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
        let rx_opt = self.event_rx.lock().await.take();
        let Some(rx) = rx_opt else {
            out.accept();
            let _ = out.end();
            return Ok(());
        };
        pump_event_receiver_to_typed_sender(rx, out).await;
        Ok(())
    }

    async fn start_turn(&self, turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Pi 热会话已关闭".into()));
        }

        let trimmed_prompt = turn.prompt.trim();
        let is_compact = turn.attachments.is_empty()
            && (trimmed_prompt.eq_ignore_ascii_case("/compact")
                || trimmed_prompt.to_ascii_lowercase().starts_with("/compact "));

        // 先原子校验并占位 active_turn，绝不在 busy 拒绝路径上污染活跃会话选项
        let turn_id = format!(
            "pi-turn-{}",
            self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst)
        );
        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
                return Ok(WitResult::Err("Pi 热会话已关闭".into()));
            }
            if active.is_some() || self.core.finishing_turn.load(Ordering::SeqCst) {
                return Ok(WitResult::Err(
                    "Pi 当前仍有进行中的轮次，请等待完成或先中断".into(),
                ));
            }
            if self.core.compacting.load(Ordering::SeqCst) {
                return Ok(WitResult::Err("Pi 当前正在执行上下文压缩，请等待完成".into()));
            }
            if self.core.rewinding.load(Ordering::SeqCst) {
                return Ok(WitResult::Err("Pi 当前正在执行会话回退，请等待完成".into()));
            }
            *active = Some(ActiveTurnState::new(turn_id.clone(), is_compact));
            self.core.busy.store(true, Ordering::SeqCst);
            self.core.bump_context_epoch();
        }

        // 按需热切单轮覆盖选项；任一覆盖失败时回滚轮次占位并返回错误
        if let Some(m) = turn
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "default")
        {
            match self.apply_model_live(m).await {
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Ok(_) => {
                    self.rollback_turn_reservation(&turn_id);
                    return Ok(WitResult::Err(format!(
                        "Pi 当前不支持热切换模型 `{m}`，需重启会话"
                    )));
                }
                Err(err) => {
                    self.rollback_turn_reservation(&turn_id);
                    return Ok(WitResult::Err(err));
                }
            }
        }
        if let Some(eff) = turn
            .reasoning_effort_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        {
            match self.apply_thinking_level_live(eff).await {
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Ok(_) => {
                    self.rollback_turn_reservation(&turn_id);
                    return Ok(WitResult::Err(format!(
                        "Pi 当前不支持热切换思考强度 `{eff}`，需重启会话"
                    )));
                }
                Err(err) => {
                    self.rollback_turn_reservation(&turn_id);
                    return Ok(WitResult::Err(err));
                }
            }
        }
        if let Some(raw_pm) = turn
            .permission_mode_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_pi_permission_mode(Some(raw_pm));
            let mut mode_guard = self.core.current_permission_mode.lock().await;
            if let Err(err) = write_mode_file_atomic(&self.core.mode_file_path, norm) {
                drop(mode_guard);
                self.rollback_turn_reservation(&turn_id);
                return Ok(WitResult::Err(err));
            }
            *mode_guard = norm.to_string();
        }

        // 二次核验占位期间未发生关闭或强中断
        let still_active = {
            let active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            active
                .as_ref()
                .is_some_and(|cur| cur.turn_id == turn_id && !cur.interrupted && !cur.force_killed)
        };
        if !still_active
            || !self.core.alive.load(Ordering::SeqCst)
            || self.core.closing.load(Ordering::SeqCst)
        {
            self.rollback_turn_reservation(&turn_id);
            return Ok(WitResult::Err("Pi 轮次在启动前已中断或关闭".into()));
        }

        self.core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_for_new_turn();
        self.core.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

        if is_compact {
            let instructions = trimmed_prompt
                .get("/compact".len()..)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut cmd_obj = json!({ "type": "compact" });
            if let Some(inst) = instructions {
                cmd_obj["customInstructions"] = json!(inst);
            }
            self.core
                .hub
                .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                    phase: CompactionPhase::Started,
                    summary: None,
                    error: None,
                    pre_tokens: None,
                    post_tokens: None,
                }));
            match self
                .core
                .send_rpc_command(cmd_obj, Duration::from_secs(60))
                .await
            {
                Ok(data) => {
                    let (summary, pre_tokens, post_tokens) =
                        crate::native_ops::extract_compaction_metrics(&data);
                    self.core
                        .hub
                        .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                            phase: CompactionPhase::Completed,
                            summary,
                            error: None,
                            pre_tokens,
                            post_tokens,
                        }));
                    self.core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: turn_id.clone(),
                        subagent_id: None,
                        delta: "已完成 Pi 会话上下文压缩。\n".into(),
                    }));
                    let post_epoch = self.core.bump_context_epoch();
                    self.core
                        .finish_active_turn(
                            Some(&turn_id),
                            TurnOutcome::Completed {
                                summary: None,
                                interrupted: false,
                            },
                        )
                        .await;
                    crate::native_ops::spawn_refresh_session_stats(
                        Arc::clone(&self.core),
                        post_epoch,
                        None,
                    );
                    return Ok(WitResult::Ok(turn_id));
                }
                Err(err) => {
                    self.core
                        .hub
                        .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                            phase: CompactionPhase::Failed,
                            summary: None,
                            error: Some(err.clone()),
                            pre_tokens: None,
                            post_tokens: None,
                        }));
                    self.core
                        .finish_active_turn(
                            Some(&turn_id),
                            TurnOutcome::Failed {
                                error: err.clone(),
                                interrupted: false,
                            },
                        )
                        .await;
                    return Ok(WitResult::Err(err));
                }
            }
        }

        let composed = match turn
            .system_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(note) => format!("[System Note]\n{note}\n\n{}", turn.prompt),
            None => turn.prompt,
        };
        let (msg, images) = prepare_pi_message_and_images(&composed, &turn.attachments);
        let mut cmd_obj = json!({
            "type": "prompt",
            "message": msg,
        });
        if !images.is_empty() {
            cmd_obj["images"] = Value::Array(images);
        }

        match self
            .core
            .send_rpc_command(cmd_obj, Duration::from_secs(20))
            .await
        {
            Ok(data) => {
                crate::native_ops::record_pi_checkpoint(&self.core, &data, &turn_id);
                Ok(WitResult::Ok(turn_id))
            }
            Err(err) => {
                self.core
                    .finish_active_turn(
                        Some(&turn_id),
                        TurnOutcome::Failed {
                            error: err.clone(),
                            interrupted: false,
                        },
                    )
                    .await;
                Ok(WitResult::Err(err))
            }
        }
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let matched = {
            let guard = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .is_some_and(|cur| turn_id.is_empty() || cur.turn_id == turn_id)
        };
        if !matched {
            return Ok(WitResult::Err("Pi 当前无匹配活跃轮次，无法实时插入".into()));
        }
        let (msg, images) = prepare_pi_message_and_images(&message, &attachments);
        let mut payload = json!({
            "type": "steer",
            "message": msg,
        });
        if !images.is_empty() {
            payload["images"] = Value::Array(images);
        }
        match self
            .core
            .send_rpc_command(payload, Duration::from_secs(10))
            .await
        {
            Ok(_) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let matched_tid = {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !turn_id.is_empty() {
                match active.as_mut() {
                    Some(cur) if cur.turn_id == turn_id => {
                        cur.interrupted = true;
                        if force {
                            cur.force_killed = true;
                        }
                        cur.turn_id.clone()
                    }
                    // 陈旧或不匹配的 turn_id 必须直接忽略，绝不误杀新轮次
                    _ => return Ok(WitResult::Ok(())),
                }
            } else if let Some(cur) = active.as_mut() {
                cur.interrupted = true;
                if force {
                    cur.force_killed = true;
                }
                cur.turn_id.clone()
            } else {
                return Ok(WitResult::Ok(()));
            }
        };

        if force {
            self.core
                .shutdown_all(Some("force_interrupted".into()), false)
                .await;
            return Ok(WitResult::Ok(()));
        }

        self.core
            .withdraw_pending_interactions(Some(&matched_tid))
            .await;
        let _ = self
            .core
            .send_rpc_command(json!({ "type": "abort" }), Duration::from_secs(5))
            .await;
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let entry = {
            let mut map = self.core.pending_permissions.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(reply);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!("未找到待审批权限请求: {request_id}")))
        }
    }

    async fn respond_user_input(
        &self,
        request_id: String,
        answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let entry = {
            let mut map = self.core.pending_user_inputs.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(answers_json);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!(
                "未找到待回答的用户输入请求: {request_id}"
            )))
        }
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Pi 热会话已关闭，无法更新选项".into()));
        }

        let mut outcome = OptionUpdateOutcome::AppliedLive;

        if let Some(raw_pm) = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_pi_permission_mode(Some(raw_pm));
            let mut mode_guard = self.core.current_permission_mode.lock().await;
            if let Err(err) = write_mode_file_atomic(&self.core.mode_file_path, norm) {
                return Ok(WitResult::Err(err));
            }
            *mode_guard = norm.to_string();
        }

        if let Some(model) = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "default")
        {
            match self.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(err) => return Ok(WitResult::Err(err)),
            }
        }

        if let Some(effort) = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        {
            match self.apply_thinking_level_live(effort).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(err) => return Ok(WitResult::Err(err)),
            }
        } else if patch.clear_reasoning_effort {
            // Pi RPC 仅支持显式思考档位（set_thinking_level），不支持重置为模型默认；诚实返回 RequiresRestart。
            return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
        }

        Ok(WitResult::Ok(outcome))
    }

    async fn compact(
        &self,
        instructions: Option<String>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        match crate::native_ops::compact_session(&self.core, instructions).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn stop_subagent(&self, _subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "Pi CLI 不支持独立停止单个子代理，请使用 interrupt_turn 中止当前轮次".into(),
        ))
    }

    async fn fork(&self, req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        match crate::native_ops::fork_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn rewind(&self, req: RewindRequest) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        match crate::native_ops::rewind_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn enqueue_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        match crate::native_ops::enqueue_followup(&self.core, message, attachments).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn configure_queue(
        &self,
        steering_mode: Option<QueueDeliveryMode>,
        followup_mode: Option<QueueDeliveryMode>,
        clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        match crate::native_ops::configure_queue(&self.core, steering_mode, followup_mode, clear)
            .await
        {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn set_auto_compaction(&self, enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        match crate::native_ops::set_auto_compaction(&self.core, enabled).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err(
            "Pi CLI 不支持独立原生支线问答 RPC，请通过编排层临时分叉（ephemeral-fork）执行".into(),
        ))
    }

    async fn get_session_diff(&self) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(WitResult::Err("Pi CLI 当前不支持原生会话 Diff 查询".into()))
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        let pid_opt = {
            let mut guard = self.core.child.lock().await;
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(_)) => {
                        *guard = None;
                        self.core.alive.store(false, Ordering::SeqCst);
                        None
                    }
                    Ok(None) => child.id(),
                    Err(_) => None,
                },
                None => None,
            }
        };
        let alive = pid_opt.is_some()
            && self.core.alive.load(Ordering::SeqCst)
            && !self.core.closing.load(Ordering::SeqCst);
        let busy = self.core.busy.load(Ordering::SeqCst);
        let pending_permission_count = self.core.pending_permission_count.load(Ordering::SeqCst);
        let has_parked = self
            .core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_parked_subagents();
        let has_descendants = if alive && !busy {
            match pid_opt {
                Some(pid) => process_group_has_descendants(pid).await,
                None => false,
            }
        } else {
            false
        };

        Ok(SessionHealth {
            alive,
            busy,
            has_active_background_work: has_parked || has_descendants,
            pending_permission_count,
        })
    }

    async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
        self.core.shutdown_all(Some("closed".into()), true).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.core.shutdown_all(Some("released".into()), true).await;
    }
}
