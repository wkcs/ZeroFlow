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
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, ContextUsageSnapshot, ForkRequest, ForkResult, RewindAction,
    RewindRequest, RewindResult, SideQuestionRequest, SideQuestionResult,
};
use zf_runtime_kit::proc::{configure_isolated_command, kill_process_tree};

use super::core::{is_unsupported_control_error, ClaudeWarmCore};
use super::prepare_passive_probe_stage;
use super::protocol::{extract_auto_compact_window, extract_context_breakdown_json};

/// 辅助单次子进程（`--fork-session` / 冷态 `--rewind-files`）超时上限（留余量满足 WIT `@timeout(30s)`）。
const CLAUDE_AUX_CLI_TIMEOUT: Duration = Duration::from_secs(20);
/// 辅助子进程 stdout/stderr 读取上限（256 KiB），避免异常输出撑爆内存或管道死锁。
const MAX_AUX_STREAM_BYTES: usize = 256 * 1024;

/// 回退操作互斥守卫：在 `active_turn` 锁下原子确认无活跃轮次且无并发回退，退出作用域自动复位（panic/cancel 安全）。
struct RewindOpGuard {
    core: Arc<ClaudeWarmCore>,
}

impl RewindOpGuard {
    fn acquire(core: &Arc<ClaudeWarmCore>) -> std::result::Result<Self, String> {
        let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            return Err("当前存在进行中的 Claude 轮次，请先中断或等待轮次结束后再执行回退".into());
        }
        if core.rewinding.swap(true, Ordering::SeqCst) {
            return Err("当前已有进行中的 Claude 回退操作，请等待完成".into());
        }
        core.busy.store(true, Ordering::SeqCst);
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
        if active.is_none() {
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
/// 发送被动 `initialize` 握手并解析返回的新原生 `session_id`。
async fn run_claude_cli_fork(
    core: &Arc<ClaudeWarmCore>,
    session_id: &str,
    resume_at: Option<&str>,
    model_override: Option<&str>,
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
        match tokio::time::timeout(CLAUDE_AUX_CLI_TIMEOUT, async {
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

    drop(stdin);
    kill_process_tree(&mut child).await;

    let stderr_text = match stderr_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(200), t)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .unwrap_or_default(),
        None => String::new(),
    };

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
    {
        let err = v
            .get("error")
            .or_else(|| v.get("message"))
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

    let status = match tokio::time::timeout(CLAUDE_AUX_CLI_TIMEOUT, child.wait()).await {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            kill_process_tree(&mut child).await;
            return Err(format!("等待冷态 `claude --rewind-files` 退出失败: {e}"));
        }
        Err(_) => {
            kill_process_tree(&mut child).await;
            return Err("执行冷态 `claude --rewind-files` 超时".into());
        }
    };

    let stdout_text = match stdout_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(200), t)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .unwrap_or_default(),
        None => String::new(),
    };
    let stderr_text = match stderr_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(200), t)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .unwrap_or_default(),
        None => String::new(),
    };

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

    let new_sid =
        run_claude_cli_fork(core, &session_id, resume_at.as_deref(), model_override).await?;
    Ok(ForkResult {
        session_id: new_sid,
        ephemeral: req.ephemeral,
    })
}

/// 执行 Claude 原生回退：
/// - 严格拒绝 `Stage` / `Unrevert` / `Commit`（`supports_staged_rewind = false`）；
/// - 在互斥守卫下校验无活跃轮次且无并发回退；
/// - `revert_files = true`：热态 `control_request(rewind_files)`，冷态 `claude --rewind-files <uuid> --resume <id>`，
///   随后以 `--fork-session --resume <id> --resume-session-at <uuid>` 获取截断后会话 ID；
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
    let current_sid = core.effective_session_id();

    if !req.revert_files {
        let sid = current_sid.ok_or_else(|| {
            "Claude 会话尚未绑定原生 session_id，无法通过 --fork-session 截断历史".to_string()
        })?;
        let new_sid = run_claude_cli_fork(core, &sid, Some(&user_message_id), None).await?;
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
        let ctrl_res = core
            .send_control_request(
                json!({
                    "subtype": "rewind_files",
                    "user_message_id": user_message_id,
                }),
                CLAUDE_AUX_CLI_TIMEOUT,
            )
            .await;
        match ctrl_res {
            Ok(resp) => parse_rewind_files_payload(&resp, current_sid.as_deref())?,
            Err(err) => {
                let can_cold_fallback = !core.alive.load(Ordering::SeqCst)
                    || is_unsupported_control_error(&err.to_ascii_lowercase());
                if can_cold_fallback {
                    if let Some(ref sid) = current_sid {
                        if !core.binary.trim().is_empty() {
                            run_claude_cli_cold_rewind_files(core, sid, &user_message_id).await?
                        } else {
                            return Err(err);
                        }
                    } else {
                        return Err(err);
                    }
                } else {
                    return Err(err);
                }
            }
        }
    } else {
        let sid = current_sid.as_deref().ok_or_else(|| {
            "Claude 会话进程已退出且缺少绑定 session_id，无法执行冷态 --rewind-files".to_string()
        })?;
        run_claude_cli_cold_rewind_files(core, sid, &user_message_id).await?
    };

    // 文件回滚成功后，若响应未直接返回新会话 ID，则补调 --fork-session --resume-session-at 获取截断历史分支
    if parsed.new_session_id.is_none() {
        if let Some(ref sid) = current_sid {
            if !core.binary.trim().is_empty() {
                match run_claude_cli_fork(core, sid, Some(&user_message_id), None).await {
                    Ok(forked_sid) => parsed.new_session_id = Some(forked_sid),
                    Err(fork_err) => {
                        core.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "claude_rewind_history_fork_failed:{fork_err}"
                        )));
                    }
                }
            }
        }
    }

    Ok(RewindResult {
        new_session_id: parsed.new_session_id,
        files_reverted: true,
        staged: false,
        reverted_files: parsed.reverted_files,
        summary: parsed.summary,
    })
}

/// 从 `side_question` 控制响应中提取纯文本回答与可选模型 ID。
fn parse_side_question_response(resp: &Value) -> std::result::Result<SideQuestionResult, String> {
    let answer = if let Some(s) = resp.as_str() {
        s.trim().to_string()
    } else {
        resp.get("answer")
            .or_else(|| resp.get("text"))
            .or_else(|| resp.get("response"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .or_else(|| {
                resp.get("content")
                    .map(|c| crate::extract_tool_result_text(Some(c)).trim().to_string())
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
        .or_else(|| prev.as_ref().map(|p| p.context_window).filter(|&w| w > 0));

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

/// 若当前会话存活、空闲且支持 `get_context_usage`，主动拉取一次分项上下文快照并向事件流广播。
pub(super) async fn refresh_context_usage_if_supported(core: &Arc<ClaudeWarmCore>) {
    if !core.supports_get_context_usage.load(Ordering::SeqCst)
        || !core.alive.load(Ordering::SeqCst)
        || core.closing.load(Ordering::SeqCst)
        || core.busy.load(Ordering::SeqCst)
        || core.rewinding.load(Ordering::SeqCst)
    {
        return;
    }
    if let Ok(Some(snap)) = query_context_usage(core).await {
        core.set_last_context_usage_snapshot(snap.clone());
        core.hub.emit(AgentEvent::ContextUsage(snap));
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use serde_json::Value;
    use zf_contracts::zeroflow_runtime::adapter::Adapter;
    use zf_contracts::zeroflow_runtime::types::{
        AgentEvent, CheckpointRef, EnvPair, ForkRequest, InteractionMode, QueueDeliveryMode,
        RewindAction, RewindRequest, RewindSupport, SessionOpenSpec, SideQuestionMode,
        SideQuestionRequest, SideQuestionTurn, ToolPolicySpec, TurnRequest,
    };
    use zpf_codec::WitResult;
    use zpf_sdk::InvokeOpts;

    use crate::{claude_capabilities, ClaudeRuntimeImpl};

    fn mk_open_spec(stage_dir: &Path, cwd: &Path, bin: &Path, cfg_dir: &Path) -> SessionOpenSpec {
        SessionOpenSpec {
            cwd: cwd.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "claude-sonnet-4-5".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: Vec::new(),
            binary_path: Some(bin.display().to_string()),
            extra_args: Vec::new(),
            system_prompt: String::new(),
            env: vec![EnvPair {
                key: "CLAUDE_CONFIG_DIR".into(),
                value: cfg_dir.display().to_string(),
            }],
            mcp_servers: Vec::new(),
            hooks: Vec::new(),
            skill_roots: Vec::new(),
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: Vec::new(),
                disallowed_tools: Vec::new(),
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        }
    }

    fn mk_turn(prompt: &str) -> TurnRequest {
        TurnRequest {
            prompt: prompt.into(),
            attachments: Vec::new(),
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        }
    }

    /// 构造支持 Phase 3A 原生协议（`enableFileCheckpointing`、`rewind_files`、`--rewind-files`、
    /// `--fork-session`、`--resume-session-at`、`side_question`、`get_context_usage`）的隔离 Fake Claude CLI。
    #[cfg(unix)]
    fn write_native_ops_fake_claude(
        dir: &Path,
        include_auto_compact_in_usage: bool,
    ) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let bin = dir.join("fake-claude-native-ops");
        let args_log = dir.join("native-args.log");
        let ctrl_log = dir.join("native-ctrl.log");
        let ac_flag = if include_auto_compact_in_usage {
            "True"
        } else {
            "False"
        };

        let script = format!(
            r##"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(json.dumps(args) + "\n")

def emit(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

INCLUDE_AC = {ac_flag}

# 冷态 `--rewind-files <uuid> --resume <sid>`
if "--rewind-files" in args:
    idx = args.index("--rewind-files")
    target_uuid = args[idx + 1] if idx + 1 < len(args) else ""
    emit({{
        "canRewind": True,
        "filesChanged": ["src/cold.rs"],
        "summary": f"cold-rewound:{{target_uuid}}"
    }})
    sys.exit(0)

# 原生 `--fork-session --resume <sid> [--resume-session-at <uuid>] [--model <m>]`
if "--fork-session" in args:
    resume_id = ""
    if "--resume" in args:
        i = args.index("--resume")
        resume_id = args[i + 1] if i + 1 < len(args) else ""
    at_uuid = ""
    if "--resume-session-at" in args:
        i = args.index("--resume-session-at")
        at_uuid = args[i + 1] if i + 1 < len(args) else ""
    new_sid = f"forked-{{resume_id}}-{{at_uuid}}" if at_uuid else f"forked-{{resume_id}}-latest"
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        if msg.get("type") == "control_request":
            rid = msg.get("request_id", "")
            log_ctrl(msg)
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{
                        "claude_code_version": "2.2.0",
                        "session_id": new_sid
                    }}
                }}
            }})
            emit({{"type": "system", "subtype": "init", "session_id": new_sid}})
            sys.exit(0)
    emit({{"type": "system", "subtype": "init", "session_id": new_sid}})
    sys.exit(0)

SESSION_ID = f"claude-native-{{os.getpid()}}"

def handle_control(msg):
    rid = msg.get("request_id", "")
    req = msg.get("request", {{}})
    sub = req.get("subtype", "")
    log_ctrl(msg)
    if sub == "initialize":
        resp = {{
            "claude_code_version": "2.2.0",
            "session_id": SESSION_ID,
            "availablePermissionModes": ["default", "acceptEdits", "plan"],
            "commands": [{{"name": "compact", "builtin": True}}],
            "models": [{{"value": "claude-sonnet-4-5", "displayName": "Claude Sonnet 4.5"}}]
        }}
        if INCLUDE_AC:
            resp["autoCompactThreshold"] = 160000
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": resp}}
        }})
    elif sub == "rewind_files":
        uid = req.get("user_message_id", "")
        if uid == "missing-cp":
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{"canRewind": False, "error": "No file checkpoint found"}}
                }}
            }})
        else:
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{
                        "canRewind": True,
                        "filesChanged": ["src/main.rs", "src/lib.rs"],
                        "summary": f"hot-rewound:{{uid}}"
                    }}
                }}
            }})
    elif sub == "side_question":
        q = req.get("question", "")
        hist = req.get("history", [])
        emit({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": rid,
                "response": {{
                    "answer": f"btw-answer:{{q}}:hist={{len(hist)}}",
                    "model_id": "claude-haiku-4-5"
                }}
            }}
        }})
    elif sub == "get_context_usage":
        resp = {{
            "totalTokens": 42000,
            "maxTokens": 200000,
            "categories": [
                {{"name": "System prompt", "tokens": 5000}},
                {{"name": "Messages", "tokens": 37000}}
            ]
        }}
        if INCLUDE_AC:
            resp["autoCompactThreshold"] = 165000
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": resp}}
        }})
    else:
        emit({{
            "type": "control_response",
            "response": {{"subtype": "error", "request_id": rid, "error": f"Unsupported subtype {{sub}}"}}
        }})

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mtype = msg.get("type")
    if mtype == "control_request":
        handle_control(msg)
        continue
    if mtype != "user":
        continue
    u_uuid = msg.get("uuid", "u-default")
    content = msg.get("message", {{}}).get("content", [])
    prompt = ""
    if isinstance(content, list):
        for blk in content:
            if isinstance(blk, dict) and blk.get("type") == "text":
                prompt += blk.get("text", "")
    elif isinstance(content, str):
        prompt = content

    init_frame = {{"type": "system", "subtype": "init", "session_id": SESSION_ID}}
    if INCLUDE_AC:
        init_frame["autoCompactThreshold"] = 160000
    emit(init_frame)
    emit({{
        "type": "user",
        "uuid": u_uuid,
        "message": {{"role": "user", "content": [{{"type": "text", "text": prompt}}]}}
    }})

    if prompt == "hold_turn":
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "turn-in-progress"}}}}}})
        for inner_raw in sys.stdin:
            inner_raw = inner_raw.strip()
            if not inner_raw:
                continue
            imsg = json.loads(inner_raw)
            if imsg.get("type") == "control_request":
                handle_control(imsg)
            elif imsg.get("type") == "user":
                u2 = imsg.get("uuid", "")
                emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "turn-finished"}}}}}})
                emit({{
                    "type": "result",
                    "subtype": "success",
                    "is_error": False,
                    "result": "turn-finished",
                    "user_message_uuids": [u_uuid, u2]
                }})
                break
    elif prompt == "exit_after_turn":
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "bye"}}}}}})
        emit({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": "bye",
            "user_message_uuids": [u_uuid]
        }})
        sys.exit(0)
    else:
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": f"ok:{{prompt}}"}}}}}})
        emit({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": f"ok:{{prompt}}",
            "modelUsage": {{
                "claude-sonnet-4-5": {{
                    "inputTokens": 1000,
                    "outputTokens": 500,
                    "cacheReadInputTokens": 200,
                    "cacheCreationInputTokens": 100,
                    "contextWindow": 200000
                }}
            }},
            "user_message_uuids": [u_uuid]
        }})
"##,
            args_log = args_log.display().to_string(),
            ctrl_log = ctrl_log.display().to_string(),
            ac_flag = ac_flag,
        );

        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, args_log, ctrl_log)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rewind_files_control_request_and_history_only_fork_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let (bin, args_log, ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

        let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
        let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session 失败: {e}"),
        };
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        // 先执行一轮拿到真实 CheckpointRecorded(uuid) 与 SessionBound(sid)
        let tid = match session
            .start_turn(mk_turn("edit-files"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };
        let mut bound_sid = None;
        let mut captured_cp: Option<CheckpointRef> = None;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::SessionBound(sid) => bound_sid = Some(sid),
                AgentEvent::CheckpointRecorded(cp) => captured_cp = Some(cp),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }
        let sid = bound_sid.expect("应绑定真实 session_id");
        let cp = captured_cp.expect("应捕获 user 帧 uuid 作为文件检查点");
        assert!(cp.includes_files);
        let cp_uuid = cp.user_message_id.clone().expect("应包含 user_message_id");

        // 1. 严格拒绝两阶段暂存动作（Stage / Unrevert / Commit）
        for forbidden in [
            RewindAction::Stage,
            RewindAction::Unrevert,
            RewindAction::Commit,
        ] {
            let res = session
                .rewind(
                    RewindRequest {
                        action: forbidden,
                        checkpoint: Some(cp.clone()),
                        revert_files: false,
                    },
                    InvokeOpts::default(),
                )
                .await
                .unwrap();
            assert!(
                matches!(res, WitResult::Err(ref msg) if !msg.trim().is_empty()),
                "必须拒绝不支持的暂存回退动作 {forbidden:?}，实际: {res:?}"
            );
        }

        // 2. 热态 revert_files=true：发送 control_request { subtype: "rewind_files", user_message_id }
        let hot_res = match session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp.clone()),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("热态 rewind_files 失败: {e}"),
        };
        assert!(hot_res.files_reverted, "热态回退必须返回 files_reverted=true");
        assert!(!hot_res.staged);
        assert_eq!(hot_res.reverted_files, vec!["src/main.rs", "src/lib.rs"]);
        assert_eq!(
            hot_res.new_session_id.as_deref(),
            Some(format!("forked-{sid}-{cp_uuid}").as_str())
        );

        // 验证当 CLI 明确返回 canRewind=false 时返回 Err 而非伪造成功
        let missing_res = session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(CheckpointRef {
                        checkpoint_id: "missing-cp".into(),
                        turn_id: tid.clone(),
                        user_message_id: Some("missing-cp".into()),
                        fingerprint: None,
                        occurrence: None,
                        includes_files: true,
                    }),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(missing_res, WitResult::Err(ref msg) if msg.contains("No file checkpoint")),
            "canRewind=false 必须返回明确 Err: {missing_res:?}"
        );

        // 3. revert_files=false：仅走 --fork-session --resume <id> --resume-session-at <uuid>
        let hist_res = match session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp.clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("仅历史回退失败: {e}"),
        };
        assert!(!hist_res.files_reverted, "revert_files=false 必须返回 files_reverted=false");
        assert_eq!(
            hist_res.new_session_id.as_deref(),
            Some(format!("forked-{sid}-{cp_uuid}").as_str())
        );
        assert!(hist_res.reverted_files.is_empty());

        // 校验控制日志包含 rewind_files 且携带精确 user_message_id
        let ctrl_text = std::fs::read_to_string(&ctrl_log).unwrap();
        let ctrl_msgs: Vec<Value> = ctrl_text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        assert!(
            ctrl_msgs.iter().any(|m| {
                m.pointer("/request/subtype").and_then(Value::as_str) == Some("rewind_files")
                    && m.pointer("/request/user_message_id").and_then(Value::as_str)
                        == Some(cp_uuid.as_str())
            }),
            "应发送 rewind_files 控制请求: {ctrl_msgs:?}"
        );

        // 4. 冷态回退：待子进程自然退出后，revert_files=true 必须走隔离 `claude --rewind-files <uuid> --resume <id>`
        let exit_tid = match session
            .start_turn(mk_turn("exit_after_turn"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn(exit_after_turn) 失败: {e}"),
        };
        let mut exit_cp: Option<CheckpointRef> = None;
        let mut saw_ended = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CheckpointRecorded(c) if c.turn_id == exit_tid => exit_cp = Some(c),
                AgentEvent::SessionEnded(_) => {
                    saw_ended = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_ended, "mock 子进程应在轮次后退出以进入冷态");
        let cold_cp = exit_cp.expect("应捕获冷态测试轮次检查点");
        let cold_uuid = cold_cp.user_message_id.clone().unwrap();

        let cold_res = match session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cold_cp),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("冷态 --rewind-files 回退失败: {e}"),
        };
        assert!(cold_res.files_reverted);
        assert_eq!(cold_res.reverted_files, vec!["src/cold.rs"]);
        assert_eq!(
            cold_res.new_session_id.as_deref(),
            Some(format!("forked-{sid}-{cold_uuid}").as_str())
        );

        let args_text = std::fs::read_to_string(&args_log).unwrap();
        let invocations: Vec<Vec<String>> = args_text
            .lines()
            .filter_map(|l| serde_json::from_str::<Vec<String>>(l).ok())
            .collect();
        assert!(
            invocations.iter().any(|argv| {
                argv.windows(2).any(|w| w[0] == "--rewind-files" && w[1] == cold_uuid)
                    && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
            }),
            "冷态回退必须调用 --rewind-files <uuid> --resume <id>: {invocations:?}"
        );
        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fork_spawns_isolated_claude_fork_session_and_extracts_new_id() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let (bin, args_log, _ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

        let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
        let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session 失败: {e}"),
        };
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(mk_turn("base"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };
        let mut bound_sid = None;
        let mut cp = None;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::SessionBound(sid) => bound_sid = Some(sid),
                AgentEvent::CheckpointRecorded(c) => cp = Some(c),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }
        let sid = bound_sid.expect("应绑定 session_id");
        let cp = cp.expect("应捕获 checkpoint");
        let cp_uuid = cp.user_message_id.clone().unwrap();

        // 1. 不带 checkpoint 从最新状态分叉
        let latest_fork = match session
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: false,
                    model_override: Some("claude-opus-4-6".into()),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("最新状态 fork 失败: {e}"),
        };
        assert_eq!(latest_fork.session_id, format!("forked-{sid}-latest"));
        assert!(!latest_fork.ephemeral);

        // 2. 带 checkpoint 附加 --resume-session-at <uuid>
        let at_fork = match session
            .fork(
                ForkRequest {
                    at_checkpoint: Some(cp),
                    ephemeral: true,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("按点 fork 失败: {e}"),
        };
        assert_eq!(at_fork.session_id, format!("forked-{sid}-{cp_uuid}"));
        assert!(at_fork.ephemeral);

        let args_text = std::fs::read_to_string(&args_log).unwrap();
        let invocations: Vec<Vec<String>> = args_text
            .lines()
            .filter_map(|l| serde_json::from_str::<Vec<String>>(l).ok())
            .collect();
        assert!(
            invocations.iter().any(|argv| {
                argv.iter().any(|a| a == "--fork-session")
                    && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
                    && argv
                        .windows(2)
                        .any(|w| w[0] == "--model" && w[1] == "claude-opus-4-6")
                    && !argv.iter().any(|a| a == "--resume-session-at")
            }),
            "最新分叉应传 --fork-session --resume <id> --model <m>: {invocations:?}"
        );
        assert!(
            invocations.iter().any(|argv| {
                argv.iter().any(|a| a == "--fork-session")
                    && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
                    && argv
                        .windows(2)
                        .any(|w| w[0] == "--resume-session-at" && w[1] == cp_uuid)
            }),
            "按点分叉应传 --fork-session --resume <id> --resume-session-at <uuid>: {invocations:?}"
        );

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ask_side_question_sends_native_control_request_without_polluting_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let (bin, _args_log, ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

        let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
        let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session 失败: {e}"),
        };
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        // 启动一个保持活跃中的轮次
        let tid = match session
            .start_turn(mk_turn("hold_turn"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn(hold_turn) 失败: {e}"),
        };

        // 等待轮次进入运行态（事件驱动，零 sleep）
        let mut captured_cp = None;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::CheckpointRecorded(c) => captured_cp = Some(c),
                AgentEvent::TextDelta(t) if t.delta == "turn-in-progress" => break,
                _ => {}
            }
        }
        let cp = captured_cp.expect("运行中轮次应已捕获 checkpoint");

        // 活跃轮次运行中调用 rewind 必须被拒绝，防止破坏进行中的轮次
        let busy_rewind = session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(busy_rewind, WitResult::Err(ref msg) if !msg.trim().is_empty()),
            "活跃轮次运行中必须拦截 rewind，实际: {busy_rewind:?}"
        );

        // 活跃轮次运行中并发发起原生 side_question 必须成功且不污染主会话流
        let btw = match session
            .ask_side_question(
                SideQuestionRequest {
                    question: "这个函数的复杂度是多少".into(),
                    history: vec![
                        SideQuestionTurn {
                            role: "user".into(),
                            content: "上一轮支线问题".into(),
                        },
                        SideQuestionTurn {
                            role: "assistant".into(),
                            content: "上一轮支线回答".into(),
                        },
                    ],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(r) => r,
            WitResult::Err(e) => panic!("运行中 ask_side_question 失败: {e}"),
        };
        assert_eq!(btw.answer, "btw-answer:这个函数的复杂度是多少:hist=2");
        assert_eq!(btw.model_id.as_deref(), Some("claude-haiku-4-5"));

        // 释放活跃轮次，并验证主事件流未收到任何来自 side_question 的 TextDelta 污染
        let steer_res = session
            .steer_turn(tid.clone(), "release".into(), Vec::new(), InvokeOpts::default())
            .await
            .unwrap();
        assert!(matches!(steer_res, WitResult::Ok(())));

        let mut turn_deltas = Vec::new();
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::TextDelta(t) => turn_deltas.push(t.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(fail) if fail.turn_id == tid => {
                    panic!("活跃轮次被 side_question 破坏: {:?}", fail.error);
                }
                _ => {}
            }
        }
        assert!(turn_deltas.iter().any(|d| d == "turn-finished"));
        assert!(
            !turn_deltas.iter().any(|d| d.contains("btw-answer")),
            "side_question 严禁向主会话事件流输出 TextDelta: {turn_deltas:?}"
        );

        // 核实控制通道发送了正确的 side_question 与 initialize(enableFileCheckpointing: true)
        let ctrl_text = std::fs::read_to_string(&ctrl_log).unwrap();
        let ctrl_msgs: Vec<Value> = ctrl_text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        assert!(
            ctrl_msgs.iter().any(|m| {
                m.pointer("/request/subtype").and_then(Value::as_str) == Some("initialize")
                    && m.pointer("/request/enableFileCheckpointing") == Some(&Value::Bool(true))
            }),
            "initialize 必须携带 enableFileCheckpointing: true: {ctrl_msgs:?}"
        );
        assert!(
            ctrl_msgs.iter().any(|m| {
                m.pointer("/request/subtype").and_then(Value::as_str) == Some("side_question")
                    && m.pointer("/request/question").and_then(Value::as_str)
                        == Some("这个函数的复杂度是多少")
                    && m.pointer("/request/history")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| arr.len() == 2)
            }),
            "应发送原生 side_question 控制请求: {ctrl_msgs:?}"
        );

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn get_context_usage_and_honest_capabilities_never_fabricate_auto_compact() {
        // 1. 能力声明诚实性校验
        let caps = claude_capabilities(true);
        assert_eq!(caps.rewind, RewindSupport::HistoryAndFiles);
        assert!(!caps.supports_staged_rewind);
        assert!(caps.supports_fork);
        assert_eq!(caps.side_question, SideQuestionMode::Native);
        assert!(!caps.supports_turn_diff);
        assert!(!caps.supports_native_followup_queue);
        assert!(!caps.supports_queue_mode);
        assert!(!caps.supports_auto_compaction_toggle);

        // 2. CLI 未上报 autoCompactThreshold 时，auto_compact_window 必须为 None（严禁编造 80%）
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let (bin_no_ac, _, _) = write_native_ops_fake_claude(tmp.path(), false);
        let spec_no_ac = mk_open_spec(&tmp.path().join("stage-no-ac"), tmp.path(), &bin_no_ac, &cfg_dir);
        let session_no_ac = match ClaudeRuntimeImpl.open_session(spec_no_ac).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session 失败: {e}"),
        };
        let mut rx_no_ac = session_no_ac.events(InvokeOpts::default()).await.unwrap();
        let tid = match session_no_ac
            .start_turn(mk_turn("check-usage"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };
        let mut usage_snaps = Vec::new();
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx_no_ac.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::ContextUsage(snap) => usage_snaps.push(snap),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }
        assert!(!usage_snaps.is_empty(), "应发射 ContextUsage 事件");
        assert!(
            usage_snaps.iter().all(|s| s.auto_compact_window.is_none()),
            "CLI 未上报 auto_compact_window 时绝不可编造默认值: {usage_snaps:?}"
        );

        // 不支持的方法必须返回非空 Err
        assert!(matches!(
            session_no_ac
                .enqueue_followup("q".into(), Vec::new(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Err(_)
        ));
        assert!(matches!(
            session_no_ac
                .configure_queue(Some(QueueDeliveryMode::All), None, false, InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Err(_)
        ));
        assert!(matches!(
            session_no_ac
                .set_auto_compaction(false, InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Err(_)
        ));
        assert!(matches!(
            session_no_ac
                .get_session_diff(InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Err(_)
        ));
        let _ = session_no_ac.close(InvokeOpts::default()).await.unwrap();

        // 3. CLI 上报 autoCompactThreshold 与 get_context_usage 明细时，真实透传 auto_compact_window 与 breakdown_json
        let dir_ac = tmp.path().join("with-ac");
        std::fs::create_dir_all(&dir_ac).unwrap();
        let (bin_ac, _, _) = write_native_ops_fake_claude(&dir_ac, true);
        let spec_ac = mk_open_spec(&tmp.path().join("stage-ac"), tmp.path(), &bin_ac, &cfg_dir);
        let session_ac = match crate::session_v3::ClaudeWarmSession::open(
            spec_ac,
            bin_ac.display().to_string(),
        )
        .await
        {
            Ok(s) => s,
            Err(e) => panic!("ClaudeWarmSession::open 失败: {e}"),
        };
        let queried = super::query_context_usage(&session_ac.core)
            .await
            .expect("query_context_usage 应成功")
            .expect("应返回 ContextUsageSnapshot");
        assert_eq!(queried.used_tokens, 42_000);
        assert_eq!(queried.context_window, 200_000);
        assert_eq!(queried.auto_compact_window, Some(165_000));
        assert!(
            queried
                .breakdown_json
                .as_deref()
                .is_some_and(|s| s.contains("System prompt") && s.contains("37000")),
            "应保留 get_context_usage 返回的分项明细: {:?}",
            queried.breakdown_json
        );
        let _ = session_ac.core.shutdown_all(Some("test-done".into()), true).await;
    }
}
