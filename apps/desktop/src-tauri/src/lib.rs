//! ZeroFlow Tauri v2 桌面工作台宿主库（支持本地窗口 + 独立 SSH/WSL 远端开发窗口）。

pub mod commands;
mod menu;
#[cfg(target_os = "macos")]
mod platform_macos;
pub mod plugin_protocol;
pub mod remote;
pub mod single_instance;
pub mod state;
mod window_chrome;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{Emitter, Manager, WindowEvent};
use zf_workbench::{
    resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir, WorkbenchBackend,
};

use crate::remote::{RemoteKind, RemoteOpenRequest, RemoteTarget};
use crate::state::{AppRouter, WindowBackend};

/// 从命令行参数中解析 `--remote-ssh` / `--remote-wsl` 目标。
pub(crate) fn parse_cli_remote_target_from(args: &[String]) -> Option<RemoteTarget> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--remote-ssh" {
            if let Some(host) = iter.next().filter(|s| !s.trim().is_empty()) {
                return Some(RemoteTarget {
                    id: format!("ssh:{}", host.trim().to_lowercase()),
                    kind: RemoteKind::Ssh,
                    label: host.trim().to_string(),
                    ssh_host: Some(host.trim().to_string()),
                    ssh_user: None,
                    ssh_port: None,
                    ssh_identity_file: None,
                    ssh_proxy_jump: None,
                    ssh_extra_args: Vec::new(),
                    wsl_distro: None,
                    wsl_user: None,
                    remote_binary_path: None,
                    local_server_binary: None,
                    remote_data_dir: None,
                    default_workspace_path: None,
                    bootstrap_command: None,
                });
            }
        } else if arg == "--remote-wsl" {
            if let Some(distro) = iter.next().filter(|s| !s.trim().is_empty()) {
                return Some(RemoteTarget {
                    id: format!("wsl:{}", distro.trim()),
                    kind: RemoteKind::Wsl,
                    label: distro.trim().to_string(),
                    ssh_host: None,
                    ssh_user: None,
                    ssh_port: None,
                    ssh_identity_file: None,
                    ssh_proxy_jump: None,
                    ssh_extra_args: Vec::new(),
                    wsl_distro: Some(distro.trim().to_string()),
                    wsl_user: None,
                    remote_binary_path: None,
                    local_server_binary: None,
                    remote_data_dir: None,
                    default_workspace_path: None,
                    bootstrap_command: None,
                });
            }
        }
    }
    None
}

/// 当桌面二进制被以 `daemon start --foreground ...` 形式拉起时，直接运行无头守护进程，绝不开 GUI 窗口。
fn try_parse_headless_daemon_args(args: &[String]) -> Option<(PathBuf, Option<PathBuf>)> {
    if args.first().map(String::as_str) != Some("daemon") {
        return None;
    }
    let mut data_dir: Option<PathBuf> = None;
    let mut builtins_root: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--data-dir" => {
                if let Some(v) = args.get(i + 1).filter(|s| !s.trim().is_empty()) {
                    data_dir = Some(PathBuf::from(v));
                }
                i += 2;
            }
            "--builtins-root" => {
                if let Some(v) = args.get(i + 1).filter(|s| !s.trim().is_empty()) {
                    builtins_root = Some(PathBuf::from(v));
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    let resolved_dir = data_dir.unwrap_or_else(|| resolve_zeroflow_home_dir(None));
    Some((resolved_dir, builtins_root))
}

pub fn run() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();

    // 1. 无头 `daemon` 子命令分流：不抢占 GUI 单实例锁、不初始化窗口
    if let Some((daemon_data_dir, daemon_builtins_root)) =
        try_parse_headless_daemon_args(&raw_args)
    {
        let rt = tokio::runtime::Runtime::new().expect("创建无头 daemon 运行时失败");
        if let Err(e) = rt.block_on(zf_workbench::daemon::run_daemon(
            daemon_data_dir,
            daemon_builtins_root,
        )) {
            eprintln!("[ZeroFlow] 无头 daemon 启动失败: {e}");
            std::process::exit(1);
        }
        return;
    }

    // 2. 桌面单实例检查：若已有运行中的 ZeroFlow，则唤醒现有窗口并立即退出
    let instance_data_dir = resolve_zeroflow_home_dir(None);
    if single_instance::try_handover_to_existing_instance(&instance_data_dir, &raw_args) {
        return;
    }

    let cli_remote = parse_cli_remote_target_from(&raw_args);
    let listener_data_dir = instance_data_dir;

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(plugin_protocol::PluginUiEntries::default())
        .register_asynchronous_uri_scheme_protocol(
            "zf-plugin",
            plugin_protocol::handle_zf_plugin_protocol,
        )
        .on_menu_event(|app, event| {
            menu::handle_menu_event(app, event.id().as_ref());
        })
        .setup(move |app| {
            // macOS 非 .app Bundle（如 `cargo run`）启动时显式注入 Dock 彩色图标并初始化原生全局菜单
            #[cfg(target_os = "macos")]
            platform_macos::init_macos_dock_icon();
            let _ = menu::apply_app_menu(app.handle(), "zh-Hans");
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
                         - 直接运行已构建前端（无需 Vite）：cargo run -p zeroflow-desktop --features custom-protocol\n\
                         - 热重载开发模式：yarn --cwd apps/desktop tauri dev"
                    );
                }
            }

            let legacy_app_data = app.path().app_data_dir().ok();
            let data_dir = resolve_zeroflow_home_dir(legacy_app_data.as_deref());
            let builtins_root = resolve_or_materialize_builtins_root(&data_dir)?;
            let local_backend = Arc::new(tauri::async_runtime::block_on(WorkbenchBackend::boot(
                data_dir.clone(),
                builtins_root,
            ))?);

            // 持有 Bot 后台服务关停句柄：退出时通知调度器与事件监听任务优雅停止
            struct BotServicesGuard(tokio::sync::watch::Sender<bool>);
            impl Drop for BotServicesGuard {
                fn drop(&mut self) {
                    let _ = self.0.send(true);
                }
            }
            let (bot_shutdown_tx, bot_shutdown_rx) = tokio::sync::watch::channel(false);
            let bot_backend = Arc::clone(&local_backend);
            let bot_data_dir = data_dir;
            tauri::async_runtime::spawn(async move {
                // 若已有独立 `zf daemon` 在运行，仅挂本地审批回调，避免双开抢占 IM 长连接或重复执行例程
                let has_daemon = zf_workbench::daemon::probe_status(&bot_data_dir)
                    .await
                    .is_some();
                bot_backend
                    .start_bot_services(!has_daemon, bot_shutdown_rx)
                    .await;
            });
            app.manage(BotServicesGuard(bot_shutdown_tx));

            let router = AppRouter::new(Arc::clone(&local_backend));

            // 将本地后端事件严格仅定向转发给本地窗口，避免污染 SSH/WSL 远端窗口
            let ev_handle = app.handle().clone();
            let mut local_rx = local_backend.subscribe_events();
            tauri::async_runtime::spawn(async move {
                loop {
                    match local_rx.recv().await {
                        Ok(ev) => {
                            let local_labels = ev_handle.state::<AppRouter>().local_window_labels();
                            for label in local_labels {
                                let _ = ev_handle.emit_to(&label, &ev.event, &ev.payload);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let local_labels = ev_handle.state::<AppRouter>().local_window_labels();
                            for label in local_labels {
                                let _ = ev_handle.emit_to(&label, "zeroflow://flow-updated", "*");
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            app.manage(router);

            // 绑定桌面单实例监听守卫，阻止后续重复启动多开窗口
            if let Ok(guard) = single_instance::spawn_single_instance_listener(
                app.handle().clone(),
                listener_data_dir.clone(),
            ) {
                app.manage(guard);
            }

            // 若通过命令行 `--remote-ssh <host>` / `--remote-wsl <distro>` 启动，直接打开远端窗口；否则通过统一窗口工厂创建本地主窗
            if let Some(target) = cli_remote {
                let handle = app.handle().clone();
                let router_state = app.state::<AppRouter>();
                if commands::open_remote_window_internal(
                    &handle,
                    &router_state,
                    RemoteOpenRequest {
                        target,
                        force_new_window: true,
                    },
                )
                .is_err()
                {
                    let _ = window_chrome::build_workbench_window(app.handle(), "main", "ZeroFlow");
                }
            } else {
                window_chrome::build_workbench_window(app.handle(), "main", "ZeroFlow")?;
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                let label = window.label().to_string();
                let app = window.app_handle().clone();
                if let Some(router) = app.try_state::<AppRouter>() {
                    if let Some(WindowBackend::Remote(session)) = router.remove_window(&label) {
                        tauri::async_runtime::spawn(async move {
                            session.disconnect().await;
                        });
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            plugin_protocol::prepare_plugin_ui_entry,
            plugin_protocol::cancel_plugin_ui_entry,
            commands::get_window_context,
            commands::host_info,
            commands::set_app_locale,
            commands::open_external_url,
            commands::fs_list_dir,
            commands::fs_read_file,
            commands::fs_search_files,
            commands::pty_open,
            commands::pty_write,
            commands::pty_resize,
            commands::pty_close,
            commands::remote_list_targets,
            commands::remote_save_profile,
            commands::remote_delete_profile,
            commands::remote_open_window,
            commands::remote_focus_window,
            commands::remote_open_local_window,
            commands::remote_reconnect,
            commands::remote_update_and_retry,
            commands::remote_get_status,
            commands::remote_test_connection,
            commands::list_workspaces,
            commands::register_workspace,
            commands::delete_workspace,
            commands::list_flows,
            commands::start_flow,
            commands::start_plain_chat,
            commands::get_flow_detail,
            commands::update_node_agent,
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
            commands::clear_orchestrator_session,
            commands::fork_orchestrator_turn,
            commands::send_orchestrator_followup,
            commands::get_chat_attachment,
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
            commands::reopen_review_thread,
            commands::reply_review_thread,
            commands::validate_workflow_yaml,
            commands::market_search,
            commands::market_get_yaml,
            commands::market_get_layout,
            commands::market_publish_from_yaml,
            commands::market_delete_workflow,
            commands::probe_runtimes,
            commands::probe_runtime_commands,
            commands::list_plugins,
            commands::load_plugin,
            commands::unload_plugin,
            commands::install_plugin,
            commands::uninstall_plugin,
            commands::get_security_policy_status,
            commands::install_plugin_spec,
            commands::verify_plugins_lock,
            commands::list_plugin_extensions,
            commands::get_plugin_config,
            commands::save_plugin_config,
            commands::list_plugin_commands,
            commands::execute_plugin_command,
            commands::list_plugin_workflow_nodes,
            commands::list_plugin_ui_slots,
            commands::render_plugin_declarative_ui,
            commands::invoke_plugin_ui_action,
            commands::list_plugin_bundles,
            commands::export_plugin_bundle,
            commands::apply_plugin_bundle,
            commands::switch_bundle_profile,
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
            commands::list_all_flows_overview,
            commands::preview_effective_node_config,
            commands::save_shared_skill,
            commands::test_shared_mcp,
            commands::update_node_overrides,
            commands::apply_graph_patch_tx,
            commands::propose_graph_patch,
            commands::update_flow_resilience,
            commands::list_watchdog_health,
            commands::get_metrics_summary,
            commands::get_usage_summary,
            commands::get_usage_status,
            commands::trigger_usage_scan,
            commands::save_usage_settings,
            commands::export_usage_data,
            commands::get_fleet_audit,
            commands::list_eval_cases,
            commands::run_eval_suite,
            commands::list_prompt_templates,
            commands::save_prompt_template_override,
            commands::reset_prompt_template_override,
            commands::list_rsi_proposals,
            commands::transition_rsi_proposal,
            commands::export_eval_from_incident,
            commands::replay_flow,
            commands::get_project_harness_config,
            commands::save_project_harness_config,
            commands::list_workspace_worktrees,
            commands::list_all_worktrees,
            commands::list_workspace_branches,
            commands::switch_workspace_branch,
            commands::create_worktree,
            commands::inspect_worktree,
            commands::remove_worktree_safe,
            commands::batch_remove_worktrees,
            commands::recreate_session_worktree,
            commands::retry_worktree_setup,
            commands::get_worktree_setup_log,
            commands::get_workspace_worktree_config,
            commands::save_workspace_worktree_config,
            commands::get_worktree_global_settings,
            commands::save_worktree_global_settings,
            commands::open_path_in_file_manager,
            commands::merge_worktree,
            commands::remove_worktree,
            commands::list_notification_channels,
            commands::save_notification_channel,
            commands::delete_notification_channel,
            commands::test_notification_channel,
            commands::fork_flow_from_node,
            commands::export_flow_as_playbook,
            commands::market_list_package_files,
            commands::market_read_package_file,
            commands::market_save_package_file,
            commands::market_delete_package_file,
            commands::studio_copilot_generate,
            commands::studio_copilot_chat,
            commands::studio_copilot_get_state,
            commands::studio_copilot_list_sessions,
            commands::studio_copilot_rename_session,
            commands::studio_copilot_bind_workflow,
            commands::studio_copilot_delete_session,
            commands::studio_copilot_interrupt,
            commands::studio_copilot_reset,
            commands::studio_copilot_submit_approval,
            commands::asset_market_catalog,
            commands::list_asset_plugins,
            commands::import_asset_plugin,
            commands::export_asset_plugin,
            commands::export_custom_asset_plugin,
            commands::save_export_image,
            commands::toggle_asset_plugin,
            commands::uninstall_asset_plugin,
            commands::upsert_shared_template,
            commands::delete_shared_template,
            commands::import_template_from_path,
            commands::daemon_status,
            commands::bot_list,
            commands::bot_show,
            commands::bot_create,
            commands::bot_update,
            commands::bot_get_toml,
            commands::bot_update_toml,
            commands::bot_patch,
            commands::bot_mode_set,
            commands::bot_clone,
            commands::bot_delete,
            commands::bot_set_enabled,
            commands::bot_bind_workflow,
            commands::bot_unbind_workflow,
            commands::bot_bind_channel,
            commands::bot_unbind_channel,
            commands::bot_memory_list,
            commands::bot_memory_read,
            commands::bot_memory_write,
            commands::bot_chat,
            commands::bot_messages,
            commands::bot_session_scopes,
            commands::bot_run_heartbeat,
            commands::bot_audit_list,
            commands::action_list,
            commands::action_add,
            commands::action_update,
            commands::action_done,
            commands::channel_plugin_list,
            commands::channel_account_list,
            commands::channel_account_upsert,
            commands::channel_account_remove,
            commands::channel_account_test,
            commands::channel_account_connect,
            commands::channel_account_disconnect,
            commands::channel_pairing_list,
            commands::channel_pairing_approve,
            commands::channel_pairing_reject,
            commands::channel_contacts_list,
            commands::room_list,
            commands::room_show,
            commands::room_create,
            commands::room_invite,
            commands::room_kick,
            commands::room_bind_external,
            commands::room_send,
            commands::room_delegate,
            commands::room_messages,
            commands::room_archive,
            commands::room_update_blackboard,
            commands::room_set_avatar,
            commands::bot_optimize_workflow,
            commands::daemon_start_background,
            commands::daemon_stop,
            commands::daemon_install_service,
            commands::daemon_uninstall_service,
        ])
        .run(tauri::generate_context!())
        .expect("启动 ZeroFlow Tauri 桌面工作台失败");
}
