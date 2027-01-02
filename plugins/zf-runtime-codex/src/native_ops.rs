//! OpenAI Codex v3（`zeroflow:runtime@3.2.0`）原生会话操作模块：
//! 封装 `thread/revert`（仅历史回滚）、`thread/fork`（含 `beforeTurnId`/`ephemeral`/`model`）、
//! `turn/diff/updated` 统一 Diff 缓存查询与 `thread/compacted` 状态事件解析。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, CompactionPhase, CompactionStatusEvent, ForkRequest, ForkResult,
    RewindAction, RewindRequest, RewindResult, TurnDiffEvent,
};
use zf_runtime_kit::diff_parser::parse_unified_diff;

use crate::session_v3::{CodexWarmCore, TurnOutcome};

/// Codex `thread/fork` 单次 RPC 超时上限（留余量满足 WIT `@timeout(30s)`）。
const CODEX_FORK_RPC_TIMEOUT: Duration = Duration::from_secs(25);
/// Codex `rewind` 全链路共享超时预算（涵盖 `thread/revert` RPC 与 `thread/reverted` 通知，严禁突破 WIT 30s）。
const CODEX_REWIND_TOTAL_BUDGET: Duration = Duration::from_secs(25);

/// 计算共享截止时间的剩余预算；耗尽时立即报错，避免串行阶段叠加突破 WIT 超时上限。
fn remaining_budget(
    deadline: tokio::time::Instant,
    stage: &str,
) -> std::result::Result<Duration, String> {
    deadline
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| format!("执行 Codex {stage} 超出回退超时预算"))
}

/// 回退操作互斥守卫：在 `active_turn` 锁下原子确认会话存活且无活跃/收尾中轮次、无并发回退；
/// 退出作用域时（含 panic/cancel）自动复位 `rewinding` 并按实际状态收敛 `busy`。
struct CodexRewindOpGuard {
    core: Arc<CodexWarmCore>,
}

impl CodexRewindOpGuard {
    fn acquire(core: &Arc<CodexWarmCore>) -> std::result::Result<Self, String> {
        let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
            return Err("Codex 热会话已关闭，无法执行回退".into());
        }
        if active.is_some() || core.finishing_turn.load(Ordering::SeqCst) {
            return Err("Codex 当前存在进行中的轮次或压缩，请先中断或等待结束后再执行回退".into());
        }
        if core.rewinding.swap(true, Ordering::SeqCst) {
            return Err("Codex 当前已有进行中的回退操作，请等待完成".into());
        }
        core.busy.store(true, Ordering::SeqCst);
        drop(active);
        Ok(Self {
            core: Arc::clone(core),
        })
    }
}

impl Drop for CodexRewindOpGuard {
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

/// 挂起 `thread/reverted` 等待者清理守卫：确保超时、RPC 失败或任务取消时及时清除过期待等者。
struct PendingRevertGuard {
    core: Arc<CodexWarmCore>,
    armed: bool,
}

impl PendingRevertGuard {
    fn new(core: &Arc<CodexWarmCore>) -> Self {
        Self {
            core: Arc::clone(core),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingRevertGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self
                .core
                .pending_revert
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
    }
}

/// 从 `CheckpointRef` 提取 Codex 所需的原生 `turnId`（`checkpoint_id` 必须非空）。
fn extract_codex_turn_id_from_checkpoint(cp: &CheckpointRef) -> std::result::Result<String, String> {
    let tid = cp.checkpoint_id.trim();
    if tid.is_empty() {
        return Err("Codex checkpoint 锚点缺少有效的 turnId".into());
    }
    Ok(tid.to_string())
}

/// 监听主线程 `turn/started` 通知后记录原生 `CheckpointRecorded`（跳过压缩轮次并按原生 `turnId` 去重）。
pub(crate) fn handle_turn_started_checkpoint(
    core: &Arc<CodexWarmCore>,
    codex_turn_id: &str,
    primary_turn_id: &str,
) {
    let trimmed = codex_turn_id.trim();
    if trimmed.is_empty() {
        return;
    }
    let is_compact = core
        .active_turn
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|cur| cur.is_compact_turn);
    if is_compact {
        return;
    }
    if !core.record_checkpoint_once(trimmed) {
        return;
    }
    let turn_id = if !primary_turn_id.trim().is_empty() {
        primary_turn_id.to_string()
    } else {
        trimmed.to_string()
    };
    core.hub.emit(AgentEvent::CheckpointRecorded(CheckpointRef {
        checkpoint_id: trimmed.to_string(),
        turn_id,
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    }));
}

/// 监听主线程 `turn/diff/updated` 通知，解析统一 Diff 并发射/缓存 `TurnDiffEvent`。
pub(crate) fn handle_turn_diff_updated(
    core: &Arc<CodexWarmCore>,
    params: &Value,
    primary_turn_id: &str,
) {
    let raw_diff = params
        .get("diff")
        .or_else(|| params.get("unifiedDiff"))
        .or_else(|| params.get("unified_diff"))
        .or_else(|| params.get("patch"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let turn_id = params
        .get("turnId")
        .or_else(|| params.get("turn_id"))
        .or_else(|| params.pointer("/turn/id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| primary_turn_id.to_string());

    let files = parse_unified_diff(raw_diff);
    let unified_diff = (!raw_diff.trim().is_empty()).then(|| raw_diff.to_string());
    let event = TurnDiffEvent {
        turn_id,
        unified_diff,
        files,
        is_cumulative: false,
    };

    core.set_latest_turn_diff(Some(event.clone()));
    core.hub.emit(AgentEvent::TurnDiff(event));
}

/// 解析 `thread/compacted` 通知，发射 `CompactionStatus` 并在手动压缩轮次下原子收口。
pub(crate) async fn handle_thread_compacted(
    core: &Arc<CodexWarmCore>,
    params: &Value,
    frame_codex_turn_id: Option<&str>,
) {
    let error_msg = params
        .pointer("/error/message")
        .or_else(|| params.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            let status = params
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            (status.eq_ignore_ascii_case("failed") || status.eq_ignore_ascii_case("error"))
                .then(|| "Codex 上下文压缩失败".to_string())
        });

    let summary = params
        .get("summary")
        .or_else(|| params.pointer("/compaction/summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let pre_tokens = params
        .get("preTokens")
        .or_else(|| params.get("pre_tokens"))
        .or_else(|| params.pointer("/tokenUsage/before"))
        .or_else(|| params.pointer("/compaction/preTokens"))
        .and_then(Value::as_u64);

    let post_tokens = params
        .get("postTokens")
        .or_else(|| params.get("post_tokens"))
        .or_else(|| params.pointer("/tokenUsage/after"))
        .or_else(|| params.pointer("/compaction/postTokens"))
        .and_then(Value::as_u64);

    let status_ev = if let Some(ref err) = error_msg {
        CompactionStatusEvent {
            phase: CompactionPhase::Failed,
            summary: None,
            error: Some(err.clone()),
            pre_tokens,
            post_tokens,
        }
    } else {
        CompactionStatusEvent {
            phase: CompactionPhase::Completed,
            summary: summary.clone(),
            error: None,
            pre_tokens,
            post_tokens,
        }
    };

    // 检查是否属于当前活跃的手动压缩轮次；若同一轮次已发过终态（含 turn/completed 抢先收口）则严格去重
    let (compact_local_tid, active_codex_tid, first_for_active) = {
        let mut guard = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(cur) if cur.is_compact_turn => {
                let first = !cur.saw_compaction_terminal;
                cur.saw_compaction_terminal = true;
                (Some(cur.turn_id.clone()), cur.codex_turn_id.clone(), first)
            }
            _ => (None, None, true),
        }
    };

    let dedup_tid = frame_codex_turn_id.or(active_codex_tid.as_deref());
    let first_by_tid = match dedup_tid {
        Some(ctid) => core.mark_compaction_turn_emitted(ctid),
        None => true,
    };

    if first_for_active && first_by_tid {
        core.hub.emit(AgentEvent::CompactionStatus(status_ev));
    }

    if let Some(local_tid) = compact_local_tid {
        if let Some(ctid) = frame_codex_turn_id {
            core.lease.unregister_turn(ctid);
            core.retire_codex_turn_id(ctid);
        }
        let outcome = match error_msg {
            Some(err) => TurnOutcome::Failed {
                error: err,
                interrupted: false,
            },
            None => TurnOutcome::Completed {
                summary,
                interrupted: false,
            },
        };
        core.finish_active_turn(Some(&local_tid), outcome).await;
    }
}

/// 监听主线程 `thread/reverted` 通知，唤醒正在等待回退确认的调用方。
pub(crate) fn handle_thread_reverted(core: &Arc<CodexWarmCore>, params: &Value) {
    let waiter = {
        let mut guard = core
            .pending_revert
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    if let Some(tx) = waiter {
        let _ = tx.send(Ok(params.clone()));
    }
}

/// 查询当前会话最近一次原生 `TurnDiffEvent` 缓存快照。
pub(crate) fn get_session_diff(
    core: &Arc<CodexWarmCore>,
) -> std::result::Result<Option<TurnDiffEvent>, String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Codex 热会话已关闭，无法查询会话 Diff".into());
    }
    Ok(core.latest_turn_diff())
}

/// 执行 Codex 原生会话分叉（`thread/fork`，支持 `beforeTurnId`、`ephemeral`、`model` 与 `cwd`）。
pub(crate) async fn fork_session(
    core: &Arc<CodexWarmCore>,
    req: ForkRequest,
) -> std::result::Result<ForkResult, String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Codex 热会话已关闭，无法执行分叉".into());
    }
    let is_compacting = core
        .active_turn
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|cur| cur.is_compact_turn);
    if core.rewinding.load(Ordering::SeqCst) || is_compacting {
        return Err("Codex 当前正在执行回退或压缩操作，请等待完成后再分叉".into());
    }

    let before_turn_id = match req.at_checkpoint.as_ref() {
        Some(cp) => Some(extract_codex_turn_id_from_checkpoint(cp)?),
        None => None,
    };

    let mut params = json!({
        "threadId": core.primary_thread_id,
        "ephemeral": req.ephemeral,
    });
    if let Some(btid) = before_turn_id {
        params["beforeTurnId"] = json!(btid);
    }
    if let Some(model) = req
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        params["model"] = json!(model);
    }
    if !core.cwd.trim().is_empty() {
        params["cwd"] = json!(core.cwd.trim());
    }

    let resp = core
        .lease
        .server()
        .send_rpc_request("thread/fork", params, CODEX_FORK_RPC_TIMEOUT)
        .await
        .map_err(|err| format!("Codex `thread/fork` 失败: {}", err.message))?;

    let new_thread_id = resp
        .pointer("/thread/id")
        .or_else(|| resp.get("threadId"))
        .or_else(|| resp.get("thread_id"))
        .or_else(|| resp.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| "Codex `thread/fork` 响应未包含有效 thread.id".to_string())?;

    if new_thread_id == core.primary_thread_id {
        return Err(format!(
            "Codex `thread/fork` 未生成独立新线程 ID（仍返回原线程 `{new_thread_id}`）"
        ));
    }

    Ok(ForkResult {
        session_id: new_thread_id,
        ephemeral: req.ephemeral,
    })
}

/// 执行 Codex 原生仅历史回退（`thread/revert` + 等待 `thread/reverted`）：
/// - 严格拒绝 `Stage` / `Unrevert` / `Commit` 与 `revert_files == true`；
/// - 在互斥守卫下校验无活跃/收尾中轮次且无并发回退；
/// - 成功后清空过期 `latest_turn_diff` 缓存，防止前端看到回退前的陈旧 Diff。
pub(crate) async fn rewind_session(
    core: &Arc<CodexWarmCore>,
    req: RewindRequest,
) -> std::result::Result<RewindResult, String> {
    if req.action != RewindAction::Apply {
        return Err(format!(
            "Codex 不支持两阶段暂存回退操作（{:?}），仅支持 Apply",
            req.action
        ));
    }
    if req.revert_files {
        return Err("Codex 原生 thread/revert 仅支持回退会话历史，不支持回滚磁盘文件".into());
    }
    let Some(cp) = req.checkpoint.as_ref() else {
        return Err("执行 Codex 原生回退必须提供有效的 checkpoint 锚点".into());
    };
    let before_turn_id = extract_codex_turn_id_from_checkpoint(cp)?;

    let _op_guard = CodexRewindOpGuard::acquire(core)?;
    let deadline = tokio::time::Instant::now() + CODEX_REWIND_TOTAL_BUDGET;

    // 必须在发送 thread/revert RPC 之前注册 thread/reverted 等待者，
    // 并在 pending_revert 锁内二次校验 alive/closing，与 shutdown_session 形成全序同步彻底消除 lost-wakeup
    let rx = register_pending_revert(core)?;
    let mut waiter_guard = PendingRevertGuard::new(core);

    let rpc_budget = remaining_budget(deadline, "thread/revert")?;
    let rpc_resp = core
        .lease
        .server()
        .send_rpc_request(
            "thread/revert",
            json!({
                "threadId": core.primary_thread_id,
                "beforeTurnId": before_turn_id,
            }),
            rpc_budget,
        )
        .await
        .map_err(|err| format!("Codex `thread/revert` 失败: {}", err.message))?;

    if rpc_resp.get("reverted").and_then(Value::as_bool) == Some(false)
        || rpc_resp.get("ok").and_then(Value::as_bool) == Some(false)
        || rpc_resp.get("error").is_some_and(|v| !v.is_null())
    {
        let detail = rpc_resp
            .pointer("/error/message")
            .or_else(|| rpc_resp.get("error"))
            .or_else(|| rpc_resp.get("message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Codex `thread/revert` 拒绝执行回退");
        return Err(detail.to_string());
    }

    let wait_budget = remaining_budget(deadline, "等待 thread/reverted 通知")?;
    let reverted_params = match tokio::time::timeout(wait_budget, rx).await {
        Ok(Ok(Ok(params))) => {
            waiter_guard.disarm();
            params
        }
        Ok(Ok(Err(err))) => {
            waiter_guard.disarm();
            return Err(err);
        }
        Ok(Err(_)) => {
            waiter_guard.disarm();
            return Err("Codex `thread/reverted` 等待通道已关闭".into());
        }
        Err(_) => {
            return Err("等待 Codex `thread/reverted` 通知超时".into());
        }
    };

    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Codex 热会话已关闭，回退未完成".into());
    }

    if let Some(err) = reverted_params
        .pointer("/error/message")
        .or_else(|| reverted_params.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Err(format!("Codex `thread/reverted` 返回错误: {err}"));
    }

    // 回退成功后必须清空过期 TurnDiff 缓存与已记录检查点集合，防止陈旧状态泄露
    core.set_latest_turn_diff(None);
    core.clear_recorded_checkpoints();

    let summary = reverted_params
        .get("summary")
        .or_else(|| rpc_resp.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            Some(format!(
                "已通过 Codex thread/revert 回退对话历史至轮次 {before_turn_id} 之前（未改动工作区文件）"
            ))
        });

    Ok(RewindResult {
        new_session_id: None,
        files_reverted: false,
        staged: false,
        reverted_files: Vec::new(),
        summary,
    })
}

/// 在 `pending_revert` 互斥锁内先复核 `alive`/`closing` 再写入等待者，
/// 与 `shutdown_session`（先置 `closing=true` 再锁 `pending_revert` 排空）形成全序同步，杜绝 lost-wakeup。
pub(crate) fn register_pending_revert(
    core: &CodexWarmCore,
) -> std::result::Result<oneshot::Receiver<std::result::Result<Value, String>>, String> {
    let (tx, rx) = oneshot::channel::<std::result::Result<Value, String>>();
    let mut pending = core
        .pending_revert
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Codex 热会话已关闭，无法执行回退".into());
    }
    *pending = Some(tx);
    Ok(rx)
}

#[cfg(test)]
#[path = "native_ops_tests.rs"]
mod tests;
