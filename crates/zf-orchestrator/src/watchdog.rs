//! 会话事件流消费循环：仅响应主动取消与事件流错误，不施加任何执行时长或失活超时限制。

use std::time::Duration;

use thiserror::Error;
use tokio::sync::watch;
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zpf_sdk::contract::TypedReceiver;
use zpf_sdk::InvokeOpts;

use crate::session_pool::{PoolEventSubscription, PoolSessionEvent};

/// 优雅中断单次 RPC 超时上限：避免失联或卡死子进程无限阻塞取消路径。
const INTERRUPT_TURN_TIMEOUT: Duration = Duration::from_secs(3);

async fn interrupt_turn_with_timeout(session: &AgentSession, turn_id: &str) {
    let _ = tokio::time::timeout(
        INTERRUPT_TURN_TIMEOUT,
        session.interrupt_turn(turn_id.to_string(), false, InvokeOpts::default()),
    )
    .await;
}

/// 提取回合级事件携带的 `turn_id`；会话级事件或未携带 `turn_id` 的事件返回 `None`。
pub(crate) fn event_turn_id(ev: &AgentEvent) -> Option<&str> {
    match ev {
        AgentEvent::TurnStarted(tid) => Some(tid.as_str()),
        AgentEvent::ThinkingDelta(e) | AgentEvent::TextDelta(e) => Some(e.turn_id.as_str()),
        AgentEvent::ToolStarted(e) => Some(e.turn_id.as_str()),
        AgentEvent::ToolFinished(e) => Some(e.turn_id.as_str()),
        AgentEvent::PermissionRequested(e) => Some(e.turn_id.as_str()),
        AgentEvent::UserInputRequested(e) => Some(e.turn_id.as_str()),
        AgentEvent::SubagentStarted(e) => Some(e.turn_id.as_str()),
        AgentEvent::SubagentUpdated(e) => Some(e.turn_id.as_str()),
        AgentEvent::SubagentFinished(e) => Some(e.turn_id.as_str()),
        AgentEvent::TurnCompleted(e) | AgentEvent::TurnFailed(e) => Some(e.turn_id.as_str()),
        _ => None,
    }
}

/// 若 `expected_turn_id` 非空，且事件携带了非空但不同的 `turn_id`，判定为跨回合陈旧事件。
pub(crate) fn is_mismatched_turn_event(ev: &AgentEvent, expected_turn_id: &str) -> bool {
    if expected_turn_id.is_empty() {
        return false;
    }
    event_turn_id(ev).is_some_and(|tid| !tid.is_empty() && tid != expected_turn_id)
}

#[derive(Debug, Error)]
pub enum WatchdogError {
    #[error("会话已被用户或编排中枢打断")]
    Cancelled,
    #[error("事件流解码失败: {0}")]
    Stream(String),
}

fn is_terminal_turn_event(ev: &AgentEvent, turn_id: &str) -> bool {
    match ev {
        AgentEvent::TurnCompleted(t) | AgentEvent::TurnFailed(t) => {
            turn_id.is_empty() || t.turn_id.is_empty() || t.turn_id == turn_id
        }
        AgentEvent::SessionEnded(_) => true,
        _ => false,
    }
}

pub async fn drain_events_with_watchdog<F>(
    session: &AgentSession,
    turn_id: &str,
    rx: TypedReceiver<AgentEvent>,
    on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    let (_tx, cancel_rx) = watch::channel(false);
    drain_events_with_watchdog_cancelable(session, turn_id, rx, cancel_rx, on_event).await
}

/// 消费直接订阅的运行时会话事件流，直到本轮终态事件、流结束、流错误或被主动取消。
pub async fn drain_events_with_watchdog_cancelable<F>(
    session: &AgentSession,
    turn_id: &str,
    mut rx: TypedReceiver<AgentEvent>,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    if *cancel_rx.borrow() {
        interrupt_turn_with_timeout(session, turn_id).await;
        return Err(WatchdogError::Cancelled);
    }
    let mut cancel_closed = false;
    loop {
        tokio::select! {
            biased;
            changed = cancel_rx.changed(), if !cancel_closed => {
                match changed {
                    Ok(()) => {
                        if *cancel_rx.borrow() {
                            interrupt_turn_with_timeout(session, turn_id).await;
                            return Err(WatchdogError::Cancelled);
                        }
                    }
                    Err(_) => {
                        cancel_closed = true;
                    }
                }
            }
            recv = rx.recv() => {
                if *cancel_rx.borrow() {
                    interrupt_turn_with_timeout(session, turn_id).await;
                    return Err(WatchdogError::Cancelled);
                }
                match recv {
                    None => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Ok(());
                    }
                    Some(Err(e)) => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Err(WatchdogError::Stream(e.to_string()));
                    }
                    Some(Ok(ev)) => {
                        let is_terminal = is_terminal_turn_event(&ev, turn_id);
                        on_event(&ev);
                        if is_terminal {
                            if *cancel_rx.borrow() {
                                return Err(WatchdogError::Cancelled);
                            }
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

/// 消费热会话进程池多路复用事件订阅，直到本轮 `TurnCompleted`/`TurnFailed`/`SessionEnded`、
/// 底层流断开、流错误或被主动取消。
pub async fn drain_pooled_events_with_watchdog_cancelable<F>(
    session: &AgentSession,
    turn_id: &str,
    mut sub: PoolEventSubscription,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    if *cancel_rx.borrow() {
        interrupt_turn_with_timeout(session, turn_id).await;
        return Err(WatchdogError::Cancelled);
    }
    let mut cancel_closed = false;
    loop {
        tokio::select! {
            biased;
            changed = cancel_rx.changed(), if !cancel_closed => {
                match changed {
                    Ok(()) => {
                        if *cancel_rx.borrow() {
                            interrupt_turn_with_timeout(session, turn_id).await;
                            return Err(WatchdogError::Cancelled);
                        }
                    }
                    Err(_) => {
                        cancel_closed = true;
                    }
                }
            }
            recv = sub.recv() => {
                if *cancel_rx.borrow() {
                    interrupt_turn_with_timeout(session, turn_id).await;
                    return Err(WatchdogError::Cancelled);
                }
                match recv {
                    None | Some(PoolSessionEvent::Closed) => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Ok(());
                    }
                    Some(PoolSessionEvent::StreamError(err)) => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Err(WatchdogError::Stream(err));
                    }
                    Some(PoolSessionEvent::Event(ev)) => {
                        // 在触发回调前丢弃携有不同 turn_id 的跨回合陈旧事件，避免污染当前回合
                        if is_mismatched_turn_event(&ev, turn_id) {
                            continue;
                        }
                        let is_terminal = is_terminal_turn_event(&ev, turn_id);
                        on_event(&ev);
                        if is_terminal {
                            if *cancel_rx.borrow() {
                                return Err(WatchdogError::Cancelled);
                            }
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
    use zf_contracts::zeroflow_runtime::types::{
        AttachmentItem, OptionPatch, OptionUpdateOutcome, PermissionReply, SessionHealth,
        TextChunkEvent, TurnRequest, TurnTerminalEvent,
    };
    use zpf_codec::WitResult;
    use zpf_sdk::contract::TypedSender;

    use crate::session_pool::{SessionPoolKey, WarmSessionPool};

    struct DummySession {
        event_rx: std::sync::Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    }

    #[zpf_sdk::async_trait]
    impl AgentSessionResource for DummySession {
        async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
            let rx = self.event_rx.lock().unwrap().take();
            out.accept();
            tokio::spawn(async move {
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

        async fn start_turn(&self, _turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
            Ok(WitResult::Ok("turn-2".into()))
        }
        async fn steer_turn(&self, _t: String, _m: String, _a: Vec<AttachmentItem>) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn interrupt_turn(&self, _t: String, _f: bool) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn respond_permission(&self, _r: String, _p: PermissionReply) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn respond_user_input(&self, _r: String, _a: String) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn update_options(&self, _p: OptionPatch) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
            Ok(WitResult::Ok(OptionUpdateOutcome::AppliedLive))
        }
        async fn compact(&self, _i: Option<String>) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn stop_subagent(&self, _s: String) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
        async fn fork(
            &self,
            _req: zf_contracts::zeroflow_runtime::types::ForkRequest,
        ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::ForkResult, String>> {
            Ok(WitResult::Err("DummySession 不支持原生分叉".into()))
        }
        async fn rewind(
            &self,
            _req: zf_contracts::zeroflow_runtime::types::RewindRequest,
        ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::RewindResult, String>> {
            Ok(WitResult::Err("DummySession 不支持原生回退".into()))
        }
        async fn enqueue_followup(
            &self,
            _m: String,
            _a: Vec<AttachmentItem>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("DummySession 不支持原生跟进队列".into()))
        }
        async fn configure_queue(
            &self,
            _sm: Option<zf_contracts::zeroflow_runtime::types::QueueDeliveryMode>,
            _fm: Option<zf_contracts::zeroflow_runtime::types::QueueDeliveryMode>,
            _c: bool,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("DummySession 不支持队列配置".into()))
        }
        async fn set_auto_compaction(&self, _e: bool) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("DummySession 不支持自动压缩开关".into()))
        }
        async fn ask_side_question(
            &self,
            _req: zf_contracts::zeroflow_runtime::types::SideQuestionRequest,
        ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::SideQuestionResult, String>> {
            Ok(WitResult::Err("DummySession 不支持支线问答".into()))
        }
        async fn get_session_diff(
            &self,
        ) -> zpf_sdk::Result<WitResult<Option<zf_contracts::zeroflow_runtime::types::TurnDiffEvent>, String>> {
            Ok(WitResult::Err("DummySession 不支持会话 Diff".into()))
        }
        async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
            Ok(SessionHealth {
                alive: true,
                busy: false,
                has_active_background_work: false,
                pending_permission_count: 0,
            })
        }
        async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
    }

    #[tokio::test]
    async fn drain_pooled_events_drops_mismatched_turn_events_before_callback() {
        let (tx, rx) = mpsc::unbounded_channel();
        let pool = WarmSessionPool::default();
        let key = SessionPoolKey::new("f-wd", "s", "rt");
        let handle = pool
            .acquire_or_open(key, "fp".into(), async move {
                Ok(AgentSession::local(DummySession {
                    event_rx: std::sync::Mutex::new(Some(rx)),
                }))
            })
            .await
            .unwrap();
        let sub = handle.subscribe_events();

        // 预先压入上一轮陈旧事件与本轮真实事件
        tx.send(AgentEvent::TextDelta(TextChunkEvent {
            turn_id: "turn-1".into(),
            subagent_id: None,
            delta: "stale".into(),
        }))
        .unwrap();
        tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-1".into(),
            summary: Some("stale-done".into()),
            error: None,
            interrupted: false,
        }))
        .unwrap();
        tx.send(AgentEvent::TextDelta(TextChunkEvent {
            turn_id: "turn-2".into(),
            subagent_id: None,
            delta: "fresh".into(),
        }))
        .unwrap();
        tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-2".into(),
            summary: Some("fresh-done".into()),
            error: None,
            interrupted: false,
        }))
        .unwrap();

        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let mut seen = Vec::new();
        drain_pooled_events_with_watchdog_cancelable(
            &handle.session,
            "turn-2",
            sub,
            cancel_rx,
            |ev| seen.push(ev.clone()),
        )
        .await
        .unwrap();

        assert_eq!(seen.len(), 2, "应丢弃 turn-1 的全部事件，仅保留 turn-2 帧: {seen:?}");
        assert!(matches!(&seen[0], AgentEvent::TextDelta(c) if c.delta == "fresh"));
        assert!(matches!(&seen[1], AgentEvent::TurnCompleted(t) if t.turn_id == "turn-2"));
        drop(Arc::new(tx));
    }
}
