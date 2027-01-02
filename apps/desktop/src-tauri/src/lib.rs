//! ZeroFlow Tauri v2 桌面工作台宿主库（单窗口 `HostHub` 多主机架构）。

pub mod commands;
pub mod commands_runtime_v3;
mod menu;
#[cfg(target_os = "macos")]
mod platform_macos;
pub mod plugin_protocol;
pub mod single_instance;
pub mod state;
mod window_chrome;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{Emitter, Manager};
use zf_remote::{HostEventEnvelope, HostStatusEvent, LOCAL_HOST_ID};
use zf_workbench::{
    resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir, WorkbenchBackend,
};

use crate::state::HostHub;

/// 命令行启动或单实例唤醒传入的远程主机动作（统一在单窗口内触发连接/配对，绝不新开独立窗口）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliHostAction {
    ConnectSsh(String),
    ConnectWsl(String),
    PairAndConnect(String),
}

/// 从命令行参数中解析 `--remote-ssh <host>` / `--remote-wsl <distro>` / `--pair <uri>`。
pub(crate) fn parse_cli_host_action_from(args: &[String]) -> Option<CliHostAction> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--remote-ssh" => {
                if let Some(host) = iter.next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    return Some(CliHostAction::ConnectSsh(host.to_string()));
                }
            }
            "--remote-wsl" => {
                if let Some(distro) = iter.next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    return Some(CliHostAction::ConnectWsl(distro.to_string()));
                }
            }
            "--pair" => {
                if let Some(uri) = iter.next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    return Some(CliHostAction::PairAndConnect(uri.to_string()));
                }
            }
            _ => {}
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

    // 2. 桌面单实例检查：若已有运行中的 ZeroFlow，则唤醒现有主窗口并移交远程参数后立即退出
    let instance_data_dir = resolve_zeroflow_home_dir(None);
    if single_instance::try_handover_to_existing_instance(&instance_data_dir, &raw_args) {
        return;
    }

    let cli_action = parse_cli_host_action_from(&raw_args);
    let listener_data_dir = instance_data_dir;

    let app = tauri::Builder::default()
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

            // 先绑定被控端 WSS 监听器弱引用，并在异步任务中按持久化配置自动拉起（失败仅打印警告，不阻塞主窗口启动）
            local_backend.bind_remote_listener_backend();
            let wss_backend = Arc::clone(&local_backend);
            tauri::async_runtime::spawn(async move {
                if let Err(e) = wss_backend.start_remote_listener_if_enabled().await {
                    eprintln!(
                        "[ZeroFlow] 警告：自动启动被控端 WSS 远程监听器失败（不影响主窗口启动）: {e}"
                    );
                }
            });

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

            let hub = HostHub::new(Arc::clone(&local_backend));

            // 将基于 HostHub 的跨机助手调用器注入本机群聊管理器，支撑跨机 Bot 协同发言（绝不静默回退 local）
            struct HostHubRemoteBotInvoker {
                remote: Arc<zf_remote::HostManager>,
            }
            #[async_trait::async_trait]
            impl zf_bot::RemoteBotInvoker for HostHubRemoteBotInvoker {
                async fn invoke_remote_bot(
                    &self,
                    host_id: &str,
                    bot_id: &str,
                    scope: &str,
                    prompt: &str,
                    display_message: Option<&str>,
                ) -> Result<String, String> {
                    let mut payload = serde_json::json!({
                        "bot_id": bot_id,
                        "message": prompt,
                        "session_scope": scope,
                        "profile": "group_triage",
                    });
                    if let Some(dm) = display_message {
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert(
                                "display_message".to_string(),
                                serde_json::Value::String(dm.to_string()),
                            );
                        }
                    }
                    let resp = self.remote.call(host_id, "bot_chat", payload).await?;
                    resp.get("reply")
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string)
                        .ok_or_else(|| {
                            format!("远端主机 `{host_id}` 的助手 `{bot_id}` 未返回有效回复文本")
                        })
                }
            }
            tauri::async_runtime::block_on(local_backend.rooms.set_remote_bot_invoker(Arc::new(
                HostHubRemoteBotInvoker {
                    remote: Arc::clone(&hub.remote),
                },
            )));

            // 统一事件桥 1：将本地后端事件包装为 HostEventEnvelope 发射至 zeroflow://host-event，并保留原事件名兼容存量监听
            let local_ev_handle = app.handle().clone();
            let mut local_rx = local_backend.subscribe_events();
            tauri::async_runtime::spawn(async move {
                loop {
                    match local_rx.recv().await {
                        Ok(ev) => {
                            let envelope = HostEventEnvelope {
                                host_id: LOCAL_HOST_ID.to_string(),
                                event: ev.event.clone(),
                                payload: ev.payload.clone(),
                            };
                            commands::emit_host_event_to_main(&local_ev_handle, &envelope);
                            if local_ev_handle.get_webview_window("main").is_some() {
                                let _ = local_ev_handle.emit_to("main", &ev.event, &ev.payload);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let envelope = HostEventEnvelope {
                                host_id: LOCAL_HOST_ID.to_string(),
                                event: "zeroflow://flow-updated".to_string(),
                                payload: serde_json::json!("*"),
                            };
                            commands::emit_host_event_to_main(&local_ev_handle, &envelope);
                            if local_ev_handle.get_webview_window("main").is_some() {
                                let _ = local_ev_handle.emit_to(
                                    "main",
                                    "zeroflow://flow-updated",
                                    "*",
                                );
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            // 统一事件桥 2：将全部远端主机事件（状态机变更、端口转发更新、工作台事件）统一发射至 zeroflow://host-event
            let remote_ev_handle = app.handle().clone();
            let remote_mgr = Arc::clone(&hub.remote);
            let mut remote_rx = remote_mgr.subscribe_events();
            tauri::async_runtime::spawn(async move {
                loop {
                    match remote_rx.recv().await {
                        Ok(envelope) => {
                            commands::emit_host_event_to_main(&remote_ev_handle, &envelope);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            // 消费滞后时向主窗口补发最新状态快照并提示刷新
                            for host_id in remote_mgr.connected_host_ids() {
                                let status = remote_mgr.get_status(&host_id);
                                let env = HostStatusEvent::new(status).into_envelope();
                                commands::emit_host_event_to_main(&remote_ev_handle, &env);
                            }
                            commands::emit_host_event_to_main(
                                &remote_ev_handle,
                                &HostEventEnvelope {
                                    host_id: "*".to_string(),
                                    event: "zeroflow://host-sync-needed".to_string(),
                                    payload: serde_json::json!("*"),
                                },
                            );
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            app.manage(hub);

            // 绑定桌面单实例监听守卫，阻止后续重复启动多开窗口
            if let Ok(guard) = single_instance::spawn_single_instance_listener(
                app.handle().clone(),
                listener_data_dir.clone(),
            ) {
                app.manage(guard);
            }

            // 单窗口架构：始终创建唯一主窗口 `"main"`
            window_chrome::build_workbench_window(app.handle(), "main", "ZeroFlow")?;

            // 若启动参数携带 `--remote-ssh` / `--remote-wsl` / `--pair`，异步触发连接/配对并通知主窗口聚焦
            if let Some(action) = cli_action {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    commands::trigger_cli_host_action(&handle, action).await;
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            plugin_protocol::prepare_plugin_ui_entry,
            plugin_protocol::cancel_plugin_ui_entry,
            commands::get_window_context,
            commands::host_rpc,
            commands::hosts_list_inventory,
            commands::hosts_save_ssh,
            commands::hosts_pair_add,
            commands::hosts_delete,
            commands::hosts_connect,
            commands::hosts_disconnect,
            commands::hosts_reconnect_now,
            commands::hosts_test_connection,
            commands::hosts_upgrade_remote,
            commands::hosts_rollback_remote,
            commands::hosts_daemon_action,
            commands::hosts_list_ports,
            commands::hosts_forward_port,
            commands::hosts_stop_forward,
            commands::hosts_list_port_forwards,
            commands::hosts_copy_config,
            commands::hosts_drain_pending_cli_events,
            commands::federated_list_workspaces,
            commands::federated_list_flows,
            commands::federated_list_approvals,
            commands::federated_list_assistants,
            commands::federated_list_worktrees,
            commands::federated_watchdog_health,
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
            commands::update_flow_runtime_options,
            commands_runtime_v3::list_model_option_preferences,
            commands_runtime_v3::get_flow_runtime_v3_state,
            commands_runtime_v3::compact_orchestrator_session,
            commands_runtime_v3::set_orchestrator_auto_compaction,
            commands_runtime_v3::rewind_orchestrator_turn_v3,
            commands_runtime_v3::ask_side_question,
            commands_runtime_v3::enqueue_native_followup,
            commands_runtime_v3::configure_native_queue,
            commands_runtime_v3::get_session_turn_diffs,
            commands::respond_runtime_permission,
            commands::list_subagent_runs,
            commands::get_subagent_transcript,
            commands::stop_subagent,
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
        .build(tauri::generate_context!())
        .expect("构建 ZeroFlow Tauri 桌面工作台失败");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            // 退出应用时仅断开全部本地远端附着通道与端口转发隧道（加 3s 超时避免异常阻塞退出），绝不杀远端 `zf daemon`
            if let Some(hub) = app_handle.try_state::<HostHub>() {
                let remote = Arc::clone(&hub.remote);
                let _ = tauri::async_runtime::block_on(tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    remote.shutdown_all(),
                ));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{parse_cli_host_action_from, CliHostAction};

    #[test]
    fn cli_host_action_parses_ssh_wsl_and_pair() {
        assert_eq!(
            parse_cli_host_action_from(&["--remote-ssh".into(), "dev-box".into()]),
            Some(CliHostAction::ConnectSsh("dev-box".into()))
        );
        assert_eq!(
            parse_cli_host_action_from(&["--remote-wsl".into(), "Ubuntu-24.04".into()]),
            Some(CliHostAction::ConnectWsl("Ubuntu-24.04".into()))
        );
        assert_eq!(
            parse_cli_host_action_from(&["--pair".into(), "zf://pair?v=1&id=abc".into()]),
            Some(CliHostAction::PairAndConnect("zf://pair?v=1&id=abc".into()))
        );
        assert_eq!(parse_cli_host_action_from(&["--remote-ssh".into(), "  ".into()]), None);
        assert_eq!(parse_cli_host_action_from(&["--pair".into()]), None);
        assert_eq!(parse_cli_host_action_from(&[]), None);
    }
}
