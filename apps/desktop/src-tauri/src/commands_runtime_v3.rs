//! 多运行时适配 v3 桌面端增量 Tauri IPC 命令（独立拆分以严守 `commands.rs` 文件行数棘轮）。
//! 所有命令统一通过 `resolve_remote_host_target` 透传本机 `WorkbenchBackend` 或远端 SSH/WSL/WSS `HostHub`。

use tauri::State;
use zf_workbench::{
    ChatAttachmentInput, FlowRuntimeV3State, RewindOrchestratorOutcome, SideQuestionOutcome,
    SideQuestionTurnDto, TurnDiffRecordDto,
};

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

/// 读取指定 Flow 编排会话的 Phase 3A 原生状态全量快照（支持 `host_id` 本机/远端统一路由）。
#[tauri::command]
pub async fn get_flow_runtime_v3_state(
    hub: State<'_, HostHub>,
    flow_id: String,
    host_id: Option<String>,
) -> Result<FlowRuntimeV3State, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "get_flow_runtime_v3_state",
                serde_json::json!({ "flow_id": flow_id }),
            )
            .await;
    }
    hub.local.svc_get_flow_runtime_v3_state(&flow_id).await
}

/// 触发活跃运行时的原生上下文压缩并实时推送压缩进度与上下文占用事件（支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn compact_orchestrator_session(
    hub: State<'_, HostHub>,
    flow_id: String,
    instructions: Option<String>,
    host_id: Option<String>,
) -> Result<(), String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let _: serde_json::Value = hub
            .call_host(
                remote_id,
                "compact_orchestrator_session",
                serde_json::json!({
                    "flow_id": flow_id,
                    "instructions": instructions,
                }),
            )
            .await?;
        return Ok(());
    }
    hub.local
        .svc_compact_orchestrator_session(&flow_id, instructions)
        .await
}

/// 切换活跃运行时的原生自动上下文压缩开关（支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn set_orchestrator_auto_compaction(
    hub: State<'_, HostHub>,
    flow_id: String,
    enabled: bool,
    host_id: Option<String>,
) -> Result<(), String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let _: serde_json::Value = hub
            .call_host(
                remote_id,
                "set_orchestrator_auto_compaction",
                serde_json::json!({
                    "flow_id": flow_id,
                    "enabled": enabled,
                }),
            )
            .await?;
        return Ok(());
    }
    hub.local
        .svc_set_orchestrator_auto_compaction(&flow_id, enabled)
        .await
}

/// 三级能力驱动的原生编排会话回退（支持 `apply` / `stage` / `unrevert` / `commit` 与 `host_id` 统一路由）。
#[tauri::command]
pub async fn rewind_orchestrator_turn_v3(
    hub: State<'_, HostHub>,
    flow_id: String,
    target_transcript_id: i64,
    revert_files: Option<bool>,
    action: Option<String>,
    host_id: Option<String>,
) -> Result<RewindOrchestratorOutcome, String> {
    let revert = revert_files.unwrap_or(false);
    let act = action.unwrap_or_else(|| "apply".to_string());
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "rewind_orchestrator_turn_v3",
                serde_json::json!({
                    "flow_id": flow_id,
                    "target_transcript_id": target_transcript_id,
                    "revert_files": revert,
                    "action": act,
                }),
            )
            .await;
    }
    hub.local
        .svc_rewind_orchestrator_turn_v3(&flow_id, target_transcript_id, revert, &act)
        .await
}

/// 发起原生 `/btw` 支线问答（零污染主会话，支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn ask_side_question(
    hub: State<'_, HostHub>,
    flow_id: String,
    question: String,
    history: Option<Vec<SideQuestionTurnDto>>,
    host_id: Option<String>,
) -> Result<SideQuestionOutcome, String> {
    let hist = history.unwrap_or_default();
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "ask_side_question",
                serde_json::json!({
                    "flow_id": flow_id,
                    "question": question,
                    "history": hist,
                }),
            )
            .await;
    }
    hub.local
        .svc_ask_side_question(&flow_id, &question, hist)
        .await
}

/// 向支持原生跟进消息队列的运行时投递跟进消息（仅接受受控 `ChatAttachmentInput`，支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn enqueue_native_followup(
    hub: State<'_, HostHub>,
    flow_id: String,
    message: String,
    attachments: Option<Vec<ChatAttachmentInput>>,
    host_id: Option<String>,
) -> Result<(), String> {
    let atts = attachments.unwrap_or_default();
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let _: serde_json::Value = hub
            .call_host(
                remote_id,
                "enqueue_native_followup",
                serde_json::json!({
                    "flow_id": flow_id,
                    "message": message,
                    "attachments": atts,
                }),
            )
            .await?;
        return Ok(());
    }
    hub.local
        .svc_enqueue_native_followup(&flow_id, &message, &atts)
        .await
}

/// 配置运行时原生队列投放模式（`one-at-a-time` / `all`）或清空运行时队列（支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn configure_native_queue(
    hub: State<'_, HostHub>,
    flow_id: String,
    steering_mode: Option<String>,
    followup_mode: Option<String>,
    clear: Option<bool>,
    host_id: Option<String>,
) -> Result<(), String> {
    let do_clear = clear.unwrap_or(false);
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let _: serde_json::Value = hub
            .call_host(
                remote_id,
                "configure_native_queue",
                serde_json::json!({
                    "flow_id": flow_id,
                    "steering_mode": steering_mode,
                    "followup_mode": followup_mode,
                    "clear": do_clear,
                }),
            )
            .await?;
        return Ok(());
    }
    hub.local
        .svc_configure_native_queue(
            &flow_id,
            steering_mode.as_deref(),
            followup_mode.as_deref(),
            do_clear,
        )
        .await
}

/// 查询指定 Flow 编排会话的原生轮次/会话 Diff（支持 `host_id` 统一路由）。
#[tauri::command]
pub async fn get_session_turn_diffs(
    hub: State<'_, HostHub>,
    flow_id: String,
    host_id: Option<String>,
) -> Result<Vec<TurnDiffRecordDto>, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "get_session_turn_diffs",
                serde_json::json!({ "flow_id": flow_id }),
            )
            .await;
    }
    hub.local.svc_get_session_turn_diffs(&flow_id).await
}
