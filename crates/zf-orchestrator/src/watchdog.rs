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
    mut rx: TypedReceiver<AgentEvent>,
    semantic_inactivity_timeout: Duration,
    total_timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<(), WatchdogError>
where
    F: FnMut(&AgentEvent),
{
    if *cancel_rx.borrow() {
        let _ = session.interrupt(InvokeOpts::default()).await;
        return Err(WatchdogError::Cancelled);
    }
    let start = tokio::time::Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= total_timeout {
            let _ = session.interrupt(InvokeOpts::default()).await;
            return Err(WatchdogError::TotalTimeout(total_timeout));
        }
        let remaining_total = total_timeout - elapsed;
        let wait_limit = semantic_inactivity_timeout.min(remaining_total);

        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_ok() && *cancel_rx.borrow() {
                    let _ = session.interrupt(InvokeOpts::default()).await;
                    return Err(WatchdogError::Cancelled);
                }
            }
            recv = tokio::time::timeout(wait_limit, rx.recv()) => {
                match recv {
                    Err(_) => {
                        let _ = session.interrupt(InvokeOpts::default()).await;
                        if start.elapsed() >= total_timeout {
                            return Err(WatchdogError::TotalTimeout(total_timeout));
                        }
                        return Err(WatchdogError::SemanticInactivityTimeout(
                            semantic_inactivity_timeout,
                        ));
                    }
                    Ok(None) => return Ok(()),
                    Ok(Some(Err(e))) => return Err(WatchdogError::Stream(e.to_string())),
                    Ok(Some(Ok(ev))) => {
                        let is_terminal = matches!(ev, AgentEvent::Completed(_) | AgentEvent::Failed(_));
                        on_event(&ev);
                        if is_terminal {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}
