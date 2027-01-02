//! Claude Code v3（`zeroflow:runtime@3.2.0`）原生会话操作模块：
//! 封装文件检查点回滚（热态 `rewind_files` + 冷态 `--rewind-files` + 仅历史 `--fork-session`）、
//! 原生会话分叉（`--fork-session`）、原生支线问答（`side_question`）与上下文明细查询（`get_context_usage`）。

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::task::JoinHandle;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, ContextUsageSnapshot, ForkRequest, ForkResult, RewindAction,
    RewindRequest, RewindResult, SideQuestionRequest, SideQuestionResult,
};
use zf_runtime_kit::proc::{configure_isolated_command, kill_process_tree};

use super::core::{is_unsupported_control_error, ClaudeWarmCore};
use super::prepare_passive_probe_stage;
use super::protocol::{extract_auto_compact_window, extract_context_breakdown_json};

/// 辅助单次子进程（`--fork-session`）超时上限（留余量满足 WIT `@timeout(30s)`）。
const CLAUDE_AUX_CLI_TIMEOUT: Duration = Duration::from_secs(20);
/// `rewind_session` 全链路共享超时总预算（涵盖热态/冷态文件回滚 + `--fork-session`，严禁串联叠加超过 WIT 30s）。
const CLAUDE_REWIND_TOTAL_BUDGET: Duration = Duration::from_secs(25);
/// `--fork-session` 读取到新 `session_id` 后关闭 stdin 等待子进程落盘退出的优雅宽限期。
const CLAUDE_FORK_GRACEFUL_EOF_WAIT: Duration = Duration::from_millis(450);
/// 辅助子进程 stdout/stderr 读取上限（256 KiB），避免异常输出撑爆内存或管道死锁。
const MAX_AUX_STREAM_BYTES: usize = 256 * 1024;

/// 计算共享截止时间的剩余预算；耗尽时立即报错，杜绝串行阶段叠加突破 WIT 超时上限。
fn remaining_budget(
    deadline: tokio::time::Instant,
    stage: &str,
) -> std::result::Result<Duration, String> {
    deadline
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| format!("执行 Claude {stage} 超出总回退超时预算"))
}

/// 等待流读取后台任务完成，超时则立即 `abort()` 避免遗留后台读取任务。
async fn finish_stream_task(task: Option<JoinHandle<String>>, wait: Duration) -> String {
    let Some(mut handle) = task else {
        return String::new();
    };
    match tokio::time::timeout(wait, &mut handle).await {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => String::new(),
        Err(_) => {
            handle.abort();
            String::new()
        }
    }
}

/// 异常早退时显式中止辅助子进程流读取任务。
fn abort_stream_task(task: Option<JoinHandle<String>>) {
    if let Some(handle) = task {
        handle.abort();
    }
}

/// 回退操作互斥守卫：在 `active_turn` 锁下原子确认无活跃/收尾中轮次且无并发回退，退出作用域自动复位（panic/cancel 安全）。
struct RewindOpGuard {
    core: Arc<ClaudeWarmCore>,
}

impl RewindOpGuard {
    fn acquire(core: &Arc<ClaudeWarmCore>) -> std::result::Result<Self, String> {
        let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() || core.finishing_turn.load(Ordering::SeqCst) {
            return Err("当前存在进行中的 Claude 轮次，请先中断或等待轮次结束后再执行回退".into());
        }
        if core.rewinding.swap(true, Ordering::SeqCst) {
            return Err("当前已有进行中的 Claude 回退操作，请等待完成".into());
        }
        core.busy.store(true, Ordering::SeqCst);
        core.bump_context_epoch();
        drop(active);
        Ok(Self {
            core: Arc::clone(core),
        })
    }
}

impl Drop for RewindOpGuard {
    fn drop(&mut self) {
        let active = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.core.rewinding.store(false, Ordering::SeqCst);
        if active.is_none() && !self.core.finishing_turn.load(Ordering::SeqCst) {
            self.core.busy.store(false, Ordering::SeqCst);
        }
    }
}

/// 从 `CheckpointRef` 提取 Claude 所需的用户消息 UUID（优先 `user_message_id`，回退 `checkpoint_id`）。
fn extract_checkpoint_uuid(cp: &CheckpointRef) -> std::result::Result<String, String> {
    cp.user_message_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let cid = cp.checkpoint_id.trim();
            (!cid.is_empty()).then_some(cid)
        })
        .map(ToString::to_string)
        .ok_or_else(|| "Claude checkpoint 锚点缺少有效的 user_message_id".to_string())
}

/// 为隔离辅助子进程配置共享环境变量（保留隔离配置目录与鉴权，并默认关闭非必要后台流量与自动更新）。
fn apply_aux_env(cmd: &mut Command, launch_env: &[(String, String)]) {
    let mut has_nonessential = false;
    let mut has_autoupdater = false;
    for (k, v) in launch_env {
        if k.eq_ignore_ascii_case("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC") {
            has_nonessential = true;
        } else if k.eq_ignore_ascii_case("DISABLE_AUTOUPDATER") {
            has_autoupdater = true;
        }
        cmd.env(k, v);
    }
    if !has_nonessential {
        cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    }
    if !has_autoupdater {
        cmd.env("DISABLE_AUTOUPDATER", "1");
    }
}

/// 有限读取异步流前 `limit` 字节并排空剩余输出，防止子进程写满管道缓冲阻塞退出。
async fn read_capped_and_drain<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let remain = limit - buf.len();
            buf.extend_from_slice(&chunk[..n.min(remain)]);
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// 从 `stream-json` 帧或单次 JSON 输出中提取 `session_id`。
fn extract_session_id_from_value(v: &Value) -> Option<String> {
    v.get("session_id")
        .or_else(|| v.get("sessionId"))
        .or_else(|| v.pointer("/response/response/session_id"))
        .or_else(|| v.pointer("/response/response/sessionId"))
        .or_else(|| v.pointer("/session/id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// 通过隔离进程执行 `claude --fork-session --resume <session_id>`（可选 `--resume-session-at <uuid>` 与 `--model`），
/// 发送被动 `initialize` 握手并解析返回的新原生 `session_id`；读取成功后通过优雅 EOF 宽限期让子进程完成落盘退出。
async fn run_claude_cli_fork(
    core: &Arc<ClaudeWarmCore>,
    session_id: &str,
    resume_at: Option<&str>,
    model_override: Option<&str>,
    timeout: Duration,
) -> std::result::Result<String, String> {
    let bin = core.binary.trim();
    if bin.is_empty() {
        return Err("Claude 可执行文件路径为空，无法执行 --fork-session".into());
    }
    let (_probe_guard, empty_mcp, passive_settings) = prepare_passive_probe_stage()?;

    let mut args: Vec<String> = vec![
        "-p".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--fork-session".into(),
        "--resume".into(),
        session_id.to_string(),
    ];
    if let Some(at_uuid) = resume_at.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--resume-session-at".into());
        args.push(at_uuid.to_string());
    }
    if let Some(model) = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--model".into());
        args.push(model.to_string());
    }
    args.push("--strict-mcp-config".into());
    args.push(format!("--mcp-config={}", empty_mcp.display()));
    args.push("--settings".into());
    args.push(passive_settings.display().to_string());

    let mut cmd = Command::new(bin);
    configure_isolated_command(&mut cmd);
    if !core.cwd.trim().is_empty() && Path::new(&core.cwd).is_dir() {
        cmd.current_dir(&core.cwd);
    }
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_aux_env(&mut cmd, &core.launch_env);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 `claude --fork-session` 失败: {e}"))?;
    let mut stdin = child.stdin.take();
    let Some(stdout) = child.stdout.take() else {
        drop(stdin);
        kill_process_tree(&mut child).await;
        return Err("claude --fork-session stdout 管道不可用".into());
    };
    let stderr_task = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(read_capped_and_drain(pipe, MAX_AUX_STREAM_BYTES)));

    if let Some(ref mut sin) = stdin {
        let init_req = json!({
            "type": "control_request",
            "request_id": "zf-fork-init",
            "request": { "subtype": "initialize" }
        });
        if let Ok(mut payload) = serde_json::to_vec(&init_req) {
            payload.push(b'\n');
            let _ = sin.write_all(&payload).await;
            let _ = sin.flush().await;
        }
    }

    let mut lines = BufReader::new(stdout).lines();
    let read_res: std::result::Result<Option<String>, String> =
        match tokio::time::timeout(timeout, async {
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if v.get("type").and_then(Value::as_str) == Some("control_response") {
                    if v.pointer("/response/subtype").and_then(Value::as_str) == Some("error") {
                        let err = v
                            .pointer("/response/error")
                            .or_else(|| v.pointer("/response/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Claude --fork-session initialize 返回错误")
                            .to_string();
                        return Err(err);
                    }
                    if let Some(sid) = extract_session_id_from_value(&v) {
                        return Ok(Some(sid));
                    }
                    // 若 initialize 成功响应尚未携带 session_id，主动关闭 stdin 促使其吐出 system/init 或退出，避免干等超时
                    let rid = v
                        .pointer("/response/request_id")
                        .or_else(|| v.get("request_id"))
                        .and_then(Value::as_str);
                    if rid == Some("zf-fork-init") {
                        stdin.take();
                    }
                    continue;
                }
                if v.get("type").and_then(Value::as_str) == Some("error") {
                    let err = v
                        .pointer("/error/message")
                        .or_else(|| v.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("Claude --fork-session 执行出错")
                        .to_string();
                    return Err(err);
                }
                if let Some(sid) = extract_session_id_from_value(&v) {
                    return Ok(Some(sid));
                }
            }
            Ok(None)
        })
        .await
        {
            Ok(r) => r,
            Err(_) => Err("等待 `claude --fork-session` 返回新 session_id 超时".into()),
        };

    // 先关闭 stdin 并给子进程留出短暂优雅 EOF 落盘窗口（同步排空 stdout 防止 SIGPIPE），仅超时未退出时才强杀进程树
    drop(stdin);
    if read_res.as_ref().is_ok_and(Option::is_some) {
        let graceful = tokio::time::timeout(CLAUDE_FORK_GRACEFUL_EOF_WAIT, async {
            while matches!(lines.next_line().await, Ok(Some(_))) {}
            let _ = child.wait().await;
        })
        .await;
        if graceful.is_err() {
            drop(lines);
            kill_process_tree(&mut child).await;
        }
    } else {
        drop(lines);
        kill_process_tree(&mut child).await;
    }

    let stderr_text = finish_stream_task(stderr_task, Duration::from_millis(200)).await;

    let new_sid = match read_res? {
        Some(sid) => sid,
        None => {
            let detail = stderr_text.trim();
            return if detail.is_empty() {
                Err("`claude --fork-session` 未输出新 session_id".into())
            } else {
                Err(format!(
                    "`claude --fork-session` 未输出新 session_id（stderr: {detail}）"
                ))
            };
        }
    };

    if new_sid == session_id {
        return Err(format!(
            "`claude --fork-session` 未生成独立新会话 ID（仍返回原会话 `{session_id}`）"
        ));
    }
    Ok(new_sid)
}

#[derive(Debug)]
struct ParsedRewindFiles {
    reverted_files: Vec<String>,
    summary: Option<String>,
    new_session_id: Option<String>,
}

/// 解析热态 `rewind_files` 控制响应或冷态 `--rewind-files` JSON 输出。
fn parse_rewind_files_payload(
    v: &Value,
    current_session_id: Option<&str>,
) -> std::result::Result<ParsedRewindFiles, String> {
    if v.get("canRewind")
        .or_else(|| v.get("can_rewind"))
        .and_then(Value::as_bool)
        == Some(false)
        || v.get("success")
            .or_else(|| v.get("ok"))
            .and_then(Value::as_bool)
            == Some(false)
        || v.get("is_error")
            .or_else(|| v.get("isError"))
            .and_then(Value::as_bool)
            == Some(true)
        || v.get("type").and_then(Value::as_str) == Some("error")
    {
        let err = v
            .pointer("/error/message")
            .or_else(|| v.get("error"))
            .or_else(|| v.get("message"))
            .or_else(|| v.get("result"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Claude rewind_files 拒绝执行文件回滚")
            .to_string();
        return Err(err);
    }

    let mut reverted_files = Vec::new();
    for key in [
        "filesChanged",
        "files_changed",
        "revertedFiles",
        "reverted_files",
        "files",
    ] {
        if let Some(arr) = v.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(p) = item
                    .as_str()
                    .or_else(|| item.get("path").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !reverted_files.iter().any(|existing| existing == p) {
                        reverted_files.push(p.to_string());
                    }
                }
            }
            if !reverted_files.is_empty() {
                break;
            }
        }
    }

    let summary = v
        .get("summary")
        .or_else(|| v.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let explicit_new_sid = v
        .get("new_session_id")
        .or_else(|| v.get("newSessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let new_session_id = explicit_new_sid.or_else(|| {
        v.get("session_id")
            .or_else(|| v.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && current_session_id != Some(*s))
            .map(ToString::to_string)
    });

    Ok(ParsedRewindFiles {
        reverted_files,
        summary,
        new_session_id,
    })
}

/// 冷态通过隔离进程执行 `claude --rewind-files <user_message_id> --resume <session_id>`。
async fn run_claude_cli_cold_rewind_files(
    core: &Arc<ClaudeWarmCore>,
    session_id: &str,
    user_message_id: &str,
    timeout: Duration,
) -> std::result::Result<ParsedRewindFiles, String> {
    let bin = core.binary.trim();
    if bin.is_empty() {
        return Err("Claude 可执行文件路径为空，无法执行冷态 --rewind-files".into());
    }

    let mut cmd = Command::new(bin);
    configure_isolated_command(&mut cmd);
    if !core.cwd.trim().is_empty() && Path::new(&core.cwd).is_dir() {
        cmd.current_dir(&core.cwd);
    }
    cmd.args(["--rewind-files", user_message_id, "--resume", session_id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_aux_env(&mut cmd, &core.launch_env);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动冷态 `claude --rewind-files` 失败: {e}"))?;
    let stdout_task = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(read_capped_and_drain(pipe, MAX_AUX_STREAM_BYTES)));
    let stderr_task = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(read_capped_and_drain(pipe, MAX_AUX_STREAM_BYTES)));

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            kill_process_tree(&mut child).await;
            abort_stream_task(stdout_task);
            abort_stream_task(stderr_task);
            return Err(format!("等待冷态 `claude --rewind-files` 退出失败: {e}"));
        }
        Err(_) => {
            kill_process_tree(&mut child).await;
            abort_stream_task(stdout_task);
            abort_stream_task(stderr_task);
            return Err("执行冷态 `claude --rewind-files` 超时".into());
        }
    };

    let stdout_text = finish_stream_task(stdout_task, Duration::from_millis(200)).await;
    let stderr_text = finish_stream_task(stderr_task, Duration::from_millis(200)).await;

    if !status.success() {
        let detail = if !stderr_text.trim().is_empty() {
            stderr_text.trim()
        } else {
            stdout_text.trim()
        };
        return Err(if detail.is_empty() {
            format!("冷态 `claude --rewind-files` 退出失败（状态码: {status}）")
        } else {
            format!("冷态 `claude --rewind-files` 执行失败: {detail}")
        });
    }

    // 尝试解析输出中的最后一个 JSON 对象；若为纯文本成功输出则保留原文摘要
    let last_json = stdout_text
        .lines()
        .rev()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
        .or_else(|| serde_json::from_str::<Value>(stdout_text.trim()).ok());
    if let Some(val) = last_json {
        return parse_rewind_files_payload(&val, Some(session_id));
    }

    let trimmed = stdout_text.trim();
    Ok(ParsedRewindFiles {
        reverted_files: Vec::new(),
        summary: (!trimmed.is_empty()).then(|| trimmed.to_string()),
        new_session_id: None,
    })
}

/// 执行 Claude 原生会话分叉（`--fork-session --resume <id>`，可选 `--resume-session-at <uuid>`）。
pub(super) async fn fork_session(
    core: &Arc<ClaudeWarmCore>,
    req: ForkRequest,
) -> std::result::Result<ForkResult, String> {
    if core.closing.load(Ordering::SeqCst) {
        return Err("Claude Code 会话已关闭，无法执行分叉".into());
    }
    if core.rewinding.load(Ordering::SeqCst) {
        return Err("当前正在执行 Claude 会话回退，请等待完成后再分叉".into());
    }
    let session_id = core
        .effective_session_id()
        .ok_or_else(|| "Claude 会话尚未绑定原生 session_id，无法执行分叉".to_string())?;
    let resume_at = match req.at_checkpoint.as_ref() {
        Some(cp) => Some(extract_checkpoint_uuid(cp)?),
        None => None,
    };
    let model_override = req
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"));

    let new_sid = run_claude_cli_fork(
        core,
        &session_id,
        resume_at.as_deref(),
        model_override,
        CLAUDE_AUX_CLI_TIMEOUT,
    )
    .await?;
    Ok(ForkResult {
        session_id: new_sid,
        ephemeral: req.ephemeral,
    })
}

/// 执行 Claude 原生回退：
/// - 严格拒绝 `Stage` / `Unrevert` / `Commit`（`supports_staged_rewind = false`）；
/// - 在互斥守卫下校验无活跃/收尾中轮次且无并发回退；
/// - 全链路共享 25s 超时预算，关闭期（`closing=true`）严禁拉起任何冷态或分叉子进程；
/// - `revert_files = true`：热态 `control_request(rewind_files)`，冷态 `claude --rewind-files <uuid> --resume <id>`，
///   随后必须通过 `--fork-session --resume <id> --resume-session-at <uuid>` 获取截断后新会话 ID（失败即明确返回 `Err`）；
/// - `revert_files = false`：仅走 `--fork-session --resume <id> --resume-session-at <uuid>` 截断历史。
pub(super) async fn rewind_session(
    core: &Arc<ClaudeWarmCore>,
    req: RewindRequest,
) -> std::result::Result<RewindResult, String> {
    if req.action != RewindAction::Apply {
        return Err(format!(
            "Claude Code 不支持两阶段暂存回退操作（{:?}），仅支持 Apply",
            req.action
        ));
    }
    if core.closing.load(Ordering::SeqCst) {
        return Err("Claude Code 会话已关闭，无法执行回退".into());
    }
    let Some(cp) = req.checkpoint.as_ref() else {
        return Err("执行 Claude 原生回退必须提供有效的 checkpoint 锚点".into());
    };
    let user_message_id = extract_checkpoint_uuid(cp)?;

    let _guard = RewindOpGuard::acquire(core)?;
    let deadline = tokio::time::Instant::now() + CLAUDE_REWIND_TOTAL_BUDGET;
    let sid = core
        .effective_session_id()
        .ok_or_else(|| "Claude 会话尚未绑定原生 session_id，无法执行原生回退".to_string())?;

    if !req.revert_files {
        if core.closing.load(Ordering::SeqCst) {
            return Err("Claude Code 会话已关闭，无法通过 --fork-session 截断历史".into());
        }
        let budget = remaining_budget(deadline, "仅历史 --fork-session")?;
        let new_sid =
            run_claude_cli_fork(core, &sid, Some(&user_message_id), None, budget).await?;
        core.clear_last_context_usage_snapshot();
        core.bump_context_epoch();
        return Ok(RewindResult {
            new_session_id: Some(new_sid),
            files_reverted: false,
            staged: false,
            reverted_files: Vec::new(),
            summary: Some(format!(
                "已通过原生分叉回退对话历史至消息 {user_message_id}（未改动工作区文件）"
            )),
        });
    }

    let mut parsed = if core.alive.load(Ordering::SeqCst) {
        let budget = remaining_budget(deadline, "热态 rewind_files")?;
        let ctrl_res = core
            .send_control_request(
                json!({
                    "subtype": "rewind_files",
                    "user_message_id": user_message_id,
                }),
                budget,
            )
            .await;
        match ctrl_res {
            Ok(resp) => parse_rewind_files_payload(&resp, Some(&sid))?,
            Err(err) => {
                if core.closing.load(Ordering::SeqCst) {
                    return Err("Claude Code 会话正在关闭，已中止文件回滚".into());
                }
                let can_cold_fallback = !core.alive.load(Ordering::SeqCst)
                    || is_unsupported_control_error(&err.to_ascii_lowercase());
                if can_cold_fallback && !core.binary.trim().is_empty() {
                    let cold_budget = remaining_budget(deadline, "冷态 --rewind-files")?;
                    run_claude_cli_cold_rewind_files(core, &sid, &user_message_id, cold_budget)
                        .await?
                } else {
                    return Err(err);
                }
            }
        }
    } else {
        if core.closing.load(Ordering::SeqCst) {
            return Err("Claude Code 会话已关闭，无法执行冷态 --rewind-files".into());
        }
        let cold_budget = remaining_budget(deadline, "冷态 --rewind-files")?;
        run_claude_cli_cold_rewind_files(core, &sid, &user_message_id, cold_budget).await?
    };

    // 文件回滚成功后，若响应未直接返回新会话 ID，必须补调 --fork-session --resume-session-at 截断对话历史；
    // 若关闭中、缺少可执行文件或分叉失败，绝不可静默返回 Ok(new_session_id: None) 导致本地与模型状态分裂。
    if parsed.new_session_id.is_none() {
        if core.closing.load(Ordering::SeqCst) {
            return Err("Claude 工作区文件已回滚，但会话正在关闭，未能截断对话历史".into());
        }
        if core.binary.trim().is_empty() {
            return Err(
                "Claude 工作区文件已回滚，但缺少 Claude 可执行文件路径，未能通过 --fork-session 截断对话历史"
                    .into(),
            );
        }
        let fork_budget = remaining_budget(deadline, "回退后 --fork-session")?;
        let forked_sid =
            run_claude_cli_fork(core, &sid, Some(&user_message_id), None, fork_budget)
                .await
                .map_err(|fork_err| {
                    format!(
                        "Claude 工作区文件已回滚，但通过 --fork-session 截断对话历史失败: {fork_err}"
                    )
                })?;
        parsed.new_session_id = Some(forked_sid);
    }

    core.clear_last_context_usage_snapshot();
    core.bump_context_epoch();

    Ok(RewindResult {
        new_session_id: parsed.new_session_id,
        files_reverted: true,
        staged: false,
        reverted_files: parsed.reverted_files,
        summary: parsed.summary,
    })
}

/// 从 `side_question` 控制响应中提取纯文本回答与可选模型 ID（遇到空串/空白字段继续回退后续候选字段）。
fn parse_side_question_response(resp: &Value) -> std::result::Result<SideQuestionResult, String> {
    let answer = if let Some(s) = resp.as_str() {
        s.trim().to_string()
    } else {
        ["answer", "text", "response"]
            .into_iter()
            .find_map(|key| {
                resp.get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                resp.get("content")
                    .map(|c| crate::extract_tool_result_text(Some(c)).trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default()
    };
    if answer.is_empty() {
        return Err("Claude side_question 未返回有效回答".into());
    }
    let model_id = resp
        .get("model_id")
        .or_else(|| resp.get("modelId"))
        .or_else(|| resp.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Ok(SideQuestionResult { answer, model_id })
}

/// 通过存活 `stream-json` 控制通道发送原生 `side_question` 支线问答请求（允许在活跃轮次中并发执行，零污染主会话）。
pub(super) async fn ask_side_question_session(
    core: &Arc<ClaudeWarmCore>,
    req: SideQuestionRequest,
) -> std::result::Result<SideQuestionResult, String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Claude Code 会话未运行或已关闭，无法发起原生支线问答".into());
    }
    let question = req.question.trim();
    if question.is_empty() {
        return Err("支线问答问题不能为空".into());
    }
    let history: Vec<Value> = req
        .history
        .iter()
        .filter(|t| !t.content.trim().is_empty())
        .map(|t| {
            json!({
                "role": t.role,
                "content": t.content,
            })
        })
        .collect();

    let resp = core
        .send_control_request(
            json!({
                "subtype": "side_question",
                "question": question,
                "history": history,
            }),
            Duration::from_secs(55),
        )
        .await?;
    parse_side_question_response(&resp)
}

/// 通过存活控制通道按需查询 `get_context_usage { detail: "summary" }`，提取真实 `auto_compact_window` 与 `breakdown_json`。
pub(super) async fn query_context_usage(
    core: &Arc<ClaudeWarmCore>,
) -> std::result::Result<Option<ContextUsageSnapshot>, String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Claude Code 会话已关闭，无法查询上下文用量".into());
    }
    let resp = match core
        .send_control_request(
            json!({
                "subtype": "get_context_usage",
                "detail": "summary",
            }),
            Duration::from_secs(3),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => {
            if is_unsupported_control_error(&err.to_ascii_lowercase()) {
                core.supports_get_context_usage
                    .store(false, Ordering::SeqCst);
            }
            return Err(err);
        }
    };

    if let Some(acw) = extract_auto_compact_window(&resp) {
        core.set_cached_auto_compact_window(acw);
    }

    let prev = core.last_context_usage_snapshot();
    let context_window = resp
        .get("maxTokens")
        .or_else(|| resp.get("max_tokens"))
        .or_else(|| resp.get("contextWindow"))
        .or_else(|| resp.get("context_window"))
        .or_else(|| resp.get("rawMaxTokens"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0)
        .or_else(|| prev.as_ref().map(|p| p.context_window).filter(|&w| w > 0))
        .or_else(|| core.last_context_window());

    let Some(context_window) = context_window else {
        return Ok(None);
    };

    let used_tokens = resp
        .get("totalTokens")
        .or_else(|| resp.get("total_tokens"))
        .or_else(|| resp.get("usedTokens"))
        .or_else(|| resp.get("used_tokens"))
        .or_else(|| resp.get("tokens"))
        .and_then(Value::as_u64)
        .or_else(|| prev.as_ref().map(|p| p.used_tokens))
        .unwrap_or(0);
    let cache_read_tokens = resp
        .get("cacheReadTokens")
        .or_else(|| resp.get("cache_read_tokens"))
        .or_else(|| resp.get("cacheReadInputTokens"))
        .and_then(Value::as_u64)
        .or_else(|| prev.as_ref().map(|p| p.cache_read_tokens))
        .unwrap_or(0);
    let cache_write_tokens = resp
        .get("cacheWriteTokens")
        .or_else(|| resp.get("cache_write_tokens"))
        .or_else(|| resp.get("cacheCreationInputTokens"))
        .and_then(Value::as_u64)
        .or_else(|| prev.as_ref().map(|p| p.cache_write_tokens))
        .unwrap_or(0);
    let auto_compact_window =
        extract_auto_compact_window(&resp).or_else(|| core.cached_auto_compact_window());
    let breakdown_json = extract_context_breakdown_json(&resp);

    Ok(Some(ContextUsageSnapshot {
        used_tokens,
        context_window,
        auto_compact_window,
        cache_read_tokens,
        cache_write_tokens,
        breakdown_json,
    }))
}

/// 若当前会话存活、空闲、世代未变化且支持 `get_context_usage`，主动拉取一次分项上下文快照并向事件流广播；
/// 按单调 `last_refresh_epoch` 去重并在写回/发射前复核 `expected_epoch`，防止双路并发刷新与过期响应覆写。
pub(super) async fn refresh_context_usage_if_supported(
    core: &Arc<ClaudeWarmCore>,
    expected_epoch: u64,
) {
    if !core.supports_get_context_usage.load(Ordering::SeqCst)
        || !core.alive.load(Ordering::SeqCst)
        || core.closing.load(Ordering::SeqCst)
        || core.busy.load(Ordering::SeqCst)
        || core.rewinding.load(Ordering::SeqCst)
        || core.current_context_epoch() != expected_epoch
    {
        return;
    }
    if core
        .last_refresh_epoch
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |prev| {
            (expected_epoch > prev).then_some(expected_epoch)
        })
        .is_err()
    {
        return;
    }

    if let Ok(Some(snap)) = query_context_usage(core).await {
        // 写回缓存与发射事件前复核世代及空闲态，避免过期在途响应覆写新轮次/压缩/回退状态
        let still_valid = {
            let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
            active.is_none()
                && !core.finishing_turn.load(Ordering::SeqCst)
                && !core.rewinding.load(Ordering::SeqCst)
                && !core.closing.load(Ordering::SeqCst)
                && core.current_context_epoch() == expected_epoch
        };
        if still_valid {
            core.set_last_context_usage_snapshot(snap.clone());
            core.hub.emit(AgentEvent::ContextUsage(snap));
        }
    }
}

#[cfg(test)]
#[path = "native_ops_tests.rs"]
mod tests;
