//! OpenAI Codex `SharedAppServer` 多会话复用池：
//! 按 `(canonical_binary_path, overlay_hash, env_hash)` 共享长驻 `codex app-server` 子进程，
//! 按 `threadId` / `parentThreadId` / `turnId` 隔离路由全部通知与服务端双向审批/用户输入请求；
//! 租约归零时先彻底回收子进程树再释放受管 Overlay 守卫，零孤儿残留。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ring::digest::{Context as ShaContext, SHA256};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::types::SessionOpenSpec;
use zf_runtime_kit::proc::{configure_isolated_command, kill_process_tree};

use crate::materialize::{render_codex_hooks_json, render_codex_mcp_cli_overrides};
use crate::permissions::{
    build_codex_user_input_cancel_response, is_codex_approval_request_method,
    is_codex_user_input_request_method,
};
use crate::{
    codex_home_dir, collect_codex_skill_extra_roots, extract_existing_codex_mcp_keys,
    prepare_codex_overlay_and_args, upsert_env_case_insensitive, PreparedCodexLaunch,
};

/// `SharedAppServer` 复用池唯一键：二进制规范路径 + Overlay 内容指纹 + 归一化环境指纹。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SharedServerKey {
    pub canonical_binary_path: PathBuf,
    pub overlay_hash: String,
    pub env_hash: String,
}

/// 路由到单条 Codex 会话的服务端消息帧。
#[derive(Debug)]
pub enum RoutedServerFrame {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        rpc_id: Value,
        method: String,
        params: Value,
    },
    ServerClosed {
        reason: String,
    },
}

/// JSON-RPC 错误载荷。
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code={})", self.message, self.code)
    }
}

/// 计算 `SessionOpenSpec` 对应的共享 `SharedServerKey`。
/// 只要二进制、Overlay 内容（用户源配置、Hooks、MCP 参数、extra_args、skill_roots）与隔离环境一致，
/// 不同 `stage_dir` 的多条会话自动算出相同键并复用同一 `codex app-server` 进程。
pub fn compute_shared_server_key(
    binary: &str,
    spec: &SessionOpenSpec,
    explicit_user_home: Option<&Path>,
) -> Result<SharedServerKey, String> {
    let canonical_binary_path =
        std::fs::canonicalize(binary).unwrap_or_else(|_| PathBuf::from(binary));

    let source_dir = explicit_user_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| codex_home_dir(&spec.env));
    let user_config_raw = if let Some(src) = source_dir.as_ref() {
        let cfg_path = src.join("config.toml");
        match std::fs::read_to_string(&cfg_path) {
            Ok(content) => Some(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(format!(
                    "只读读取用户 Codex 配置 `{}` 失败: {e}",
                    cfg_path.display()
                ));
            }
        }
    } else {
        None
    };

    let existing_mcp_keys = extract_existing_codex_mcp_keys(user_config_raw.as_deref())?;
    let (mut cli_args, mcp_token_env) =
        render_codex_mcp_cli_overrides(&spec.mcp_servers, &existing_mcp_keys);
    for arg in &spec.extra_args {
        if !arg.trim().is_empty() {
            cli_args.push(arg.clone());
        }
    }

    let hooks_json = render_codex_hooks_json(&spec.hooks);
    let skill_roots = collect_codex_skill_extra_roots(&spec.skill_roots);

    let mut ov_ctx = ShaContext::new(&SHA256);
    if let Some(src) = source_dir.as_ref() {
        let canon_src = std::fs::canonicalize(src).unwrap_or_else(|_| src.clone());
        ov_ctx.update(canon_src.to_string_lossy().as_bytes());
    }
    ov_ctx.update(b"\0cfg\0");
    if let Some(cfg) = user_config_raw.as_deref() {
        ov_ctx.update(cfg.as_bytes());
    }
    ov_ctx.update(b"\0hooks\0");
    ov_ctx.update(hooks_json.to_string().as_bytes());
    ov_ctx.update(b"\0cli\0");
    for arg in &cli_args {
        ov_ctx.update(arg.as_bytes());
        ov_ctx.update(b"\0");
    }
    ov_ctx.update(b"\0skills\0");
    for root in &skill_roots {
        ov_ctx.update(root.as_bytes());
        ov_ctx.update(b"\0");
    }
    let overlay_hash = hex::encode(ov_ctx.finish().as_ref());

    // 归一化子进程环境并排除动态 CODEX_HOME 路径，确保跨会话稳定复用
    let mut env_pairs: Vec<(String, String)> = Vec::with_capacity(spec.env.len() + mcp_token_env.len() + 3);
    for kv in &spec.env {
        if !kv.key.eq_ignore_ascii_case("CODEX_HOME") {
            upsert_env_case_insensitive(&mut env_pairs, kv.key.clone(), kv.value.clone());
        }
    }
    upsert_env_case_insensitive(&mut env_pairs, "ZF_RUNTIME".into(), "codex".into());
    upsert_env_case_insensitive(
        &mut env_pairs,
        "ZF_HOOK_FORMAT".into(),
        "codex-nested".into(),
    );
    let zf_bin = spec.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty()
        && !env_pairs
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ZF_BIN") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env_pairs, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !spec.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env_pairs, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !env_pairs
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL"))
    {
        upsert_env_case_insensitive(&mut env_pairs, "ZF_ALLOW_SHELL".into(), "1".into());
    }
    for (k, v) in mcp_token_env {
        upsert_env_case_insensitive(&mut env_pairs, k, v);
    }

    let sorted_env: BTreeMap<String, String> = env_pairs
        .into_iter()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();
    let mut env_ctx = ShaContext::new(&SHA256);
    for (k, v) in sorted_env {
        env_ctx.update(k.as_bytes());
        env_ctx.update(b"=");
        env_ctx.update(v.as_bytes());
        env_ctx.update(b"\0");
    }
    let env_hash = hex::encode(env_ctx.finish().as_ref());

    Ok(SharedServerKey {
        canonical_binary_path,
        overlay_hash,
        env_hash,
    })
}

const MAX_RETIRED_THREAD_IDS: usize = 256;

struct RouterTables {
    sessions: HashMap<u64, mpsc::UnboundedSender<RoutedServerFrame>>,
    thread_routes: HashMap<String, u64>,
    turn_routes: HashMap<String, u64>,
    retired_thread_ids: HashSet<String>,
    retired_thread_order: VecDeque<String>,
}

impl RouterTables {
    fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            thread_routes: HashMap::new(),
            turn_routes: HashMap::new(),
            retired_thread_ids: HashSet::new(),
            retired_thread_order: VecDeque::new(),
        }
    }

    fn retire_thread_id(&mut self, tid: String) {
        if tid.is_empty() || !self.retired_thread_ids.insert(tid.clone()) {
            return;
        }
        self.retired_thread_order.push_back(tid);
        while self.retired_thread_order.len() > MAX_RETIRED_THREAD_IDS {
            if let Some(evicted) = self.retired_thread_order.pop_front() {
                self.retired_thread_ids.remove(&evicted);
            }
        }
    }

    fn unretire_thread_id(&mut self, tid: &str) {
        if self.retired_thread_ids.remove(tid) {
            self.retired_thread_order.retain(|item| item != tid);
        }
    }

    fn unregister_session(&mut self, session_id: u64) {
        self.sessions.remove(&session_id);
        let removed_threads: Vec<String> = self
            .thread_routes
            .iter()
            .filter_map(|(tid, &sid)| (sid == session_id).then(|| tid.clone()))
            .collect();
        for tid in removed_threads {
            self.thread_routes.remove(&tid);
            self.retire_thread_id(tid);
        }
        self.turn_routes.retain(|_, &mut sid| sid != session_id);
    }
}

struct PendingRpcState {
    closed: bool,
    close_reason: Option<String>,
    waiters: HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>,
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
        for (_, tx) in self.waiters.drain() {
            let _ = tx.send(Err(RpcError {
                code: -32000,
                message: reason.clone(),
            }));
        }
    }
}

/// 共享长驻 `codex app-server` 实例，支持任意数量会话并发多路复用。
pub struct SharedAppServer {
    next_rpc_id: AtomicU64,
    next_session_route_id: AtomicU64,
    active_leases: AtomicUsize,
    alive: AtomicBool,
    skills_extra_roots_degraded: AtomicBool,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Mutex<Option<Child>>,
    child_pid: std::sync::Mutex<Option<u32>>,
    pending_rpc: Arc<Mutex<PendingRpcState>>,
    router: Arc<std::sync::Mutex<RouterTables>>,
    stderr_handle: Mutex<Option<tokio::task::JoinHandle<String>>>,
    reader_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 受管 `CODEX_HOME` Overlay 守卫：严禁在子进程存活期释放！
    prepared: std::sync::Mutex<Option<PreparedCodexLaunch>>,
    shutdown_gate: Mutex<()>,
}

/// 从 Codex 服务端通知或请求参数中提取 `(thread_id, parent_thread_id, turn_id)` 用于路由。
fn extract_routing_ids(params: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let pick_nested = |pointers: &[&str]| -> Option<String> {
        for ptr in pointers {
            if let Some(s) = params
                .pointer(ptr)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
        None
    };

    let thread_id = pick_nested(&[
        "/threadId",
        "/thread_id",
        "/thread/id",
        "/turn/threadId",
        "/turn/thread_id",
        "/item/threadId",
        "/item/thread_id",
        "/conversationId",
        "/conversation_id",
    ]);
    let parent_thread_id = pick_nested(&[
        "/parentThreadId",
        "/parent_thread_id",
        "/thread/parentThreadId",
        "/thread/parent_thread_id",
        "/thread/source/subAgent/thread_spawn/parent_thread_id",
        "/thread/source/subAgent/threadSpawn/parentThreadId",
        "/item/senderThreadId",
        "/item/sender_thread_id",
        "/item/parentThreadId",
    ]);
    let turn_id = pick_nested(&["/turnId", "/turn_id", "/turn/id", "/item/turnId"]);

    (thread_id, parent_thread_id, turn_id)
}

impl SharedAppServer {
    async fn spawn_and_initialize(
        binary: &str,
        spec: &SessionOpenSpec,
    ) -> Result<Arc<Self>, String> {
        // 共享服务端使用独立的 0700 托管临时 Overlay 目录，避免首条会话的 stage_dir 生命周期影响其他复用会话
        let mut shared_spec = spec.clone();
        shared_spec.stage_dir.clear();
        let prepared = prepare_codex_overlay_and_args(&shared_spec, None)?;

        let mut cmd = Command::new(binary);
        cmd.args(&prepared.cli_args)
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !spec.cwd.trim().is_empty() && Path::new(spec.cwd.trim()).is_dir() {
            cmd.current_dir(spec.cwd.trim());
        }
        configure_isolated_command(&mut cmd);
        for (k, v) in &prepared.env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动共享 `codex app-server` 失败: {e}"))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "codex app-server stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "codex app-server stdout 不可用".to_string())?;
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

        let server = Arc::new(Self {
            next_rpc_id: AtomicU64::new(1),
            next_session_route_id: AtomicU64::new(1),
            active_leases: AtomicUsize::new(0),
            alive: AtomicBool::new(true),
            skills_extra_roots_degraded: AtomicBool::new(false),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child: Mutex::new(Some(child)),
            child_pid: std::sync::Mutex::new(pid),
            pending_rpc: Arc::new(Mutex::new(PendingRpcState::new())),
            router: Arc::new(std::sync::Mutex::new(RouterTables::new())),
            stderr_handle: Mutex::new(stderr_handle),
            reader_handle: Mutex::new(None),
            prepared: std::sync::Mutex::new(Some(prepared)),
            shutdown_gate: Mutex::new(()),
        });

        let reader_server = Arc::clone(&server);
        let reader_task = tokio::spawn(async move {
            reader_server.run_stdout_loop(stdout).await;
        });
        *server.reader_handle.lock().await = Some(reader_task);

        // 1. JSON-RPC initialize 握手
        let init_res = server
            .send_rpc_request(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "zeroflow",
                        "title": "ZeroFlow Desktop",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": { "experimentalApi": true }
                }),
                Duration::from_secs(15),
            )
            .await;
        if let Err(err) = init_res {
            server.shutdown("initialize 握手失败").await;
            return Err(format!("Codex app-server initialize 失败: {err}"));
        }

        if let Err(err) = server
            .send_rpc_notification("initialized", json!({}))
            .await
        {
            server.shutdown("发送 initialized 失败").await;
            return Err(err);
        }

        // 2. 可选注册 extra skill roots（旧版不支持时显式标记降级，绝不中断）
        let extra_roots = collect_codex_skill_extra_roots(&spec.skill_roots);
        if !extra_roots.is_empty() {
            if server
                .send_rpc_request(
                    "skills/extraRoots/set",
                    json!({ "roots": extra_roots }),
                    Duration::from_secs(10),
                )
                .await
                .is_err()
            {
                server
                    .skills_extra_roots_degraded
                    .store(true, Ordering::SeqCst);
            }
        }

        Ok(server)
    }

    async fn run_stdout_loop(self: Arc<Self>, stdout: tokio::process::ChildStdout) {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };

            let has_method = msg.get("method").and_then(Value::as_str).is_some();
            let has_id = msg.get("id").is_some_and(|v| !v.is_null());

            // A) Client -> Server 响应
            if !has_method && has_id {
                if let Some(resp_id) = msg.get("id").and_then(Value::as_u64) {
                    let waiter = self.pending_rpc.lock().await.waiters.remove(&resp_id);
                    if let Some(tx) = waiter {
                        if let Some(err) = msg.get("error").filter(|e| !e.is_null()) {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Codex RPC 错误")
                                .to_string();
                            let _ = tx.send(Err(RpcError { code, message }));
                        } else {
                            let result = msg.get("result").cloned().unwrap_or(Value::Null);
                            let _ = tx.send(Ok(result));
                        }
                    }
                }
                continue;
            }

            // B) Server -> Client 通知或请求：按 threadId / parentThreadId / turnId 精准路由
            let Some(method) = msg.get("method").and_then(Value::as_str) else {
                continue;
            };
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let target_tx = self.resolve_route_sender(method, &params);

            if has_id {
                let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
                if let Some(tx) = target_tx {
                    if tx
                        .send(RoutedServerFrame::Request {
                            rpc_id: rpc_id.clone(),
                            method: method.to_string(),
                            params,
                        })
                        .is_ok()
                    {
                        continue;
                    }
                }
                // 无存活目标会话时必须立即回包，避免共享 app-server 永久阻塞
                self.reply_unroutable_server_request(rpc_id, method).await;
            } else if let Some(tx) = target_tx {
                let _ = tx.send(RoutedServerFrame::Notification {
                    method: method.to_string(),
                    params,
                });
            }
        }

        // stdout EOF：标记死亡、唤醒全部挂起 RPC 并通知所有存活会话收口
        self.alive.store(false, Ordering::SeqCst);
        let stderr_note = {
            let handle = self.stderr_handle.lock().await.take();
            match handle {
                Some(h) => tokio::time::timeout(Duration::from_millis(500), h)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default(),
                None => String::new(),
            }
        };
        let reason = if stderr_note.is_empty() {
            "Codex app-server 进程已退出".to_string()
        } else {
            format!("Codex app-server 进程退出: {stderr_note}")
        };
        self.pending_rpc.lock().await.close_and_drain(reason.clone());
        let senders: Vec<mpsc::UnboundedSender<RoutedServerFrame>> = {
            let mut tbl = self.router.lock().unwrap_or_else(|e| e.into_inner());
            let all = tbl.sessions.values().cloned().collect();
            tbl.sessions.clear();
            tbl.thread_routes.clear();
            tbl.turn_routes.clear();
            all
        };
        for tx in senders {
            let _ = tx.send(RoutedServerFrame::ServerClosed {
                reason: reason.clone(),
            });
        }
    }

    fn bind_collab_receivers_if_present(
        tbl: &mut RouterTables,
        method: &str,
        params: &Value,
        session_id: u64,
    ) {
        if !matches!(method, "item/started" | "item/updated" | "item/completed") {
            return;
        }
        let Some(item) = params.get("item") else {
            return;
        };
        if item.get("type").and_then(Value::as_str) != Some("collabAgentToolCall") {
            return;
        }
        if let Some(arr) = item
            .get("receiverThreadIds")
            .or_else(|| item.get("receiver_thread_ids"))
            .and_then(Value::as_array)
        {
            for v in arr {
                if let Some(tid) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if !tbl.retired_thread_ids.contains(tid) {
                        tbl.thread_routes.insert(tid.to_string(), session_id);
                    }
                }
            }
        }
        for key in [
            "receiverThreadId",
            "receiver_thread_id",
            "childThreadId",
            "child_thread_id",
            "agentThreadId",
            "agent_thread_id",
            "targetThreadId",
        ] {
            if let Some(tid) = item.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                if !tbl.retired_thread_ids.contains(tid) {
                    tbl.thread_routes.insert(tid.to_string(), session_id);
                }
            }
        }
        if let Some(states) = item
            .get("agentsStates")
            .or_else(|| item.get("agents_states"))
            .and_then(Value::as_object)
        {
            for tid in states.keys() {
                let trimmed = tid.trim();
                if !trimmed.is_empty() && !tbl.retired_thread_ids.contains(trimmed) {
                    tbl.thread_routes.insert(trimmed.to_string(), session_id);
                }
            }
        }
    }

    fn resolve_route_sender(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<mpsc::UnboundedSender<RoutedServerFrame>> {
        let (thread_id, parent_thread_id, turn_id) = extract_routing_ids(params);
        let mut tbl = self.router.lock().unwrap_or_else(|e| e.into_inner());

        // 已注销会话的迟到帧必须立即丢弃，严禁串话路由到其他存活会话
        if let Some(tid) = thread_id.as_deref() {
            if tbl.retired_thread_ids.contains(tid) {
                return None;
            }
        }

        let resolved_sid = if let Some(tid) = thread_id.as_deref() {
            if let Some(&sid) = tbl.thread_routes.get(tid) {
                Some(sid)
            } else if let Some(ptid) = parent_thread_id.as_deref() {
                if !tbl.retired_thread_ids.contains(ptid) {
                    if let Some(&sid) = tbl.thread_routes.get(ptid) {
                        tbl.thread_routes.insert(tid.to_string(), sid);
                        Some(sid)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
        .or_else(|| {
            turn_id
                .as_deref()
                .and_then(|turn| tbl.turn_routes.get(turn).copied())
                .inspect(|&sid| {
                    if let Some(tid) = thread_id.as_deref() {
                        tbl.thread_routes.insert(tid.to_string(), sid);
                    }
                })
        })
        .or_else(|| {
            // 仅无 thread_id 作用域的全局通知允许回退到唯一存活会话；未知 thread_id 绝不串话
            if thread_id.is_none() && tbl.sessions.len() == 1 {
                let (&sid, _) = tbl.sessions.iter().next()?;
                Some(sid)
            } else {
                None
            }
        });

        let sid = resolved_sid?;
        Self::bind_collab_receivers_if_present(&mut tbl, method, params, sid);
        tbl.sessions.get(&sid).cloned()
    }

    async fn reply_unroutable_server_request(&self, rpc_id: Value, method: &str) {
        if is_codex_approval_request_method(method) {
            let _ = self
                .send_rpc_result(rpc_id, json!({ "decision": "cancel" }))
                .await;
        } else if is_codex_user_input_request_method(method) {
            let _ = self
                .send_rpc_result(rpc_id, build_codex_user_input_cancel_response(method))
                .await;
        } else {
            let _ = self
                .send_rpc_error(
                    rpc_id,
                    -32601,
                    "Target Codex session is no longer active in ZeroFlow.",
                )
                .await;
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn child_pid(&self) -> Option<u32> {
        *self.child_pid.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn lease_count(&self) -> usize {
        self.active_leases.load(Ordering::SeqCst)
    }

    pub fn skills_extra_roots_degraded(&self) -> bool {
        self.skills_extra_roots_degraded.load(Ordering::SeqCst)
    }

    async fn write_json_line(&self, payload: &Value) -> Result<(), String> {
        let mut bytes =
            serde_json::to_vec(payload).map_err(|e| format!("序列化 Codex JSON-RPC 失败: {e}"))?;
        bytes.push(b'\n');
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("Codex app-server stdin 已关闭".into());
        };
        stdin
            .write_all(&bytes)
            .await
            .map_err(|e| format!("写入 Codex stdin 失败: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("刷新 Codex stdin 失败: {e}"))?;
        Ok(())
    }

    pub async fn send_rpc_request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let rx = {
            let mut pending = self.pending_rpc.lock().await;
            if pending.closed {
                return Err(RpcError {
                    code: -32000,
                    message: pending
                        .close_reason
                        .clone()
                        .unwrap_or_else(|| "Codex app-server 已关闭".into()),
                });
            }
            let (tx, rx) = oneshot::channel();
            pending.waiters.insert(id, tx);
            rx
        };

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.write_json_line(&payload).await {
            self.pending_rpc.lock().await.waiters.remove(&id);
            return Err(RpcError {
                code: -32000,
                message: err,
            });
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(RpcError {
                code: -32000,
                message: "Codex RPC 等待通道已关闭".into(),
            }),
            Err(_) => {
                self.pending_rpc.lock().await.waiters.remove(&id);
                Err(RpcError {
                    code: -32001,
                    message: format!("等待 Codex RPC `{method}` 响应超时"),
                })
            }
        }
    }

    pub async fn send_rpc_notification(&self, method: &str, params: Value) -> Result<(), String> {
        self.write_json_line(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    pub async fn send_rpc_result(&self, rpc_id: Value, result: Value) -> Result<(), String> {
        self.write_json_line(&json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": result,
        }))
        .await
    }

    pub async fn send_rpc_error(
        &self,
        rpc_id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), String> {
        self.write_json_line(&json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": code,
                "message": message,
            }
        }))
        .await
    }

    /// 彻底关闭 `codex app-server` 进程树，等待退出后再释放受管 Overlay 守卫。
    pub async fn shutdown(&self, reason: &str) {
        let _gate = self.shutdown_gate.lock().await;
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.stdin.lock().await.take();
        self.pending_rpc
            .lock()
            .await
            .close_and_drain(reason.to_string());

        if let Some(mut child) = self.child.lock().await.take() {
            if tokio::time::timeout(Duration::from_millis(250), child.wait())
                .await
                .is_err()
            {
                kill_process_tree(&mut child).await;
            }
        }
        *self.child_pid.lock().unwrap_or_else(|e| e.into_inner()) = None;

        if let Some(handle) = self.reader_handle.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }
        if let Some(handle) = self.stderr_handle.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
        }

        // 严禁在子进程树彻底退出之前释放 CODEX_HOME Overlay 守卫
        let guard = self
            .prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }

    /// 检查底层子进程是否仍真实存活。
    pub async fn probe_child_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.child.lock().await;
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => {
                    *guard = None;
                    self.alive.store(false, Ordering::SeqCst);
                    *self.child_pid.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    false
                }
                Ok(None) => true,
                Err(_) => false,
            },
            None => false,
        }
    }
}

struct PoolEntry {
    server: Arc<SharedAppServer>,
}

/// 进程级 `SharedAppServer` 复用池。
pub struct SharedAppServerPool {
    entries: Mutex<HashMap<SharedServerKey, PoolEntry>>,
}

impl Default for SharedAppServerPool {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAppServerPool {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// 返回当前池中存活的共享服务端数量（供测试与监控使用）。
    pub async fn active_server_count(&self) -> usize {
        self.entries.lock().await.len()
    }

    /// 为单条 Codex 会话申请共享进程租约，返回 `(租约句柄, 路由事件接收端)`。
    pub async fn acquire(
        self: &Arc<Self>,
        binary: &str,
        spec: &SessionOpenSpec,
    ) -> Result<(SharedServerLease, mpsc::UnboundedReceiver<RoutedServerFrame>), String> {
        let key = compute_shared_server_key(binary, spec, None)?;

        let server = {
            let mut map = self.entries.lock().await;
            let reuse = match map.get(&key) {
                Some(entry) if entry.server.probe_child_alive().await => Some(Arc::clone(&entry.server)),
                Some(_) => {
                    if let Some(dead) = map.remove(&key) {
                        dead.server.shutdown("回收已退出共享进程").await;
                    }
                    None
                }
                None => None,
            };

            match reuse {
                Some(srv) => {
                    srv.active_leases.fetch_add(1, Ordering::SeqCst);
                    srv
                }
                None => {
                    let srv = SharedAppServer::spawn_and_initialize(binary, spec).await?;
                    srv.active_leases.store(1, Ordering::SeqCst);
                    map.insert(
                        key.clone(),
                        PoolEntry {
                            server: Arc::clone(&srv),
                        },
                    );
                    srv
                }
            }
        };

        let route_id = server
            .next_session_route_id
            .fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .insert(route_id, tx);

        let lease = SharedServerLease {
            pool: Arc::clone(self),
            key,
            server,
            route_id,
            released: AtomicBool::new(false),
        };
        Ok((lease, rx))
    }

    async fn release_inner(
        &self,
        key: &SharedServerKey,
        server: &Arc<SharedAppServer>,
        route_id: u64,
    ) {
        server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unregister_session(route_id);

        let should_shutdown = {
            let mut map = self.entries.lock().await;
            let prev = server.active_leases.fetch_sub(1, Ordering::SeqCst);
            if prev <= 1 {
                if let Some(entry) = map.get(key) {
                    if Arc::ptr_eq(&entry.server, server) {
                        map.remove(key);
                    }
                }
                true
            } else {
                false
            }
        };

        if should_shutdown {
            server.shutdown("所有 Codex 会话租约已释放").await;
        }
    }

    /// 持池锁原子核验当前租约是否为唯一持有者；若是则立即从池中摘除并返回 `true`，防止强杀前被并发 `acquire` 复用。
    pub async fn evict_if_sole_lease(
        &self,
        key: &SharedServerKey,
        server: &Arc<SharedAppServer>,
    ) -> bool {
        let mut map = self.entries.lock().await;
        if let Some(entry) = map.get(key) {
            if Arc::ptr_eq(&entry.server, server) && server.lease_count() <= 1 {
                map.remove(key);
                return true;
            }
        }
        false
    }
}

/// 全局共享 `SharedAppServerPool` 单例（供 `CodexRuntimeImpl` 默认复用）。
pub fn global_shared_server_pool() -> Arc<SharedAppServerPool> {
    static GLOBAL: OnceLock<Arc<SharedAppServerPool>> = OnceLock::new();
    Arc::clone(GLOBAL.get_or_init(|| Arc::new(SharedAppServerPool::new())))
}

/// 单条会话持有的 `SharedAppServer` 租约句柄。
pub struct SharedServerLease {
    pool: Arc<SharedAppServerPool>,
    key: SharedServerKey,
    server: Arc<SharedAppServer>,
    route_id: u64,
    released: AtomicBool,
}

impl SharedServerLease {
    pub fn server(&self) -> &Arc<SharedAppServer> {
        &self.server
    }

    pub fn register_thread(&self, thread_id: &str) {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return;
        }
        let mut tbl = self
            .server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tbl.unretire_thread_id(tid);
        tbl.thread_routes.insert(tid.to_string(), self.route_id);
    }

    pub fn unregister_thread(&self, thread_id: &str) {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return;
        }
        let mut tbl = self
            .server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if tbl.thread_routes.get(tid) == Some(&self.route_id) {
            tbl.thread_routes.remove(tid);
            tbl.retire_thread_id(tid.to_string());
        }
    }

    pub fn register_turn(&self, codex_turn_id: &str) {
        let tid = codex_turn_id.trim();
        if tid.is_empty() {
            return;
        }
        self.server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .turn_routes
            .insert(tid.to_string(), self.route_id);
    }

    pub fn unregister_turn(&self, codex_turn_id: &str) {
        let mut tbl = self
            .server
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if tbl.turn_routes.get(codex_turn_id) == Some(&self.route_id) {
            tbl.turn_routes.remove(codex_turn_id);
        }
    }

    pub fn skills_extra_roots_degraded(&self) -> bool {
        self.server.skills_extra_roots_degraded()
    }

    pub fn lease_count(&self) -> usize {
        self.server.lease_count()
    }

    pub async fn probe_alive(&self) -> bool {
        !self.released.load(Ordering::SeqCst) && self.server.probe_child_alive().await
    }

    pub fn child_pid(&self) -> Option<u32> {
        self.server.child_pid()
    }

    /// 仅当当前租约是共享进程的唯一持有者时原子摘除并强杀进程树，避免误杀同池并发新会话。
    pub async fn force_kill_if_sole_lease(&self) -> bool {
        if self.pool.evict_if_sole_lease(&self.key, &self.server).await {
            self.server.shutdown("强制终止当前独占 Codex 会话").await;
            true
        } else {
            false
        }
    }

    /// 显式异步释放租约；若为最后一条租约，立即回收进程树与受管 Overlay。
    pub async fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        self.pool
            .release_inner(&self.key, &self.server, self.route_id)
            .await;
    }
}

impl Drop for SharedServerLease {
    fn drop(&mut self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let pool = Arc::clone(&self.pool);
        let key = self.key.clone();
        let server = Arc::clone(&self.server);
        let route_id = self.route_id;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                pool.release_inner(&key, &server, route_id).await;
            });
        }
    }
}
