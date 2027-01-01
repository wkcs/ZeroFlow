//! 轻量通用 ACP (Agent Client Protocol) JSON-RPC 2.0 stdio 引擎。
//! 供 OpenCode、Qoder、Grok Build、DeepSeek Harness (dsh) 等插件共用，支持原生 mcpServers 注入、
//! around_session_open 瞬时规则清理、session/request_permission 桥接 `zf hook pre-tool`、
//! 通用模型目录探测与长连接热续话。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, McpServerSpec, McpTransport, ModelDescriptor,
    PermissionModeDescriptor, SlashCommandDescriptor, TextChunkEvent, TokenUsage,
    ToolFinishedEvent, ToolPolicySpec, ToolStartedEvent, TurnTerminalEvent,
};

use crate::proc::{configure_isolated_command, kill_process_tree};

/// 在 `session/new` 或 `session/load` 前置执行准备，返回一个无论成功失败都会立即调用的清理闭包。
pub type AcpOpenGuard =
    Box<dyn FnOnce(&Path) -> std::result::Result<Box<dyn FnOnce() + Send>, String> + Send>;

#[derive(Debug, Clone)]
pub struct AcpLaunchConfig {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub runtime_name: String,
    pub mcp_servers: Vec<McpServerSpec>,
    pub tool_policy: ToolPolicySpec,
    pub resume_session_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

/// 内部 RPC 调用错误分类：区分服务端业务错误与传输/超时中断。
pub(crate) enum RpcError {
    /// 服务端返回的 JSON-RPC error 对象（如方法不支持、会话不存在）。
    Server(String),
    /// 通道关闭、写入失败或调用超时等传输层错误。
    Transport(String),
}

impl RpcError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Server(msg) | Self::Transport(msg) => msg,
        }
    }
}

/// 待决 RPC 请求表与连接关闭状态，确保通道断开或进程退出时立即唤醒所有等待方。
pub(crate) struct PendingState {
    pub(crate) closed: bool,
    pub(crate) close_reason: Option<String>,
    pub(crate) waiters: HashMap<u64, oneshot::Sender<std::result::Result<Value, RpcError>>>,
}

impl PendingState {
    pub(crate) fn new() -> Self {
        Self {
            closed: false,
            close_reason: None,
            waiters: HashMap::new(),
        }
    }

    pub(crate) fn close_and_drain(&mut self, reason: String) {
        if !self.closed {
            self.closed = true;
            self.close_reason = Some(reason.clone());
        }
        let msg = self
            .close_reason
            .clone()
            .unwrap_or_else(|| "ACP 通道已关闭".to_string());
        for (_, tx) in self.waiters.drain() {
            let _ = tx.send(Err(RpcError::Transport(msg.clone())));
        }
    }
}

/// `_session/steering` 注入结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpSteerOutcome {
    /// 已注入当前活跃回合（不产生新的 `Completed` 事件）
    Injected,
    /// 当前无运行中的回合，调用方应改发普通 `session/prompt`
    PromptRequired,
}

pub struct AcpSessionHandle {
    session_id: Arc<Mutex<Option<String>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    pending: Arc<Mutex<PendingState>>,
    next_id: Arc<AtomicU64>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    /// `session/load` 历史回放期间置位：静默丢弃服务端重放的 `session/update`，避免新一轮重复展示历史消息
    suppress_session_updates: Arc<AtomicBool>,
    /// `initialize` 声明的 `_meta.steering.supported` 能力
    steering_supported: Arc<AtomicBool>,
    /// 已发送但尚未收到响应的 `session/prompt` 数
    active_prompts: Arc<AtomicUsize>,
}

/// RAII 作用域清理守卫：无论 `session/new` / `session/load` 成功、失败还是被取消，离开作用域必定执行清理。
pub(crate) struct ScopeCleanup(pub(crate) Option<Box<dyn FnOnce() + Send>>);

impl Drop for ScopeCleanup {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// 将 ZeroFlow `McpServerSpec` 转换为 ACP 标准 `mcpServers` 数组元素。
pub fn to_acp_mcp_servers(servers: &[McpServerSpec]) -> Vec<Value> {
    let mut out = Vec::new();
    for srv in servers {
        let name = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let env_arr: Vec<Value> = srv
                    .env
                    .iter()
                    .map(|kv| json!({ "name": kv.key, "value": kv.value }))
                    .collect();
                out.push(json!({
                    "name": name,
                    "command": cmd,
                    "args": srv.args,
                    "env": env_arr,
                }));
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let typ = match srv.transport {
                    McpTransport::Http => "http",
                    McpTransport::Sse => "sse",
                    McpTransport::Stdio => unreachable!(),
                };
                let headers: Vec<Value> = srv
                    .headers
                    .iter()
                    .map(|kv| json!({ "name": kv.key, "value": kv.value }))
                    .collect();
                out.push(json!({
                    "type": typ,
                    "name": name,
                    "url": url,
                    "headers": headers,
                }));
            }
        }
    }
    out
}

impl AcpSessionHandle {
    pub async fn spawn(
        cfg: AcpLaunchConfig,
        around_session_open: Option<AcpOpenGuard>,
        initial_prompt: String,
        attachments: Vec<AttachmentItem>,
        event_tx: mpsc::UnboundedSender<AgentEvent>,
    ) -> std::result::Result<Self, String> {
        let mut cmd = Command::new(&cfg.binary);
        cmd.args(&cfg.args)
            .current_dir(&cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", &cfg.runtime_name);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 ACP 进程 `{}` 失败: {e}", cfg.binary.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ACP stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ACP stdout 不可用".to_string())?;
        let stderr = child.stderr.take();

        // 后台持续排空 stderr，防止子进程写满管道缓冲区引发死锁，同时保留最近数行用于断连诊断
        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(8)));
        let stderr_task = stderr.map(|stderr_pipe| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr_pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut buf = tail.lock().await;
                    if buf.len() >= 8 {
                        buf.pop_front();
                    }
                    buf.push_back(trimmed.to_string());
                }
            })
        });

        let stdin_arc = Arc::new(Mutex::new(Some(stdin)));
        let child_arc = Arc::new(Mutex::new(Some(child)));
        let pending = Arc::new(Mutex::new(PendingState::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let session_id = Arc::new(Mutex::new(None));
        let suppress_session_updates = Arc::new(AtomicBool::new(false));
        let steering_supported = Arc::new(AtomicBool::new(false));
        let active_prompts = Arc::new(AtomicUsize::new(0));

        // 启动后台 stdout 读循环，分发 RPC 响应、session/update 通知与服务端反向 RPC 请求
        let reader_pending = Arc::clone(&pending);
        let reader_stdin = Arc::clone(&stdin_arc);
        let reader_tx = event_tx.clone();
        let reader_suppress_updates = Arc::clone(&suppress_session_updates);
        let reader_policy = cfg.tool_policy.clone();
        let reader_env = cfg.env.clone();
        let reader_runtime = cfg.runtime_name.clone();
        let reader_stderr = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut tool_states: HashMap<String, AcpToolCallState> = HashMap::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let has_method = val.get("method").and_then(|m| m.as_str()).is_some();
                let id_opt = val.get("id").and_then(|i| i.as_u64());

                if !has_method {
                    // RPC 响应（忽略 `"error": null`，仅非空 error 对象视为错误）
                    if let Some(id) = id_opt {
                        let waiter = reader_pending.lock().await.waiters.remove(&id);
                        if let Some(tx) = waiter {
                            if let Some(err) = val.get("error").filter(|v| !v.is_null()) {
                                let msg = err
                                    .get("message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("ACP RPC 返回错误")
                                    .to_string();
                                let _ = tx.send(Err(RpcError::Server(msg)));
                            } else {
                                let _ =
                                    tx.send(Ok(val.get("result").cloned().unwrap_or(Value::Null)));
                            }
                        }
                    }
                    continue;
                }

                let method = val["method"].as_str().unwrap_or("");
                let params = val.get("params").cloned().unwrap_or(Value::Null);
                let req_id_opt = val.get("id").filter(|v| !v.is_null()).cloned();
                if method == "session/update" {
                    // `session/load` 期间服务端会重放整段历史会话；这些内容已在 ZeroFlow transcript 中持久化，
                    // 若继续下发会被前端当作本轮新增的 agent/工具消息重复渲染
                    if !reader_suppress_updates.load(Ordering::SeqCst) {
                        handle_session_update(&params, &reader_tx, &mut tool_states);
                    }
                } else if method == "session/request_permission" {
                    if let Some(req_id) = req_id_opt {
                        // 异步处理权限回调，避免外部 `zf hook pre-tool` 阻塞 stdout 读循环
                        let stdin_for_perm = Arc::clone(&reader_stdin);
                        let policy_for_perm = reader_policy.clone();
                        let env_for_perm = reader_env.clone();
                        let runtime_for_perm = reader_runtime.clone();
                        tokio::spawn(async move {
                            let decision = evaluate_acp_permission(
                                &params,
                                &policy_for_perm,
                                &env_for_perm,
                                &runtime_for_perm,
                            )
                            .await;
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {
                                    "outcome": {
                                        "outcome": "selected",
                                        "optionId": decision,
                                    }
                                }
                            });
                            let _ = write_json_line(&stdin_for_perm, &reply).await;
                        });
                    }
                } else if let Some(req_id) = req_id_opt {
                    // 对未知服务端反向 RPC 请求回发标准 JSON-RPC 2.0 -32601，防止服务端永久挂起
                    let stdin_for_err = Arc::clone(&reader_stdin);
                    tokio::spawn(async move {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32601,
                                "message": "Method not found",
                            }
                        });
                        let _ = write_json_line(&stdin_for_err, &reply).await;
                    });
                }
            }

            // 短暂等待 stderr 排空任务收尾，避免进程退出瞬间漏掉尾部错误日志
            if let Some(task) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_millis(80), task).await;
            }

            // stdout EOF 或读取异常：立刻标记关闭并唤醒所有未决 RPC 请求，避免调用方永久挂起
            let tail_lines: Vec<String> = reader_stderr.lock().await.iter().cloned().collect();
            let reason = if tail_lines.is_empty() {
                "ACP 进程已退出或输出通道关闭".to_string()
            } else {
                format!(
                    "ACP 进程已退出或输出通道关闭（stderr: {}）",
                    tail_lines.join(" | ")
                )
            };
            reader_pending.lock().await.close_and_drain(reason);
        });

        let handle = Self {
            session_id,
            stdin: stdin_arc,
            child: child_arc,
            pending,
            next_id,
            event_tx,
            suppress_session_updates,
            steering_supported,
            active_prompts,
        };

        // 执行握手与建连；任意阶段失败均先回收子进程树再返回错误
        if let Err(err) = handle
            .handshake_and_start(&cfg, around_session_open, initial_prompt, attachments)
            .await
        {
            handle.shutdown().await;
            return Err(err);
        }

        Ok(handle)
    }

    async fn handshake_and_start(
        &self,
        cfg: &AcpLaunchConfig,
        around_session_open: Option<AcpOpenGuard>,
        initial_prompt: String,
        attachments: Vec<AttachmentItem>,
    ) -> std::result::Result<(), String> {
        // 1. initialize 握手（诚实声明当前客户端不代理服务端 fs/* 与 terminal/* 反向 RPC）
        let init_result = self
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    }
                }),
                Duration::from_secs(20),
            )
            .await
            .map_err(RpcError::into_message)?;
        let steering_supported = init_result
            .pointer("/_meta/steering/supported")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.steering_supported
            .store(steering_supported, Ordering::SeqCst);

        // 1.5 若服务端在 initialize 中声明了需前置 authenticate 的认证方式（如 Antigravity ACP），自动执行鉴权握手
        if let Some(auth_method_id) = select_acp_auto_auth_method(&init_result, &cfg.env) {
            let _ = self
                .rpc_call(
                    "authenticate",
                    json!({ "methodId": auth_method_id }),
                    Duration::from_secs(15),
                )
                .await;
        }

        // 2. session/new 或 session/load（由 ScopeCleanup 保证 around_session_open 无论成败均立即清理）
        // 按服务端 initialize.agentCapabilities.mcpCapabilities 过滤不兼容的远程传输（http / sse），
        // 避免仅支持 stdio 或仅支持 http 的 ACP 运行时拒绝整个 session/new。
        let mcp_caps = init_result.pointer("/agentCapabilities/mcpCapabilities");
        let allow_http = mcp_caps
            .and_then(|c| c.get("http"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_sse = mcp_caps
            .and_then(|c| c.get("sse"))
            .and_then(Value::as_bool)
            .unwrap_or(mcp_caps.is_none());
        let filtered_mcps: Vec<McpServerSpec> = cfg
            .mcp_servers
            .iter()
            .filter(|srv| match srv.transport {
                McpTransport::Stdio => true,
                McpTransport::Http => allow_http,
                McpTransport::Sse => allow_sse,
            })
            .cloned()
            .collect();
        let mcp_arr = to_acp_mcp_servers(&filtered_mcps);
        let open_result: std::result::Result<(String, Value), String> = {
            let _cleanup = match around_session_open {
                Some(hook) => Some(ScopeCleanup(Some(hook(&cfg.cwd)?))),
                None => None,
            };
            if let Some(rsid) = cfg.resume_session_id.as_deref() {
                // ACP 规范要求 `session/load` 在返回前通过 `session/update` 重放完整历史；
                // 这里在 load 期间静默丢弃重放事件，仅从首轮 prompt 之后开始向宿主转发增量事件
                self.suppress_session_updates.store(true, Ordering::SeqCst);
                let res = self
                    .rpc_call(
                        "session/load",
                        json!({
                            "sessionId": rsid,
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await;
                self.suppress_session_updates.store(false, Ordering::SeqCst);
                match res {
                    Ok(v) => {
                        let sid = v
                            .get("sessionId")
                            .and_then(|s| s.as_str())
                            .unwrap_or(rsid)
                            .to_string();
                        Ok((sid, v))
                    }
                    Err(RpcError::Server(msg)) => {
                        // 禁止在适配器层静默降级为 session/new，以免 DeltaResume/NativeResume 在空会话下丢失历史
                        // 并绕过上层 Orchestrator 的二级全量交接重建降级。
                        Err(format!("ACP session/load 恢复会话 `{rsid}` 失败: {msg}"))
                    }
                    Err(RpcError::Transport(err)) => Err(err),
                }
            } else {
                let v = self
                    .rpc_call(
                        "session/new",
                        json!({
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await
                    .map_err(RpcError::into_message)?;
                let sid = v
                    .get("sessionId")
                    .and_then(|s| s.as_str())
                    .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                    .to_string();
                Ok((sid, v))
            }
        };
        let (bound_session_id, open_payload) = open_result?;

        *self.session_id.lock().await = Some(bound_session_id.clone());
        let _ = self
            .event_tx
            .send(AgentEvent::SessionBound(bound_session_id.clone()));

        let latest_config_payload = if let Some(model) = cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            self.apply_session_model(&bound_session_id, model, &open_payload)
                .await?
        } else {
            open_payload
        };

        if let Some(effort) = cfg
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            self.apply_session_effort(&bound_session_id, effort, &latest_config_payload)
                .await?;
        }

        // 3. 发送首轮 prompt（异步等待结束并映射为 Completed / Failed）
        self.send_prompt(initial_prompt, attachments).await
    }

    /// 切换 ACP 会话模型：优先使用标准 `session/set_config_option`（OpenCode 2.x 等），
    /// 必要时回退旧版 `session/set_model`，并返回最新的 `configOptions` 响应供后续设置思考等级使用。
    async fn apply_session_model(
        &self,
        session_id: &str,
        model: &str,
        open_payload: &Value,
    ) -> std::result::Result<Value, String> {
        if let Some((config_id, current_val, contains_in_cfg)) =
            find_model_config_option(open_payload, model)
        {
            if current_val.as_deref() == Some(model) {
                return Ok(open_payload.clone());
            }
            // 仅当目标模型明确列在 `models.availableModels` 中但不在 `configOptions`（如 Antigravity 的 `provider/id:effort` 形态）时，
            // 才跳过 `set_config_option` 改走 `session/set_model`；其余情况仍交由 `set_config_option` 严格校验报错。
            let only_in_available_models =
                !contains_in_cfg && available_models_contains(open_payload, model);
            if !only_in_available_models {
                match self
                    .rpc_call(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": model,
                        }),
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) => {
                        if let Some((_, updated_val, _)) = find_model_config_option(&res, model) {
                            if let Some(actual) = updated_val.as_deref() {
                                if actual != model {
                                    let _ = self.event_tx.send(AgentEvent::CapabilityDegraded(
                                        format!(
                                            "acp_model_mismatch:requested={model},actual={actual}"
                                        ),
                                    ));
                                }
                            }
                        }
                        return Ok(res);
                    }
                    Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                        // 服务端声明了 configOptions 但未实现 set_config_option 时回退到旧版 set_model
                    }
                    Err(RpcError::Server(msg)) => {
                        return Err(format!("切换 ACP 模型 `{model}` 失败: {msg}"));
                    }
                    Err(RpcError::Transport(err)) => {
                        return Err(err);
                    }
                }
            }
        }

        match self
            .rpc_call(
                "session/set_model",
                json!({ "sessionId": session_id, "modelId": model }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(res) => Ok(if res.is_null() {
                open_payload.clone()
            } else {
                res
            }),
            Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                // 兼容部分 session/load 未回传 configOptions 但仅支持 session/set_config_option 的服务端
                match self
                    .rpc_call(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": "model",
                            "value": model,
                        }),
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) => Ok(res),
                    Err(RpcError::Server(fallback_msg)) => {
                        let _ = self.event_tx.send(AgentEvent::CapabilityDegraded(format!(
                            "acp_set_model_unsupported:{model}:{fallback_msg}"
                        )));
                        Ok(open_payload.clone())
                    }
                    Err(RpcError::Transport(err)) => Err(err),
                }
            }
            Err(RpcError::Server(msg)) => {
                let _ = self.event_tx.send(AgentEvent::CapabilityDegraded(format!(
                    "acp_set_model_failed:{model}:{msg}"
                )));
                Ok(open_payload.clone())
            }
            Err(RpcError::Transport(err)) => Err(err),
        }
    }

    /// 设置 ACP 会话思考等级（标准 `category: "thought_level"` / `id: "effort"` 的 `configOptions`）。
    /// 必须放在 `apply_session_model` 之后执行，因为 OpenCode 2.x 仅在选中支持思考等级的模型后才会暴露该选项。
    async fn apply_session_effort(
        &self,
        session_id: &str,
        effort: &str,
        config_payload: &Value,
    ) -> std::result::Result<(), String> {
        let Some((config_id, current_val)) = find_effort_config_option(config_payload) else {
            let _ = self
                .event_tx
                .send(AgentEvent::CapabilityDegraded(format!(
                    "acp_effort_unsupported:{effort}"
                )));
            return Ok(());
        };
        if current_val.as_deref() == Some(effort) {
            return Ok(());
        }
        match self
            .rpc_call(
                "session/set_config_option",
                json!({
                    "sessionId": session_id,
                    "configId": config_id,
                    "value": effort,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(res) => {
                if let Some((_, updated_val)) = find_effort_config_option(&res) {
                    if let Some(actual) = updated_val.as_deref() {
                        if actual != effort {
                            let _ = self.event_tx.send(AgentEvent::CapabilityDegraded(format!(
                                "acp_effort_mismatch:requested={effort},actual={actual}"
                            )));
                        }
                    }
                }
                Ok(())
            }
            Err(RpcError::Server(msg)) => Err(format!("设置 ACP 思考等级 `{effort}` 失败: {msg}")),
            Err(RpcError::Transport(err)) => Err(err),
        }
    }

    /// 当前 ACP 服务端是否通过 `initialize._meta.steering.supported` 声明支持回合内 steering。
    pub fn supports_steering(&self) -> bool {
        self.steering_supported.load(Ordering::SeqCst)
    }

    /// 在当前活跃 ACP 回合中通过 `_session/steering` 注入一条用户消息。
    /// 返回 `Injected` 时不会产生新的 `Completed` 事件；返回 `PromptRequired` 时应改发 `send_prompt`。
    pub async fn steer_prompt(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> std::result::Result<AcpSteerOutcome, String> {
        if !self.supports_steering() {
            return Err("当前 ACP 服务端不支持回合内 steering".into());
        }
        let sid = self
            .session_id
            .lock()
            .await
            .clone()
            .ok_or_else(|| "ACP 会话尚未绑定 sessionId".to_string())?;
        let prompt_blocks = build_prompt_blocks(message, attachments);
        let v = self
            .rpc_call(
                "_session/steering",
                json!({ "sessionId": sid, "prompt": prompt_blocks }),
                Duration::from_secs(15),
            )
            .await
            .map_err(RpcError::into_message)?;
        match v.get("outcome").and_then(|o| o.as_str()) {
            Some("injected") => Ok(AcpSteerOutcome::Injected),
            Some("promptRequired") => Ok(AcpSteerOutcome::PromptRequired),
            other => Err(format!(
                "ACP steering 返回未知 outcome: {}",
                other.unwrap_or("<missing>")
            )),
        }
    }

    /// 在当前 ACP 长连接上发起一轮 `session/prompt`（支持首轮与热续话）。
    pub async fn send_prompt(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> std::result::Result<(), String> {
        let sid = self
            .session_id
            .lock()
            .await
            .clone()
            .ok_or_else(|| "ACP 会话尚未绑定 sessionId".to_string())?;

        let prompt_blocks = build_prompt_blocks(message, attachments);

        let (id, rx) = self.register_pending().await?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": prompt_blocks,
            }
        });
        self.active_prompts.fetch_add(1, Ordering::SeqCst);
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.active_prompts.fetch_sub(1, Ordering::SeqCst);
            self.pending.lock().await.waiters.remove(&id);
            return Err(err);
        }

        let ev_tx = self.event_tx.clone();
        let active_prompts = Arc::clone(&self.active_prompts);
        tokio::spawn(async move {
            let result = rx.await;
            active_prompts.fetch_sub(1, Ordering::SeqCst);
            match result {
                Ok(Ok(_)) => { let _ = ev_tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent { turn_id: String::new(), summary: None, error: None, interrupted: false })); }
                Ok(Err(err)) => { let _ = ev_tx.send(AgentEvent::TurnFailed(TurnTerminalEvent { turn_id: String::new(), summary: None, error: Some(err.into_message()), interrupted: false })); }
                Err(_) => { let _ = ev_tx.send(AgentEvent::TurnFailed(TurnTerminalEvent { turn_id: String::new(), summary: None, error: Some("ACP 通道意外关闭".into()), interrupted: false })); }
            }
        });
        Ok(())
    }

    /// 向当前会话发送 `session/cancel` 中断通知。
    pub async fn cancel(&self) -> std::result::Result<(), String> {
        let sid = self.session_id.lock().await.clone();
        if let Some(sid) = sid {
            let note = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": sid }
            });
            let _ = write_json_line(&self.stdin, &note).await;
        }
        Ok(())
    }

    /// 优雅取消、关闭输入流、整树回收子进程并唤醒全部未决请求。
    pub async fn shutdown(&self) {
        // 先在 300ms 窗口内尝试优雅通知取消，避免子进程管道满时阻塞关闭流程
        let _ = tokio::time::timeout(Duration::from_millis(300), self.cancel()).await;

        // 尝试短超时置空 stdin；若写入端正被占用阻塞，则先击杀进程树触发 EPIPE 后再置空
        let stdin_cleared = tokio::time::timeout(Duration::from_millis(200), async {
            *self.stdin.lock().await = None;
        })
        .await
        .is_ok();

        let child = self.child.lock().await.take();
        if let Some(mut child) = child {
            kill_process_tree(&mut child).await;
        }

        if !stdin_cleared {
            *self.stdin.lock().await = None;
        }

        self.pending
            .lock()
            .await
            .close_and_drain("ACP 会话已主动关闭".to_string());
    }

    async fn register_pending(
        &self,
    ) -> std::result::Result<(u64, oneshot::Receiver<std::result::Result<Value, RpcError>>), String>
    {
        let mut state = self.pending.lock().await;
        if state.closed {
            return Err(state
                .close_reason
                .clone()
                .unwrap_or_else(|| "ACP 通道已关闭".to_string()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        Ok((id, rx))
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcError> {
        let (id, rx) = self
            .register_pending()
            .await
            .map_err(RpcError::Transport)?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending.lock().await.waiters.remove(&id);
            return Err(RpcError::Transport(err));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(RpcError::Transport(format!(
                "ACP RPC `{method}` 响应通道关闭"
            ))),
            Err(_) => {
                self.pending.lock().await.waiters.remove(&id);
                Err(RpcError::Transport(format!("ACP RPC `{method}` 超时")))
            }
        }
    }
}

pub(crate) async fn write_json_line(
    stdin: &Arc<Mutex<Option<ChildStdin>>>,
    payload: &Value,
) -> std::result::Result<(), String> {
    let mut guard = stdin.lock().await;
    let Some(w) = guard.as_mut() else {
        return Err("ACP stdin 已关闭".into());
    };
    let mut buf = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    buf.push(b'\n');
    w.write_all(&buf).await.map_err(|e| e.to_string())?;
    w.flush().await.map_err(|e| e.to_string())
}

pub(crate) fn build_prompt_blocks(message: String, attachments: Vec<AttachmentItem>) -> Vec<Value> {
    let mut prompt_blocks = vec![json!({ "type": "text", "text": message })];
    for att in attachments {
        prompt_blocks.push(json!({
            "type": "resource_link",
            "uri": format!("file://{}", att.path),
            "name": att.name,
            "mimeType": att.mime,
        }));
    }
    prompt_blocks
}

/// 判断 `initialize.authMethods` 是否需要前置执行 `authenticate`（如 Antigravity ACP）。
pub(crate) fn select_acp_auto_auth_method(
    init_result: &Value,
    env: &[(String, String)],
) -> Option<&'static str> {
    let methods = init_result.get("authMethods").and_then(Value::as_array)?;
    let has = |id: &str| {
        methods
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some(id))
    };
    let has_gemini_key = env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("GEMINI_API_KEY") && !v.trim().is_empty())
        || std::env::var("GEMINI_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
    if has("gemini-api-key") && has_gemini_key {
        return Some("gemini-api-key");
    }
    if has("oauth-personal") {
        return Some("oauth-personal");
    }
    None
}

pub(crate) fn available_models_contains(result: &Value, target: &str) -> bool {
    result
        .pointer("/models/availableModels")
        .or_else(|| result.pointer("/models/available_models"))
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|item| {
                item.get("modelId")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    == Some(target)
            })
        })
}

fn config_options_contain_value(items: &[Value], target: &str) -> bool {
    for item in items {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            if config_options_contain_value(nested, target) {
                return true;
            }
        } else if item.get("value").and_then(Value::as_str) == Some(target) {
            return true;
        }
    }
    false
}

/// 从 `session/new`、`session/load` 或 `session/set_config_option` 响应的 `configOptions` 中查找模型配置项。
/// 返回 `(config_id, current_value, options_contains_target)`，以便在目标模型仅存在于 `models.availableModels` 时回退 `session/set_model`。
pub(crate) fn find_model_config_option(result: &Value, target_model: &str) -> Option<(String, Option<String>, bool)> {
    let options = result.get("configOptions").and_then(Value::as_array)?;
    let opt = options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        .or_else(|| {
            options
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        })?;
    let id = opt.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let current = opt
        .get("currentValue")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let contains = opt
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| arr.is_empty() || config_options_contain_value(arr, target_model))
        .unwrap_or(true);
    Some((id.to_string(), current, contains))
}

/// 从 `configOptions` 中查找思考等级配置项（优先 `category == "thought_level"`，其次 `id == "effort"`）。
pub(crate) fn find_effort_config_option(result: &Value) -> Option<(String, Option<String>)> {
    let options = result.get("configOptions").and_then(Value::as_array)?;
    let opt = options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))
        .or_else(|| {
            options
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("effort"))
        })?;
    let id = opt.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let current = opt
        .get("currentValue")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Some((id.to_string(), current))
}

pub(crate) fn is_method_not_found_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("method not found") || lower.contains("-32601")
}

/// 单个 ACP 工具调用的增量状态缓存：用于合并 OpenCode 2.x 等流式发送的
/// `tool_call (pending)` -> `tool_call_update (in_progress)` -> `tool_call_update (completed)` 事件。
#[derive(Debug, Default, Clone)]
pub(crate) struct AcpToolCallState {
    pub(crate) name: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) raw_input: Option<Value>,
    pub(crate) locations: Vec<String>,
    pub(crate) content_items: Vec<Value>,
    pub(crate) raw_output: Option<Value>,
    pub(crate) started_emitted: bool,
    pub(crate) finished_emitted: bool,
}

impl AcpToolCallState {
    pub(crate) fn merge_update(&mut self, update: &Value) {
        if let Some(s) = update
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.name = Some(s.to_string());
        }
        if let Some(s) = update
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.title = Some(s.to_string());
        }
        if let Some(s) = update
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.kind = Some(s.to_string());
        }
        if let Some(s) = update
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.status = Some(s.to_string());
        }
        if let Some(input) = update.get("rawInput").filter(|v| !v.is_null()) {
            match (&mut self.raw_input, input) {
                (Some(Value::Object(existing)), Value::Object(incoming)) => {
                    for (k, v) in incoming {
                        if !v.is_null() {
                            existing.insert(k.clone(), v.clone());
                        }
                    }
                }
                _ => {
                    self.raw_input = Some(input.clone());
                }
            }
        }
        if let Some(locs) = update
            .get("locations")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            let parsed: Vec<String> = locs
                .iter()
                .filter_map(|loc| {
                    let path = loc.get("path").and_then(Value::as_str)?.trim();
                    if path.is_empty() {
                        return None;
                    }
                    if let Some(line) = loc.get("line").and_then(Value::as_u64) {
                        Some(format!("{path}:{line}"))
                    } else {
                        Some(path.to_string())
                    }
                })
                .collect();
            if !parsed.is_empty() {
                self.locations = parsed;
            }
        }
        if let Some(items) = update
            .get("content")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            self.content_items = items.clone();
        }
        if let Some(out) = update.get("rawOutput").filter(|v| !v.is_null()) {
            self.raw_output = Some(out.clone());
        }
    }

    pub(crate) fn has_meaningful_input(&self) -> bool {
        let Some(input) = self.raw_input.as_ref() else {
            return false;
        };
        match input {
            Value::String(s) => !s.trim().is_empty(),
            Value::Object(map) => map.iter().any(|(k, v)| {
                if k.eq_ignore_ascii_case("cwd") {
                    return false;
                }
                match v {
                    Value::Null => false,
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    _ => true,
                }
            }),
            Value::Array(a) => !a.is_empty(),
            _ => true,
        }
    }

    pub(crate) fn has_distinct_title(&self) -> bool {
        let Some(title) = self.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if title.eq_ignore_ascii_case("tool") {
            return false;
        }
        match self.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => !title.eq_ignore_ascii_case(name),
            _ => true,
        }
    }

    fn tool_display_name(&self) -> String {
        if let Some(name) = self.name.as_deref().filter(|s| !s.is_empty()) {
            return name.to_string();
        }
        if let Some(title) = self.title.as_deref().filter(|s| !s.is_empty()) {
            // 若 title 不是工具名且没有 name，直接使用 title（如单测或 Cursor 的 "Read" / "Bash"）
            if self.kind.is_none() || !self.has_meaningful_input() {
                return title.to_string();
            }
        }
        if let Some(kind) = self.kind.as_deref() {
            return match kind.to_ascii_lowercase().as_str() {
                "execute" => "shell",
                "read" => "read",
                "edit" | "delete" | "move" => "edit",
                "search" => "search",
                other => other,
            }
            .to_string();
        }
        "tool".to_string()
    }

    pub(crate) fn format_tool_spec(&self) -> String {
        let tool_name = self.tool_display_name();
        let detail = self.extract_primary_detail(&tool_name);
        match detail {
            Some(d) if !d.is_empty() && !d.eq_ignore_ascii_case(&tool_name) => {
                format!("{tool_name}:{d}")
            }
            _ => tool_name,
        }
    }

    fn has_edit_payload(&self) -> bool {
        let Some(obj) = self.raw_input.as_ref().and_then(Value::as_object) else {
            return false;
        };
        [
            "old_string",
            "new_string",
            "oldString",
            "newString",
            "oldText",
            "newText",
            "old_str",
            "new_str",
            "content",
            "file_content",
            "patch",
            "patchText",
            "edits",
            "changes",
            "new_source",
            "replacement",
        ]
        .iter()
        .any(|key| match obj.get(*key) {
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(o)) => !o.is_empty(),
            _ => false,
        })
    }

    /// 非 cwd 的有效字段数量 >= 2 时保留完整 JSON，避免丢弃 read 的 offset/limit、grep 的 path/glob 或 MCP 多字段入参
    fn has_multi_field_input(&self) -> bool {
        let Some(obj) = self.raw_input.as_ref().and_then(Value::as_object) else {
            return false;
        };
        let meaningful_count = obj
            .iter()
            .filter(|(k, v)| {
                if k.eq_ignore_ascii_case("cwd") {
                    return false;
                }
                match v {
                    Value::Null => false,
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    _ => true,
                }
            })
            .count();
        meaningful_count >= 2
    }

    fn extract_primary_detail(&self, tool_name: &str) -> Option<String> {
        if let Some(input) = self.raw_input.as_ref() {
            if let Some(obj) = input.as_object() {
                // 编辑类工具含正文/Diff 字段，或多字段结构化入参时保留完整 JSON，供前端展示详情
                if self.has_edit_payload() || self.has_multi_field_input() {
                    return Some(input.to_string());
                }
                for key in [
                    "command",
                    "cmd",
                    "script",
                    "CommandLine",
                    "file_path",
                    "filePath",
                    "path",
                    "pattern",
                    "query",
                    "url",
                    "artifact_name",
                ] {
                    if let Some(s) = obj
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(s.to_string());
                    }
                }
                if self.has_meaningful_input() {
                    return Some(input.to_string());
                }
            } else if let Some(s) = input.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
        if let Some(title) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(tool_name))
        {
            return Some(title.to_string());
        }
        self.locations.first().cloned()
    }

    pub(crate) fn format_tool_output(&self, is_err: bool) -> String {
        let mut parts: Vec<String> = Vec::new();
        for item in &self.content_items {
            if let Some(text) = format_acp_content_item(item) {
                if !text.trim().is_empty() {
                    parts.push(text.trim_end().to_string());
                }
            }
        }
        let content_text = parts.join("\n\n");

        let meta_exit = self.raw_output.as_ref().and_then(|v| {
            v.pointer("/metadata/exit")
                .or_else(|| v.get("exit"))
                .and_then(Value::as_i64)
        });
        let meta_truncated = self
            .raw_output
            .as_ref()
            .and_then(|v| {
                v.pointer("/metadata/truncated")
                    .or_else(|| v.get("truncated"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);

        if !content_text.is_empty() {
            let mut badges: Vec<String> = Vec::new();
            if let Some(code) = meta_exit.filter(|&c| c != 0) {
                badges.push(format!("exit={code}"));
            }
            if meta_truncated {
                badges.push("输出已截断".to_string());
            }
            if badges.is_empty() {
                return content_text;
            }
            return format!("{content_text}\n[{}]", badges.join(" · "));
        }

        if let Some(raw_out) = self.raw_output.as_ref() {
            match raw_out {
                Value::String(s) => {
                    if !s.trim().is_empty() {
                        return s.trim_end().to_string();
                    }
                }
                Value::Object(map) => {
                    let has_non_meta = map.keys().any(|k| k != "metadata");
                    if has_non_meta {
                        return raw_out.to_string();
                    }
                }
                Value::Null => {}
                other => return other.to_string(),
            }
        }

        if meta_exit.is_some() || meta_truncated {
            let status_label = if is_err { "执行失败" } else { "已完成" };
            let mut info: Vec<String> = Vec::new();
            if let Some(code) = meta_exit {
                info.push(format!("exit={code}"));
            }
            if meta_truncated {
                info.push("输出已截断".to_string());
            }
            return format!("{status_label}（{}）", info.join("，"));
        }

        String::new()
    }
}

fn format_acp_content_item(item: &Value) -> Option<String> {
    if let Some(s) = item.as_str() {
        return Some(s.to_string());
    }
    let obj = item.as_object()?;
    let typ = obj.get("type").and_then(Value::as_str).unwrap_or("");
    match typ {
        "content" => {
            if let Some(inner) = obj.get("content") {
                if let Some(t) = inner.get("text").and_then(Value::as_str) {
                    return Some(t.to_string());
                }
                if let Some(s) = inner.as_str() {
                    return Some(s.to_string());
                }
                if !inner.is_null() {
                    return Some(inner.to_string());
                }
            }
            None
        }
        "text" => obj.get("text").and_then(Value::as_str).map(ToString::to_string),
        "diff" => {
            let path = obj.get("path").and_then(Value::as_str).unwrap_or("file");
            let old_text = obj.get("oldText").and_then(Value::as_str).unwrap_or("");
            let new_text = obj.get("newText").and_then(Value::as_str).unwrap_or("");
            let mut lines = vec![format!("[diff] {path}")];
            const MAX_DIFF_SIDE_LINES: usize = 200;
            if !old_text.is_empty() {
                let mut count = 0usize;
                let mut truncated = false;
                for l in old_text.lines() {
                    if count >= MAX_DIFF_SIDE_LINES {
                        truncated = true;
                        break;
                    }
                    lines.push(format!("- {l}"));
                    count += 1;
                }
                if truncated {
                    lines.push("- …（已截断）".to_string());
                }
            }
            if !new_text.is_empty() {
                let mut count = 0usize;
                let mut truncated = false;
                for l in new_text.lines() {
                    if count >= MAX_DIFF_SIDE_LINES {
                        truncated = true;
                        break;
                    }
                    lines.push(format!("+ {l}"));
                    count += 1;
                }
                if truncated {
                    lines.push("+ …（已截断）".to_string());
                }
            }
            Some(lines.join("\n"))
        }
        "terminal" => {
            let tid = obj.get("terminalId").and_then(Value::as_str).unwrap_or("");
            if tid.is_empty() {
                None
            } else {
                Some(format!("[terminal: {tid}]"))
            }
        }
        _ => obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    }
}

fn handle_session_update(
    params: &Value,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    tool_states: &mut HashMap<String, AcpToolCallState>,
) {
    let Some(update) = params.get("update") else {
        return;
    };
    let kind = update
        .get("sessionUpdate")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent { turn_id: String::new(), subagent_id: None, delta: t.to_string() }));
            }
        }
        "agent_thought_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let _ = tx.send(AgentEvent::ThinkingDelta(TextChunkEvent { turn_id: String::new(), subagent_id: None, delta: t.to_string() }));
            }
        }
        "tool_call" | "tool_call_update" => {
            let cid = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let entry = tool_states.entry(cid.clone()).or_default();
            entry.merge_update(update);

            let status = entry.status.as_deref().unwrap_or("");
            let is_terminal = matches!(status, "completed" | "failed");
            let ready_to_start = if kind == "tool_call" {
                status != "pending" || entry.has_meaningful_input() || entry.has_distinct_title()
            } else {
                is_terminal
                    || status == "in_progress"
                    || entry.has_meaningful_input()
                    || entry.has_distinct_title()
            };

            if !entry.started_emitted && ready_to_start {
                let spec = entry.format_tool_spec();
                let _ = tx.send(AgentEvent::ToolStarted(ToolStartedEvent { turn_id: String::new(), subagent_id: None, call_id: cid.clone(), spec_json: spec }));
                entry.started_emitted = true;
            }

            if is_terminal && !entry.finished_emitted {
                let is_err = status == "failed";
                let out = entry.format_tool_output(is_err);
                let _ = tx.send(AgentEvent::ToolFinished(ToolFinishedEvent { turn_id: String::new(), subagent_id: None, call_id: cid.clone(), is_error: is_err, output: out }));
                entry.finished_emitted = true;
                tool_states.remove(&cid);
            }
        }
        "usage" => {
            let input_tokens = update
                .get("inputTokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let output_tokens = update
                .get("outputTokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let cache_read_tokens = update
                .get("cacheReadTokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let _ = tx.send(AgentEvent::Usage(TokenUsage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
            }));
        }
        _ => {}
    }
}

fn matches_any_ci(value: &str, candidates: &[&str]) -> bool {
    !value.is_empty() && candidates.iter().any(|c| value.eq_ignore_ascii_case(c))
}

/// 判定 ACP 工具调用是否属于 Shell/终端命令执行类工具。
fn is_shell_tool_call(tool_title: &str, tool_kind: &str) -> bool {
    tool_kind.eq_ignore_ascii_case("execute")
        || matches_any_ci(
            tool_title,
            &[
                "bash",
                "sh",
                "zsh",
                "shell",
                "terminal",
                "execute",
                "run_command",
            ],
        )
}

/// 判定 ACP 工具调用是否属于文件写入/修改/删除类工具。
fn is_file_write_tool_call(tool_title: &str, tool_kind: &str) -> bool {
    matches_any_ci(tool_kind, &["edit", "delete", "move"])
        || matches_any_ci(
            tool_title,
            &[
                "write",
                "edit",
                "patch",
                "delete",
                "multi_edit",
                "notebook_edit",
                "write_file",
                "edit_file",
            ],
        )
}

/// 从 ACP `toolCall.rawInput` 或 `toolCall.title` 提取待执行的 Shell 命令行，用于 `zf-only` 词法校验。
pub(crate) fn extract_acp_shell_command(raw_input: &Value, tool_title: &str) -> Option<String> {
    if let Some(obj) = raw_input.as_object() {
        for key in ["command", "cmd", "script", "CommandLine", "input"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                if !s.trim().is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    } else if let Some(s) = raw_input.as_str() {
        if !s.trim().is_empty() {
            return Some(s.to_string());
        }
    }
    let title = tool_title.trim();
    if !title.is_empty() {
        return Some(title.to_string());
    }
    None
}

/// 将 ACP `session/request_permission` 同步桥接至 `zf hook pre-tool`，确保 ZeroFlow 安全红线生效。
async fn evaluate_acp_permission(
    params: &Value,
    policy: &ToolPolicySpec,
    env: &[(String, String)],
    runtime_name: &str,
) -> String {
    let options = params
        .get("options")
        .and_then(|o| o.as_array())
        .cloned()
        .unwrap_or_default();

    // 两轮扫描：第一轮严格匹配 allow_once / reject_once，避免误选 allow_always 绕过后续 Hook 审查
    let pick_option = |want_allow: bool| -> String {
        let exact_kind = if want_allow {
            "allow_once"
        } else {
            "reject_once"
        };
        for opt in &options {
            let kind = opt.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            let oid = opt.get("optionId").and_then(|k| k.as_str()).unwrap_or("");
            if kind == exact_kind && !oid.is_empty() {
                return oid.to_string();
            }
        }
        let prefix = if want_allow { "allow" } else { "reject" };
        for opt in &options {
            let kind = opt.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            let oid = opt.get("optionId").and_then(|k| k.as_str()).unwrap_or("");
            if kind.starts_with(prefix) && !oid.is_empty() {
                return oid.to_string();
            }
        }
        exact_kind.to_string()
    };

    let tool_title = params
        .pointer("/toolCall/title")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tool_kind = params
        .pointer("/toolCall/kind")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tool_name = if !tool_title.is_empty() {
        tool_title
    } else {
        tool_kind
    };
    let raw_input = params
        .pointer("/toolCall/rawInput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let zf_bin_trimmed = policy.zf_bin_path.trim();
    let zf_bin_opt = (!zf_bin_trimmed.is_empty()).then_some(zf_bin_trimmed);

    // 1. 强策略门禁：allow_shell == false 遵循 ZeroFlow 全链路 zf-only 语义（允许单条 zf CLI，拒绝其余与链式拼接）
    if !policy.allow_shell && is_shell_tool_call(tool_title, tool_kind) {
        let is_valid_zf_only = extract_acp_shell_command(&raw_input, tool_title)
            .is_some_and(|cmd| zf_contracts::hook_rules::shell_is_zf_only_command(&cmd, zf_bin_opt));
        if !is_valid_zf_only {
            return pick_option(false);
        }
    }
    if !policy.allow_file_write && is_file_write_tool_call(tool_title, tool_kind) {
        return pick_option(false);
    }

    // 2. 显式禁用工具列表（同时匹配 title 与 kind，零子进程开销）
    if policy.disallowed_tools.iter().any(|d| {
        (!tool_title.is_empty() && d.eq_ignore_ascii_case(tool_title))
            || (!tool_kind.is_empty() && d.eq_ignore_ascii_case(tool_kind))
    }) {
        return pick_option(false);
    }

    // 3. 同步调用 `zf hook pre-tool` 进行策略裁决（stdin 写入与 stdout 读取并发执行并整体纳入 5s 超时，异常/超时严格 fail-closed）
    if !zf_bin_trimmed.is_empty() {
        let mut cmd = Command::new(zf_bin_trimmed);
        cmd.args(["hook", "pre-tool"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_isolated_command(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", runtime_name);
        // 防调用方遗漏或传入冲突值：allow_shell=false 时显式锁定 ZF_ALLOW_SHELL=0
        if !policy.allow_shell {
            cmd.env("ZF_ALLOW_SHELL", "0");
        }

        let Ok(mut child) = cmd.spawn() else {
            return pick_option(false);
        };

        let mut hook_payload = json!({
            "tool_name": tool_name,
            "tool_input": raw_input,
        });
        if let Some(tool_use_id) = params
            .pointer("/toolCall/toolCallId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            hook_payload["tool_use_id"] = Value::String(tool_use_id.to_string());
        }

        let stdin_pipe = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let payload_bytes = hook_payload.to_string().into_bytes();

        let io_and_wait = async {
            let write_fut = async move {
                if let Some(mut stdin) = stdin_pipe {
                    let _ = stdin.write_all(&payload_bytes).await;
                    let _ = stdin.shutdown().await;
                    drop(stdin);
                }
            };
            let read_fut = async move {
                let mut stdout_bytes = Vec::new();
                if let Some(mut pipe) = stdout_pipe {
                    let _ = pipe.read_to_end(&mut stdout_bytes).await;
                }
                stdout_bytes
            };
            let (_, stdout_bytes) = tokio::join!(write_fut, read_fut);
            let status = child.wait().await;
            (status, stdout_bytes)
        };

        match tokio::time::timeout(Duration::from_secs(5), io_and_wait).await {
            Ok((status_res, stdout_bytes)) => {
                if !matches!(status_res, Ok(s) if s.success()) {
                    return pick_option(false);
                }
                let trimmed = std::str::from_utf8(&stdout_bytes)
                    .map(str::trim)
                    .unwrap_or("");
                if !trimmed.is_empty() {
                    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                        return pick_option(false);
                    };
                    let denied = v.get("decision").and_then(|d| d.as_str()) == Some("deny")
                        || v.get("permission").and_then(|d| d.as_str()) == Some("deny")
                        || v.pointer("/hookSpecificOutput/permissionDecision")
                            .and_then(|d| d.as_str())
                            == Some("deny");
                    if denied {
                        return pick_option(false);
                    }
                }
            }
            Err(_) => {
                // 裁决超时时整树回收 hook 进程并严格 fail-closed
                kill_process_tree(&mut child).await;
                return pick_option(false);
            }
        }
    }

    pick_option(true)
}

/// 轻量 ACP 探测结果（用于运行时扫描阶段拉取真实模型目录与版本信息）。
#[derive(Debug, Clone, Default)]
pub struct AcpCatalogProbeResult {
    pub agent_version: Option<String>,
    pub models: Vec<ModelDescriptor>,
    pub supports_load_session: bool,
    pub supports_reasoning_effort: bool,
    pub permission_modes: Vec<PermissionModeDescriptor>,
    pub default_permission_mode: Option<String>,
    pub supports_steering: bool,
    pub slash_commands: Vec<SlashCommandDescriptor>,
}

async fn acp_probe_rpc(
    stdin: &mut ChildStdin,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
    method: &str,
    params: Value,
    collected_commands: &mut Vec<SlashCommandDescriptor>,
) -> Option<Value> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let mut buf = serde_json::to_vec(&payload).ok()?;
    buf.push(b'\n');
    stdin.write_all(&buf).await.ok()?;
    stdin.flush().await.ok()?;
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("method").and_then(Value::as_str) == Some("session/update") {
            if let Some(upd) = val.pointer("/params/update") {
                if upd.get("sessionUpdate").and_then(Value::as_str)
                    == Some("available_commands_update")
                {
                    let cmds = crate::acp_subagent::parse_available_commands_update(upd);
                    if !cmds.is_empty() {
                        *collected_commands = cmds;
                    }
                }
            }
            continue;
        }
        if val.get("id").and_then(Value::as_u64) == Some(id) {
            if val.get("error").is_some_and(|e| !e.is_null()) {
                return None;
            }
            return Some(val.get("result").cloned().unwrap_or(Value::Null));
        }
    }
    None
}

/// 递归收集 ACP `configOptions[].options`（兼容扁平数组与按供应商分组的嵌套 `options`）。
fn collect_acp_config_model_options(
    items: &[Value],
    current_value: Option<&str>,
    default_effort: Option<&str>,
    supported_efforts: &[String],
    out: &mut Vec<ModelDescriptor>,
) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            collect_acp_config_model_options(
                nested,
                current_value,
                default_effort,
                supported_efforts,
                out,
            );
            continue;
        }
        let Some(id) = item
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|existing| existing.id == id) {
            continue;
        }
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window: 0,
            description,
            is_default: current_value == Some(id),
            default_reasoning_effort: default_effort.map(ToString::to_string), supported_reasoning_efforts: supported_efforts.to_vec(), options: Vec::new(),
        });
    }
}

/// 从 ACP `initialize` 或 `session/new` 响应中的 `availableModels` 块解析模型列表。
fn parse_acp_available_models_block(block: &Value) -> Vec<ModelDescriptor> {
    let current_id = block
        .get("currentModelId")
        .or_else(|| block.get("current_model_id"))
        .and_then(Value::as_str)
        .map(str::trim);
    let Some(arr) = block
        .get("availableModels")
        .or_else(|| block.get("available_models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item
            .get("modelId")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|existing: &ModelDescriptor| existing.id == id) {
            continue;
        }
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let context_window = item
            .pointer("/_meta/totalContextTokens")
            .or_else(|| item.get("contextWindow"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let default_reasoning_effort = item
            .pointer("/_meta/reasoningEffort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut supported_reasoning_efforts = Vec::new();
        if let Some(eff_arr) = item
            .pointer("/_meta/reasoningEfforts")
            .and_then(Value::as_array)
        {
            for eff in eff_arr {
                let val = eff
                    .get("value")
                    .or_else(|| eff.get("id"))
                    .and_then(Value::as_str)
                    .or_else(|| eff.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(v) = val {
                    if !supported_reasoning_efforts.iter().any(|e| e == v) {
                        supported_reasoning_efforts.push(v.to_string());
                    }
                }
            }
        }
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window,
            description,
            is_default: current_id == Some(id),
            default_reasoning_effort, supported_reasoning_efforts, options: Vec::new(),
        });
    }
    out
}

/// 从 ACP `session/new` 响应的 `configOptions` 解析模型列表与思考等级。
fn parse_acp_config_options_catalog(result: &Value) -> (Vec<ModelDescriptor>, bool) {
    let Some(cfg_opts) = result.get("configOptions").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let (default_effort, supported_efforts) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("effort"))
        })
        .map(|effort_opt| {
            let def = effort_opt
                .get("currentValue")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let mut vals = Vec::new();
            if let Some(arr) = effort_opt.get("options").and_then(Value::as_array) {
                for item in arr {
                    if let Some(v) = item
                        .get("value")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !vals.iter().any(|e| e == v) {
                            vals.push(v.to_string());
                        }
                    }
                }
            }
            (def, vals)
        })
        .unwrap_or((None, Vec::new()));

    let Some(model_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        })
    else {
        return (Vec::new(), !supported_efforts.is_empty());
    };
    let current_val = model_opt
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(options) = model_opt.get("options").and_then(Value::as_array) else {
        return (Vec::new(), !supported_efforts.is_empty());
    };
    let mut models = Vec::new();
    collect_acp_config_model_options(
        options,
        current_val,
        default_effort.as_deref(),
        &supported_efforts,
        &mut models,
    );
    (models, !supported_efforts.is_empty())
}

/// 轻量 ACP 探测：执行 `initialize` 与（按需）`session/new` 拉取模型目录与版本信息，随后回收子进程树。
pub async fn probe_acp_catalog(
    bin: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Option<AcpCatalogProbeResult> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let mut lines = BufReader::new(stdout).lines();

    let probe_fut = async {
        let mut slash_commands = Vec::new();
        let init_res = acp_probe_rpc(
            &mut stdin,
            &mut lines,
            1,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
            &mut slash_commands,
        )
        .await?;

        let agent_version = init_res
            .pointer("/agentInfo/version")
            .or_else(|| init_res.pointer("/_meta/agentVersion"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let supports_load_session = init_res
            .pointer("/agentCapabilities/loadSession")
            .or_else(|| init_res.pointer("/agentCapabilities/load_session"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_steering = init_res
            .pointer("/_meta/steering/supported")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let can_delete_session = init_res
            .pointer("/agentCapabilities/sessionCapabilities/delete")
            .is_some();

        let mut models = init_res
            .pointer("/_meta/modelState")
            .map(parse_acp_available_models_block)
            .unwrap_or_default();
        let mut supports_reasoning_effort = models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());
        let (mut permission_modes, mut default_permission_mode) =
            crate::acp_modes::extract_acp_permission_modes(
                &init_res,
                &[],
                zf_contracts::zeroflow_runtime::types::PermissionEnforcement::Hybrid,
            );

        if models.is_empty() || permission_modes.is_empty() {
            if let Some(auth_id) = select_acp_auto_auth_method(&init_res, env) {
                let _ = acp_probe_rpc(
                    &mut stdin,
                    &mut lines,
                    10,
                    "authenticate",
                    json!({ "methodId": auth_id }),
                    &mut slash_commands,
                )
                .await;
            }
            let probe_cwd = std::env::temp_dir().display().to_string();
            if let Some(new_res) = acp_probe_rpc(
                &mut stdin,
                &mut lines,
                2,
                "session/new",
                json!({ "cwd": probe_cwd, "mcpServers": [] }),
                &mut slash_commands,
            )
            .await
            {
                if models.is_empty() {
                    let (cfg_models, cfg_has_effort) = parse_acp_config_options_catalog(&new_res);
                    let avail_models = new_res
                        .get("models")
                        .map(parse_acp_available_models_block)
                        .unwrap_or_default();
                    if !avail_models.is_empty() && avail_models.len() >= cfg_models.len() {
                        models = avail_models;
                        supports_reasoning_effort = supports_reasoning_effort
                            || cfg_has_effort
                            || models
                                .iter()
                                .any(|m| !m.supported_reasoning_efforts.is_empty());
                    } else if !cfg_models.is_empty() {
                        models = cfg_models;
                        supports_reasoning_effort = supports_reasoning_effort || cfg_has_effort;
                    }
                }
                if permission_modes.is_empty() {
                    let (new_modes, new_def) = crate::acp_modes::extract_acp_permission_modes(
                        &new_res,
                        &[],
                        zf_contracts::zeroflow_runtime::types::PermissionEnforcement::Hybrid,
                    );
                    if !new_modes.is_empty() {
                        permission_modes = new_modes;
                        default_permission_mode = new_def;
                    }
                }
                if let Some(sid) = new_res.get("sessionId").and_then(Value::as_str) {
                    let close_method = if can_delete_session {
                        "session/delete"
                    } else {
                        "session/close"
                    };
                    let _ = tokio::time::timeout(
                        Duration::from_millis(300),
                        acp_probe_rpc(
                            &mut stdin,
                            &mut lines,
                            3,
                            close_method,
                            json!({ "sessionId": sid }),
                            &mut slash_commands,
                        ),
                    )
                    .await;
                }
            }
        }

        Some(AcpCatalogProbeResult {
            agent_version,
            models,
            supports_load_session,
            supports_reasoning_effort,
            permission_modes,
            default_permission_mode,
            supports_steering,
            slash_commands,
        })
    };

    let result = tokio::time::timeout(timeout, probe_fut)
        .await
        .ok()
        .flatten();
    drop(stdin);
    kill_process_tree(&mut child).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tokio::sync::mpsc;
    use zf_contracts::zeroflow_runtime::types::{EnvPair, McpTransport, TokenUsage};

    #[cfg(unix)]
    fn write_executable(path: &Path, content: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn to_acp_mcp_servers_converts_stdio_http_sse_and_sanitizes_key() {
        let servers = vec![
            McpServerSpec {
                id: "plugin-a:my-stdio".into(),
                transport: McpTransport::Stdio,
                command: Some("/usr/local/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: vec![],
                env: vec![EnvPair {
                    key: "FOO".into(),
                    value: "bar".into(),
                }],
                priority: true,
            },
            McpServerSpec {
                id: "remote-http".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://mcp.example.com/http".into()),
                headers: vec![EnvPair {
                    key: "Authorization".into(),
                    value: "Bearer tok".into(),
                }],
                env: vec![],
                priority: false,
            },
            McpServerSpec {
                id: "remote-sse".into(),
                transport: McpTransport::Sse,
                command: None,
                args: vec![],
                url: Some("https://mcp.example.com/sse".into()),
                headers: vec![],
                env: vec![],
                priority: false,
            },
            // 缺少 command 的 stdio 应自动跳过
            McpServerSpec {
                id: "broken-stdio".into(),
                transport: McpTransport::Stdio,
                command: None,
                args: vec![],
                url: None,
                headers: vec![],
                env: vec![],
                priority: false,
            },
        ];

        let out = to_acp_mcp_servers(&servers);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["name"], "plugin-a__my-stdio");
        assert_eq!(out[0]["command"], "/usr/local/bin/zf");
        assert_eq!(out[0]["env"][0]["name"], "FOO");
        assert_eq!(out[0]["env"][0]["value"], "bar");

        assert_eq!(out[1]["type"], "http");
        assert_eq!(out[1]["name"], "remote-http");
        assert_eq!(out[1]["url"], "https://mcp.example.com/http");
        assert_eq!(out[1]["headers"][0]["name"], "Authorization");
        assert_eq!(out[1]["headers"][0]["value"], "Bearer tok");

        assert_eq!(out[2]["type"], "sse");
        assert_eq!(out[2]["name"], "remote-sse");
    }

    #[tokio::test]
    async fn acp_engine_handles_mcp_around_open_permission_and_followup() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let marker = tmp.path().join("ephemeral-rule.mdc");
            let marker_seen_flag = tmp.path().join("saw-marker.txt");

            // 纯内存 stdin 管道模拟 zf hook pre-tool：拒绝 "AskUserQuestion"，放行其余工具
            let fake_zf = tmp.path().join("fake-zf");
            write_executable(
                &fake_zf,
                r#"#!/bin/sh
body=$(cat)
if printf '%s' "$body" | grep -q "AskUserQuestion"; then
  echo '{"decision":"deny","reason":"禁止原生提问"}'
else
  echo '{"decision":"allow"}'
fi
"#,
            );

            // 模拟 ACP JSON-RPC 2.0 服务端（Python 标准库，无第三方依赖）
            let fake_acp = tmp.path().join("fake-acp");
            write_executable(
                &fake_acp,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys
marker = {marker:?}
flag = {flag:?}
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1,"agentCapabilities":{{}}}}}}), flush=True)
    elif method == "session/new":
        assert len(params.get("mcpServers", [])) == 1, "必须收到原生 mcpServers"
        if os.path.exists(marker):
            with open(flag, "w") as f:
                f.write("yes")
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"acp-sess-1"}}}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "first":
            # 发起权限回调测试：应被安全策略拒绝
            print(json.dumps({{"jsonrpc":"2.0","id":9001,"method":"session/request_permission","params":{{"sessionId":"acp-sess-1","toolCall":{{"toolCallId":"c1","title":"AskUserQuestion","rawInput":{{"question":"hi"}}}},"options":[{{"optionId":"allow_once","kind":"allow_once"}},{{"optionId":"reject_once","kind":"reject_once"}}]}}}}), flush=True)
            perm_reply = json.loads(sys.stdin.readline())
            outcome = perm_reply["result"]["outcome"]["optionId"]
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"thinking..."}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read"}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","rawOutput":"ok"}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"usage","inputTokens":12,"outputTokens":34,"cacheReadTokens":5}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"perm=" + outcome}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        else:
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"followup:" + text}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    marker = marker.display().to_string(),
                    flag = marker_seen_flag.display().to_string()
                ),
            );

            let marker_for_open = marker.clone();
            let around_open: AcpOpenGuard = Box::new(move |_cwd| {
                std::fs::write(&marker_for_open, "temp-rule").map_err(|e| e.to_string())?;
                let cleanup_target = marker_for_open.clone();
                Ok(Box::new(move || {
                    let _ = std::fs::remove_file(cleanup_target);
                }))
            });

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![McpServerSpec {
                    id: "zeroflow-ui".into(),
                    transport: McpTransport::Stdio,
                    command: Some(fake_zf.display().to_string()),
                    args: vec!["ui-mcp".into()],
                    url: None,
                    headers: vec![],
                    env: vec![],
                    priority: true,
                }],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec!["AskUserQuestion".into()],
                    zf_bin_path: fake_zf.display().to_string(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle =
                AcpSessionHandle::spawn(cfg, Some(around_open), "first".into(), vec![], tx)
                    .await
                    .unwrap();

            // 确认 session/new 期间文件存在，且返回后已被立即清理
            let mut saw_bound = false;
            let mut saw_perm_reject = false;
            let mut saw_thinking = false;
            let mut saw_tool_started = false;
            let mut saw_tool_finished = false;
            let mut saw_usage = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::SessionBound(sid) => {
                        assert_eq!(sid, "acp-sess-1");
                        saw_bound = true;
                        assert!(marker_seen_flag.is_file(), "session/new 期间临时规则必须可见");
                        assert!(!marker.exists(), "session/new 返回后临时规则必须已被删除");
                    }
                    AgentEvent::ThinkingDelta(TextChunkEvent { delta: t, .. }) if t == "thinking..." => { saw_thinking = true; }
                    AgentEvent::ToolStarted(ToolStartedEvent { call_id: cid, spec_json: title, .. }) if cid == "t1" && title == "Read" => { saw_tool_started = true; }
                    AgentEvent::ToolFinished(ToolFinishedEvent { call_id: cid, is_error: is_err, .. }) if cid == "t1" && !is_err => { saw_tool_finished = true; }
                    AgentEvent::Usage(TokenUsage { input_tokens: 12, output_tokens: 34, cache_read_tokens: 5 }) => { saw_usage = true; }
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) if t.contains("perm=reject_once") => { saw_perm_reject = true; }
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(
                saw_bound
                    && saw_perm_reject
                    && saw_thinking
                    && saw_tool_started
                    && saw_tool_finished
                    && saw_usage
            );

            // 热续话测试
            handle.send_prompt("second".into(), vec![]).await.unwrap();
            let mut saw_followup = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) if t.contains("followup:second") => { saw_followup = true; }
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("续话失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(saw_followup);
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_permission_bridges_zf_hook_pre_tool_allow_and_deny() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let hook_invocations = tmp.path().join("hook-calls.log");

            // 记录调用并按工具名裁决，测试 disallowed_tools 为空时真正走 zf hook pre-tool
            let fake_zf = tmp.path().join("fake-zf");
            write_executable(
                &fake_zf,
                &format!(
                    r#"#!/bin/sh
body=$(cat)
printf '%s\n' "$body" >> {log:?}
if printf '%s' "$body" | grep -q "DangerousTool"; then
  echo '{{"decision":"deny","reason":"hook 拒绝"}}'
else
  echo '{{"decision":"allow"}}'
fi
"#,
                    log = hook_invocations.display().to_string()
                ),
            );

            let fake_acp = tmp.path().join("fake-acp");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"sess-hook"}}), flush=True)
    elif method == "session/prompt":
        # 1) 触发 deny
        print(json.dumps({"jsonrpc":"2.0","id":"req-deny","method":"session/request_permission","params":{"sessionId":"sess-hook","toolCall":{"toolCallId":"c1","title":"DangerousTool","rawInput":{"x":1}},"options":[{"optionId":"opt_allow","kind":"allow_once"},{"optionId":"opt_deny","kind":"reject_once"}]}}), flush=True)
        r1 = json.loads(sys.stdin.readline())
        o1 = r1["result"]["outcome"]["optionId"]
        # 2) 触发 allow
        print(json.dumps({"jsonrpc":"2.0","id":"req-allow","method":"session/request_permission","params":{"sessionId":"sess-hook","toolCall":{"toolCallId":"c2","title":"Read","rawInput":{"path":"a.txt"}},"options":[{"optionId":"opt_allow","kind":"allow_once"},{"optionId":"opt_deny","kind":"reject_once"}]}}), flush=True)
        r2 = json.loads(sys.stdin.readline())
        o2 = r2["result"]["outcome"]["optionId"]
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-hook","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":f"{o1},{o2}"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "cursor".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: fake_zf.display().to_string(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "go".into(), vec![], tx)
                .await
                .unwrap();

            let mut result_text = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) => result_text.push_str(&t),
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert_eq!(result_text, "opt_deny,opt_allow");
            let calls = std::fs::read_to_string(&hook_invocations).unwrap();
            assert!(calls.contains("DangerousTool"));
            assert!(calls.contains("Read"));
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_around_session_open_cleans_up_when_session_new_fails() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let marker = tmp.path().join("must-be-cleaned.mdc");

            let fake_acp = tmp.path().join("fake-acp-fail");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"error":{"code":-32000,"message":"session/new failed"}}), flush=True)
"#,
            );

            let setup_called = Arc::new(AtomicBool::new(false));
            let cleanup_called = Arc::new(AtomicBool::new(false));
            let setup_called_clone = Arc::clone(&setup_called);
            let cleanup_called_clone = Arc::clone(&cleanup_called);

            let marker_for_open = marker.clone();
            let around_open: AcpOpenGuard = Box::new(move |_cwd| {
                std::fs::write(&marker_for_open, "temp").map_err(|e| e.to_string())?;
                setup_called_clone.store(true, Ordering::SeqCst);
                let cleanup_target = marker_for_open.clone();
                Ok(Box::new(move || {
                    let _ = std::fs::remove_file(cleanup_target);
                    cleanup_called_clone.store(true, Ordering::SeqCst);
                }))
            });

            let (tx, _rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "cursor".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: false,
                    allow_file_write: false,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let res =
                AcpSessionHandle::spawn(cfg, Some(around_open), "hi".into(), vec![], tx).await;
            assert!(res.is_err(), "session/new 失败时 spawn 应返回 Err");
            assert!(
                setup_called.load(Ordering::SeqCst),
                "around_session_open 准备阶段必须被执行"
            );
            assert!(
                cleanup_called.load(Ordering::SeqCst),
                "session/new 失败时清理闭包必须被 RAII 守卫调用"
            );
            assert!(
                !marker.exists(),
                "即使 session/new 失败，around_session_open 创建的瞬时文件也必须被立即删除"
            );
        }
    }

    #[tokio::test]
    async fn acp_process_exit_wakes_pending_requests_without_hanging() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-crash");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"sess-crash"}}), flush=True)
    elif method == "session/prompt":
        # 不返回响应直接崩溃退出，验证客户端不会被挂起
        sys.stderr.write("fatal boom\n")
        sys.stderr.flush()
        sys.exit(1)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: false,
                    allow_file_write: false,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "crash".into(), vec![], tx)
                .await
                .unwrap();

            let failed = tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(ev) = rx.recv().await {
                    if let AgentEvent::TurnFailed(ev) = ev {
                        return ev.error;
                    }
                }
                None
            })
            .await
            .expect("子进程异常退出时不得永久挂起");

            assert!(failed.is_some(), "应收到 Failed 事件以唤醒调用方");
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_session_load_server_error_propagates_without_silent_session_new() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let new_called_flag = tmp.path().join("session_new_called.txt");
            let fake_acp = tmp.path().join("fake-acp-load-err");
            write_executable(
                &fake_acp,
                &format!(
                    r#"#!/usr/bin/env python3
import json, sys
new_called_flag = {flag:?}
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/load":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"error":{{"code":-32601,"message":"not supported"}}}}), flush=True)
    elif method == "session/new":
        with open(new_called_flag, "w") as f:
            f.write("unexpected")
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"sess-fallback"}}}}), flush=True)
"#,
                    flag = new_called_flag.display().to_string()
                ),
            );

            let (tx, _rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: Some("old-sess".into()),
                model: Some("claude-sonnet".into()),
                reasoning_effort: None,
            };

            let err = match AcpSessionHandle::spawn(cfg, None, "long-task".into(), vec![], tx).await
            {
                Ok(handle) => {
                    handle.shutdown().await;
                    panic!("预期 session/load 服务端错误应向上透传而非静默 session/new");
                }
                Err(e) => e,
            };
            assert!(
                err.contains("session/load") && err.contains("old-sess"),
                "错误信息应包含 session/load 与会话 ID，实际: {err}"
            );
            assert!(
                !new_called_flag.exists(),
                "禁止在 session/load 失败后静默调用 session/new"
            );
        }
    }

    #[tokio::test]
    async fn acp_session_new_supports_cancel() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let cancel_flag = tmp.path().join("canceled.txt");
            let fake_acp = tmp.path().join("fake-acp-cancel");
            write_executable(
                &fake_acp,
                &format!(
                    r#"#!/usr/bin/env python3
import json, sys
cancel_flag = {flag:?}
pending_prompt_id = None
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"sess-new"}}}}), flush=True)
    elif method == "session/set_model":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
    elif method == "session/prompt":
        pending_prompt_id = mid
    elif method == "session/cancel":
        with open(cancel_flag, "w") as f:
            f.write("canceled")
        if pending_prompt_id is not None:
            print(json.dumps({{"jsonrpc":"2.0","id":pending_prompt_id,"result":{{"stopReason":"cancelled"}}}}), flush=True)
            pending_prompt_id = None
"#,
                    flag = cancel_flag.display().to_string()
                ),
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("claude-sonnet".into()),
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "long-task".into(), vec![], tx)
                .await
                .unwrap();

            let bound = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "sess-new"));

            handle.cancel().await.unwrap();
            let completed = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(completed, AgentEvent::TurnCompleted(_)));
            assert!(cancel_flag.is_file(), "服务端应收到 session/cancel 通知");
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_session_load_replayed_history_is_suppressed() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-replay");
            // 模拟 OpenCode 等 ACP 服务端：`session/load` 返回前通过 session/update 重放完整历史
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/load":
        for upd in [
            {"sessionUpdate":"user_message_chunk","messageId":"m-old-u","content":{"type":"text","text":"old-user"}},
            {"sessionUpdate":"agent_message_chunk","messageId":"m-old-a","content":{"type":"text","text":"OLD_AGENT_HISTORY"}},
            {"sessionUpdate":"agent_thought_chunk","messageId":"m-old-t","content":{"type":"text","text":"OLD_THOUGHT"}},
            {"sessionUpdate":"tool_call","toolCallId":"old-tool","title":"old-tool-title"},
            {"sessionUpdate":"tool_call_update","toolCallId":"old-tool","status":"completed","rawOutput":"old-out"},
            {"sessionUpdate":"usage","inputTokens":10,"outputTokens":20},
        ]:
            print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"loaded-sess","update":upd}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"configOptions":[]}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"loaded-sess","update":{"sessionUpdate":"agent_message_chunk","messageId":"m-new","content":{"type":"text","text":"NEW_REPLY"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: Some("loaded-sess".into()),
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "next".into(), vec![], tx)
                .await
                .unwrap();

            let mut saw_bound = false;
            let mut saw_new_reply = false;
            let mut completed = false;
            while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
            {
                match ev {
                    AgentEvent::SessionBound(sid) => {
                        assert_eq!(sid, "loaded-sess");
                        saw_bound = true;
                    }
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) => {
                        assert_eq!(t, "NEW_REPLY", "重放的历史 agent 文本不得下发: {t}");
                        saw_new_reply = true;
                    }
                    AgentEvent::ThinkingDelta(TextChunkEvent { delta: t, .. }) => panic!("重放的历史思考不得下发: {t}"),
                    AgentEvent::ToolStarted(ToolStartedEvent { call_id: cid, spec_json: title, .. }) => panic!("重放的历史工具调用不得下发: {cid} {title}"),
                    AgentEvent::ToolFinished(ToolFinishedEvent { call_id: cid, .. }) => panic!("重放的历史工具结果不得下发: {cid}"),
                    AgentEvent::Usage(u) => panic!("重放的历史 usage 不得下发: {u:?}"),
                    AgentEvent::TurnCompleted(_) => { completed = true; break; }
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(saw_bound && saw_new_reply && completed);
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_steering_injects_into_active_turn_without_extra_completed() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-steer");
            // 模拟 OpenCode：initialize 声明 steering 能力，`_session/steering` 将消息注入当前活跃回合
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
prompt_id = None
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"_meta":{"steering":{"supported":True}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"steer-sess"}}), flush=True)
    elif method == "session/prompt":
        # 保持活跃直到收到 steering 后再结束本轮
        prompt_id = mid
    elif method == "_session/steering":
        assert params["sessionId"] == "steer-sess", "steering 必须携带会话 ID"
        assert params["prompt"][0]["text"] == "steer-msg", "steering 必须携带用户消息"
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"outcome":"injected"}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"steer-sess","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"AFTER_STEER"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "first".into(), vec![], tx)
                .await
                .unwrap();
            assert!(handle.supports_steering(), "应解析 initialize._meta.steering.supported");

            let outcome = handle
                .steer_prompt("steer-msg".into(), vec![])
                .await
                .unwrap();
            assert_eq!(outcome, AcpSteerOutcome::Injected);

            let mut saw_after = false;
            let mut completed_count = 0usize;
            while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
            {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) if t == "AFTER_STEER" => saw_after = true,
                    AgentEvent::TurnCompleted(_) => {
                        completed_count += 1;
                        break;
                    }
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(saw_after, "应收到注入后的增量文本");
            assert_eq!(completed_count, 1, "steering 注入不得产生额外 Completed");
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_steering_reports_prompt_required_when_no_active_turn() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-steer-idle");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"_meta":{"steering":{"supported":True}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"idle-sess"}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
    elif method == "_session/steering":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"outcome":"promptRequired","reason":"noRunningTurn"}}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "first".into(), vec![], tx)
                .await
                .unwrap();
            // 等首轮结束，确保已无活跃回合
            let mut completed = false;
            while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
            {
                if matches!(ev, AgentEvent::TurnCompleted(_)) {
                    completed = true;
                    break;
                }
            }
            assert!(completed, "首轮应正常结束");

            let outcome = handle
                .steer_prompt("late-msg".into(), vec![])
                .await
                .unwrap();
            assert_eq!(outcome, AcpSteerOutcome::PromptRequired);
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_permission_enforces_shell_file_write_kind_disallowed_and_prefers_once_options() {
        // 选项顺序刻意将 allow_always / reject_always 放在 allow_once / reject_once 之前
        let options_always_first = json!([
            { "optionId": "opt_allow_always", "kind": "allow_always" },
            { "optionId": "opt_allow_once", "kind": "allow_once" },
            { "optionId": "opt_reject_always", "kind": "reject_always" },
            { "optionId": "opt_reject_once", "kind": "reject_once" }
        ]);

        // 1. allow_shell = false：命中 kind = "execute" 与 title = "Bash" 均应拒绝且精确选 reject_once
        let no_shell_policy = ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            zf_bin_path: String::new(),
        };
        let d_exec_kind = evaluate_acp_permission(
            &json!({
                "toolCall": { "toolCallId": "c1", "title": "custom_runner", "kind": "execute" },
                "options": options_always_first
            }),
            &no_shell_policy,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(d_exec_kind, "opt_reject_once");

        let d_bash_title = evaluate_acp_permission(
            &json!({
                "toolCall": { "toolCallId": "c2", "title": "Bash", "kind": "other" },
                "options": options_always_first
            }),
            &no_shell_policy,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(d_bash_title, "opt_reject_once");

        // 2. allow_file_write = false：命中 kind in {edit, delete, move} 与 title = "write_file" 均应拒绝
        let no_write_policy = ToolPolicySpec {
            allow_shell: true,
            allow_file_write: false,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            zf_bin_path: String::new(),
        };
        for kind in ["edit", "delete", "move"] {
            let dec = evaluate_acp_permission(
                &json!({
                    "toolCall": { "toolCallId": "cw", "title": "any_tool", "kind": kind },
                    "options": options_always_first
                }),
                &no_write_policy,
                &[],
                "cursor",
            )
            .await;
            assert_eq!(dec, "opt_reject_once", "kind={kind} 在 allow_file_write=false 时必须被拒");
        }
        let d_write_title = evaluate_acp_permission(
            &json!({
                "toolCall": { "toolCallId": "cw2", "title": "write_file", "kind": "other" },
                "options": options_always_first
            }),
            &no_write_policy,
            &[],
            "cursor",
        )
        .await;
        assert_eq!(d_write_title, "opt_reject_once");

        // 3. disallowed_tools 匹配 toolCall.kind（忽略大小写）
        let disallow_kind_policy = ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: vec![],
            disallowed_tools: vec!["fetch".into()],
            zf_bin_path: String::new(),
        };
        let d_kind_disallow = evaluate_acp_permission(
            &json!({
                "toolCall": { "toolCallId": "cf", "title": "CustomHttp", "kind": "FETCH" },
                "options": options_always_first
            }),
            &disallow_kind_policy,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(d_kind_disallow, "opt_reject_once");

        // 4. 放行时即使 allow_always 排在前面，也必须精确选中 allow_once，并验证 hook 收到 tool_use_id
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let hook_dump = tmp.path().join("hook-payload.json");
            let fake_zf = tmp.path().join("fake-zf-dump");
            write_executable(
                &fake_zf,
                &format!(
                    r#"#!/bin/sh
cat > {dump:?}
echo '{{"decision":"allow"}}'
"#,
                    dump = hook_dump.display().to_string()
                ),
            );

            let allow_policy = ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: fake_zf.display().to_string(),
            };
            let d_allow = evaluate_acp_permission(
                &json!({
                    "toolCall": {
                        "toolCallId": "call-42",
                        "title": "Read",
                        "kind": "read",
                        "rawInput": { "path": "README.md" }
                    },
                    "options": options_always_first
                }),
                &allow_policy,
                &[],
                "opencode",
            )
            .await;
            assert_eq!(d_allow, "opt_allow_once");

            let dumped: Value =
                serde_json::from_str(&std::fs::read_to_string(&hook_dump).unwrap()).unwrap();
            assert_eq!(dumped["tool_name"], "Read");
            assert_eq!(dumped["tool_use_id"], "call-42");
            assert_eq!(dumped["tool_input"]["path"], "README.md");
        }
    }

    #[tokio::test]
    async fn acp_handles_error_null_honest_capabilities_and_unknown_server_rpc() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-proto");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        caps = params.get("clientCapabilities", {})
        assert caps.get("fs") == {"readTextFile": False, "writeTextFile": False}, f"bad fs caps: {caps}"
        assert caps.get("terminal") is False, f"bad terminal cap: {caps}"
        # 响应显式携带 "error": null，验证客户端正确解析为成功
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1},"error":None}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"sess-null-err"},"error":None}), flush=True)
    elif method == "session/prompt":
        # 发起未知服务端反向 RPC 请求，验证客户端回发标准 -32601 错误
        print(json.dumps({"jsonrpc":"2.0","id":"srv-unknown-1","method":"fs/read_text_file","params":{"path":"a.txt"}}), flush=True)
        err_reply = json.loads(sys.stdin.readline())
        assert err_reply.get("id") == "srv-unknown-1", f"unexpected id: {err_reply}"
        assert err_reply.get("error", {}).get("code") == -32601, f"expected -32601: {err_reply}"
        print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-null-err","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"unknown_rpc=-32601"}}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"},"error":None}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "cursor".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "check".into(), vec![], tx)
                .await
                .unwrap();

            let mut saw_bound = false;
            let mut saw_text = false;
            while let Some(ev) = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("不得超时挂起")
            {
                match ev {
                    AgentEvent::SessionBound(sid) if sid == "sess-null-err" => saw_bound = true,
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) if t == "unknown_rpc=-32601" => saw_text = true,
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(saw_bound && saw_text);
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_permission_preserves_zf_only_when_shell_disallowed() {
        let options = json!([
            { "optionId": "opt_allow_once", "kind": "allow_once" },
            { "optionId": "opt_reject_once", "kind": "reject_once" }
        ]);
        let zf_only_no_bin = ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            zf_bin_path: String::new(),
        };

        // 1. 合法单条 zf CLI 命令应放行（对象 command 字段与纯字符串 rawInput 均支持）
        let allow_artifact = evaluate_acp_permission(
            &json!({
                "toolCall": {
                    "toolCallId": "z1",
                    "title": "Bash",
                    "kind": "execute",
                    "rawInput": { "command": "zf artifact register --name spec --type md --content hi" }
                },
                "options": options
            }),
            &zf_only_no_bin,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(allow_artifact, "opt_allow_once");

        let allow_raw_str = evaluate_acp_permission(
            &json!({
                "toolCall": {
                    "toolCallId": "z2",
                    "title": "terminal",
                    "kind": "execute",
                    "rawInput": "zf context"
                },
                "options": options
            }),
            &zf_only_no_bin,
            &[],
            "cursor",
        )
        .await;
        assert_eq!(allow_raw_str, "opt_allow_once");

        // 2. 非 zf Shell 命令与链式拼接必须直接拒绝
        let deny_rm = evaluate_acp_permission(
            &json!({
                "toolCall": {
                    "toolCallId": "z3",
                    "title": "Bash",
                    "kind": "execute",
                    "rawInput": { "command": "rm -rf /tmp/x" }
                },
                "options": options
            }),
            &zf_only_no_bin,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(deny_rm, "opt_reject_once");

        let deny_chained = evaluate_acp_permission(
            &json!({
                "toolCall": {
                    "toolCallId": "z4",
                    "title": "Bash",
                    "kind": "execute",
                    "rawInput": { "command": "zf context && rm -rf /" }
                },
                "options": options
            }),
            &zf_only_no_bin,
            &[],
            "opencode",
        )
        .await;
        assert_eq!(deny_chained, "opt_reject_once");

        // 3. 配置 zf_bin_path 时，合法 zf 命令继续走 zf hook pre-tool，显式锁定 ZF_ALLOW_SHELL=0 且异常时 fail-closed
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let env_dump = tmp.path().join("hook-env.txt");
            let fake_zf_ok = tmp.path().join("fake-zf-ok");
            write_executable(
                &fake_zf_ok,
                &format!(
                    r#"#!/bin/sh
cat >/dev/null
printf 'ZF_ALLOW_SHELL=%s\n' "$ZF_ALLOW_SHELL" > {dump:?}
echo '{{}}'
"#,
                    dump = env_dump.display().to_string()
                ),
            );

            let policy_with_bin = ToolPolicySpec {
                allow_shell: false,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: fake_zf_ok.display().to_string(),
            };
            // 即便调用方 env 误传 ZF_ALLOW_SHELL=1，也必须被强制覆写为 0
            let dec_ok = evaluate_acp_permission(
                &json!({
                    "toolCall": {
                        "toolCallId": "z5",
                        "title": "Bash",
                        "kind": "execute",
                        "rawInput": { "command": "zf artifact register --name doc --type md --content ok" }
                    },
                    "options": options
                }),
                &policy_with_bin,
                &[("ZF_ALLOW_SHELL".into(), "1".into())],
                "opencode",
            )
            .await;
            assert_eq!(dec_ok, "opt_allow_once");
            assert_eq!(
                std::fs::read_to_string(&env_dump).unwrap().trim(),
                "ZF_ALLOW_SHELL=0"
            );

            // Hook 二进制不存在（spawn 失败）时必须 fail-closed 拒绝
            let policy_bad_bin = ToolPolicySpec {
                allow_shell: false,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: tmp.path().join("nonexistent-zf").display().to_string(),
            };
            let dec_fail_closed = evaluate_acp_permission(
                &json!({
                    "toolCall": {
                        "toolCallId": "z6",
                        "title": "Bash",
                        "kind": "execute",
                        "rawInput": { "command": "zf context" }
                    },
                    "options": options
                }),
                &policy_bad_bin,
                &[],
                "opencode",
            )
            .await;
            assert_eq!(dec_fail_closed, "opt_reject_once");
        }
    }

    #[test]
    fn acp_merges_streaming_tool_call_updates_and_extracts_content_output() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut states = HashMap::new();

        // 1. OpenCode 2.x 首个 pending 事件只有工具名和 cwd，暂缓发射 ToolStarted
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_1",
                    "name": "shell",
                    "title": "shell",
                    "kind": "execute",
                    "status": "pending",
                    "locations": [{ "path": "/tmp" }],
                    "rawInput": { "cwd": "/tmp" }
                }
            }),
            &tx,
            &mut states,
        );
        assert!(rx.try_recv().is_err(), "空壳 pending 事件不应提前发射 ToolStarted");

        // 2. in_progress 补齐真实命令与标题，仅发射一次完整的 ToolStarted
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_1",
                    "status": "in_progress",
                    "kind": "execute",
                    "title": "echo zf_acp_probe_ok",
                    "locations": [{ "path": "/tmp" }],
                    "rawInput": { "command": "echo zf_acp_probe_ok", "cwd": "/tmp" }
                }
            }),
            &tx,
            &mut states,
        );
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolStarted(ToolStartedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_1".into(), spec_json: "shell:echo zf_acp_probe_ok".into() }));

        // 重复的 in_progress 不得重复发射 ToolStarted
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_1",
                    "status": "in_progress",
                    "kind": "execute",
                    "title": "echo zf_acp_probe_ok",
                    "rawInput": { "command": "echo zf_acp_probe_ok", "cwd": "/tmp" }
                }
            }),
            &tx,
            &mut states,
        );
        assert!(rx.try_recv().is_err(), "重复 in_progress 不得重复发射 ToolStarted");

        // 3. completed 提取 content[].content.text 而非 rawOutput.metadata
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_1",
                    "status": "completed",
                    "content": [
                        {
                            "type": "content",
                            "content": { "type": "text", "text": "zf_acp_probe_ok\n" }
                        }
                    ],
                    "rawOutput": { "metadata": { "status": "completed", "truncated": false, "exit": 0 } }
                }
            }),
            &tx,
            &mut states,
        );
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolFinished(ToolFinishedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_1".into(), is_error: false, output: "zf_acp_probe_ok".into() }));
        assert!(states.is_empty(), "终态完成后应清理状态缓存");

        // 4. truncated + 非零退出码时追加可读徽标
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_2",
                    "name": "shell",
                    "status": "completed",
                    "rawInput": { "command": "false" },
                    "content": [{ "type": "content", "content": { "type": "text", "text": "partial\n" } }],
                    "rawOutput": { "metadata": { "exit": 1, "truncated": true } }
                }
            }),
            &tx,
            &mut states,
        );
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolStarted(ToolStartedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_2".into(), spec_json: "shell:false".into() }));
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolFinished(ToolFinishedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_2".into(), is_error: false, output: "partial\n[exit=1 · 输出已截断]".into() }));

        // 5. 无 content 仅有 metadata 时输出简洁中文摘要，不暴露裸 metadata JSON
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_3",
                    "name": "shell",
                    "status": "completed",
                    "rawInput": { "command": "true" },
                    "rawOutput": { "metadata": { "exit": 0, "status": "completed", "truncated": true } }
                }
            }),
            &tx,
            &mut states,
        );
        let _ = rx.try_recv().unwrap();
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolFinished(ToolFinishedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_3".into(), is_error: false, output: "已完成（exit=0，输出已截断）".into() }));

        // 6. read 工具 camelCase filePath 与 diff 内容块解析
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_4",
                    "name": "edit",
                    "kind": "edit",
                    "status": "in_progress",
                    "rawInput": { "filePath": "/repo/src/main.rs" }
                }
            }),
            &tx,
            &mut states,
        );
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolStarted(ToolStartedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_4".into(), spec_json: "edit:/repo/src/main.rs".into() }));
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_4",
                    "status": "completed",
                    "content": [{ "type": "diff", "path": "/repo/src/main.rs", "oldText": "a", "newText": "b" }]
                }
            }),
            &tx,
            &mut states,
        );
        assert_eq!(rx.try_recv().unwrap(), AgentEvent::ToolFinished(ToolFinishedEvent { turn_id: String::new(), subagent_id: None, call_id: "call_4".into(), is_error: false, output: "[diff] /repo/src/main.rs\n- a\n+ b".into() }));

        // 7. edit 工具携带 oldString/newString 时保留完整 JSON；25 行 diff 不得被 20 行截断
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_5",
                    "name": "edit",
                    "kind": "edit",
                    "status": "in_progress",
                    "rawInput": {
                        "filePath": "/repo/src/edit.rs",
                        "oldString": "let x = 1;",
                        "newString": "let x = 2;"
                    }
                }
            }),
            &tx,
            &mut states,
        );
        match rx.try_recv().unwrap() {
            AgentEvent::ToolStarted(ToolStartedEvent { call_id: cid, spec_json: spec, .. }) => {
                assert_eq!(cid, "call_5");
                let (name, rest) = spec.split_once(':').unwrap();
                assert_eq!(name, "edit");
                let parsed: Value = serde_json::from_str(rest).unwrap();
                assert_eq!(parsed["filePath"], "/repo/src/edit.rs");
                assert_eq!(parsed["oldString"], "let x = 1;");
                assert_eq!(parsed["newString"], "let x = 2;");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let twenty_five_lines = (1..=25)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_5",
                    "status": "completed",
                    "content": [{
                        "type": "diff",
                        "path": "/repo/src/edit.rs",
                        "oldText": twenty_five_lines,
                        "newText": twenty_five_lines,
                    }]
                }
            }),
            &tx,
            &mut states,
        );
        match rx.try_recv().unwrap() {
            AgentEvent::ToolFinished(ToolFinishedEvent { call_id: cid, is_error: is_err, output: out, .. }) => {
                assert_eq!(cid, "call_5");
                assert!(!is_err);
                assert!(out.contains("- line 25"), "25 行 oldText 不应被 20 行截断");
                assert!(out.contains("+ line 25"), "25 行 newText 不应被 20 行截断");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // 8. 多字段 read 与 grep 工具完整保留 JSON 入参，避免丢弃 offset/limit 或 path/glob
        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_6",
                    "name": "read",
                    "kind": "read",
                    "status": "in_progress",
                    "rawInput": { "filePath": "/repo/src/lib.rs", "offset": 10, "limit": 20 }
                }
            }),
            &tx,
            &mut states,
        );
        match rx.try_recv().unwrap() {
            AgentEvent::ToolStarted(ToolStartedEvent { call_id: cid, spec_json: spec, .. }) => {
                assert_eq!(cid, "call_6");
                let (name, rest) = spec.split_once(':').unwrap();
                assert_eq!(name, "read");
                let parsed: Value = serde_json::from_str(rest).unwrap();
                assert_eq!(parsed["filePath"], "/repo/src/lib.rs");
                assert_eq!(parsed["offset"], 10);
                assert_eq!(parsed["limit"], 20);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        handle_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_7",
                    "name": "grep",
                    "kind": "search",
                    "status": "in_progress",
                    "rawInput": { "pattern": "TODO", "path": "src", "glob": "*.rs" }
                }
            }),
            &tx,
            &mut states,
        );
        match rx.try_recv().unwrap() {
            AgentEvent::ToolStarted(ToolStartedEvent { call_id: cid, spec_json: spec, .. }) => {
                assert_eq!(cid, "call_7");
                let (name, rest) = spec.split_once(':').unwrap();
                assert_eq!(name, "grep");
                let parsed: Value = serde_json::from_str(rest).unwrap();
                assert_eq!(parsed["pattern"], "TODO");
                assert_eq!(parsed["path"], "src");
                assert_eq!(parsed["glob"], "*.rs");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn acp_switches_model_via_set_config_option_and_reports_invalid_model() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-v2-model");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys

current_model = "magpie/aws-quick/balanced"
allowed = {
    "magpie/aws-quick/balanced",
    "magpie/codex/gpt-6.2-sol",
}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({
            "jsonrpc":"2.0",
            "id":mid,
            "result":{
                "sessionId":"oc-v2-sess",
                "configOptions":[{
                    "id":"model",
                    "category":"model",
                    "type":"select",
                    "currentValue": current_model,
                    "options":[{"value": m, "name": m} for m in sorted(allowed)]
                }]
            }
        }), flush=True)
    elif method == "session/set_model":
        # 模拟 OpenCode v2.6.7 已移除 session/set_model
        print(json.dumps({
            "jsonrpc":"2.0",
            "id":mid,
            "error":{"code":-32601,"message":"\"Method not found\": session/set_model"}
        }), flush=True)
    elif method == "session/set_config_option":
        if params.get("configId") == "model" and params.get("value") in allowed:
            current_model = params["value"]
            print(json.dumps({
                "jsonrpc":"2.0",
                "id":mid,
                "result":{
                    "configOptions":[{
                        "id":"model",
                        "category":"model",
                        "type":"select",
                        "currentValue": current_model
                    }]
                }
            }), flush=True)
        else:
            print(json.dumps({
                "jsonrpc":"2.0",
                "id":mid,
                "error":{"code":-32602,"message":f"Invalid params: model not found: {params.get('value')}"}
            }), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0",
            "method":"session/update",
            "params":{"sessionId":"oc-v2-sess","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"model=" + current_model}}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            // 1. 有效非默认模型应通过 session/set_config_option 切换生效
            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg_ok = AcpLaunchConfig {
                binary: fake_acp.clone(),
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("magpie/codex/gpt-6.2-sol".into()),
                reasoning_effort: None,
            };
            let handle = AcpSessionHandle::spawn(cfg_ok, None, "hi".into(), vec![], tx)
                .await
                .expect("应通过 session/set_config_option 成功切换模型");
            let mut got = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) => got.push_str(&t),
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert_eq!(got, "model=magpie/codex/gpt-6.2-sol");
            handle.shutdown().await;

            // 2. 不存在的模型必须显式报错，不得静默回落到默认模型
            let (tx2, _rx2) = mpsc::unbounded_channel();
            let cfg_bad = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("nonexistent/model".into()),
                reasoning_effort: None,
            };
            let err = AcpSessionHandle::spawn(cfg_bad, None, "hi".into(), vec![], tx2)
                .await
                .err()
                .expect("非法模型必须返回错误而非静默忽略");
            assert!(err.contains("nonexistent/model"), "错误信息应包含目标模型名: {err}");
        }
    }

    #[tokio::test]
    async fn acp_falls_back_to_set_config_option_when_open_omits_config_options() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-no-opts");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys

current_model = "default/m"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/load":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"oc-load-1"}}), flush=True)
    elif method == "session/set_model":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"error":{"code":-32601,"message":"Method not found"}}), flush=True)
    elif method == "session/set_config_option":
        current_model = params.get("value", current_model)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"configOptions":[]}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0",
            "method":"session/update",
            "params":{"sessionId":"oc-load-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"loaded=" + current_model}}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: Some("oc-load-1".into()),
                model: Some("other-provider/model-x".into()),
                reasoning_effort: None,
            };
            let handle = AcpSessionHandle::spawn(cfg, None, "go".into(), vec![], tx)
                .await
                .unwrap();
            let mut got = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) => got.push_str(&t),
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert_eq!(got, "loaded=other-provider/model-x");
            handle.shutdown().await;
        }
    }

    #[tokio::test]
    async fn acp_applies_reasoning_effort_after_model_switch() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let fake_acp = tmp.path().join("fake-acp-effort");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys

current_model = "magpie/aws-quick/balanced"
current_effort = "default"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({
            "jsonrpc":"2.0",
            "id":mid,
            "result":{
                "sessionId":"oc-eff-1",
                "configOptions":[
                    {"id":"model","category":"model","type":"select","currentValue":current_model}
                ]
            }
        }), flush=True)
    elif method == "session/set_config_option":
        cid = params.get("configId")
        val = params.get("value")
        if cid == "model":
            current_model = val
            opts = [{"id":"model","category":"model","type":"select","currentValue":current_model}]
            if current_model == "magpie/qoder/dfmodel":
                opts.append({
                    "id":"effort",
                    "category":"thought_level",
                    "type":"select",
                    "currentValue":current_effort,
                    "options":[{"value":"low","name":"Low"},{"value":"high","name":"High"},{"value":"default","name":"Default"}]
                })
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"configOptions":opts}}), flush=True)
        elif cid == "effort":
            if val in ("low", "high", "default"):
                current_effort = val
                print(json.dumps({
                    "jsonrpc":"2.0",
                    "id":mid,
                    "result":{
                        "configOptions":[
                            {"id":"model","category":"model","type":"select","currentValue":current_model},
                            {"id":"effort","category":"thought_level","type":"select","currentValue":current_effort}
                        ]
                    }
                }), flush=True)
            else:
                print(json.dumps({"jsonrpc":"2.0","id":mid,"error":{"code":-32602,"message":f"effort not found: {val}"}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0",
            "method":"session/update",
            "params":{"sessionId":"oc-eff-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":f"{current_model}#{current_effort}"}}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
            );

            // 1. 切换模型后动态暴露 effort，再设置 high 生效
            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg_ok = AcpLaunchConfig {
                binary: fake_acp.clone(),
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("magpie/qoder/dfmodel".into()),
                reasoning_effort: Some("high".into()),
            };
            let handle = AcpSessionHandle::spawn(cfg_ok, None, "go".into(), vec![], tx)
                .await
                .unwrap();
            let mut got = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(TextChunkEvent { delta: t, .. }) => got.push_str(&t),
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert_eq!(got, "magpie/qoder/dfmodel#high");
            handle.shutdown().await;

            // 2. 非法 effort 必须显式报错
            let (tx2, _rx2) = mpsc::unbounded_channel();
            let cfg_bad = AcpLaunchConfig {
                binary: fake_acp.clone(),
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("magpie/qoder/dfmodel".into()),
                reasoning_effort: Some("ultra_bad".into()),
            };
            let err = AcpSessionHandle::spawn(cfg_bad, None, "go".into(), vec![], tx2)
                .await
                .err()
                .expect("非法思考等级必须返回错误");
            assert!(err.contains("ultra_bad"));

            // 3. 模型本身不支持 effort 时仅发射 CapabilityDegraded，不阻断会话
            let (tx3, mut rx3) = mpsc::unbounded_channel();
            let cfg_unsup = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: Some("magpie/aws-quick/balanced".into()),
                reasoning_effort: Some("high".into()),
            };
            let handle3 = AcpSessionHandle::spawn(cfg_unsup, None, "go".into(), vec![], tx3)
                .await
                .unwrap();
            let mut saw_degraded = false;
            while let Some(ev) = rx3.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) if r.contains("acp_effort_unsupported") => {
                        saw_degraded = true;
                    }
                    AgentEvent::TurnCompleted(_) => break,
                    AgentEvent::TurnFailed(ev) => panic!("意外失败: {:?}", ev.error),
                    _ => {}
                }
            }
            assert!(saw_degraded, "不支持思考等级时应发射降级事件");
            handle3.shutdown().await;
        }
    }

    include!("acp_v3_tests.rs");
}
