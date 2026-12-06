//! `SemanticInactivityTimeout` 语义失活看门狗：监控有效语义事件流而非纯进程存活。

use std::time::Duration;

use thiserror::Error;
use tokio::sync::watch;
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zpf_sdk::contract::TypedReceiver;
use zpf_sdk::InvokeOpts;

#[derive(Debug, Error)]
pub enum WatchdogError {
    #[error("触发语义失活超时（{0:?} 内未产生有效语义事件），会话已强制中止")]
    SemanticInactivityTimeout(Duration),
    #[error("会话执行超出总时长上限（{0:?}）")]
    TotalTimeout(Duration),
    #[error("会话已被用户或编排中枢打断")]
    Cancelled,
    #[error("事件流解码失败: {0}")]
    Stream(String),
}

pub async fn drain_events_with_watchdog<F>(
    session: &AgentSession,
    rx: TypedReceiver<AgentEvent>,
    semantic_inactivity_timeout: Duration,
    total_timeout: Duration,
    on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    let (_tx, cancel_rx) = watch::channel(false);
    drain_events_with_watchdog_cancelable(
        session,
        rx,
        semantic_inactivity_timeout,
        total_timeout,
        cancel_rx,
        on_event,
    )
    .await
}

pub async fn drain_events_with_watchdog_cancelable<F>(
    session: &AgentSession,
    rx: TypedReceiver<AgentEvent>,
    semantic_inactivity_timeout: Duration,
    total_timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
    on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    drain_events_with_watchdog_pausable(
        session,
        rx,
        semantic_inactivity_timeout,
        total_timeout,
        cancel_rx,
        || false,
        on_event,
    )
    .await
}

/// 支持在人类审批/评审阻塞等待期间自动暂停看门狗计时的事件消费循环。
pub async fn drain_events_with_watchdog_pausable<F, P>(
    session: &AgentSession,
    mut rx: TypedReceiver<AgentEvent>,
    semantic_inactivity_timeout: Duration,
    total_timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    is_paused: P,
    mut on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
    P: Fn() -> bool,
{
    if *cancel_rx.borrow() {
        let _ = session.interrupt(InvokeOpts::default()).await;
        return Err(WatchdogError::Cancelled);
    }
    let mut active_elapsed = Duration::ZERO;
    loop {
        let paused_now = is_paused();
        if !paused_now && active_elapsed >= total_timeout {
            let _ = session.interrupt(InvokeOpts::default()).await;
            return Err(WatchdogError::TotalTimeout(total_timeout));
        }
        let wait_limit = if paused_now {
            semantic_inactivity_timeout.min(Duration::from_secs(2))
        } else {
            let remaining_total = total_timeout.saturating_sub(active_elapsed);
            semantic_inactivity_timeout.min(remaining_total)
        };

        let tick_start = tokio::time::Instant::now();
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_ok() && *cancel_rx.borrow() {
                    let _ = session.interrupt(InvokeOpts::default()).await;
                    return Err(WatchdogError::Cancelled);
                }
            }
            recv = tokio::time::timeout(wait_limit, rx.recv()) => {
                if *cancel_rx.borrow() {
                    let _ = session.interrupt(InvokeOpts::default()).await;
                    return Err(WatchdogError::Cancelled);
                }
                match recv {
                    Err(_) => {
                        if is_paused() {
                            // 正在阻塞等待人类审批/评审，暂停失活超时判定
                            continue;
                        }
                        active_elapsed += tick_start.elapsed();
                        let _ = session.interrupt(InvokeOpts::default()).await;
                        if active_elapsed >= total_timeout {
                            return Err(WatchdogError::TotalTimeout(total_timeout));
                        }
                        return Err(WatchdogError::SemanticInactivityTimeout(
                            semantic_inactivity_timeout,
                        ));
                    }
                    Ok(None) => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Ok(());
                    }
                    Ok(Some(Err(e))) => {
                        if *cancel_rx.borrow() {
                            return Err(WatchdogError::Cancelled);
                        }
                        return Err(WatchdogError::Stream(e.to_string()));
                    }
                    Ok(Some(Ok(ev))) => {
                        if !is_paused() {
                            active_elapsed += tick_start.elapsed();
                        }
                        let is_terminal = matches!(ev, AgentEvent::Completed(_) | AgentEvent::Failed(_));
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
