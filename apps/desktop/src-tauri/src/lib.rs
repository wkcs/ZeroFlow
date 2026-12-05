//! ZeroFlow Tauri v2 桌面工作台宿主库。

pub mod commands;
pub mod state;

use std::path::PathBuf;

use tauri::Manager;

fn resolve_builtins_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo) = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
    {
        if repo.join("builtins").is_dir() {
            return repo.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("zeroflow-desktop"));
            let builtins_root = resolve_builtins_root();
            let state = tauri::async_runtime::block_on(state::DesktopAppState::boot(
                data_dir,
                builtins_root,
            ))?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_workspaces,
            commands::register_workspace,
            commands::list_flows,
            commands::start_flow,
            commands::get_flow_detail,
            commands::dispatch_node,
            commands::dispatch_step,
            commands::expand_dynamic_node,
            commands::execute_node_with_runtime,
            commands::trigger_rework,
            commands::recover_flow,
            commands::chat_orchestrator,
            commands::list_transcripts,
            commands::list_artifacts,
            commands::get_artifact_diff,
            commands::get_artifact_content,
            commands::list_approvals,
            commands::submit_approval,
            commands::list_review_threads,
            commands::resolve_review_thread,
            commands::validate_workflow_yaml,
            commands::market_search,
            commands::market_get_yaml,
            commands::market_publish_from_yaml,
            commands::probe_runtimes,
        ])
        .run(tauri::generate_context!())
        .expect("启动 ZeroFlow Tauri 桌面工作台失败");
}
