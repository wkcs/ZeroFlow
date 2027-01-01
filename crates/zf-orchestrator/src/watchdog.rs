//! 会话事件流消费循环：仅响应主动取消与事件流错误，不施加任何执行时长或失活超时限制。

use thiserror::Error;
use tokio::sync::watch;
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zpf_sdk::contract::TypedReceiver;
use zpf_sdk::InvokeOpts;

use crate::session_pool::{PoolEventSubscription, PoolSessionEvent};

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
        let _ = session
            .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
            .await;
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
                            let _ = session
                                .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
                                .await;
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
                    let _ = session
                        .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
                        .await;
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
        let _ = session
            .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
            .await;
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
                            let _ = session
                                .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
                                .await;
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
                    let _ = session
                        .interrupt_turn(turn_id.to_string(), false, InvokeOpts::default())
                        .await;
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
