//! `OrchestratorService` 多运行时 v3 全链路控制面与实时交互桥接模块：
//! - 承载面向 `zf-workbench`（Task 11）的一等控制 API：
//!   `update_flow_runtime_options`、`respond_runtime_permission`、`list_subagent_runs`、
//!   `get_subagent_transcript`、`stop_subagent`、`interrupt_flow_with_force`；
//! - 承载事件循环中的非阻塞双向交互桥接器 `LiveInteractionBridge`：
//!   将 `AgentEvent::PermissionRequested` / `PermissionWithdrawn` / `UserInputRequested`
//!   异步接入 `PermissionGateway` 与 `ApprovalHub`，联动子代理 `waiting`↔`running` 状态，
//!   并在裁决后即时回写 `AgentSession::respond_permission` / `respond_user_input`；
//! - 独立拆文件以严守 `orchestrator.rs` 单文件大小棘轮基线。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, AskOption, AskQuestionItem,
};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, InteractionMode, OptionDescriptor, OptionPatch, OptionUpdateOutcome, OptionValue,
    PermissionReplyDecision, PermissionRequestEvent, SlashCommandDescriptor, UserInputRequestEvent,
};
use zf_engine::WaitOutcome;
use zf_store::{
    RuntimeHandleV3Patch, StoredContextUsage, StoredNativeCheckpoint, SubagentRunRecord,
    TranscriptItemRecord, TurnDiffRecord,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::orchestrator::{
    is_compact_slash_command, parse_interaction_mode, AgentDeltaCallback, OrchestratorError,
    OrchestratorService,
};
use crate::session_binding::parse_native_command_names_from_cached_scan;
use crate::permission_gateway::{
    infer_permission_rank, GatewayPermissionRequest, GatewaySessionKind, PendingPermissionSummary,
    PermissionGatewayEventCallback, PermissionGatewayOutcome, ResolvedBatch, WorkflowPhysicalLock,
};
use crate::runtime_v3_bridge::{
    interrupt_active_sessions_concurrently, serialize_file_diff_entries_value,
};
use crate::session_pool::SessionPoolKey;

/// 区分 JSON 字段「省略（`None`）」与「显式传入 `null`（`Some(None)`）」的双层可选反序列化器。
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// 更新会话运行时选项的请求补丁（直接对齐 `flows` 持久化列与 WIT v3 `OptionPatch`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlowRuntimeOptionsPatch {
    /// `Some(Some(mode))` 切换为指定原生权限模式；`Some(None)` 清空恢复默认安全模式；`None` 保持不变。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub permission_mode: Option<Option<String>>,
    /// `Some("default" | "plan")` 更新交互模式；`None` 保持不变。
    #[serde(default)]
    pub interaction_mode: Option<String>,
    /// `Some(Some(effort))` 设置推理强度；`Some(None)` 清空；`None` 保持不变。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub reasoning_effort: Option<Option<String>>,
    /// 可选同步透传给当前热会话的动态模型名（不单独覆写 `flows` 列）。
    #[serde(default)]
    pub model: Option<String>,
    /// 可选扩展动态选项键值（透传至 `OptionPatch::extra_options`）。
    #[serde(default)]
    pub extra_options: Vec<OptionValue>,
}

/// 运行时元数据热更新回调集合（供上层工作台订阅并刷新缓存、广播前端）。
#[derive(Clone, Default)]
pub struct RuntimeMetadataCallbacks {
    /// 回调参数：`(flow_id, runtime_id, commands)`。
    pub on_commands_updated:
        Option<Arc<dyn Fn(String, String, Vec<SlashCommandDescriptor>) + Send + Sync>>,
    /// 回调参数：`(flow_id, runtime_id, options)`。
    pub on_options_updated:
        Option<Arc<dyn Fn(String, String, Vec<OptionDescriptor>) + Send + Sync>>,
}

/// 运行时元数据热更新状态（回调 + 会话运行期观测到的原生斜杠命令缓存 + 单轮待刷盘 v3 快照）。
#[derive(Clone, Default)]
pub(crate) struct RuntimeMetadataState {
    pub callbacks: RuntimeMetadataCallbacks,
    /// 按 `(workspace_id, runtime_id)` 记录热会话 `CommandsUpdated` 推送的原生 provider 命令名（含别名）。
    pub live_native_commands: HashMap<(String, String), Vec<String>>,
    /// 按 `(flow_id, scope_key, runtime_id)` 暂存本轮观测到的最新 `ContextUsage`，确保首轮 `commit_scope_turn` 建句柄后必定落盘。
    pub pending_context_usage: HashMap<(String, String, String), StoredContextUsage>,
    /// 按 `(flow_id, scope_key, runtime_id)` 暂存本轮捕获的最新原生检查点，供 `commit_scope_turn` 同步回写至助手记录。
    pub pending_checkpoint: HashMap<(String, String, String), StoredNativeCheckpoint>,
}

fn is_mcp_prompt_name(norm_name: &str) -> bool {
    if let Some(rest) = norm_name.strip_prefix("mcp__") {
        if let Some(idx) = rest.find("__") {
            return idx > 0 && idx + 2 < rest.len();
        }
    }
    if let Some(rest) = norm_name.strip_prefix("mcp:") {
        if let Some(idx) = rest.find(':') {
            return idx > 0 && idx + 1 < rest.len();
        }
    }
    false
}

/// 从活会话 `CommandsUpdated` 列表中提取真正的原生 provider 命令名及别名（排除 `builtin`、`skill`、`mcp_prompt`）。
pub(crate) fn extract_native_provider_command_names(
    commands: &[SlashCommandDescriptor],
) -> Vec<String> {
    let mut out = Vec::new();
    for cmd in commands {
        let norm_name = cmd.name.trim().trim_start_matches('/').to_ascii_lowercase();
        if norm_name.is_empty() {
            continue;
        }
        let kind = cmd.kind.trim().to_ascii_lowercase();
        if matches!(
            kind.as_str(),
            "builtin" | "skill" | "mcp_prompt" | "mcp-prompt" | "mcp"
        ) {
            continue;
        }
        let src = cmd
            .source
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let source_is_mcp = src == "mcp"
            || src.starts_with("mcp:")
            || src.starts_with("mcp_")
            || src.starts_with("mcp-")
            || src.starts_with("mcp/")
            || src.ends_with(":mcp");
        if source_is_mcp || is_mcp_prompt_name(&norm_name) {
            continue;
        }
        out.push(norm_name);
        for alias in &cmd.aliases {
            let norm_alias = alias.trim().trim_start_matches('/').to_ascii_lowercase();
            if !norm_alias.is_empty() {
                out.push(norm_alias);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

impl RuntimeMetadataState {
    fn record_live_native_commands(
        &mut self,
        workspace_id: &str,
        runtime_id: &str,
        commands: &[SlashCommandDescriptor],
    ) {
        let extracted = extract_native_provider_command_names(commands);
        if extracted.is_empty() {
            return;
        }
        let entry = self
            .live_native_commands
            .entry((workspace_id.to_string(), runtime_id.to_string()))
            .or_default();
        entry.extend(extracted);
        entry.sort();
        entry.dedup();
    }
}

/// 更新会话运行时选项后的权威回执（含热池下发结果与落库最新值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowRuntimeOptionsResult {
    pub flow_id: String,
    pub permission_mode: Option<String>,
    pub interaction_mode: String,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub extra_options: BTreeMap<String, String>,
    pub outcome: OptionUpdateOutcome,
}

/// `interrupt_flow_core` 的内部详细回执，同时服务于旧 `interrupt_flow` 与双段式 `interrupt_flow_with_force`。
pub(crate) struct InterruptFlowReport {
    pub interrupted_nodes: Vec<String>,
    pub did_interrupt: bool,
}

fn clean_opt_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn normalize_interaction_mode_str(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("plan") {
        "plan"
    } else {
        "default"
    }
}

/// 过滤掉键名为空或带 `__zf_*` 合成前缀的选项（过滤前先 trim 键名），防止内部折叠键泄漏给运行时插件。
pub fn filter_real_extra_options(options: &[OptionValue]) -> Vec<OptionValue> {
    let trimmed: Vec<OptionValue> = options
        .iter()
        .filter_map(|o| {
            let id = o.id.trim();
            (!id.is_empty()).then(|| OptionValue {
                id: id.to_string(),
                value: o.value.clone(),
            })
        })
        .collect();
    zf_contracts::model_catalog::strip_synthetic_extra_options(&trimmed)
}

/// 将持久化的 `extra_options` 映射过滤合成键与空键后转换为下发给运行时的 `Vec<OptionValue>`。
pub fn extra_options_map_to_values(map: &BTreeMap<String, String>) -> Vec<OptionValue> {
    let raw: Vec<OptionValue> = map
        .iter()
        .map(|(k, v)| OptionValue {
            id: k.trim().to_string(),
            value: v.clone(),
        })
        .collect();
    filter_real_extra_options(&raw)
}

/// 将补丁 `extra_options` 合并进既有映射（先 trim 并剥离 `__zf_*`；值为空串时删除该键）。
pub fn merge_extra_options_into_map(
    base: &BTreeMap<String, String>,
    patch_options: &[OptionValue],
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in base {
        let tk = k.trim();
        if !tk.is_empty() && !tk.starts_with(zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX) {
            out.insert(tk.to_string(), v.clone());
        }
    }
    for opt in filter_real_extra_options(patch_options) {
        if opt.value.trim().is_empty() {
            out.remove(&opt.id);
        } else {
            out.insert(opt.id, opt.value);
        }
    }
    out
}

/// 拦截在线 Steer 追加消息中的前导斜杠命令，避免语义控制指令混入运行中回合。
pub(crate) fn guard_steer_slash_command(message: &str) -> Result<(), OrchestratorError> {
    if zf_contracts::slash_policy::is_slash_command_input(message) {
        return Err(OrchestratorError::Runtime(
            "运行中暂不支持通过追加消息发送斜杠命令，请等待当前回合结束后再发送".into(),
        ));
    }
    Ok(())
}

/// 为普通对话解析最终下发的 `(model, effort, extra_options)`：跨运行时切入或同运行时切换规范模型时优先记忆恢复与思考吸附，未切换时保留会话级 `extra_options`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_plain_chat_turn_options(
    store: &zf_store::Store,
    flow: &zf_store::FlowRecord,
    rt_cfg: &zf_store::RuntimeConfigRecord,
    target_caps: &zf_contracts::zeroflow_runtime::types::RuntimeCapability,
    switched_runtime: bool,
    persist_switch: bool,
    model_override: Option<&str>,
    effort_override: Option<&str>,
) -> (Option<String>, Option<String>, Vec<OptionValue>) {
    let explicit_effort = effort_override.and_then(|s| clean_opt_str(Some(s)));
    let explicit_model = model_override.and_then(|s| clean_opt_str(Some(s)));
    let current_effort = flow
        .reasoning_effort
        .clone()
        .or_else(|| rt_cfg.default_reasoning_effort.clone());
    let prev_active_model = store
        .get_session_runtime_binding(&flow.flow_id, "_orchestrator")
        .ok()
        .flatten()
        .and_then(|b| b.active_model_id);
    let (model, effort, remembered_extra) =
        crate::session_binding::reconcile_model_effort_and_options(
            store,
            &rt_cfg.runtime_id,
            switched_runtime,
            explicit_model.as_deref(),
            rt_cfg.default_model.as_deref(),
            prev_active_model.clone(),
            explicit_effort.as_deref(),
            current_effort,
            target_caps,
            rt_cfg.cached_scan_json.as_deref(),
        );
    let prev_canon = prev_active_model
        .as_deref()
        .and_then(zf_contracts::reasoning::canonical_model_memory_key);
    let target_canon = model
        .as_deref()
        .and_then(zf_contracts::reasoning::canonical_model_memory_key);
    let switched_model = match (&prev_canon, &target_canon) {
        (Some(a), Some(b)) => a != b,
        (None, Some(_)) => explicit_model.is_some(),
        _ => false,
    };
    let should_restore_memory = switched_runtime || switched_model;
    let extra_values = if should_restore_memory {
        // 跨运行时或同运行时切换模型后回写收敛后的 effort 与 extra_options；须重读最新 permission_mode，绝不覆写刚收窄的权限模式。
        if persist_switch
            && (effort != flow.reasoning_effort || remembered_extra != flow.extra_options)
        {
            if let Ok(latest) = store.get_flow(&flow.flow_id) {
                let _ = store.update_flow_runtime_options_full(
                    &flow.flow_id,
                    latest.permission_mode.as_deref(),
                    None,
                    effort.as_deref(),
                    Some(&remembered_extra),
                );
            }
        }
        extra_options_map_to_values(&remembered_extra)
    } else {
        extra_options_map_to_values(&flow.extra_options)
    };
    (model, effort, extra_values)
}

/// 计算单次 `prepare_exec_env` 应注入的真实动态扩展选项：
/// - 若显式指定 `extra_options_override: Some(opts)`，严格采用过滤 `__zf_*` 后的列表（跨运行时切换/fallback 时绝不回落旧 `flow.extra_options`）；
/// - 若为 `None`：`_orchestrator` 继承 `flow.extra_options`；非 `_orchestrator` 节点仅在自身运行时与该会话 `_orchestrator` 活跃运行时一致时继承，异构运行时节点一律留空。
pub(crate) fn resolve_exec_extra_options(
    store: &zf_store::Store,
    flow_rec: Option<&zf_store::FlowRecord>,
    node_key: &str,
    node_runtime: &str,
    extra_options_override: Option<&[OptionValue]>,
) -> Vec<OptionValue> {
    if let Some(opts) = extra_options_override {
        return filter_real_extra_options(opts);
    }
    let Some(flow) = flow_rec else {
        return Vec::new();
    };
    if node_key == "_orchestrator" {
        return extra_options_map_to_values(&flow.extra_options);
    }
    let orch_rt = store
        .get_session_runtime_binding(&flow.flow_id, "_orchestrator")
        .ok()
        .flatten()
        .and_then(|b| b.active_runtime_id);
    if orch_rt.as_deref().is_some_and(|rt| rt == node_runtime) {
        extra_options_map_to_values(&flow.extra_options)
    } else {
        Vec::new()
    }
}

impl OrchestratorService {
    /// 挂载实时权限审批网关生命周期事件回调（`Opened` / `Resolved` / `Withdrawn`）。
    pub fn with_permission_event_callback(self, cb: PermissionGatewayEventCallback) -> Self {
        self.permission_gateway.set_event_callback(cb);
        self
    }

    /// 挂载运行时元数据热更新回调（`CommandsUpdated` / `OptionsUpdated`）。
    pub fn with_runtime_metadata_callbacks(self, cb: RuntimeMetadataCallbacks) -> Self {
        self.runtime_metadata_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .callbacks = cb;
        self
    }

    /// 校验普通对话作用域下的斜杠命令与 `/compact` 原生会话前提（拦截时严禁触发 Runtime 调用）。
    pub(crate) fn guard_plain_chat_slash_command(
        &self,
        flow_id: &str,
        runtime_id: &str,
        cached_scan_json: Option<&str>,
        trimmed_msg: &str,
        legacy_orchestrator_session_id: Option<&str>,
    ) -> Result<(), OrchestratorError> {
        let mut native_cmds = parse_native_command_names_from_cached_scan(cached_scan_json);
        let live_cmds = self
            .runtime_metadata_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .live_native_commands
            .get(&(self.workspace_id.clone(), runtime_id.to_string()))
            .cloned()
            .unwrap_or_default();
        native_cmds.extend(live_cmds);
        if let zf_contracts::slash_policy::SlashScopeVerdict::RejectWorkflowOnly { command } =
            zf_contracts::slash_policy::evaluate_plain_chat_slash_scope(trimmed_msg, &native_cmds)
        {
            return Err(OrchestratorError::Runtime(format!(
                "普通对话模式不支持工作流指令 `{command}`，请在工作流编排会话中使用"
            )));
        }
        if is_compact_slash_command(trimmed_msg) {
            return Err(OrchestratorError::Runtime(
                "`/compact` 已改为走原生上下文压缩接口，请调用 `compact_orchestrator_session` 执行压缩"
                    .into(),
            ));
        }
        let _ = (flow_id, legacy_orchestrator_session_id);
        Ok(())
    }

    pub(crate) fn notify_commands_updated(
        &self,
        flow_id: &str,
        runtime_id: &str,
        commands: Vec<SlashCommandDescriptor>,
    ) {
        let cb = {
            let mut state = self
                .runtime_metadata_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.record_live_native_commands(&self.workspace_id, runtime_id, &commands);
            state.callbacks.on_commands_updated.clone()
        };
        if let Some(f) = cb {
            f(flow_id.to_string(), runtime_id.to_string(), commands);
        }
    }

    pub(crate) fn notify_options_updated(
        &self,
        flow_id: &str,
        runtime_id: &str,
        options: Vec<OptionDescriptor>,
    ) {
        let cb = self
            .runtime_metadata_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .callbacks
            .on_options_updated
            .clone();
        if let Some(f) = cb {
            f(flow_id.to_string(), runtime_id.to_string(), options);
        }
    }

    /// 在 `commit_scope_turn` 写入/刷新 `session_runtime_binding` 后，将本轮缓冲的
    /// `ContextUsage` 与 `native_checkpoint` 刷入 SQLite，避免首轮尚未建句柄时丢数据。
    pub(crate) fn flush_pending_turn_v3_state(
        &self,
        flow_id: &str,
        scope_key: &str,
        runtime_id: &str,
        assistant_transcript_id: i64,
    ) {
        let key = (
            flow_id.to_string(),
            scope_key.to_string(),
            runtime_id.to_string(),
        );
        let (pending_usage, pending_cp) = {
            let mut guard = self
                .runtime_metadata_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (
                guard.pending_context_usage.remove(&key),
                guard.pending_checkpoint.remove(&key),
            )
        };
        let store = self.engine.store();
        if let Some(usage) = pending_usage {
            let patch = RuntimeHandleV3Patch {
                context_usage: Some(Some(usage)),
                ..Default::default()
            };
            let _ = store.update_runtime_handle_v3_state(flow_id, scope_key, runtime_id, &patch);
        }
        if let Some(cp) = pending_cp {
            if assistant_transcript_id > 0 {
                let _ = store.set_transcript_native_checkpoint(assistant_transcript_id, &cp);
            }
        }
    }

    /// 更新会话级运行时动态选项（持久化写回 `flows` 表与模型偏好记忆，并在存在存活热会话时即时调用 `WarmSessionPool::apply_options`）。
    pub async fn update_flow_runtime_options(
        &self,
        flow_id: &str,
        runtime_id: Option<&str>,
        patch: FlowRuntimeOptionsPatch,
    ) -> Result<FlowRuntimeOptionsResult, OrchestratorError> {
        let store = self.engine.store();
        let existing = store.get_flow(flow_id)?;

        let clearing_permission = matches!(patch.permission_mode, Some(None))
            || matches!(patch.permission_mode, Some(Some(ref s)) if s.trim().is_empty());
        let clearing_effort = matches!(patch.reasoning_effort, Some(None))
            || matches!(patch.reasoning_effort, Some(Some(ref s)) if s.trim().is_empty());

        let next_permission_mode = match &patch.permission_mode {
            Some(inner) => clean_opt_str(inner.as_deref()),
            None => existing.permission_mode.clone(),
        };
        let next_interaction_mode = match &patch.interaction_mode {
            Some(raw) => normalize_interaction_mode_str(raw).to_string(),
            None => normalize_interaction_mode_str(&existing.interaction_mode).to_string(),
        };
        let next_reasoning_effort = match &patch.reasoning_effort {
            Some(inner) => clean_opt_str(inner.as_deref()),
            None => existing.reasoning_effort.clone(),
        };

        let filtered_patch_extra = filter_real_extra_options(&patch.extra_options);
        let has_extra_patch = !patch.extra_options.is_empty();
        let next_extra_options = if has_extra_patch {
            merge_extra_options_into_map(&existing.extra_options, &patch.extra_options)
        } else {
            merge_extra_options_into_map(&existing.extra_options, &[])
        };

        store.update_flow_runtime_options_full(
            flow_id,
            next_permission_mode.as_deref(),
            Some(&next_interaction_mode),
            next_reasoning_effort.as_deref(),
            has_extra_patch.then_some(&next_extra_options),
        )?;

        // 解析待同步热会话的 runtime_id：显式参数 -> 活跃总编排 -> 会话绑定 -> 热池现有 _orchestrator 槽位
        let binding = store
            .get_session_runtime_binding(flow_id, "_orchestrator")
            .ok()
            .flatten();
        let target_rt = clean_opt_str(runtime_id)
            .or_else(|| self.active_runs.active_orchestrator_runtime_id(flow_id))
            .or_else(|| binding.as_ref().and_then(|b| b.active_runtime_id.clone()))
            .or_else(|| {
                self.warm_pool
                    .live_sessions_for_flow(flow_id)
                    .into_iter()
                    .find(|(k, _)| k.channel_scope == "_orchestrator")
                    .map(|(k, _)| k.runtime_id)
            });

        // 仅当本次显式修改思考等级（含清空）或扩展选项时才持久化模型偏好记忆，
        // 避免仅传 `patch.model` 时把旧模型的思考等级/扩展选项错误拷贝到新模型。
        let should_save_pref =
            patch.reasoning_effort.is_some() || !filtered_patch_extra.is_empty();
        if should_save_pref {
            if let Some(ref rt_id) = target_rt {
                let model_for_pref = clean_opt_str(patch.model.as_deref())
                    .or_else(|| binding.as_ref().and_then(|b| b.active_model_id.clone()))
                    .or_else(|| {
                        store
                            .get_runtime_config(rt_id)
                            .ok()
                            .flatten()
                            .and_then(|cfg| cfg.default_model)
                    });
                if let Some(ref model_id) = model_for_pref {
                    store.upsert_model_option_preference(
                        rt_id,
                        model_id,
                        next_reasoning_effort.as_deref(),
                        &next_extra_options,
                    )?;
                }
            }
        }

        let outcome = if let Some(rt_id) = target_rt {
            let pool_key = SessionPoolKey::new(flow_id, "_orchestrator", &rt_id);
            if clearing_permission {
                // WIT OptionPatch 尚无 `clear_permission_mode`，清空权限模式仍须平滑摘除/延迟重建，防旧高权限残留
                self.warm_pool.mark_pending_restart_or_evict(&pool_key).await
            } else {
                // WIT 3.1.0 已支持 `clear_reasoning_effort`；若适配器返回 RequiresRestart，热池会自动淘汰重建
                let wit_patch = OptionPatch {
                    model: clean_opt_str(patch.model.as_deref()),
                    reasoning_effort: if clearing_effort {
                        None
                    } else {
                        patch
                            .reasoning_effort
                            .as_ref()
                            .and_then(|inner| clean_opt_str(inner.as_deref()))
                    },
                    clear_reasoning_effort: clearing_effort,
                    permission_mode: patch
                        .permission_mode
                        .as_ref()
                        .and_then(|inner| clean_opt_str(inner.as_deref())),
                    interaction_mode: patch
                        .interaction_mode
                        .as_deref()
                        .map(parse_interaction_mode),
                    // 空值删除哨兵仅用于从 DB 与偏好记忆删除键，不得透传给底层适配器。
                    extra_options: filtered_patch_extra
                        .into_iter()
                        .filter(|o| !o.value.trim().is_empty())
                        .collect(),
                };
                let has_patch = wit_patch.model.is_some()
                    || wit_patch.reasoning_effort.is_some()
                    || wit_patch.clear_reasoning_effort
                    || wit_patch.permission_mode.is_some()
                    || wit_patch.interaction_mode.is_some()
                    || !wit_patch.extra_options.is_empty();
                if has_patch {
                    self.warm_pool
                        .apply_options(&pool_key, wit_patch)
                        .await
                        .map_err(OrchestratorError::Runtime)?
                } else {
                    OptionUpdateOutcome::AppliedLive
                }
            }
        } else {
            OptionUpdateOutcome::ApplyOnNextTurn
        };

        self.notify_flow_updated(flow_id);
        Ok(FlowRuntimeOptionsResult {
            flow_id: flow_id.to_string(),
            permission_mode: next_permission_mode,
            interaction_mode: next_interaction_mode,
            reasoning_effort: next_reasoning_effort,
            extra_options: next_extra_options,
            outcome,
        })
    }

    /// 提交人类对三路合一运行时权限审批单的裁决（CAS 原子落盘 + 兄弟卡批放行 + 零污染降级回传）。
    pub async fn respond_runtime_permission(
        &self,
        flow_id: &str,
        approval_id: &str,
        decision: PermissionReplyDecision,
        feedback: Option<String>,
    ) -> Result<ResolvedBatch, OrchestratorError> {
        let batch = self
            .permission_gateway
            .resolve_human_verdict(flow_id, approval_id, decision, feedback)
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        self.notify_approval_updated(flow_id);
        self.notify_flow_updated(flow_id);
        Ok(batch)
    }

    /// 列出指定会话的全部原生子代理执行记录（读取前先刷新内存流缓冲）。
    pub fn list_subagent_runs(
        &self,
        flow_id: &str,
    ) -> Result<Vec<SubagentRunRecord>, OrchestratorError> {
        Ok(self.subagent_tracker.list_runs(flow_id)?)
    }

    /// 读取指定原生子代理独立通道（`channel = "subagent:<id>"`）下的完整时间线明细。
    pub fn get_subagent_transcript(
        &self,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<Vec<TranscriptItemRecord>, OrchestratorError> {
        let sid = subagent_id.trim();
        if sid.is_empty() {
            return Ok(Vec::new());
        }
        self.subagent_tracker.flush_subagent(flow_id, sid)?;
        let channel = format!("subagent:{sid}");
        Ok(self
            .engine
            .store()
            .list_transcript_items(flow_id, Some(&channel), None)?)
    }

    /// 定向中止指定原生子代理：向存活热会话下发 `stop_subagent(subagent_id)`，并将未终态记录收口为 `stopped`。
    pub async fn stop_subagent(
        &self,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<(), OrchestratorError> {
        let sid = subagent_id.trim();
        if sid.is_empty() {
            return Err(OrchestratorError::Runtime("subagent_id 不能为空".into()));
        }

        // 收集该 flow 下全部去重的存活会话句柄（优先活跃会话，再补全热池空闲/存活句柄）
        let mut sessions: Vec<Arc<AgentSession>> = Vec::new();
        let mut seen_ptrs = HashSet::new();
        for active in self.active_runs.all_active_sessions_for_flow(flow_id) {
            let ptr = Arc::as_ptr(&active.session) as usize;
            if seen_ptrs.insert(ptr) {
                sessions.push(active.session);
            }
        }
        for (_, sess) in self.warm_pool.live_sessions_for_flow(flow_id) {
            let ptr = Arc::as_ptr(&sess) as usize;
            if seen_ptrs.insert(ptr) {
                sessions.push(sess);
            }
        }

        let mut last_err: Option<String> = None;
        let mut stopped_in_runtime = false;
        for session in sessions {
            match tokio::time::timeout(
                Duration::from_secs(15),
                session.stop_subagent(sid.to_string(), InvokeOpts::default()),
            )
            .await
            {
                Ok(Ok(WitResult::Ok(()))) => {
                    stopped_in_runtime = true;
                    break;
                }
                Ok(Ok(WitResult::Err(err))) => {
                    last_err = Some(err);
                }
                Ok(Err(err)) => {
                    last_err = Some(err.to_string());
                }
                Err(_) => {
                    last_err = Some("停止子代理超时".to_string());
                }
            }
        }

        let updated_db = self.subagent_tracker.mark_subagent_stopped(
            flow_id,
            sid,
            Some("用户主动停止子代理"),
            None,
        )?;

        if !stopped_in_runtime && !updated_db {
            if let Some(err) = last_err {
                return Err(OrchestratorError::Runtime(err));
            }
        }
        self.notify_flow_updated(flow_id);
        Ok(())
    }

    /// 双段式中断入口：
    /// - `force = false`：优雅中断（向活跃会话发 `interrupt_turn(tid, false)`、取消交互审批、收口非 `parked` 子代理为 `stopped`）；
    /// - `force = true`：强制强杀（`interrupt_turn(tid, true)` + 驱逐全部热池会话 + 撤回所有挂起审批 + 收口所有非 `parked` 子代理为 `stopped`）。
    pub async fn interrupt_flow_with_force(
        &self,
        flow_id: &str,
        force: bool,
    ) -> Result<bool, OrchestratorError> {
        let report = self.interrupt_flow_core(flow_id, force).await?;
        Ok(report.did_interrupt)
    }

    /// `interrupt_flow` 与 `interrupt_flow_with_force` 共享的双段式中断核心实现。
    pub(crate) async fn interrupt_flow_core(
        &self,
        flow_id: &str,
        force: bool,
    ) -> Result<InterruptFlowReport, OrchestratorError> {
        let mark_db_sessions_interrupted = || -> usize {
            let mut marked = 0usize;
            let now = Utc::now().to_rfc3339();
            if let Ok(agent_sessions) = self.engine.store().list_agent_sessions(flow_id) {
                for s in agent_sessions {
                    if matches!(
                        s.status.as_str(),
                        "running" | "dispatched" | "waiting_children" | "waiting_approval" | "stalled"
                    ) {
                        self.reset_finish_nudges(&s.run_id);
                        if s.node_key != "_orchestrator" {
                            let _ = self
                                .engine
                                .store()
                                .mark_agent_session_parent_notified(&s.run_id, true);
                        }
                        if self
                            .engine
                            .store()
                            .update_agent_session_status(
                                &s.run_id,
                                "interrupted",
                                Some(if force {
                                    "用户强制终止工作流"
                                } else {
                                    "用户主动停止工作流"
                                }),
                                Some(&now),
                            )
                            .is_ok()
                        {
                            marked += 1;
                        }
                    }
                }
            }
            marked
        };

        let marked_1 = mark_db_sessions_interrupted();
        let cancel = self.active_runs.signal_cancel_all(flow_id);
        let cancelled_sessions_1 = cancel.sessions.len();
        for tid in &cancel.token_ids {
            self.signer.revoke_token_id(tid);
        }
        let cancelled_hub_1 = self
            .engine
            .approvals()
            .cancel_pending_interactive_for_flow(flow_id);
        let withdrawn_1 = self.permission_gateway.withdraw_for_flow(flow_id).await;
        interrupt_active_sessions_concurrently(cancel.sessions, force).await;

        // 二次清扫：收尾 await 期间刚落盘或刚注册的并发派发，防止子 Agent 漏停
        let marked_2 = mark_db_sessions_interrupted();
        let cancel_second = self.active_runs.signal_cancel_all(flow_id);
        let cancelled_sessions_2 = cancel_second.sessions.len();
        for tid in &cancel_second.token_ids {
            self.signer.revoke_token_id(tid);
        }
        let cancelled_hub_2 = self
            .engine
            .approvals()
            .cancel_pending_interactive_for_flow(flow_id);
        let withdrawn_2 = self.permission_gateway.withdraw_for_flow(flow_id).await;
        if !cancel_second.sessions.is_empty() {
            interrupt_active_sessions_concurrently(cancel_second.sessions, force).await;
            let _ = mark_db_sessions_interrupted();
        }

        // 强制中断（Stage 2）驱逐该 flow 全部热池会话，彻底释放卡死/失联进程树；
        // 优雅中断（Stage 1）不强驱空闲热池，活跃回合在收到取消信号后于 finalize(true) 自清理。
        let closed_warm = if force {
            self.warm_pool.close_flow_sessions(flow_id).await
        } else {
            0
        };

        // 确定性收口非 parked 原生子代理为 stopped（严格保留 parked 停泊子代理）
        let stop_reason = if force {
            "用户强制终止会话"
        } else {
            "用户主动停止会话"
        };
        let finalized_subagents = self
            .subagent_tracker
            .finalize_turn_orphans(flow_id, None, "stopped", Some(stop_reason), None)
            .unwrap_or(0);

        let db_interrupted = self.engine.interrupt_running_nodes(flow_id)?;
        let mut merged = BTreeSet::new();
        merged.extend(db_interrupted);
        merged.extend(cancel.cancelled_node_keys);
        merged.extend(cancel_second.cancelled_node_keys);
        let interrupted_nodes: Vec<String> = merged.into_iter().collect();

        let did_interrupt = !interrupted_nodes.is_empty()
            || cancelled_sessions_1 > 0
            || cancelled_sessions_2 > 0
            || marked_1 > 0
            || marked_2 > 0
            || cancelled_hub_1 > 0
            || cancelled_hub_2 > 0
            || !withdrawn_1.is_empty()
            || !withdrawn_2.is_empty()
            || closed_warm > 0
            || finalized_subagents > 0;

        if !withdrawn_1.is_empty() || !withdrawn_2.is_empty() || cancelled_hub_1 > 0 || cancelled_hub_2 > 0
        {
            self.notify_approval_updated(flow_id);
        }
        self.notify_flow_updated(flow_id);

        Ok(InterruptFlowReport {
            interrupted_nodes,
            did_interrupt,
        })
    }
}

struct PendingUserInputEntry {
    approval_id: String,
    subagent_id: Option<String>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

/// 挂接在单轮事件流消费循环旁的非阻塞实时交互桥接器：
/// 将 `PermissionRequested`、`PermissionWithdrawn` 与 `UserInputRequested` 异步桥接至
/// `PermissionGateway` / `ApprovalHub`，绝不阻塞主事件泵，并在回合收尾或异常退出时零残留清理。
pub(crate) struct LiveInteractionBridge {
    orchestrator: OrchestratorService,
    session: Arc<AgentSession>,
    session_generation: u64,
    flow_id: String,
    node_key: String,
    session_kind: GatewaySessionKind,
    runtime_id: Option<String>,
    turn_id: String,
    human_transcript_id: Option<i64>,
    permission_rank: u8,
    is_plan_mode: bool,
    has_local_permission_override: bool,
    workspace_root: PathBuf,
    workflow_lock: Option<WorkflowPhysicalLock>,
    on_delta: Option<AgentDeltaCallback>,
    pending_user_inputs: Arc<StdMutex<HashMap<String, PendingUserInputEntry>>>,
    pending_permission_aborts:
        Arc<StdMutex<HashMap<String, (tokio::task::AbortHandle, Option<String>)>>>,
    withdrawn_request_ids: Arc<StdMutex<HashSet<String>>>,
    spawned: Vec<tokio::task::JoinHandle<()>>,
    shut_down: bool,
}

impl LiveInteractionBridge {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        orchestrator: OrchestratorService,
        session: Arc<AgentSession>,
        session_generation: u64,
        flow_id: impl Into<String>,
        node_key: impl Into<String>,
        session_kind: GatewaySessionKind,
        permission_mode: Option<&str>,
        interaction_mode: InteractionMode,
        has_local_permission_override: bool,
        workspace_root: PathBuf,
        workflow_lock: Option<WorkflowPhysicalLock>,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Self {
        let permission_rank = infer_permission_rank(permission_mode);
        let is_plan_mode = interaction_mode == InteractionMode::Plan
            || permission_mode
                .map(str::trim)
                .is_some_and(|m| m.eq_ignore_ascii_case("plan"));
        Self {
            orchestrator,
            session,
            session_generation,
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            session_kind,
            runtime_id: None,
            turn_id: String::new(),
            human_transcript_id: None,
            permission_rank,
            is_plan_mode,
            has_local_permission_override,
            workspace_root,
            workflow_lock,
            on_delta,
            pending_user_inputs: Arc::new(StdMutex::new(HashMap::new())),
            pending_permission_aborts: Arc::new(StdMutex::new(HashMap::new())),
            withdrawn_request_ids: Arc::new(StdMutex::new(HashSet::new())),
            spawned: Vec::new(),
            shut_down: false,
        }
    }

    /// 绑定当前热会话对应的 `runtime_id`，用于转发 `CommandsUpdated` / `OptionsUpdated` 元数据热更新回调与事件落盘。
    pub fn with_runtime_id(mut self, runtime_id: impl Into<String>) -> Self {
        let rt = runtime_id.into();
        let trimmed = rt.trim();
        if !trimmed.is_empty() {
            let rt_owned = trimmed.to_string();
            // 清理上一轮残留的未刷盘暂存，防止失败/中断回合的旧快照串入下一轮
            let key = (self.flow_id.clone(), self.node_key.clone(), rt_owned.clone());
            let mut guard = self
                .orchestrator
                .runtime_metadata_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.pending_context_usage.remove(&key);
            guard.pending_checkpoint.remove(&key);
            self.runtime_id = Some(rt_owned);
        }
        self
    }

    /// 绑定当前回合 ID 与触发本轮的 `human` transcript 记录 ID，供 `CheckpointRecorded` / `TurnDiff` 即时落盘。
    pub fn with_turn_context(
        mut self,
        turn_id: impl Into<String>,
        human_transcript_id: Option<i64>,
    ) -> Self {
        self.turn_id = turn_id.into();
        self.human_transcript_id = human_transcript_id;
        self
    }

    /// 非阻塞消费单条运行时交互与元数据事件（在同步 `drain_pooled_events_with_watchdog_cancelable` 回调中调用）。
    pub fn handle_event(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::PermissionRequested(perm_ev) => {
                self.spawn_permission_bridge(perm_ev.clone());
            }
            AgentEvent::PermissionWithdrawn(req_id) => {
                self.handle_permission_withdrawn(req_id);
            }
            AgentEvent::UserInputRequested(ui_ev) => {
                self.spawn_user_input_bridge(ui_ev.clone());
            }
            AgentEvent::CommandsUpdated(cmds) => {
                if let Some(ref rt_id) = self.runtime_id {
                    self.orchestrator
                        .notify_commands_updated(&self.flow_id, rt_id, cmds.clone());
                }
            }
            AgentEvent::OptionsUpdated(opts) => {
                if let Some(ref rt_id) = self.runtime_id {
                    self.orchestrator
                        .notify_options_updated(&self.flow_id, rt_id, opts.clone());
                }
            }
            AgentEvent::ContextUsage(snap) => {
                if let Some(ref rt_id) = self.runtime_id {
                    let stored = StoredContextUsage {
                        used_tokens: snap.used_tokens,
                        context_window: snap.context_window,
                        auto_compact_window: snap.auto_compact_window,
                        cache_read_tokens: snap.cache_read_tokens,
                        cache_write_tokens: snap.cache_write_tokens,
                        breakdown_json: snap.breakdown_json.clone(),
                        updated_at: Utc::now().to_rfc3339(),
                    };
                    let patch = RuntimeHandleV3Patch {
                        context_usage: Some(Some(stored.clone())),
                        ..Default::default()
                    };
                    let _ = self
                        .orchestrator
                        .engine
                        .store()
                        .update_runtime_handle_v3_state(
                            &self.flow_id,
                            &self.node_key,
                            rt_id,
                            &patch,
                        );
                    self.orchestrator
                        .runtime_metadata_cb
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pending_context_usage
                        .insert(
                            (self.flow_id.clone(), self.node_key.clone(), rt_id.clone()),
                            stored,
                        );
                }
            }
            AgentEvent::CheckpointRecorded(cp) => {
                if let Some(ref rt_id) = self.runtime_id {
                    let effective_turn_id = if cp.turn_id.trim().is_empty() {
                        self.turn_id.clone()
                    } else {
                        cp.turn_id.clone()
                    };
                    let stored = StoredNativeCheckpoint {
                        runtime_id: rt_id.clone(),
                        checkpoint_id: cp.checkpoint_id.clone(),
                        turn_id: effective_turn_id,
                        user_message_id: cp.user_message_id.clone(),
                        fingerprint: cp.fingerprint.clone(),
                        occurrence: cp.occurrence,
                        includes_files: cp.includes_files,
                    };
                    if let Some(human_tid) = self.human_transcript_id {
                        let _ = self
                            .orchestrator
                            .engine
                            .store()
                            .set_transcript_native_checkpoint(human_tid, &stored);
                    }
                    self.orchestrator
                        .runtime_metadata_cb
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pending_checkpoint
                        .insert(
                            (self.flow_id.clone(), self.node_key.clone(), rt_id.clone()),
                            stored,
                        );
                }
            }
            AgentEvent::TurnDiff(diff) => {
                if let Some(ref rt_id) = self.runtime_id {
                    let effective_turn_id = if diff.turn_id.trim().is_empty() {
                        if self.turn_id.trim().is_empty() {
                            "_turn".to_string()
                        } else {
                            self.turn_id.clone()
                        }
                    } else {
                        diff.turn_id.clone()
                    };
                    let files_json = serialize_file_diff_entries_value(&diff.files).to_string();
                    let rec = TurnDiffRecord {
                        flow_id: self.flow_id.clone(),
                        scope_key: self.node_key.clone(),
                        turn_id: effective_turn_id,
                        runtime_id: rt_id.clone(),
                        unified_diff: diff.unified_diff.clone(),
                        files_json,
                        is_cumulative: diff.is_cumulative,
                        updated_at: Utc::now().to_rfc3339(),
                    };
                    let _ = self.orchestrator.engine.store().upsert_turn_diff(&rec);
                }
            }
            AgentEvent::SessionEnded(_) => {
                self.cancel_all_pending_user_inputs("运行时会话已退出，自动撤回用户输入请求");
                let withdrawn = self
                    .orchestrator
                    .permission_gateway
                    .withdraw_for_session_sync(&self.flow_id, self.session_generation);
                if !withdrawn.is_empty() {
                    self.orchestrator.notify_approval_updated(&self.flow_id);
                    self.orchestrator.notify_flow_updated(&self.flow_id);
                }
            }
            _ => {}
        }
    }

    fn spawn_permission_bridge(&mut self, perm_ev: PermissionRequestEvent) {
        let subagent_title = perm_ev
            .subagent_id
            .as_deref()
            .and_then(|sid| self.orchestrator.subagent_tracker.subagent_title(&self.flow_id, sid));

        if let Some(sid) = perm_ev.subagent_id.as_deref() {
            let action_label = if perm_ev.title.trim().is_empty() {
                perm_ev.tool_name.as_str()
            } else {
                perm_ev.title.as_str()
            };
            let _ = self.orchestrator.subagent_tracker.mark_waiting_for_approval(
                &self.flow_id,
                sid,
                Some(action_label),
                self.on_delta.as_ref(),
            );
        }

        // 实时从 flows 表读取最新持久化权限模式，保证运行中热切后新到达的权限请求立刻遵循最新秩；
        // 若本回合存在单节点/回退局部权限覆盖（含 fail-closed 的 None），绝不能被全局 flows.permission_mode 放宽。
        let (live_rank, live_plan) = self
            .orchestrator
            .engine
            .store()
            .get_flow(&self.flow_id)
            .ok()
            .map(|f| {
                let rank = infer_permission_rank(f.permission_mode.as_deref());
                let plan = f.interaction_mode.eq_ignore_ascii_case("plan")
                    || f.permission_mode
                        .as_deref()
                        .is_some_and(|m| m.trim().eq_ignore_ascii_case("plan"));
                (rank, plan)
            })
            .unwrap_or((self.permission_rank, self.is_plan_mode));
        let (effective_rank, effective_plan) = if self.has_local_permission_override {
            (live_rank.min(self.permission_rank), live_plan || self.is_plan_mode)
        } else {
            (live_rank, live_plan)
        };

        let req = GatewayPermissionRequest::from_native_event(
            self.flow_id.clone(),
            self.node_key.clone(),
            self.session_kind,
            effective_rank,
            effective_plan,
            self.workspace_root.clone(),
            self.workflow_lock.clone(),
            Some(self.session_generation),
            subagent_title,
            &perm_ev,
        );

        let orch = self.orchestrator.clone();
        let session = Arc::clone(&self.session);
        let flow_id = self.flow_id.clone();
        let on_delta = self.on_delta.clone();
        let request_id = perm_ev.request_id.clone();
        let request_id_key = request_id.clone();
        let subagent_id = perm_ev.subagent_id.clone();
        let abort_subagent_id = subagent_id.clone();
        let withdrawn_set = Arc::clone(&self.withdrawn_request_ids);
        let abort_map = Arc::clone(&self.pending_permission_aborts);

        let handle = tokio::spawn(async move {
            // 闭合 PermissionRequested 与 PermissionWithdrawn 之间的并发 TOCTOU 窗口：
            // 若在任务调度前该 request_id 已被撤回，直接恢复子代理状态并退出，绝不创建幽灵审批卡。
            if withdrawn_set
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&request_id)
            {
                abort_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                if let Some(sid) = subagent_id.as_deref() {
                    let _ = orch.subagent_tracker.restore_running_after_approval(
                        &flow_id,
                        sid,
                        on_delta.as_ref(),
                    );
                }
                return;
            }

            let orch_open = orch.clone();
            let fid_open = flow_id.clone();
            let on_opened = move |_summary: &PendingPermissionSummary| {
                orch_open.notify_approval_updated(&fid_open);
                orch_open.notify_flow_updated(&fid_open);
            };
            let outcome = orch
                .permission_gateway
                .evaluate_and_wait_with_notifier(req, Some(&on_opened))
                .await;

            abort_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);

            if let Some(sid) = subagent_id.as_deref() {
                let _ = orch.subagent_tracker.restore_running_after_approval(
                    &flow_id,
                    sid,
                    on_delta.as_ref(),
                );
            }

            let reply = outcome.to_permission_reply();
            let _ = tokio::time::timeout(
                Duration::from_secs(15),
                session.respond_permission(request_id, reply, InvokeOpts::default()),
            )
            .await;

            if !matches!(
                outcome,
                PermissionGatewayOutcome::Allow {
                    auto_approved: true,
                    ..
                }
            ) {
                orch.notify_approval_updated(&flow_id);
                orch.notify_flow_updated(&flow_id);
            }
        });
        self.pending_permission_aborts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id_key, (handle.abort_handle(), abort_subagent_id));
        self.spawned.push(handle);
    }

    fn handle_permission_withdrawn(&mut self, request_id: &str) {
        let mut any_changed = false;

        // 0. 立即登记已撤回 request_id 并中止尚未落盘的对应异步任务，杜绝并发竞态留下幽灵卡
        self.withdrawn_request_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.to_string());
        if let Some((abort, pending_sid)) = self
            .pending_permission_aborts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id)
        {
            abort.abort();
            // 若在 spawned 任务首次被 poll 前即已撤回，立即幂等恢复子代理，绝不让其滞留在 waiting
            if let Some(sid) = pending_sid.as_deref() {
                let _ = self
                    .orchestrator
                    .subagent_tracker
                    .restore_running_after_approval(&self.flow_id, sid, self.on_delta.as_ref());
            }
        }

        // 1. 撤回匹配的权限审批卡并恢复归属子代理状态
        let withdrawn = self
            .orchestrator
            .permission_gateway
            .withdraw_for_request_id(&self.flow_id, request_id);
        if !withdrawn.is_empty() {
            any_changed = true;
            for summary in withdrawn {
                if let Some(sid) = summary.subagent_id.as_deref() {
                    let _ = self
                        .orchestrator
                        .subagent_tracker
                        .restore_running_after_approval(
                            &self.flow_id,
                            sid,
                            self.on_delta.as_ref(),
                        );
                }
            }
        }

        // 2. 兼容 Claude 等运行时用 PermissionWithdrawn 撤回挂起的用户输入请求
        let removed_ui = self
            .pending_user_inputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
        if let Some(entry) = removed_ui {
            any_changed = true;
            if let Some(abort) = entry.abort_handle {
                abort.abort();
            }
            let _ = self
                .orchestrator
                .engine
                .store()
                .try_resolve_approval_cas_typed(
                    &entry.approval_id,
                    ApprovalStatus::Cancelled,
                    &ApprovalVerdict::Dismissed {
                        reason: Some(format!("运行时主动撤回用户输入请求（request_id={request_id}）")),
                    },
                );
            if let Some(sid) = entry.subagent_id.as_deref() {
                let _ = self
                    .orchestrator
                    .subagent_tracker
                    .restore_running_after_approval(&self.flow_id, sid, self.on_delta.as_ref());
            }
        }

        if any_changed {
            self.orchestrator.notify_approval_updated(&self.flow_id);
            self.orchestrator.notify_flow_updated(&self.flow_id);
        }
    }

    fn spawn_user_input_bridge(&mut self, ui_ev: UserInputRequestEvent) {
        let payload = parse_user_input_payload(&ui_ev.payload_json);
        let Ok(apr) = self.orchestrator.engine.approvals().create_approval(
            &self.flow_id,
            &self.node_key,
            ApprovalKind::Question,
            payload,
            None,
        ) else {
            // 创建 Ask 审批失败时按 fail-closed 立刻回复已取消，避免底层运行时无限挂起
            let session = Arc::clone(&self.session);
            let req_id = ui_ev.request_id.clone();
            let handle = tokio::spawn(async move {
                let fallback = serde_json::json!({
                    "dismissed": true,
                    "reason": "创建用户输入审批单失败"
                })
                .to_string();
                let _ = tokio::time::timeout(
                    Duration::from_secs(15),
                    session.respond_user_input(req_id, fallback, InvokeOpts::default()),
                )
                .await;
            });
            self.spawned.push(handle);
            return;
        };

        if let Some(sid) = ui_ev.subagent_id.as_deref() {
            let _ = self.orchestrator.subagent_tracker.mark_waiting_for_approval(
                &self.flow_id,
                sid,
                Some("等待用户输入"),
                self.on_delta.as_ref(),
            );
        }

        let approval_id = apr.approval_id.clone();
        let req_id = ui_ev.request_id.clone();
        let subagent_id = ui_ev.subagent_id.clone();

        // 同步段立即落表与登记，确保紧随其后的 PermissionWithdrawn / SessionEnded 零竞态命中
        self.orchestrator.notify_approval_updated(&self.flow_id);
        self.orchestrator.notify_flow_updated(&self.flow_id);

        let orch = self.orchestrator.clone();
        let session = Arc::clone(&self.session);
        let flow_id = self.flow_id.clone();
        let on_delta = self.on_delta.clone();
        let pending_map = Arc::clone(&self.pending_user_inputs);
        let req_id_task = req_id.clone();
        let approval_id_task = approval_id.clone();
        let subagent_id_task = subagent_id.clone();

        let handle = tokio::spawn(async move {
            let wait_res = orch
                .engine
                .approvals()
                .wait_for_resolution(&approval_id_task)
                .await;

            // 从挂起表摘除自己，若已被外部撤回则不再误回写
            let still_tracked = pending_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id_task)
                .is_some();

            if let Some(sid) = subagent_id_task.as_deref() {
                let _ = orch.subagent_tracker.restore_running_after_approval(
                    &flow_id,
                    sid,
                    on_delta.as_ref(),
                );
            }

            if !still_tracked {
                return;
            }

            let answers_json = match wait_res {
                Ok(WaitOutcome::Resolved { verdict, .. }) => serialize_user_input_verdict(&verdict),
                Err(_) => serde_json::json!({
                    "dismissed": true,
                    "reason": "用户输入请求已取消"
                })
                .to_string(),
            };

            let _ = tokio::time::timeout(
                Duration::from_secs(15),
                session.respond_user_input(req_id_task, answers_json, InvokeOpts::default()),
            )
            .await;

            orch.notify_approval_updated(&flow_id);
            orch.notify_flow_updated(&flow_id);
        });

        self.pending_user_inputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                req_id,
                PendingUserInputEntry {
                    approval_id,
                    subagent_id,
                    abort_handle: Some(handle.abort_handle()),
                },
            );
        self.spawned.push(handle);
    }

    fn cancel_all_pending_user_inputs(&mut self, reason: &str) {
        let entries: Vec<PendingUserInputEntry> = {
            let mut guard = self
                .pending_user_inputs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        if entries.is_empty() {
            return;
        }
        let verdict = ApprovalVerdict::Dismissed {
            reason: Some(reason.to_string()),
        };
        for entry in entries {
            if let Some(abort) = entry.abort_handle {
                abort.abort();
            }
            let _ = self
                .orchestrator
                .engine
                .store()
                .try_resolve_approval_cas_typed(
                    &entry.approval_id,
                    ApprovalStatus::Cancelled,
                    &verdict,
                );
            if let Some(sid) = entry.subagent_id.as_deref() {
                let _ = self
                    .orchestrator
                    .subagent_tracker
                    .restore_running_after_approval(&self.flow_id, sid, self.on_delta.as_ref());
            }
        }
        self.orchestrator.notify_approval_updated(&self.flow_id);
        self.orchestrator.notify_flow_updated(&self.flow_id);
    }

    /// 回合收尾清理：中止所有尚未完成的交互等待任务，并按需撤回挂起审批单。
    pub fn shutdown(&mut self, withdraw_session_approvals: bool) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.cancel_all_pending_user_inputs("当前回合已结束，自动撤回未完成的用户输入请求");
        if withdraw_session_approvals {
            let withdrawn = self
                .orchestrator
                .permission_gateway
                .withdraw_for_session_sync(&self.flow_id, self.session_generation);
            if !withdrawn.is_empty() {
                self.orchestrator.notify_approval_updated(&self.flow_id);
                self.orchestrator.notify_flow_updated(&self.flow_id);
            }
        }
        for handle in self.spawned.drain(..) {
            handle.abort();
        }
    }
}

impl Drop for LiveInteractionBridge {
    fn drop(&mut self) {
        self.shutdown(false);
    }
}

/// 将运行时上报的 `UserInputRequestEvent.payload_json` 解析为统一的 `ApprovalPayload::Question`，
/// 兼容 Claude `AskUserQuestion`、ZeroFlow 结构化问题数组与 MCP Elicitation 载荷。
pub(crate) fn parse_user_input_payload(payload_json: &str) -> ApprovalPayload {
    let val = serde_json::from_str::<serde_json::Value>(payload_json.trim())
        .unwrap_or_else(|_| serde_json::json!({ "question": payload_json.trim() }));

    if let Some(arr) = val.get("questions").and_then(|v| v.as_array()) {
        let mut questions = Vec::new();
        for (idx, item) in arr.iter().enumerate() {
            if let Ok(parsed) = serde_json::from_value::<AskQuestionItem>(item.clone()) {
                if !parsed.question.trim().is_empty() {
                    questions.push(parsed);
                    continue;
                }
            }
            if let Some(q_text) = item
                .get("question")
                .or_else(|| item.get("prompt"))
                .or_else(|| item.get("text"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let header = item
                    .get("header")
                    .or_else(|| item.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("问题 {}", idx + 1));
                let options = parse_ask_options(item.get("options"));
                let multi_select = item
                    .get("multi_select")
                    .or_else(|| item.get("multiSelect"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                questions.push(AskQuestionItem {
                    header,
                    question: q_text.to_string(),
                    options,
                    multi_select,
                });
            }
        }
        if !questions.is_empty() {
            return ApprovalPayload::ask(questions);
        }
    }

    // 单题形态或 MCP Elicitation（message / prompt / question）
    let question_text = val
        .get("question")
        .or_else(|| val.get("message"))
        .or_else(|| val.get("prompt"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            let trimmed = payload_json.trim();
            if trimmed.is_empty() {
                "请补充确认信息".to_string()
            } else {
                trimmed.chars().take(240).collect()
            }
        });
    let header = val
        .get("header")
        .or_else(|| val.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("输入确认")
        .to_string();
    let options = parse_ask_options(val.get("options"));
    let multi_select = val
        .get("multi_select")
        .or_else(|| val.get("multiSelect"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    ApprovalPayload::ask(vec![AskQuestionItem {
        header,
        question: question_text,
        options,
        multi_select,
    }])
}

fn parse_ask_options(raw: Option<&serde_json::Value>) -> Vec<AskOption> {
    let Some(arr) = raw.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(AskOption {
                label: s.to_string(),
                description: String::new(),
                preview: None,
            });
            continue;
        }
        if let Some(label) = item
            .get("label")
            .or_else(|| item.get("value"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let description = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let preview = item
                .get("preview")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            out.push(AskOption {
                label: label.to_string(),
                description,
                preview,
            });
        }
    }
    out
}

fn serialize_user_input_verdict(verdict: &ApprovalVerdict) -> String {
    match verdict {
        ApprovalVerdict::Answered { answers, notes } => {
            if notes.is_empty() {
                serde_json::json!({ "answers": answers }).to_string()
            } else {
                serde_json::json!({ "answers": answers, "notes": notes }).to_string()
            }
        }
        ApprovalVerdict::Dismissed { reason } => serde_json::json!({
            "dismissed": true,
            "reason": reason.clone().unwrap_or_else(|| "用户取消输入".into()),
        })
        .to_string(),
        other => serde_json::json!({ "verdict": other }).to_string(),
    }
}

#[cfg(test)]
#[path = "orchestrator_runtime_v3_tests.rs"]
mod tests;
