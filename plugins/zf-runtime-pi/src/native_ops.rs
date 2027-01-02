//! Pi Coding Agent v3（`zeroflow:runtime@3.2.0`）原生会话操作模块：
//! 封装 `get_session_stats` 精准上下文刷新（含世代防过期覆写）、`set_auto_compaction`、
//! `auto_compaction_start/end` 状态解析、`navigate_tree`（仅历史回滚）、`fork`、
//! `follow_up` 与 `configure_queue`（`set_steering_mode` / `set_follow_up_mode` / `clear_queue`）。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, CheckpointRef, CompactionPhase, CompactionStatusEvent,
    ContextUsageSnapshot, ForkRequest, ForkResult, QueueDeliveryMode, RewindAction, RewindRequest,
    RewindResult,
};

use crate::prepare_pi_message_and_images;
use crate::session_v3::PiWarmCore;

/// Pi `set_auto_compaction` / `follow_up` 单次 RPC 超时（留余量满足 WIT `@timeout(15s)`）。
const PI_SHORT_OP_TIMEOUT: Duration = Duration::from_secs(12);
/// Pi `configure_queue` 多命令串行共享总预算（留余量满足 WIT `@timeout(15s)`）。
const PI_QUEUE_CONFIG_TOTAL_BUDGET: Duration = Duration::from_secs(12);
/// Pi `fork` / `rewind`（`navigate_tree`）单次 RPC 超时（留余量满足 WIT `@timeout(30s)`）。
const PI_TREE_OP_TIMEOUT: Duration = Duration::from_secs(25);
/// 后台异步 `get_session_stats` / `get_entries` 刷新超时。
const PI_BG_STATS_TIMEOUT: Duration = Duration::from_secs(3);

/// 计算共享截止时间的剩余预算，防止串行多个 RPC 叠加突破 WIT 超时上限。
fn remaining_budget(
    deadline: tokio::time::Instant,
    stage: &str,
) -> std::result::Result<Duration, String> {
    deadline
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| format!("执行 Pi {stage} 超出操作超时预算"))
}

/// Pi 独占会话操作类别（与 `start_turn` 共享同一互斥状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PiExclusiveOpKind {
    Compact,
    Rewind,
}

/// Pi 独占操作互斥守卫（`compact` / `rewind`）：
/// 在 `active_turn` 锁下原子校验会话存活、无活跃/收尾中轮次且无并发压缩/回退；
/// 退出作用域时（含 panic/cancel）自动复位独占位并按真实状态收敛 `busy`。
pub(crate) struct PiExclusiveOpGuard {
    core: Arc<PiWarmCore>,
    kind: PiExclusiveOpKind,
}

impl PiExclusiveOpGuard {
    pub(crate) fn acquire(
        core: &Arc<PiWarmCore>,
        kind: PiExclusiveOpKind,
    ) -> std::result::Result<Self, String> {
        let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
            return Err("Pi 热会话已关闭".into());
        }
        if active.is_some() || core.finishing_turn.load(Ordering::SeqCst) {
            return Err("Pi 当前有进行中的轮次，请先中断或等待轮次结束".into());
        }
        if core.compacting.load(Ordering::SeqCst) {
            return Err("Pi 当前正在执行上下文压缩，请等待完成".into());
        }
        if core.rewinding.load(Ordering::SeqCst) {
            return Err("Pi 当前正在执行会话回退，请等待完成".into());
        }
        match kind {
            PiExclusiveOpKind::Compact => core.compacting.store(true, Ordering::SeqCst),
            PiExclusiveOpKind::Rewind => core.rewinding.store(true, Ordering::SeqCst),
        }
        core.busy.store(true, Ordering::SeqCst);
        core.bump_context_epoch();
        drop(active);
        Ok(Self {
            core: Arc::clone(core),
            kind,
        })
    }
}

impl Drop for PiExclusiveOpGuard {
    fn drop(&mut self) {
        let active = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match self.kind {
            PiExclusiveOpKind::Compact => self.core.compacting.store(false, Ordering::SeqCst),
            PiExclusiveOpKind::Rewind => self.core.rewinding.store(false, Ordering::SeqCst),
        }
        if active.is_none()
            && !self.core.finishing_turn.load(Ordering::SeqCst)
            && !self.core.compacting.load(Ordering::SeqCst)
            && !self.core.rewinding.load(Ordering::SeqCst)
        {
            self.core.busy.store(false, Ordering::SeqCst);
        }
    }
}

fn queue_mode_to_pi_str(mode: QueueDeliveryMode) -> &'static str {
    match mode {
        QueueDeliveryMode::OneAtATime => "one-at-a-time",
        QueueDeliveryMode::All => "all",
    }
}

fn is_unknown_rpc_command_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("unknown")
        || lower.contains("unsupported")
        || lower.contains("not found")
        || lower.contains("invalid command")
}

/// 从任意 Pi RPC 状态/统计载荷中缓存真实上报的 `contextWindow`（严禁编造默认值）。
pub(crate) fn record_known_context_window(core: &Arc<PiWarmCore>, data: &Value) {
    let candidate = data
        .get("contextWindow")
        .or_else(|| data.get("context_window"))
        .or_else(|| data.get("maxTokens"))
        .or_else(|| data.get("max_tokens"))
        .or_else(|| data.pointer("/model/contextWindow"))
        .or_else(|| data.pointer("/model/context_window"))
        .or_else(|| data.pointer("/context/contextWindow"))
        .or_else(|| data.pointer("/context/maxTokens"))
        .or_else(|| data.pointer("/context/size"))
        .or_else(|| data.pointer("/tokens/contextWindow"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0);
    if let Some(win) = candidate {
        core.known_context_window.store(win, Ordering::SeqCst);
    }
}

/// 解析 `get_session_stats` 响应为精确 `ContextUsageSnapshot`（缺真实窗口上限时返回 `None`）。
pub(crate) fn parse_session_stats_usage(
    data: &Value,
    known_context_window: u64,
) -> Option<ContextUsageSnapshot> {
    let context_window = data
        .get("contextWindow")
        .or_else(|| data.get("context_window"))
        .or_else(|| data.get("maxTokens"))
        .or_else(|| data.get("max_tokens"))
        .or_else(|| data.pointer("/context/contextWindow"))
        .or_else(|| data.pointer("/context/maxTokens"))
        .or_else(|| data.pointer("/context/size"))
        .or_else(|| data.pointer("/tokens/contextWindow"))
        .or_else(|| data.pointer("/model/contextWindow"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0)
        .or_else(|| (known_context_window > 0).then_some(known_context_window))?;

    let cache_read_opt = data
        .pointer("/tokens/cacheRead")
        .or_else(|| data.pointer("/tokens/cache_read"))
        .or_else(|| data.get("cacheReadTokens"))
        .or_else(|| data.get("cache_read_tokens"))
        .or_else(|| data.get("cacheRead"))
        .or_else(|| data.pointer("/context/cacheReadTokens"))
        .and_then(Value::as_u64);

    let cache_write_opt = data
        .pointer("/tokens/cacheWrite")
        .or_else(|| data.pointer("/tokens/cache_write"))
        .or_else(|| data.get("cacheWriteTokens"))
        .or_else(|| data.get("cache_write_tokens"))
        .or_else(|| data.get("cacheWrite"))
        .or_else(|| data.pointer("/context/cacheWriteTokens"))
        .and_then(Value::as_u64);

    let direct_used_opt = data
        .get("contextTokens")
        .or_else(|| data.get("context_tokens"))
        .or_else(|| data.pointer("/context/tokens"))
        .or_else(|| data.pointer("/context/usedTokens"))
        .or_else(|| data.pointer("/context/used"))
        .or_else(|| data.get("usedTokens"))
        .or_else(|| data.get("used_tokens"))
        .or_else(|| data.get("totalTokens"))
        .or_else(|| data.get("total_tokens"))
        .or_else(|| data.pointer("/tokens/total"))
        .and_then(Value::as_u64);

    let used_tokens = match direct_used_opt {
        Some(v) => v,
        None => {
            let input_opt = data
                .pointer("/tokens/input")
                .or_else(|| data.get("inputTokens"))
                .or_else(|| data.get("input_tokens"))
                .and_then(Value::as_u64);
            let output_opt = data
                .pointer("/tokens/output")
                .or_else(|| data.get("outputTokens"))
                .or_else(|| data.get("output_tokens"))
                .and_then(Value::as_u64);
            // 仅当响应至少命中一个显式 token 字段（允许显式为 0）时才产出快照；
            // 空载荷或仅含窗口上限时必须返回 None，避免把界面上下文误归零
            if input_opt.is_none()
                && output_opt.is_none()
                && cache_read_opt.is_none()
                && cache_write_opt.is_none()
            {
                return None;
            }
            input_opt
                .unwrap_or(0)
                .saturating_add(output_opt.unwrap_or(0))
                .saturating_add(cache_read_opt.unwrap_or(0))
                .saturating_add(cache_write_opt.unwrap_or(0))
        }
    };
    let cache_read_tokens = cache_read_opt.unwrap_or(0);
    let cache_write_tokens = cache_write_opt.unwrap_or(0);

    let auto_compact_window = data
        .get("autoCompactWindow")
        .or_else(|| data.get("auto_compact_window"))
        .or_else(|| data.pointer("/context/autoCompactWindow"))
        .or_else(|| data.pointer("/context/auto_compact_window"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0);

    Some(ContextUsageSnapshot {
        used_tokens,
        context_window,
        auto_compact_window,
        cache_read_tokens,
        cache_write_tokens,
        breakdown_json: None,
    })
}

/// 从 Pi 事件或响应载荷中提取真实 `entryId` 并发射去重后的 `CheckpointRecorded`。
/// 返回 `true` 表示已捕获到真实 `entryId`。
pub(crate) fn record_pi_checkpoint(core: &Arc<PiWarmCore>, payload: &Value, turn_id: &str) -> bool {
    let Some(entry_id) = extract_pi_entry_id(payload) else {
        return false;
    };
    emit_pi_checkpoint(core, &entry_id, turn_id);
    true
}

fn extract_pi_entry_id(payload: &Value) -> Option<String> {
    for ptr in [
        "/entryId",
        "/entry_id",
        "/userEntryId",
        "/user_entry_id",
        "/leafId",
        "/lastEntryId",
        "/message/entryId",
        "/message/entry_id",
    ] {
        if let Some(s) = payload
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn extract_latest_entry_id_from_entries(data: &Value) -> Option<String> {
    let list = data
        .get("entries")
        .and_then(Value::as_array)
        .or_else(|| data.as_array())?;
    for item in list.iter().rev() {
        for key in ["entryId", "entry_id", "id"] {
            if let Some(s) = item
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn emit_pi_checkpoint(core: &Arc<PiWarmCore>, entry_id: &str, turn_id: &str) {
    let trimmed = entry_id.trim();
    if trimmed.is_empty() {
        return;
    }
    {
        let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = active.as_mut() {
            if turn_id.is_empty() || cur.turn_id == turn_id {
                cur.checkpoint_recorded = true;
            }
        }
    }
    if !core.record_checkpoint_once(trimmed) {
        return;
    }
    let effective_turn_id = if !turn_id.trim().is_empty() {
        turn_id.to_string()
    } else {
        trimmed.to_string()
    };
    core.hub.emit(AgentEvent::CheckpointRecorded(CheckpointRef {
        checkpoint_id: trimmed.to_string(),
        turn_id: effective_turn_id,
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    }));
}

/// 异步调用 `get_session_stats` 刷新上下文占用（严格绑定 `expected_epoch` 世代计数防过期快照覆写）；
/// 若 `missing_checkpoint_turn_id` 为 `Some`，且 `turn_end` 未携带 `entryId`，则在同世代内顺带通过 `stats` / `get_entries` 补采锚点。
pub(crate) fn spawn_refresh_session_stats(
    core: Arc<PiWarmCore>,
    expected_epoch: u64,
    missing_checkpoint_turn_id: Option<String>,
) {
    tokio::spawn(async move {
        if !core.alive.load(Ordering::SeqCst)
            || core.closing.load(Ordering::SeqCst)
            || core.compacting.load(Ordering::SeqCst)
            || core.rewinding.load(Ordering::SeqCst)
            || core.current_context_epoch() != expected_epoch
        {
            return;
        }
        if core
            .last_stats_refresh_epoch
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |prev| {
                (expected_epoch > prev).then_some(expected_epoch)
            })
            .is_err()
        {
            return;
        }

        let stats_res = core
            .send_rpc_command(json!({ "type": "get_session_stats" }), PI_BG_STATS_TIMEOUT)
            .await;

        let mut recorded_cp = false;
        if let Ok(data) = stats_res {
            record_known_context_window(&core, &data);
            let still_valid = core.alive.load(Ordering::SeqCst)
                && !core.closing.load(Ordering::SeqCst)
                && !core.compacting.load(Ordering::SeqCst)
                && !core.rewinding.load(Ordering::SeqCst)
                && core.current_context_epoch() == expected_epoch;
            if !still_valid {
                return;
            }
            let known_win = core.known_context_window.load(Ordering::SeqCst);
            if let Some(snap) = parse_session_stats_usage(&data, known_win) {
                core.hub.emit(AgentEvent::ContextUsage(snap));
            }
            if let Some(ref tid) = missing_checkpoint_turn_id {
                recorded_cp = record_pi_checkpoint(&core, &data, tid);
            }
        }

        if let Some(tid) = missing_checkpoint_turn_id {
            if !recorded_cp
                && core.supports_get_entries.load(Ordering::SeqCst)
                && core.alive.load(Ordering::SeqCst)
                && !core.closing.load(Ordering::SeqCst)
                && !core.compacting.load(Ordering::SeqCst)
                && !core.rewinding.load(Ordering::SeqCst)
                && core.current_context_epoch() == expected_epoch
            {
                match core
                    .send_rpc_command(json!({ "type": "get_entries" }), PI_BG_STATS_TIMEOUT)
                    .await
                {
                    Ok(entries_data) => {
                        let still_valid = core.alive.load(Ordering::SeqCst)
                            && !core.closing.load(Ordering::SeqCst)
                            && !core.compacting.load(Ordering::SeqCst)
                            && !core.rewinding.load(Ordering::SeqCst)
                            && core.current_context_epoch() == expected_epoch;
                        if still_valid {
                            if let Some(eid) = extract_latest_entry_id_from_entries(&entries_data) {
                                emit_pi_checkpoint(&core, &eid, &tid);
                            }
                        }
                    }
                    Err(err) => {
                        if is_unknown_rpc_command_error(&err) {
                            core.supports_get_entries.store(false, Ordering::SeqCst);
                        }
                    }
                }
            }
        }
    });
}

/// 解析 `compact` RPC 响应或 `auto_compaction_end` 中的摘要与前后 token 数。
pub(crate) fn extract_compaction_metrics(
    data: &Value,
) -> (Option<String>, Option<u64>, Option<u64>) {
    let summary = data
        .pointer("/result/summary")
        .or_else(|| data.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let pre_tokens = data
        .pointer("/result/tokensBefore")
        .or_else(|| data.pointer("/result/preTokens"))
        .or_else(|| data.get("tokensBefore"))
        .or_else(|| data.get("preTokens"))
        .or_else(|| data.get("pre_tokens"))
        .and_then(Value::as_u64);
    let post_tokens = data
        .pointer("/result/tokensAfter")
        .or_else(|| data.pointer("/result/postTokens"))
        .or_else(|| data.get("tokensAfter"))
        .or_else(|| data.get("postTokens"))
        .or_else(|| data.get("post_tokens"))
        .and_then(Value::as_u64);
    (summary, pre_tokens, post_tokens)
}

/// 处理 Pi 原生 `auto_compaction_start` 事件。
pub(crate) fn handle_auto_compaction_start(core: &Arc<PiWarmCore>, v: &Value) {
    let (_, pre_tokens, _) = extract_compaction_metrics(v);
    core.hub
        .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
            phase: CompactionPhase::Started,
            summary: None,
            error: None,
            pre_tokens,
            post_tokens: None,
        }));
}

/// 处理 Pi 原生 `auto_compaction_end` 事件，成功完成后推进世代并异步刷新 `get_session_stats`。
pub(crate) fn handle_auto_compaction_end(core: &Arc<PiWarmCore>, v: &Value) {
    let aborted = v.get("aborted").and_then(Value::as_bool).unwrap_or(false);
    let err_msg = v
        .get("errorMessage")
        .or_else(|| v.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let (summary, pre_tokens, post_tokens) = extract_compaction_metrics(v);

    if aborted || err_msg.is_some() {
        core.hub
            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                phase: CompactionPhase::Failed,
                summary: None,
                error: err_msg.or_else(|| Some("Pi 自动压缩已中止".into())),
                pre_tokens,
                post_tokens,
            }));
    } else {
        core.hub
            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                phase: CompactionPhase::Completed,
                summary,
                error: None,
                pre_tokens,
                post_tokens,
            }));
        let post_epoch = core.bump_context_epoch();
        spawn_refresh_session_stats(Arc::clone(core), post_epoch, None);
    }
}

/// 执行 Pi 手动上下文压缩（严格受 `PiExclusiveOpGuard` 互斥保护），发射 `CompactionStatus` 并在完成后刷新 `get_session_stats`。
pub(crate) async fn compact_session(
    core: &Arc<PiWarmCore>,
    instructions: Option<String>,
) -> std::result::Result<(), String> {
    let guard = PiExclusiveOpGuard::acquire(core, PiExclusiveOpKind::Compact)?;

    core.hub
        .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
            phase: CompactionPhase::Started,
            summary: None,
            error: None,
            pre_tokens: None,
            post_tokens: None,
        }));

    let mut cmd_obj = json!({ "type": "compact" });
    if let Some(inst) = instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd_obj["customInstructions"] = json!(inst);
    }

    match core
        .send_rpc_command(cmd_obj, Duration::from_secs(60))
        .await
    {
        Ok(data) => {
            let (summary, pre_tokens, post_tokens) = extract_compaction_metrics(&data);
            core.hub
                .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                    phase: CompactionPhase::Completed,
                    summary,
                    error: None,
                    pre_tokens,
                    post_tokens,
                }));
            let post_epoch = core.bump_context_epoch();
            drop(guard);
            spawn_refresh_session_stats(Arc::clone(core), post_epoch, None);
            Ok(())
        }
        Err(err) => {
            core.hub
                .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                    phase: CompactionPhase::Failed,
                    summary: None,
                    error: Some(err.clone()),
                    pre_tokens: None,
                    post_tokens: None,
                }));
            Err(err)
        }
    }
}

/// 切换 Pi 原生自动压缩开关（`{ type: "set_auto_compaction", enabled }`）。
pub(crate) async fn set_auto_compaction(
    core: &Arc<PiWarmCore>,
    enabled: bool,
) -> std::result::Result<(), String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Pi 热会话已关闭，无法切换自动压缩开关".into());
    }
    core.send_rpc_command(
        json!({
            "type": "set_auto_compaction",
            "enabled": enabled,
        }),
        PI_SHORT_OP_TIMEOUT,
    )
    .await?;
    Ok(())
}

/// 向 Pi 原生跟进队列入队消息（`{ type: "follow_up", message, images? }`）。
pub(crate) async fn enqueue_followup(
    core: &Arc<PiWarmCore>,
    message: String,
    attachments: Vec<AttachmentItem>,
) -> std::result::Result<(), String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Pi 热会话已关闭，无法加入跟进队列".into());
    }
    if message.trim().is_empty() && attachments.is_empty() {
        return Err("Pi 跟进消息内容不能为空".into());
    }
    let (msg, images) = prepare_pi_message_and_images(&message, &attachments);
    let mut payload = json!({
        "type": "follow_up",
        "message": msg,
    });
    if !images.is_empty() {
        payload["images"] = Value::Array(images);
    }
    core.send_rpc_command(payload, PI_SHORT_OP_TIMEOUT).await?;
    Ok(())
}

/// 配置 Pi 原生插话/跟进队列投放策略或清空队列（共享 12s 总超时预算）。
pub(crate) async fn configure_queue(
    core: &Arc<PiWarmCore>,
    steering_mode: Option<QueueDeliveryMode>,
    followup_mode: Option<QueueDeliveryMode>,
    clear: bool,
) -> std::result::Result<(), String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Pi 热会话已关闭，无法配置队列策略".into());
    }
    let deadline = tokio::time::Instant::now() + PI_QUEUE_CONFIG_TOTAL_BUDGET;

    if let Some(sm) = steering_mode {
        let budget = remaining_budget(deadline, "set_steering_mode")?;
        core.send_rpc_command(
            json!({
                "type": "set_steering_mode",
                "mode": queue_mode_to_pi_str(sm),
            }),
            budget,
        )
        .await?;
    }
    if let Some(fm) = followup_mode {
        let budget = remaining_budget(deadline, "set_follow_up_mode")?;
        core.send_rpc_command(
            json!({
                "type": "set_follow_up_mode",
                "mode": queue_mode_to_pi_str(fm),
            }),
            budget,
        )
        .await?;
    }
    if clear {
        let budget = remaining_budget(deadline, "clear_queue")?;
        core.send_rpc_command(json!({ "type": "clear_queue" }), budget)
            .await?;
    }
    Ok(())
}

/// 执行 Pi 原生历史回退（`navigate_tree`）：
/// - 严格拒绝 `Stage` / `Unrevert` / `Commit`、`revert_files == true` 与空锚点；
/// - 在 `PiExclusiveOpGuard` 互斥守卫下执行，避免与运行中轮次或压缩交错。
pub(crate) async fn rewind_session(
    core: &Arc<PiWarmCore>,
    req: RewindRequest,
) -> std::result::Result<RewindResult, String> {
    if req.action != RewindAction::Apply {
        return Err(format!(
            "Pi CLI 不支持两阶段暂存回退操作（{:?}），仅支持 Apply",
            req.action
        ));
    }
    if req.revert_files {
        return Err("Pi 原生 navigate_tree 仅支持回退会话历史，不支持回滚磁盘文件".into());
    }
    let Some(cp) = req.checkpoint.as_ref() else {
        return Err("执行 Pi 原生回退必须提供有效的 checkpoint 锚点".into());
    };
    let target_id = cp.checkpoint_id.trim();
    if target_id.is_empty() {
        return Err("Pi checkpoint 锚点缺少有效的 entryId".into());
    }

    let guard = PiExclusiveOpGuard::acquire(core, PiExclusiveOpKind::Rewind)?;

    let prev_sid = core.current_bound_session_id();
    let data = core
        .send_rpc_command(
            json!({
                "type": "navigate_tree",
                "targetId": target_id,
            }),
            PI_TREE_OP_TIMEOUT,
        )
        .await?;

    if data.get("cancelled").and_then(Value::as_bool) == Some(true) {
        return Err("Pi `navigate_tree` 回退操作已被取消".into());
    }

    let new_session_id = data
        .get("sessionFile")
        .or_else(|| data.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && prev_sid.as_deref() != Some(*s))
        .map(ToString::to_string);

    let summary = data
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            Some(format!(
                "已通过 Pi navigate_tree 回退对话历史至锚点 {target_id}（未改动工作区文件）"
            ))
        });

    core.clear_recorded_checkpoints();
    let post_epoch = core.bump_context_epoch();
    drop(guard);
    spawn_refresh_session_stats(Arc::clone(core), post_epoch, None);

    Ok(RewindResult {
        new_session_id,
        files_reverted: false,
        staged: false,
        reverted_files: Vec::new(),
        summary,
    })
}

/// 执行 Pi 原生会话分叉（`{ type: "fork", entryId? }`），标记跳过父会话重绑以防污染主会话 ID。
pub(crate) async fn fork_session(
    core: &Arc<PiWarmCore>,
    req: ForkRequest,
) -> std::result::Result<ForkResult, String> {
    if !core.alive.load(Ordering::SeqCst) || core.closing.load(Ordering::SeqCst) {
        return Err("Pi 热会话已关闭，无法执行分叉".into());
    }
    let active_compact_turn = core
        .active_turn
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|cur| cur.is_compact_turn);
    if core.rewinding.load(Ordering::SeqCst)
        || core.compacting.load(Ordering::SeqCst)
        || active_compact_turn
    {
        return Err("Pi 当前正在执行回退或压缩操作，请等待完成后再分叉".into());
    }

    let entry_id = match req.at_checkpoint.as_ref() {
        Some(cp) => {
            let trimmed = cp.checkpoint_id.trim();
            if trimmed.is_empty() {
                return Err("Pi 分叉锚点 checkpoint_id 不能为空".into());
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let mut payload = json!({ "type": "fork" });
    if let Some(eid) = entry_id {
        payload["entryId"] = json!(eid);
    }

    let current_sid = core.current_bound_session_id();
    let data = core
        .send_rpc_command_with_options(payload, PI_TREE_OP_TIMEOUT, true)
        .await?;

    if data.get("cancelled").and_then(Value::as_bool) == Some(true) {
        return Err("Pi `fork` 操作已被取消".into());
    }

    let new_sid = [
        "sessionFile",
        "session_file",
        "sessionId",
        "session_id",
        "newSessionFile",
        "newSessionId",
        "path",
        "id",
    ]
    .into_iter()
    .find_map(|key| {
        data.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    })
    .ok_or_else(|| "Pi `fork` 响应未包含有效会话 ID 或路径".to_string())?;

    if current_sid.as_deref() == Some(new_sid.as_str()) {
        return Err(format!(
            "Pi `fork` 未生成独立新会话（仍返回原会话 `{new_sid}`）"
        ));
    }

    Ok(ForkResult {
        session_id: new_sid,
        ephemeral: req.ephemeral,
    })
}

#[cfg(test)]
#[path = "native_ops_tests.rs"]
mod tests;
