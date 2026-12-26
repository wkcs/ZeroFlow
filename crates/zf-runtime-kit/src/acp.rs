//! 轻量通用 ACP (Agent Client Protocol) JSON-RPC 2.0 stdio 引擎。
//! 供 OpenCode 与 Cursor 插件共用，支持原生 mcpServers 注入、around_session_open 瞬时规则清理、
//! session/request_permission 桥接 `zf hook pre-tool` 与长连接热续话。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, McpServerSpec, McpTransport, TokenUsage, ToolPolicySpec,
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
}

/// 待决 RPC 请求表与连接关闭状态，确保通道断开或进程退出时立即唤醒所有等待方。
struct PendingState {
    closed: bool,
    close_reason: Option<String>,
    waiters: HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>,
}

impl PendingState {
    fn new() -> Self {
        Self {
            closed: false,
            close_reason: None,
            waiters: HashMap::new(),
        }
    }

    fn close_and_drain(&mut self, reason: String) {
        if !self.closed {
            self.closed = true;
            self.close_reason = Some(reason.clone());
        }
        let msg = self
            .close_reason
            .clone()
            .unwrap_or_else(|| "ACP 通道已关闭".to_string());
        for (_, tx) in self.waiters.drain() {
            let _ = tx.send(Err(msg.clone()));
        }
    }
}

pub struct AcpSessionHandle {
    session_id: Arc<Mutex<Option<String>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    pending: Arc<Mutex<PendingState>>,
    next_id: Arc<AtomicU64>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
}

/// RAII 作用域清理守卫：无论 `session/new` / `session/load` 成功、失败还是被取消，离开作用域必定执行清理。
struct ScopeCleanup(Option<Box<dyn FnOnce() + Send>>);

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
        let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::with_capacity(8)));
        if let Some(stderr_pipe) = stderr {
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
            });
        }

        let stdin_arc = Arc::new(Mutex::new(Some(stdin)));
        let child_arc = Arc::new(Mutex::new(Some(child)));
        let pending = Arc::new(Mutex::new(PendingState::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let session_id = Arc::new(Mutex::new(None));

        // 启动后台 stdout 读循环，分发 RPC 响应、session/update 通知与 session/request_permission 回调
        let reader_pending = Arc::clone(&pending);
        let reader_stdin = Arc::clone(&stdin_arc);
        let reader_tx = event_tx.clone();
        let reader_policy = cfg.tool_policy.clone();
        let reader_env = cfg.env.clone();
        let reader_runtime = cfg.runtime_name.clone();
        let reader_stderr = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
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
                    // RPC 响应
                    if let Some(id) = id_opt {
                        let waiter = reader_pending.lock().await.waiters.remove(&id);
                        if let Some(tx) = waiter {
                            if let Some(err) = val.get("error") {
                                let msg = err
                                    .get("message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("ACP RPC 返回错误")
                                    .to_string();
                                let _ = tx.send(Err(msg));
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
                if method == "session/update" {
                    handle_session_update(&params, &reader_tx);
                } else if method == "session/request_permission" {
                    if let Some(req_id) = val.get("id").cloned() {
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
                }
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
        // 1. initialize 握手
        let _ = self
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": true, "writeTextFile": cfg.tool_policy.allow_file_write },
                        "terminal": cfg.tool_policy.allow_shell
                    }
                }),
                Duration::from_secs(20),
            )
            .await?;

        // 2. session/new 或 session/load（由 ScopeCleanup 保证 around_session_open 无论成败均立即清理）
        let mcp_arr = to_acp_mcp_servers(&cfg.mcp_servers);
        let open_result: std::result::Result<String, String> = {
            let _cleanup = match around_session_open {
                Some(hook) => Some(ScopeCleanup(Some(hook(&cfg.cwd)?))),
                None => None,
            };
            if let Some(rsid) = cfg.resume_session_id.as_deref() {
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
                match res {
                    Ok(v) => Ok(v
                        .get("sessionId")
                        .and_then(|s| s.as_str())
                        .unwrap_or(rsid)
                        .to_string()),
                    Err(_) => {
                        // 某些 ACP 服务端不支持 session/load 时回落为新建会话
                        let v = self
                            .rpc_call(
                                "session/new",
                                json!({
                                    "cwd": cfg.cwd.display().to_string(),
                                    "mcpServers": mcp_arr,
                                }),
                                Duration::from_secs(30),
                            )
                            .await?;
                        Ok(v.get("sessionId")
                            .and_then(|s| s.as_str())
                            .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                            .to_string())
                    }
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
                    .await?;
                Ok(v.get("sessionId")
                    .and_then(|s| s.as_str())
                    .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                    .to_string())
            }
        };
        let bound_session_id = open_result?;

        *self.session_id.lock().await = Some(bound_session_id.clone());
        let _ = self
            .event_tx
            .send(AgentEvent::SessionBound(bound_session_id.clone()));

        if let Some(model) = cfg
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty() && *m != "default")
        {
            let _ = self
                .rpc_call(
                    "session/set_model",
                    json!({ "sessionId": bound_session_id, "modelId": model }),
                    Duration::from_secs(10),
                )
                .await;
        }

        // 3. 发送首轮 prompt（异步等待结束并映射为 Completed / Failed）
        self.send_prompt(initial_prompt, attachments).await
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

        let mut prompt_blocks = vec![json!({ "type": "text", "text": message })];
        for att in attachments {
            prompt_blocks.push(json!({
                "type": "resource_link",
                "uri": format!("file://{}", att.path),
                "name": att.name,
                "mimeType": att.mime,
            }));
        }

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
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending.lock().await.waiters.remove(&id);
            return Err(err);
        }

        let ev_tx = self.event_tx.clone();
        tokio::spawn(async move {
            match rx.await {
                Ok(Ok(_)) => {
                    let _ = ev_tx.send(AgentEvent::Completed(None));
                }
                Ok(Err(err)) => {
                    let _ = ev_tx.send(AgentEvent::Failed(err));
                }
                Err(_) => {
                    let _ = ev_tx.send(AgentEvent::Failed("ACP 通道意外关闭".into()));
                }
            }
        });
        Ok(())
    }

    /// 向当前会话发送 `session/cancel` 中断通知。
    pub async fn cancel(&self) -> std::result::Result<(), String> {
        if let Some(sid) = self.session_id.lock().await.clone() {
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
        let _ = self.cancel().await;
        *self.stdin.lock().await = None;
        if let Some(mut child) = self.child.lock().await.take() {
            kill_process_tree(&mut child).await;
        }
        self.pending
            .lock()
            .await
            .close_and_drain("ACP 会话已主动关闭".to_string());
    }

    async fn register_pending(
        &self,
    ) -> std::result::Result<(u64, oneshot::Receiver<std::result::Result<Value, String>>), String>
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
    ) -> std::result::Result<Value, String> {
        let (id, rx) = self.register_pending().await?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending.lock().await.waiters.remove(&id);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("ACP RPC `{method}` 响应通道关闭")),
            Err(_) => {
                self.pending.lock().await.waiters.remove(&id);
                Err(format!("ACP RPC `{method}` 超时"))
            }
        }
    }
}

async fn write_json_line(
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

fn handle_session_update(params: &Value, tx: &mpsc::UnboundedSender<AgentEvent>) {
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
                let _ = tx.send(AgentEvent::TextDelta(t.to_string()));
            }
        }
        "agent_thought_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let _ = tx.send(AgentEvent::ThinkingDelta(t.to_string()));
            }
        }
        "tool_call" => {
            let cid = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let title = update
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let _ = tx.send(AgentEvent::ToolStarted((cid, title)));
        }
        "tool_call_update" => {
            let status = update.get("status").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(status, "completed" | "failed") {
                let cid = update
                    .get("toolCallId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let out = update
                    .get("rawOutput")
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let _ = tx.send(AgentEvent::ToolFinished((cid, status == "failed", out)));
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
    let pick_option = |want_allow: bool| -> String {
        for opt in &options {
            let kind = opt.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            let oid = opt.get("optionId").and_then(|k| k.as_str()).unwrap_or("");
            if want_allow && kind.starts_with("allow") && !oid.is_empty() {
                return oid.to_string();
            }
            if !want_allow && kind.starts_with("reject") && !oid.is_empty() {
                return oid.to_string();
            }
        }
        if want_allow {
            "allow_once".to_string()
        } else {
            "reject_once".to_string()
        }
    };

    let tool_name = params
        .pointer("/toolCall/title")
        .or_else(|| params.pointer("/toolCall/kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let raw_input = params
        .pointer("/toolCall/rawInput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // 先检查显式禁用工具列表（零子进程开销）
    if policy
        .disallowed_tools
        .iter()
        .any(|d| d.eq_ignore_ascii_case(tool_name))
    {
        return pick_option(false);
    }

    // 同步调用 `zf hook pre-tool` 进行策略裁决
    if !policy.zf_bin_path.trim().is_empty() {
        let mut cmd = Command::new(&policy.zf_bin_path);
        cmd.args(["hook", "pre-tool"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_isolated_command(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", runtime_name);

        if let Ok(mut child) = cmd.spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let hook_payload = json!({
                    "tool_name": tool_name,
                    "tool_input": raw_input,
                });
                let _ = stdin.write_all(hook_payload.to_string().as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
            let stdout_pipe = child.stdout.take();
            let read_and_wait = async {
                let mut stdout_bytes = Vec::new();
                if let Some(mut pipe) = stdout_pipe {
                    let _ = pipe.read_to_end(&mut stdout_bytes).await;
                }
                let _ = child.wait().await;
                stdout_bytes
            };
            match tokio::time::timeout(Duration::from_secs(5), read_and_wait).await {
                Ok(stdout_bytes) => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&stdout_bytes) {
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
                    // 裁决超时时整树回收 hook 进程，避免残留孤儿
                    kill_process_tree(&mut child).await;
                }
            }
        }
    }

    pick_option(true)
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
                    AgentEvent::ThinkingDelta(t) if t == "thinking..." => {
                        saw_thinking = true;
                    }
                    AgentEvent::ToolStarted((cid, title)) if cid == "t1" && title == "Read" => {
                        saw_tool_started = true;
                    }
                    AgentEvent::ToolFinished((cid, is_err, _)) if cid == "t1" && !is_err => {
                        saw_tool_finished = true;
                    }
                    AgentEvent::Usage(TokenUsage {
                        input_tokens: 12,
                        output_tokens: 34,
                        cache_read_tokens: 5,
                    }) => {
                        saw_usage = true;
                    }
                    AgentEvent::TextDelta(t) if t.contains("perm=reject_once") => {
                        saw_perm_reject = true;
                    }
                    AgentEvent::Completed(_) => break,
                    AgentEvent::Failed(e) => panic!("意外失败: {e}"),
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
                    AgentEvent::TextDelta(t) if t.contains("followup:second") => {
                        saw_followup = true;
                    }
                    AgentEvent::Completed(_) => break,
                    AgentEvent::Failed(e) => panic!("续话失败: {e}"),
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
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "go".into(), vec![], tx)
                .await
                .unwrap();

            let mut result_text = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(t) => result_text.push_str(&t),
                    AgentEvent::Completed(_) => break,
                    AgentEvent::Failed(e) => panic!("意外失败: {e}"),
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
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "crash".into(), vec![], tx)
                .await
                .unwrap();

            let failed = tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(ev) = rx.recv().await {
                    if let AgentEvent::Failed(msg) = ev {
                        return Some(msg);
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
    async fn acp_supports_session_load_fallback_and_cancel() {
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
    elif method == "session/load":
        # 故意拒绝 load，测试回落到 session/new
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"error":{{"code":-32601,"message":"not supported"}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"sess-fallback"}}}}), flush=True)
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
                resume_session_id: Some("old-sess".into()),
                model: Some("claude-sonnet".into()),
            };

            let handle = AcpSessionHandle::spawn(cfg, None, "long-task".into(), vec![], tx)
                .await
                .unwrap();

            // 验证回落绑定到 sess-fallback
            let bound = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "sess-fallback"));

            handle.cancel().await.unwrap();
            let completed = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(completed, AgentEvent::Completed(_)));
            assert!(cancel_flag.is_file(), "服务端应收到 session/cancel 通知");
            handle.shutdown().await;
        }
    }
}
