//! ZeroFlow 桌面广播通知插件 (`zeroflow.notifier/notifier@1.0.0`)。
//! 通过进程内 broadcast 通道向 Tauri 桌面宿主分发审批/评审/完成事件。

use std::sync::OnceLock;

use tokio::sync::broadcast;
use zf_contracts::zeroflow_notifier::notifier::{
    self, Notification, Notifier, NotifierServer,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

static NOTIFY_BUS: OnceLock<broadcast::Sender<Notification>> = OnceLock::new();

fn bus() -> &'static broadcast::Sender<Notification> {
    NOTIFY_BUS.get_or_init(|| {
        let (tx, _) = broadcast::channel(128);
        tx
    })
}

/// 供宿主（如 Tauri desktop backend）订阅所有工作流实时通知事件。
pub fn subscribe_notifications() -> broadcast::Receiver<Notification> {
    bus().subscribe()
}

struct DesktopNotifierImpl {
    ctx: HostContext,
}

#[zpf_sdk::async_trait]
impl Notifier for DesktopNotifierImpl {
    async fn send(&self, msg: Notification) -> Result<WitResult<(), String>> {
        self.ctx.log(
            LogLevel::Info,
            &format!(
                "[notifier][{}] {}: {}",
                msg.flow_id, msg.title, msg.summary
            ),
        );
        let _ = bus().send(msg);
        Ok(WitResult::Ok(()))
    }
}

pub struct DesktopNotifierPlugin {
    server: NotifierServer<DesktopNotifierImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for DesktopNotifierPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        ctx.register(notifier::INTERFACE, &notifier::register_attributes())?;
        Ok(Self {
            server: notifier::serve_notifier(ctx, DesktopNotifierImpl { ctx: ctx.clone() }),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}
