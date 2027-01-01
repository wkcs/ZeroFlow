//! 多运行时适配 v3 桌面端增量 Tauri IPC 命令（独立拆分以严守 `commands.rs` 文件行数棘轮）。

use tauri::State;

use crate::commands::{resolve_remote_host_target, ModelOptionPreferenceDto};
use crate::state::HostHub;

/// 列出已保存的模型选项偏好记忆（支持 `host_id` 本机/远端统一路由；`runtime_id` 为 `None` 返回全部，显式空白串返回空列表）。
#[tauri::command]
pub async fn list_model_option_preferences(
    hub: State<'_, HostHub>,
    runtime_id: Option<String>,
    host_id: Option<String>,
) -> Result<Vec<ModelOptionPreferenceDto>, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "list_model_option_preferences",
                serde_json::json!({ "runtime_id": runtime_id }),
            )
            .await;
    }
    hub.local
        .svc_list_model_option_preferences(runtime_id.as_deref())
}
