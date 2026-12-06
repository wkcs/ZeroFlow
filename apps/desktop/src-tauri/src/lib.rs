//! ZeroFlow Tauri v2 桌面工作台宿主库。

pub mod commands;
pub mod state;

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{Emitter, Manager};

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

fn resolve_zeroflow_home_dir(legacy_app_data: Option<&Path>) -> PathBuf {
    let target = std::env::var_os("ZEROFLOW_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| state::user_home_dir().map(|h| h.join(".zeroflow")))
        .or_else(|| legacy_app_data.map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::temp_dir().join(".zeroflow"));

    // 首次切换到 ~/.zeroflow 时，若旧 app_data_dir 存在数据库与市场数据则无损迁移过来
    if let Some(legacy) = legacy_app_data {
        if legacy != target && !target.join("desktop.db").exists() && legacy.join("desktop.db").is_file() {
            let _ = std::fs::create_dir_all(&target);
            for fname in ["desktop.db", "desktop.db-wal", "desktop.db-shm"] {
                let src = legacy.join(fname);
                if src.is_file() {
                    let _ = std::fs::copy(&src, target.join(fname));
                }
            }
            let legacy_market = legacy.join("market");
            let target_market = target.join("market");
            if legacy_market.is_dir() && !target_market.exists() {
                let _ = state::copy_dir_recursive(&legacy_market, &target_market);
            }
        }
    }
    target
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(dev)]
            {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 1420));
                if std::net::TcpStream::connect_timeout(
                    &addr,
                    std::time::Duration::from_millis(100),
                )
                .is_err()
                {
                    eprintln!(
                        "[ZeroFlow] 提示：当前以 dev 模式启动，但未检测到 http://localhost:1420 开发服务器。\n\
                         - 直接运行已构建前端（无需 Vite）：cargo run --manifest-path 'e:\\projects\\Zero\\ZeroFlow\\Cargo.toml' -p zeroflow-desktop --features custom-protocol\n\
                         - 热重载开发模式：yarn --cwd 'e:\\projects\\Zero\\ZeroFlow\\apps\\desktop' tauri dev"
                    );
                }
            }
            let legacy_app_data = app.path().app_data_dir().ok();
            let data_dir = resolve_zeroflow_home_dir(legacy_app_data.as_deref());
            let builtins_root = resolve_builtins_root();
            let state = tauri::async_runtime::block_on(state::DesktopAppState::boot(
                data_dir,
                builtins_root,
            ))?;
            state.attach_app_handle(app.handle().clone());

            #[derive(Clone, Serialize)]
            struct NotifyDto {
                kind: String,
                flow_id: String,
                workspace_name: String,
                title: String,
                summary: String,
                action_id: Option<String>,
            }
            let notify_handle = app.handle().clone();
            let mut rx_notify = zf_notifier_desktop::subscribe_notifications();
            tauri::async_runtime::spawn(async move {
                while let Ok(msg) = rx_notify.recv().await {
                    let _ = notify_handle.emit(
                        "zeroflow://notification",
                        NotifyDto {
                            kind: format!("{:?}", msg.kind),
                            flow_id: msg.flow_id,
                            workspace_name: msg.workspace_name,
                            title: msg.title,
                            summary: msg.summary,
                            action_id: msg.action_id,
                        },
                    );
                }
            });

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
            commands::expand_dynamic_node,
            commands::execute_node_with_runtime,
            commands::trigger_rework,
            commands::recover_flow,
            commands::archive_flow,
            commands::unarchive_flow,
            commands::delete_flow,
            commands::chat_orchestrator,
            commands::interrupt_orchestrator,
            commands::revert_orchestrator_turn,
            commands::send_orchestrator_followup,
            commands::list_agent_sessions,
            commands::interrupt_node,
            commands::send_agent_message,
            commands::list_transcripts,
            commands::list_artifacts,
            commands::get_artifact_diff,
            commands::get_artifact_content,
            commands::get_artifact_preview,
            commands::list_approvals,
            commands::submit_approval,
            commands::list_review_threads,
            commands::resolve_review_thread,
            commands::validate_workflow_yaml,
            commands::market_search,
            commands::market_get_yaml,
            commands::market_get_layout,
            commands::market_publish_from_yaml,
            commands::market_delete_workflow,
            commands::probe_runtimes,
            commands::list_plugins,
            commands::list_runtime_configs,
            commands::scan_runtime,
            commands::scan_local_runtimes,
            commands::save_runtime_config,
            commands::update_workspace_config,
            commands::list_agents,
            commands::save_agent,
            commands::delete_agent,
            commands::reset_builtin_agent,
            commands::preview_merged_agent_config,
            commands::list_shared_skills,
            commands::import_skill_from_path,
            commands::delete_shared_skill,
            commands::scan_local_skills,
            commands::list_shared_mcps,
            commands::save_shared_mcp,
            commands::delete_shared_mcp,
            commands::scan_local_mcps,
        ])
        .run(tauri::generate_context!())
        .expect("启动 ZeroFlow Tauri 桌面工作台失败");
}
