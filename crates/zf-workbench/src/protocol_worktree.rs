use super::*;

/// 判断是否为 Worktree 生命周期与分支管理 RPC 方法。
pub(super) fn is_worktree_rpc(method: &str) -> bool {
    matches!(
        method,
        "list_workspace_worktrees" | "list_all_worktrees" | "list_workspace_branches" | "switch_workspace_branch" | "create_worktree" | "inspect_worktree" | "remove_worktree_safe" | "batch_remove_worktrees" | "recreate_session_worktree" | "retry_worktree_setup" | "get_worktree_setup_log" | "get_workspace_worktree_config" | "save_workspace_worktree_config" | "get_worktree_global_settings" | "save_worktree_global_settings" | "open_path_in_file_manager" | "merge_worktree" | "remove_worktree"
    )
}

/// 处理 Worktree 生命周期与分支管理相关的 JSON-RPC 方法。
pub(super) async fn dispatch_worktree_rpc(
    backend: &WorkbenchBackend,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    match method {
        "list_workspace_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_workspace_worktrees(&p.workspace_id)?)
        }
        "list_all_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                workspace_id: Option<String>,
                #[serde(default)]
                include_external: Option<bool>,
            }
            let p: P = parse_optional_params(params)?;
            to_json(backend.svc_list_all_worktrees(
                p.workspace_id.as_deref(),
                p.include_external.unwrap_or(true),
            )?)
        }
        "list_workspace_branches" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_list_workspace_branches(&p.workspace_id)?)
        }
        "switch_workspace_branch" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                branch: String,
                #[serde(default)]
                create_new: bool,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_switch_workspace_branch(
                &p.workspace_id,
                &p.branch,
                p.create_new,
            )?)
        }
        "create_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                #[serde(default)]
                spec: zf_contracts::model::WorktreeCreateSpec,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_create_worktree(&p.workspace_id, p.spec)?)
        }
        "inspect_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_inspect_worktree(&p.workspace_id, &p.worktree_path)
                    .await?,
            )
        }
        "remove_worktree_safe" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                branch_action: zf_contracts::model::WorktreeBranchAction,
                #[serde(default)]
                force_remove_dir: bool,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_remove_worktree_safe(
                        &p.workspace_id,
                        &p.worktree_path,
                        p.branch_action,
                        p.force_remove_dir,
                    )
                    .await?,
            )
        }
        "batch_remove_worktrees" => {
            #[derive(Deserialize)]
            struct P {
                #[serde(default)]
                items: Vec<zf_contracts::model::BatchWorktreeRemoveItem>,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_batch_remove_worktrees(p.items).await?)
        }
        "recreate_session_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                flow_id: String,
                mode: zf_contracts::model::WorktreeRecreateMode,
            }
            let p: P = parse_params(params)?;
            to_json(
                backend
                    .svc_recreate_session_worktree(&p.workspace_id, &p.flow_id, p.mode)
                    .await?,
            )
        }
        "retry_worktree_setup" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_retry_worktree_setup(&p.workspace_id, &p.worktree_path)?)
        }
        "get_worktree_setup_log" => {
            #[derive(Deserialize)]
            struct P {
                worktree_path: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_worktree_setup_log(&p.worktree_path)?)
        }
        "get_workspace_worktree_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_get_workspace_worktree_config(&p.workspace_id)?)
        }
        "save_workspace_worktree_config" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                config: zf_contracts::model::WorkspaceWorktreeConfig,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_workspace_worktree_config(&p.workspace_id, p.config)?)
        }
        "get_worktree_global_settings" => to_json(backend.svc_get_worktree_global_settings()?),
        "save_worktree_global_settings" => {
            #[derive(Deserialize)]
            struct P {
                settings: zf_contracts::model::WorktreeGlobalSettings,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_save_worktree_global_settings(p.settings)?)
        }
        "open_path_in_file_manager" => {
            // 远端宿主无本机桌面环境，返回明确提示避免在远端机器误弹窗
            Err("远端宿主不支持直接打开本地文件管理器".to_string())
        }
        "merge_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                target_branch: String,
            }
            let p: P = parse_params(params)?;
            to_json(backend.svc_merge_worktree(
                &p.workspace_id,
                &p.worktree_path,
                &p.target_branch,
            )?)
        }
        "remove_worktree" => {
            #[derive(Deserialize)]
            struct P {
                workspace_id: String,
                worktree_path: String,
                #[serde(default)]
                force: bool,
            }
            let p: P = parse_params(params)?;
            backend.svc_remove_worktree(&p.workspace_id, &p.worktree_path, p.force)?;
            Ok(serde_json::Value::Null)
        }
        _ => Err(format!("未知 Worktree RPC 方法: {method}")),
    }
}
