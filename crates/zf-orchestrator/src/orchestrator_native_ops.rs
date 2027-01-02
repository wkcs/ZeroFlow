//! Phase 3A 原生会话控制与全链路编排操作模块：
//! - 独立承接 9 项面向 `zf-workbench` / 远端 RPC 的原生编排 API，严守 `orchestrator.rs` 单文件棘轮：
//!   `get_flow_runtime_v3_state`、`compact_orchestrator_session`（含 `compact_orchestrator_session_with_delta`）、
//!   `set_orchestrator_auto_compaction`、`rewind_orchestrator_turn_v3`、`fork_orchestrator_turn_v3`、
//!   `ask_side_question`、`enqueue_native_followup`、`configure_native_queue`、`get_session_turn_diffs`；
//! - 严格遵循「仅使用 Runtime 自身能力、绝不伪造」红线：
//!   - `rewind == None` 时强拒并零改 SQLite（含旧 `revert_orchestrator_turn` 兼容委托）；
//!   - `rewind == HistoryOnly` 时强拒 `revert_files == true` 及两阶段动作；
//!   - `supports_fork == false` 时强拒（工作流 DAG `fork_flow_from_node` 独立保留）；
//!   - `/btw` 支线问答（`Native` / `EphemeralFork`）严格零污染主会话 DB 与主事件流，且临时会话在所有退出路径必定 `close()`；
//! - 统一覆盖 Workflow 编排对话与 PlainChat，并支持冷态会话依据 `session_runtime_binding` 自动暖启。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::dsl::{is_plain_chat_workflow_id, parse_workflow_yaml};
use zf_contracts::model::{RunRole, RunTokenClaims};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, CheckpointRef, CompactionPhase, ContextUsageSnapshot, EnvPair,
    ForkRequest, InteractionMode, QueueDeliveryMode, RewindAction, RewindRequest, RewindSupport,
    RuntimeCapability, SessionOpenSpec, SideQuestionMode, SideQuestionRequest, SideQuestionTurn,
    ToolPolicySpec, TurnDiffEvent, TurnRequest,
};
use zf_store::{
    FlowRecord, NewTranscriptItem, RuntimeConfigRecord, RuntimeHandleEntry, RuntimeHandleV3Patch,
    SessionRuntimeBindingRecord, StagedRewindState, StoredContextUsage, StoredNativeCheckpoint,
    TranscriptItemRecord, TurnDiffRecord,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::execenv::resolve_runtime_capability;
use crate::orchestrator::{
    build_plain_chat_system_prompt, parse_interaction_mode,
    sync_orchestrator_binding_active_runtime_from_transcript, AgentDeltaCallback, AgentStreamDelta,
    ChatAttachmentInput, OrchestratorError, OrchestratorService, TokenRevokeGuard,
};
use crate::orchestrator_runtime_v3::extra_options_map_to_values;
use crate::runtime_v3_bridge::{
    finalize_pooled_turn, run_ephemeral_single_turn, serialize_compaction_status_delta,
    serialize_context_usage_delta, serialize_file_diff_entries_value,
};
use crate::session_binding::{apply_prune_handles_on_revert, infer_legacy_handle_for_scope};
use crate::session_handoff::{
    is_runtime_switch_item, is_session_boundary_item, remove_scope_handoff_snapshot,
};
use crate::session_pool::{
    compute_stage_fingerprint, AppliedSessionOptions, PoolSessionEvent, PooledSessionHandle,
    SessionOpenAttachments, SessionPoolKey, WarmSessionPool,
};

const ORCH_SCOPE_KEY: &str = "_orchestrator";
const ORCH_CHANNEL: &str = "orchestrator";
const WARM_HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const NATIVE_SHORT_RPC_TIMEOUT: Duration = Duration::from_secs(15);
const NATIVE_MEDIUM_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const NATIVE_SIDE_QUESTION_TIMEOUT: Duration = Duration::from_secs(60);
const NATIVE_COMPACT_TIMEOUT: Duration = Duration::from_secs(300);

/// 会话原生队列投放策略快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueModesSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup_mode: Option<String>,
}

/// 指定 Flow 编排会话的 Phase 3A 原生状态全量快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowRuntimeV3State {
    pub flow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_session_id: Option<String>,
    #[serde(default)]
    pub has_native_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<StoredContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compaction_enabled: Option<bool>,
    #[serde(default)]
    pub queue_modes: QueueModesSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_rewind: Option<StagedRewindState>,
    /// 编排对话记录 ID 到原生检查点主键的映射（供前端快速门控单条消息回退/分叉按钮）。
    #[serde(default)]
    pub checkpoint_ids_by_transcript: BTreeMap<i64, String>,
    /// 编排对话记录 ID 到完整原生检查点记录的映射。
    #[serde(default)]
    pub checkpoints_by_transcript: BTreeMap<i64, StoredNativeCheckpoint>,
}

/// 原生编排会话回退执行结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindOrchestratorOutcome {
    pub flow_id: String,
    pub action: String,
    pub target_transcript_id: i64,
    pub deleted_transcript_count: usize,
    pub deleted_turn_diff_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_session_id: Option<String>,
    pub files_reverted: bool,
    pub staged: bool,
    #[serde(default)]
    pub reverted_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_rewind: Option<StagedRewindState>,
}

/// 原生编排会话分叉执行结果（含新建 Flow 与已绑定的厂商原生会话 ID）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkOrchestratorOutcome {
    pub source_flow_id: String,
    pub target_transcript_id: i64,
    pub flow: FlowRecord,
    pub runtime_id: String,
    pub new_session_id: String,
    pub copied_transcript_count: usize,
    pub copied_attachment_count: usize,
}

/// 原生 `/btw` 支线问答执行结果（零污染主会话）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideQuestionOutcome {
    pub flow_id: String,
    pub runtime_id: String,
    /// 实际使用的支线路由：`"native"` | `"ephemeral-fork"`。
    pub route: String,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

struct ResolvedOrchestratorRuntime {
    flow: FlowRecord,
    binding: Option<SessionRuntimeBindingRecord>,
    runtime_id: String,
    adapter_id: String,
    runtime_cfg: Option<RuntimeConfigRecord>,
    capabilities: RuntimeCapability,
    vendor_session_id: Option<String>,
    model_id: Option<String>,
}

/// 独占运维操作（`compact` / `rewind`）持有的热会话 RAII 守卫，防取消/早退时泄漏 `busy = true`。
struct ExclusiveSessionGuard {
    warm_pool: Arc<WarmSessionPool>,
    handle: PooledSessionHandle,
    evict_on_finish: bool,
    finished: bool,
}

impl ExclusiveSessionGuard {
    async fn finish(mut self, evict: bool) {
        self.finished = true;
        finalize_pooled_turn(&self.warm_pool, &self.handle, evict || self.evict_on_finish).await;
    }
}

impl Drop for ExclusiveSessionGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.warm_pool.cancel_and_evict_generation_in_drop(
                &self.handle.key,
                self.handle.generation,
                None,
            );
        }
    }
}

/// 共享原生会话租约：复用活跃主回合或热池会话时零额外开销；
/// 对 Workflow 冷态暖启的控制类只读会话不入热池，在 `release()` 或 `Drop` 时保证关闭回收。
struct SharedSessionLease {
    session: Arc<AgentSession>,
    ephemeral_cleanup: Option<(Arc<AgentSession>, Arc<dyn Send + Sync>)>,
}

impl SharedSessionLease {
    fn borrowed(session: Arc<AgentSession>) -> Self {
        Self {
            session,
            ephemeral_cleanup: None,
        }
    }

    fn ephemeral(session: Arc<AgentSession>, resources: Arc<dyn Send + Sync>) -> Self {
        Self {
            session: Arc::clone(&session),
            ephemeral_cleanup: Some((session, resources)),
        }
    }

    async fn release(mut self) {
        if let Some((sess, _res)) = self.ephemeral_cleanup.as_ref() {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                sess.close(InvokeOpts::default()),
            )
            .await;
        }
        self.ephemeral_cleanup = None;
    }
}

impl Drop for SharedSessionLease {
    fn drop(&mut self) {
        if let Some((sess, res)) = self.ephemeral_cleanup.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _keep_alive = res;
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        sess.close(InvokeOpts::default()),
                    )
                    .await;
                });
            }
        }
    }
}

struct TempStageDirGuard(PathBuf);

impl Drop for TempStageDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn uses_exclusive_fork_checkpoint(runtime_id: &str, adapter_id: &str) -> bool {
    let matches_key = |raw: &str| {
        let k = raw.trim().to_ascii_lowercase();
        matches!(k.as_str(), "codex" | "agy" | "antigravity" | "opencode")
            || k.contains("codex")
            || k.contains("opencode")
            || k.contains("antigravity")
            || k.starts_with("agy-")
            || k.ends_with("-agy")
    };
    matches_key(adapter_id) || matches_key(runtime_id)
}

fn clean_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn rewind_action_str(action: RewindAction) -> &'static str {
    match action {
        RewindAction::Apply => "apply",
        RewindAction::Stage => "stage",
        RewindAction::Unrevert => "unrevert",
        RewindAction::Commit => "commit",
    }
}

fn queue_delivery_mode_str(mode: QueueDeliveryMode) -> &'static str {
    match mode {
        QueueDeliveryMode::OneAtATime => "one-at-a-time",
        QueueDeliveryMode::All => "all",
    }
}

fn stored_checkpoint_to_wit(cp: &StoredNativeCheckpoint) -> CheckpointRef {
    CheckpointRef {
        checkpoint_id: cp.checkpoint_id.clone(),
        turn_id: cp.turn_id.clone(),
        user_message_id: cp.user_message_id.clone(),
        fingerprint: cp.fingerprint.clone(),
        occurrence: cp.occurrence,
        includes_files: cp.includes_files,
    }
}

fn stored_context_usage_from_snapshot(snap: &ContextUsageSnapshot) -> StoredContextUsage {
    StoredContextUsage {
        used_tokens: snap.used_tokens,
        context_window: snap.context_window,
        auto_compact_window: snap.auto_compact_window,
        cache_read_tokens: snap.cache_read_tokens,
        cache_write_tokens: snap.cache_write_tokens,
        breakdown_json: snap.breakdown_json.clone(),
        updated_at: Utc::now().to_rfc3339(),
    }
}

fn extract_checkpoint_from_item(item: &TranscriptItemRecord) -> Option<StoredNativeCheckpoint> {
    let val: serde_json::Value = serde_json::from_str(&item.metadata_json).ok()?;
    let cp_val = val.as_object()?.get("native_checkpoint")?;
    if cp_val.is_null() {
        return None;
    }
    serde_json::from_value::<StoredNativeCheckpoint>(cp_val.clone()).ok()
}

fn build_side_question_prompt(question: &str, history: &[SideQuestionTurn]) -> String {
    if history.is_empty() {
        return question.to_string();
    }
    let mut out = String::from("以下是当前只读支线问答（/btw）的先前追问记录：\n");
    for turn in history {
        let role_label = if turn.role.trim().eq_ignore_ascii_case("assistant") {
            "助手"
        } else {
            "用户"
        };
        let body = turn.content.trim();
        if !body.is_empty() {
            out.push_str(&format!("- {role_label}: {body}\n"));
        }
    }
    out.push_str("\n当前问题：\n");
    out.push_str(question);
    out
}

fn resolve_fork_title(source_flow: &FlowRecord, explicit_title: Option<String>) -> Option<String> {
    if let Some(t) = clean_opt(explicit_title.as_deref()) {
        return Some(t);
    }
    if let Some(base) = clean_opt(source_flow.session_title.as_deref()) {
        return Some(if base.ends_with("(分支)") {
            base
        } else {
            format!("{base} (分支)")
        });
    }
    let inputs: serde_json::Value =
        serde_json::from_str(&source_flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
    for key in ["user_request", "requirement", "bug_report"] {
        if let Some(existing) = inputs
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(if existing.ends_with("(分支)") {
                existing.to_string()
            } else {
                format!("{existing} (分支)")
            });
        }
    }
    Some(format!("{} (分支)", source_flow.workflow_name))
}

impl OrchestratorService {
    /// 解析指定 Flow 当前编排作用域的活跃运行时、能力矩阵、绑定句柄与模型信息（同时支持 Workflow 与 PlainChat）。
    fn resolve_orchestrator_runtime_context(
        &self,
        flow_id: &str,
    ) -> Result<ResolvedOrchestratorRuntime, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let binding = store.get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)?;
        let legacy_hint = infer_legacy_handle_for_scope(
            store,
            flow_id,
            ORCH_SCOPE_KEY,
            ORCH_CHANNEL,
            flow.orchestrator_session_id.as_deref(),
        );

        let live_pool_rt = self
            .warm_pool
            .live_sessions_for_flow(flow_id)
            .into_iter()
            .find(|(k, _)| k.channel_scope == ORCH_SCOPE_KEY)
            .map(|(k, _)| k.runtime_id);

        let latest_agent_rt = store
            .latest_agent_session_for_node(flow_id, ORCH_SCOPE_KEY)
            .ok()
            .flatten()
            .and_then(|s| clean_opt(Some(s.runtime_id.as_str())));

        let default_flow_rt = if is_plain_chat_workflow_id(&flow.workflow_id) {
            let input_rt = serde_json::from_str::<serde_json::Value>(&flow.inputs_json)
                .ok()
                .and_then(|v| {
                    v.get("runtime_id")
                        .and_then(|r| r.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                });
            input_rt
                .or_else(|| {
                    self.resolve_plain_chat_runtime(None)
                        .ok()
                        .map(|c| c.runtime_id)
                })
        } else {
            parse_workflow_yaml(&flow.workflow_yaml)
                .ok()
                .and_then(|wf| {
                    self.resolve_orchestrator_effective_config(flow_id, &wf, None, None, None)
                        .ok()
                        .map(|eff| eff.runtime)
                })
        };

        let runtime_id = self
            .active_runs
            .active_orchestrator_runtime_id(flow_id)
            .or_else(|| {
                binding
                    .as_ref()
                    .and_then(|b| clean_opt(b.active_runtime_id.as_deref()))
            })
            .or(live_pool_rt)
            .or_else(|| {
                legacy_hint
                    .as_ref()
                    .and_then(|h| h.inferred_runtime_id.clone())
            })
            .or(latest_agent_rt)
            .or(default_flow_rt)
            .ok_or_else(|| {
                OrchestratorError::Runtime(format!(
                    "会话 `{flow_id}` 尚未确定可用的编排运行时，请先配置或选择运行时"
                ))
            })?;

        let runtime_cfg = store.get_runtime_config(&runtime_id)?;
        let adapter_id = runtime_cfg
            .as_ref()
            .map(|c| c.adapter_id.clone())
            .unwrap_or_else(|| runtime_id.clone());
        let capabilities = resolve_runtime_capability(
            &adapter_id,
            runtime_cfg
                .as_ref()
                .and_then(|c| c.cached_scan_json.as_deref()),
        );

        let handle = binding.as_ref().and_then(|b| b.handles.get(&runtime_id));
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, &runtime_id);
        let vendor_session_id = handle
            .and_then(|h| clean_opt(Some(h.vendor_session_id.as_str())))
            .or_else(|| self.warm_pool.live_session_bound_id(&pool_key))
            .or_else(|| {
                legacy_hint
                    .as_ref()
                    .filter(|h| {
                        h.inferred_runtime_id
                            .as_deref()
                            .is_none_or(|rt| rt == runtime_id.as_str())
                    })
                    .and_then(|h| clean_opt(Some(h.vendor_session_id.as_str())))
            });
        let model_id = handle
            .and_then(|h| clean_opt(h.model_id.as_deref()))
            .or_else(|| binding.as_ref().and_then(|b| clean_opt(b.active_model_id.as_deref())))
            .or_else(|| runtime_cfg.as_ref().and_then(|c| clean_opt(c.default_model.as_deref())));

        Ok(ResolvedOrchestratorRuntime {
            flow,
            binding,
            runtime_id,
            adapter_id,
            runtime_cfg,
            capabilities,
            vendor_session_id,
            model_id,
        })
    }

    /// 构造用于冷态暖启既有厂商原生会话的 `SessionOpenSpec` 与受管资源守卫。
    fn build_warm_resume_open_spec(
        &self,
        ctx: &ResolvedOrchestratorRuntime,
        vendor_session_id: &str,
    ) -> Result<(SessionOpenSpec, String, PathBuf, Arc<dyn Send + Sync>), OrchestratorError> {
        let stage_dir = std::env::temp_dir().join(format!(
            "zf-warm-orch-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        fs::create_dir_all(&stage_dir)
            .map_err(|e| OrchestratorError::Runtime(format!("创建暖启暂存目录失败: {e}")))?;
        let stage_guard = Arc::new(TempStageDirGuard(stage_dir.clone()));

        let token_id = format!("tok-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let run_token = self
            .signer
            .sign(&RunTokenClaims {
                token_id: token_id.clone(),
                role: RunRole::Orchestrator,
                workspace_id: self.workspace_id.clone(),
                flow_id: ctx.flow.flow_id.clone(),
                node_key: Some(ORCH_SCOPE_KEY.to_string()),
                agent_run_id: None,
                parent_run_id: None,
                allowed_artifacts: Vec::new(),
                expires_at: Utc::now() + chrono::Duration::hours(24),
            })
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        let token_guard = Arc::new(TokenRevokeGuard {
            signer: self.signer.clone(),
            token_id: token_id.clone(),
        });
        let resources: Arc<dyn Send + Sync> = Arc::new((stage_guard, token_guard));

        let effective_workdir =
            Self::resolve_flow_workdir_from_record(self.engine.workspace_root(), &ctx.flow);
        let zf_bin = crate::execenv::resolve_zf_binary(self.engine.template_root());
        let rt_env = ctx
            .runtime_cfg
            .as_ref()
            .map(|c| c.env.clone())
            .unwrap_or_default();
        let env = crate::execenv::build_non_workflow_zf_env(
            &rt_env,
            &zf_bin,
            &self.socket_endpoint,
            &run_token,
            &ctx.flow.flow_id,
            ORCH_SCOPE_KEY,
            &stage_dir,
            &effective_workdir,
            None,
        );
        let is_plain = is_plain_chat_workflow_id(&ctx.flow.workflow_id);
        // 对 Workflow 冷态暖启的控制类操作严格收紧物理锁为只读无工具，严禁无工作流物理锁的会话具备写/Shell 能力
        let (mcp_servers, hooks, system_prompt, permission_mode, tool_policy) = if is_plain {
            let mcp_servers = if ctx.capabilities.supports_mcp {
                vec![crate::execenv::build_zeroflow_ui_mcp_spec(
                    &zf_bin,
                    &self.socket_endpoint,
                    &run_token,
                    &ctx.flow.flow_id,
                    ORCH_SCOPE_KEY,
                    &stage_dir,
                    &effective_workdir,
                    Some("ask,permission"),
                )]
            } else {
                Vec::new()
            };
            let hooks =
                crate::execenv::build_native_ask_guard_hooks(&ctx.capabilities.hooks, &zf_bin);
            let disallowed_tools = crate::execenv::native_ask_disallowed_tools();
            let system_prompt = build_plain_chat_system_prompt(
                ctx.capabilities.supports_mcp,
                ctx.capabilities.skill_delivery,
                None,
            );
            let tool_policy = ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: Vec::new(),
                disallowed_tools,
                zf_bin_path: zf_bin,
            };
            (
                mcp_servers,
                hooks,
                system_prompt,
                ctx.flow.permission_mode.clone(),
                tool_policy,
            )
        } else {
            let tool_policy = ToolPolicySpec {
                allow_shell: false,
                allow_file_write: false,
                allowed_tools: Vec::new(),
                disallowed_tools: vec!["*".to_string()],
                zf_bin_path: zf_bin,
            };
            (Vec::new(), Vec::new(), String::new(), None, tool_policy)
        };

        let open_spec = SessionOpenSpec {
            cwd: effective_workdir.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: ctx.model_id.clone().unwrap_or_default(),
            reasoning_effort: ctx.flow.reasoning_effort.clone().or_else(|| {
                ctx.runtime_cfg
                    .as_ref()
                    .and_then(|c| c.default_reasoning_effort.clone())
            }),
            permission_mode,
            interaction_mode: parse_interaction_mode(&ctx.flow.interaction_mode),
            extra_options: extra_options_map_to_values(&ctx.flow.extra_options),
            binary_path: ctx
                .runtime_cfg
                .as_ref()
                .and_then(|c| c.binary_path.clone()),
            extra_args: ctx
                .runtime_cfg
                .as_ref()
                .map(|c| c.extra_args.clone())
                .unwrap_or_default(),
            system_prompt,
            env,
            mcp_servers,
            hooks,
            skill_roots: Vec::new(),
            tool_policy,
            resume_session_id: Some(vendor_session_id.to_string()),
        };

        Ok((open_spec, token_id, stage_dir, resources))
    }

    /// 供可与运行中主回合并发执行的原生操作（`/btw`、队列配置、自动压缩开关、分叉）获取存活或冷态暖启会话。
    /// 绝不抢占运行中主回合的事件订阅槽位；Workflow 冷态暖启采用只读无工具隔离会话且不留存热池。
    async fn ensure_live_orchestrator_session_shared(
        &self,
        ctx: &ResolvedOrchestratorRuntime,
    ) -> Result<SharedSessionLease, OrchestratorError> {
        let flow_id = ctx.flow.flow_id.as_str();
        let rt_id = ctx.runtime_id.as_str();

        // 1. 若主回合正在运行且匹配当前运行时，直接复用活跃会话句柄（零阻塞、不触碰事件流订阅）
        if let Some((active_ref, active_rt)) = self.active_runs.active_orchestrator_session(flow_id)
        {
            if active_rt == rt_id {
                return Ok(SharedSessionLease::borrowed(active_ref.session));
            }
        }

        // 2. 若热池中存在存活会话且健康，直接复用
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt_id);
        if let Some((sess, generation)) = self.warm_pool.live_session_for_key(&pool_key) {
            let alive = matches!(
                tokio::time::timeout(WARM_HEALTH_TIMEOUT, sess.health_check(InvokeOpts::default()))
                    .await,
                Ok(Ok(health)) if health.alive
            );
            if alive {
                return Ok(SharedSessionLease::borrowed(sess));
            }
            let _ = self.warm_pool.evict_generation(&pool_key, generation).await;
        }

        // 3. 冷态暖启：必须存在有效的厂商原生会话绑定 ID
        let vendor_sid = ctx.vendor_session_id.as_deref().ok_or_else(|| {
            OrchestratorError::Runtime(
                "当前会话尚未建立原生上下文，无法执行该原生操作（请先发送对话后再试）".into(),
            )
        })?;
        let adapter = self
            .zpf_host
            .runtime_adapter(rt_id)
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        let (open_spec, token_id, stage_dir, resources) =
            self.build_warm_resume_open_spec(ctx, vendor_sid)?;

        // Workflow 冷态控制会话仅用于只读控制 RPC，绝不入热池供后续写执行误复用
        if !is_plain_chat_workflow_id(&ctx.flow.workflow_id) {
            let session = match tokio::time::timeout(
                NATIVE_MEDIUM_RPC_TIMEOUT,
                adapter.open_session(open_spec, InvokeOpts::default()),
            )
            .await
            {
                Ok(Ok(WitResult::Ok(session))) => Arc::new(session),
                Ok(Ok(WitResult::Err(err))) => return Err(OrchestratorError::Runtime(err)),
                Ok(Err(err)) => return Err(OrchestratorError::Runtime(err.to_string())),
                Err(_) => return Err(OrchestratorError::Runtime("冷态暖启工作流控制会话超时".into())),
            };
            return Ok(SharedSessionLease::ephemeral(session, resources));
        }

        let fingerprint = compute_stage_fingerprint(&open_spec);
        let attachments = SessionOpenAttachments {
            initial_bound_session_id: Some(vendor_sid.to_string()),
            token_id: Some(token_id),
            stage_dir: Some(stage_dir),
            applied_options: Some(AppliedSessionOptions::from_open_spec(&open_spec)),
            resource_guard: Some(resources),
        };
        let handle = self
            .warm_pool
            .acquire_or_open_with_attachments(pool_key.clone(), fingerprint, attachments, async move {
                match adapter.open_session(open_spec, InvokeOpts::default()).await {
                    Ok(WitResult::Ok(session)) => Ok(session),
                    Ok(WitResult::Err(err)) => Err(err),
                    Err(err) => Err(err.to_string()),
                }
            })
            .await
            .map_err(OrchestratorError::Runtime)?;
        let sess = Arc::clone(&handle.session);
        // 暖启成功后立即归还空闲槽位，后续常规回合或其他原生操作可直接复用
        self.warm_pool
            .finish_turn(&pool_key, handle.generation, Instant::now())
            .await;
        Ok(SharedSessionLease::borrowed(sess))
    }

    /// 供需要独占会话与事件流的原生运维操作（`compact` / `rewind`）借出空闲热会话或冷态暖启。
    async fn ensure_exclusive_orchestrator_session(
        &self,
        ctx: &ResolvedOrchestratorRuntime,
    ) -> Result<ExclusiveSessionGuard, OrchestratorError> {
        let flow_id = ctx.flow.flow_id.as_str();
        let rt_id = ctx.runtime_id.as_str();
        if self.is_orchestrator_running(flow_id) {
            return Err(OrchestratorError::Runtime(
                "当前编排会话正在执行回合，请等待回复完成后再执行该操作".into(),
            ));
        }

        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt_id);
        match self.warm_pool.claim_idle_session_for_op(&pool_key) {
            Ok(Some(handle)) => {
                let healthy = matches!(
                    tokio::time::timeout(
                        WARM_HEALTH_TIMEOUT,
                        handle.session.health_check(InvokeOpts::default()),
                    )
                    .await,
                    Ok(Ok(health)) if health.alive && !health.busy
                );
                if healthy {
                    return Ok(ExclusiveSessionGuard {
                        warm_pool: Arc::clone(&self.warm_pool),
                        handle,
                        evict_on_finish: false,
                        finished: false,
                    });
                }
                let _ = self
                    .warm_pool
                    .evict_generation(&pool_key, handle.generation)
                    .await;
            }
            Ok(None) => {}
            Err(busy_msg) => return Err(OrchestratorError::Runtime(busy_msg)),
        }

        // 冷态暖启：必须持有有效原生 vendor_session_id
        let vendor_sid = ctx.vendor_session_id.as_deref().ok_or_else(|| {
            OrchestratorError::Runtime(
                "当前会话尚未建立原生上下文，无法执行该原生操作（请先发送对话后再试）".into(),
            )
        })?;
        let adapter = self
            .zpf_host
            .runtime_adapter(rt_id)
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        let (open_spec, token_id, stage_dir, resources) =
            self.build_warm_resume_open_spec(ctx, vendor_sid)?;
        let fingerprint = compute_stage_fingerprint(&open_spec);
        let attachments = SessionOpenAttachments {
            initial_bound_session_id: Some(vendor_sid.to_string()),
            token_id: Some(token_id),
            stage_dir: Some(stage_dir),
            applied_options: Some(AppliedSessionOptions::from_open_spec(&open_spec)),
            resource_guard: Some(resources),
        };
        let handle = self
            .warm_pool
            .acquire_or_open_with_attachments(pool_key, fingerprint, attachments, async move {
                match adapter.open_session(open_spec, InvokeOpts::default()).await {
                    Ok(WitResult::Ok(session)) => Ok(session),
                    Ok(WitResult::Err(err)) => Err(err),
                    Err(err) => Err(err.to_string()),
                }
            })
            .await
            .map_err(OrchestratorError::Runtime)?;
        // Workflow 冷态只读控制会话用毕必须立即驱逐，绝不留在热池供后续写执行误复用
        let evict_on_finish = !is_plain_chat_workflow_id(&ctx.flow.workflow_id);
        Ok(ExclusiveSessionGuard {
            warm_pool: Arc::clone(&self.warm_pool),
            handle,
            evict_on_finish,
            finished: false,
        })
    }

    /// 写入活跃运行时的 Phase 3A 状态补丁；若遇无 `session_runtime_bindings` 行的遗留会话且已持有
    /// 有效 `vendor_session_id`，先补建/迁移绑定句柄再写入补丁，杜绝静默丢盘。
    fn upsert_or_patch_runtime_handle_v3_state(
        &self,
        ctx: &ResolvedOrchestratorRuntime,
        patch: &RuntimeHandleV3Patch,
    ) -> Result<(), OrchestratorError> {
        let store = self.engine.store();
        let flow_id = ctx.flow.flow_id.as_str();
        let rt_id = ctx.runtime_id.as_str();
        if store
            .update_runtime_handle_v3_state(flow_id, ORCH_SCOPE_KEY, rt_id, patch)?
            .is_some()
        {
            return Ok(());
        }
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt_id);
        let Some(vendor_sid) = ctx
            .vendor_session_id
            .clone()
            .or_else(|| self.warm_pool.live_session_bound_id(&pool_key))
        else {
            return Ok(());
        };
        let now = Utc::now().to_rfc3339();
        let synced_transcript_id = store
            .list_transcript_items(flow_id, Some(ORCH_CHANNEL), None)?
            .into_iter()
            .rev()
            .find(|item| {
                !is_session_boundary_item(item)
                    && !is_runtime_switch_item(item)
                    && (item.role == "human" || item.role == "assistant")
            })
            .map(|item| item.id)
            .unwrap_or(0);
        let mut binding = store
            .get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)?
            .unwrap_or_else(|| SessionRuntimeBindingRecord {
                flow_id: flow_id.to_string(),
                scope_key: ORCH_SCOPE_KEY.to_string(),
                active_runtime_id: Some(rt_id.to_string()),
                active_model_id: ctx.model_id.clone(),
                context_epoch: 1,
                handles: BTreeMap::new(),
                pending_handoff: None,
                updated_at: now.clone(),
            });
        if binding.active_runtime_id.is_none() {
            binding.active_runtime_id = Some(rt_id.to_string());
        }
        if binding.active_model_id.is_none() {
            binding.active_model_id = ctx.model_id.clone();
        }
        binding
            .handles
            .entry(rt_id.to_string())
            .or_insert_with(|| RuntimeHandleEntry {
                vendor_session_id: vendor_sid,
                synced_transcript_id,
                model_id: ctx.model_id.clone(),
                bound_at: now.clone(),
                ..Default::default()
            });
        binding.updated_at = now;
        store.upsert_session_runtime_binding(&binding)?;
        let _ = store.update_runtime_handle_v3_state(flow_id, ORCH_SCOPE_KEY, rt_id, patch)?;
        Ok(())
    }

    /// 同步 `rewind(Stage | Unrevert)` 返回变更的厂商原生 `session_id` 至绑定表与 Flow 记录，返回是否发生变更。
    fn sync_rewound_vendor_session_id(
        &self,
        flow_id: &str,
        rt_id: &str,
        old_sid: Option<&str>,
        new_sid: Option<&str>,
    ) -> Result<bool, OrchestratorError> {
        let Some(fresh_sid) = new_sid else {
            return Ok(false);
        };
        if old_sid == Some(fresh_sid) {
            return Ok(false);
        }
        let store = self.engine.store();
        let now = Utc::now().to_rfc3339();
        if let Some(mut binding) = store.get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)? {
            if let Some(entry) = binding.handles.get_mut(rt_id) {
                entry.vendor_session_id = fresh_sid.to_string();
                entry.bound_at = now.clone();
            }
            binding.updated_at = now;
            store.upsert_session_runtime_binding(&binding)?;
        }
        store.update_flow_orchestrator_session(flow_id, Some(fresh_sid))?;
        if let Ok(Some(existing_sess)) =
            store.latest_agent_session_for_node(flow_id, ORCH_SCOPE_KEY)
        {
            let _ = store.update_agent_session_vendor_id(&existing_sess.run_id, fresh_sid);
        }
        Ok(true)
    }

    /// 1. 读取指定 Flow 编排作用域的完整 Phase 3A 原生状态快照。
    pub fn get_flow_runtime_v3_state(
        &self,
        flow_id: &str,
    ) -> Result<FlowRuntimeV3State, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let binding = store.get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)?;
        let legacy_hint = infer_legacy_handle_for_scope(
            store,
            flow_id,
            ORCH_SCOPE_KEY,
            ORCH_CHANNEL,
            flow.orchestrator_session_id.as_deref(),
        );
        let live_pool_entry = self
            .warm_pool
            .live_sessions_for_flow(flow_id)
            .into_iter()
            .find(|(k, _)| k.channel_scope == ORCH_SCOPE_KEY)
            .map(|(k, _)| k);

        let active_runtime_id = self
            .active_runs
            .active_orchestrator_runtime_id(flow_id)
            .or_else(|| {
                binding
                    .as_ref()
                    .and_then(|b| clean_opt(b.active_runtime_id.as_deref()))
            })
            .or_else(|| live_pool_entry.as_ref().map(|k| k.runtime_id.clone()))
            .or_else(|| {
                legacy_hint
                    .as_ref()
                    .and_then(|h| h.inferred_runtime_id.clone())
            });

        let handle = active_runtime_id
            .as_deref()
            .and_then(|rt| binding.as_ref().and_then(|b| b.handles.get(rt)));
        let live_key = active_runtime_id
            .as_deref()
            .map(|rt| SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt));
        let has_live_warm = live_key
            .as_ref()
            .is_some_and(|k| self.warm_pool.live_session_for_key(k).is_some());
        let vendor_session_id = handle
            .and_then(|h| clean_opt(Some(h.vendor_session_id.as_str())))
            .or_else(|| {
                live_key
                    .as_ref()
                    .and_then(|k| self.warm_pool.live_session_bound_id(k))
            })
            .or_else(|| {
                legacy_hint
                    .as_ref()
                    .filter(|h| h.inferred_runtime_id == active_runtime_id)
                    .and_then(|h| clean_opt(Some(h.vendor_session_id.as_str())))
            });
        let has_native_session = vendor_session_id.is_some() || has_live_warm;

        // 仅在当前存在原生会话与明确活跃运行时时返回当前纪元（`/clear` 边界之后）的检查点，避免旧纪元锚点泄露
        let mut checkpoints_by_transcript = BTreeMap::new();
        let mut checkpoint_ids_by_transcript = BTreeMap::new();
        if has_native_session {
            if let Some(active_rt) = active_runtime_id.as_deref() {
                let all_items = store.list_transcript_items(flow_id, Some(ORCH_CHANNEL), None)?;
                let latest_boundary_id = all_items
                    .iter()
                    .rev()
                    .find(|item| is_session_boundary_item(item))
                    .map(|item| item.id);
                let all_checkpoints =
                    store.list_transcript_checkpoint_map(flow_id, Some(ORCH_CHANNEL))?;
                for (tid, cp) in all_checkpoints {
                    let in_current_epoch = latest_boundary_id.is_none_or(|bid| tid > bid);
                    if in_current_epoch && cp.runtime_id == active_rt {
                        checkpoint_ids_by_transcript.insert(tid, cp.checkpoint_id.clone());
                        checkpoints_by_transcript.insert(tid, cp);
                    }
                }
            }
        }

        Ok(FlowRuntimeV3State {
            flow_id: flow_id.to_string(),
            active_runtime_id,
            vendor_session_id,
            has_native_session,
            context_usage: handle.and_then(|h| h.context_usage.clone()),
            auto_compaction_enabled: handle.and_then(|h| h.auto_compaction_enabled),
            queue_modes: QueueModesSnapshot {
                steering_mode: handle.and_then(|h| h.queue_steering_mode.clone()),
                followup_mode: handle.and_then(|h| h.queue_followup_mode.clone()),
            },
            staged_rewind: handle.and_then(|h| h.staged_rewind.clone()),
            checkpoint_ids_by_transcript,
            checkpoints_by_transcript,
        })
    }

    /// 2. 触发活跃运行时的原生上下文压缩（冷态自动暖启，严格校验 `supports_compact` 与 `supports_compact_instructions`）。
    pub async fn compact_orchestrator_session(
        &self,
        flow_id: &str,
        instructions: Option<String>,
    ) -> Result<(), OrchestratorError> {
        self.compact_orchestrator_session_with_delta(flow_id, instructions, None)
            .await
    }

    /// 带实时增量回调的原生上下文压缩入口，同步转发 `CompactionStatus` / `ContextUsage` 增量并落盘最新上下文占用。
    pub async fn compact_orchestrator_session_with_delta(
        &self,
        flow_id: &str,
        instructions: Option<String>,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<(), OrchestratorError> {
        let clean_inst = clean_opt(instructions.as_deref());
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        if !ctx.capabilities.supports_compact {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持原生上下文压缩",
                ctx.runtime_id
            )));
        }
        if clean_inst.is_some() && !ctx.capabilities.supports_compact_instructions {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持附带自定义指令的上下文压缩",
                ctx.runtime_id
            )));
        }

        let guard = self.ensure_exclusive_orchestrator_session(&ctx).await?;
        let mut event_sub = guard.handle.subscribe_events();
        let mut latest_usage: Option<ContextUsageSnapshot> = None;
        let mut session_ended = false;

        let flow_id_owned = flow_id.to_string();
        let rt_id_owned = ctx.runtime_id.clone();
        let model_id_owned = ctx.model_id.clone();
        let handle_ev = |ev: &AgentEvent,
                         latest_usage: &mut Option<ContextUsageSnapshot>,
                         session_ended: &mut bool| {
            match ev {
                AgentEvent::ContextUsage(snap) => {
                    *latest_usage = Some(snap.clone());
                    if let Some(cb) = &on_delta {
                        let now = Utc::now().to_rfc3339();
                        cb(AgentStreamDelta {
                            flow_id: flow_id_owned.clone(),
                            channel: ORCH_CHANNEL.into(),
                            node_key: ORCH_SCOPE_KEY.into(),
                            role: "context_usage".into(),
                            runtime_id: rt_id_owned.clone(),
                            model_id: model_id_owned.clone(),
                            call_id: None,
                            tool_name: None,
                            tool_input: None,
                            is_error: None,
                            content: serialize_context_usage_delta(snap, &now),
                            subagent_id: None,
                        });
                    }
                }
                AgentEvent::CompactionStatus(st) => {
                    if let Some(cb) = &on_delta {
                        let now = Utc::now().to_rfc3339();
                        cb(AgentStreamDelta {
                            flow_id: flow_id_owned.clone(),
                            channel: ORCH_CHANNEL.into(),
                            node_key: ORCH_SCOPE_KEY.into(),
                            role: "compaction_status".into(),
                            runtime_id: rt_id_owned.clone(),
                            model_id: model_id_owned.clone(),
                            call_id: None,
                            tool_name: None,
                            tool_input: None,
                            is_error: Some(st.phase == CompactionPhase::Failed),
                            content: serialize_compaction_status_delta(st, &now),
                            subagent_id: None,
                        });
                    }
                }
                AgentEvent::SessionEnded(_) => {
                    *session_ended = true;
                }
                _ => {}
            }
        };

        let mut sub_closed = false;
        let compact_res = {
            let compact_fut = tokio::time::timeout(
                NATIVE_COMPACT_TIMEOUT,
                guard
                    .handle
                    .session
                    .compact(clean_inst, InvokeOpts::default()),
            );
            tokio::pin!(compact_fut);
            loop {
                tokio::select! {
                    biased;
                    res = &mut compact_fut => break res,
                    maybe_ev = event_sub.recv(), if !sub_closed => {
                        match maybe_ev {
                            Some(PoolSessionEvent::Event(ev)) => {
                                handle_ev(&ev, &mut latest_usage, &mut session_ended);
                            }
                            Some(PoolSessionEvent::Closed | PoolSessionEvent::StreamError(_)) | None => {
                                sub_closed = true;
                                session_ended = true;
                            }
                        }
                    }
                }
            }
        };

        // 协作式让出执行权以排空多跳内存泵中已发送但尚未落入订阅通道的末尾事件（严禁固定 sleep）
        if !sub_closed {
            for _ in 0..3 {
                tokio::task::yield_now().await;
                while let Ok(pooled) = event_sub.try_recv() {
                    match pooled {
                        PoolSessionEvent::Event(ev) => {
                            handle_ev(&ev, &mut latest_usage, &mut session_ended);
                        }
                        PoolSessionEvent::Closed | PoolSessionEvent::StreamError(_) => {
                            session_ended = true;
                        }
                    }
                }
            }
        }
        drop(event_sub);

        let rpc_failed = matches!(compact_res, Err(_) | Ok(Err(_)));
        let evict = session_ended || guard.handle.is_stream_ended() || rpc_failed;
        guard.finish(evict).await;

        match compact_res {
            Ok(Ok(WitResult::Ok(()))) => {
                if let Some(snap) = latest_usage {
                    let stored = stored_context_usage_from_snapshot(&snap);
                    let patch = RuntimeHandleV3Patch {
                        context_usage: Some(Some(stored)),
                        ..Default::default()
                    };
                    self.upsert_or_patch_runtime_handle_v3_state(&ctx, &patch)?;
                }
                self.notify_flow_updated(flow_id);
                Ok(())
            }
            Ok(Ok(WitResult::Err(err))) => Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => Err(OrchestratorError::Runtime("原生上下文压缩超时".into())),
        }
    }

    /// 3. 切换活跃运行时的原生自动上下文压缩开关并持久化写回 `RuntimeHandleEntry`。
    pub async fn set_orchestrator_auto_compaction(
        &self,
        flow_id: &str,
        enabled: bool,
    ) -> Result<(), OrchestratorError> {
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        if !ctx.capabilities.supports_auto_compaction_toggle {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持原生自动上下文压缩开关",
                ctx.runtime_id
            )));
        }
        let lease = self.ensure_live_orchestrator_session_shared(&ctx).await?;
        let rpc_res = tokio::time::timeout(
            NATIVE_SHORT_RPC_TIMEOUT,
            lease
                .session
                .set_auto_compaction(enabled, InvokeOpts::default()),
        )
        .await;
        lease.release().await;
        match rpc_res {
            Ok(Ok(WitResult::Ok(()))) => {
                let patch = RuntimeHandleV3Patch {
                    auto_compaction_enabled: Some(Some(enabled)),
                    ..Default::default()
                };
                self.upsert_or_patch_runtime_handle_v3_state(&ctx, &patch)?;
                self.notify_flow_updated(flow_id);
                Ok(())
            }
            Ok(Ok(WitResult::Err(err))) => Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => Err(OrchestratorError::Runtime("切换自动上下文压缩开关超时".into())),
        }
    }

    /// 4. 三级能力驱动的原生编排会话回退（严禁降级假回退，支持 `apply` / `stage` / `unrevert` / `commit` 与冷态暖启）。
    pub async fn rewind_orchestrator_turn_v3(
        &self,
        flow_id: &str,
        target_transcript_id: i64,
        revert_files: bool,
        action: RewindAction,
    ) -> Result<RewindOrchestratorOutcome, OrchestratorError> {
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        let rt_id = ctx.runtime_id.as_str();

        // 1. 强校验能力分级（不满足时零修改数据库、不中止运行中任务）
        match ctx.capabilities.rewind {
            RewindSupport::None => {
                return Err(OrchestratorError::Runtime(format!(
                    "运行时 `{rt_id}` 不支持原生会话回退（rewind=none），拒绝降级删除本地历史"
                )));
            }
            RewindSupport::HistoryOnly => {
                if revert_files {
                    return Err(OrchestratorError::Runtime(format!(
                        "运行时 `{rt_id}` 仅支持回退会话历史（history-only），不支持回滚磁盘文件"
                    )));
                }
                if action != RewindAction::Apply {
                    return Err(OrchestratorError::Runtime(format!(
                        "运行时 `{rt_id}` 不支持两阶段回退动作 `{}`",
                        rewind_action_str(action)
                    )));
                }
            }
            RewindSupport::HistoryAndFiles => {
                if action != RewindAction::Apply && !ctx.capabilities.supports_staged_rewind {
                    return Err(OrchestratorError::Runtime(format!(
                        "运行时 `{rt_id}` 不支持两阶段暂存回退动作 `{}`",
                        rewind_action_str(action)
                    )));
                }
            }
        }

        let store = self.engine.store();
        let all_items = store.list_transcript_items(flow_id, Some(ORCH_CHANNEL), None)?;

        // 2. 依据动作校验目标记录与原生回滚锚点 / 暂存态
        let latest_boundary_id = all_items
            .iter()
            .rev()
            .find(|item| is_session_boundary_item(item))
            .map(|item| item.id);
        let (effective_target_id, effective_revert_files, checkpoint_opt, checkpoint_id_for_stage) =
            match action {
                RewindAction::Apply | RewindAction::Stage => {
                    let target = store.get_transcript_item(target_transcript_id)?;
                    if target.flow_id != flow_id || target.channel != ORCH_CHANNEL {
                        return Err(OrchestratorError::Runtime(format!(
                            "目标对话记录 `{target_transcript_id}` 不属于工作流 `{flow_id}` 的编排会话"
                        )));
                    }
                    if let Some(boundary_id) = latest_boundary_id {
                        if target_transcript_id <= boundary_id {
                            return Err(OrchestratorError::Runtime(
                                "无法跨越 `/clear` 新会话边界回退更早纪元的对话记录".into(),
                            ));
                        }
                    }
                    let cp = self
                        .resolve_checkpoint_for_transcript(&all_items, &target, rt_id)?
                        .ok_or_else(|| {
                            OrchestratorError::Runtime(
                                "该历史轮次缺少原生回滚锚点，无法执行原生回退".into(),
                            )
                        })?;
                    let cp_id = cp.checkpoint_id.clone();
                    (
                        target_transcript_id,
                        revert_files,
                        Some(stored_checkpoint_to_wit(&cp)),
                        Some(cp_id),
                    )
                }
                RewindAction::Unrevert | RewindAction::Commit => {
                    let staged = ctx
                        .binding
                        .as_ref()
                        .and_then(|b| b.handles.get(rt_id))
                        .and_then(|h| h.staged_rewind.clone())
                        .ok_or_else(|| {
                            OrchestratorError::Runtime("当前会话不存在已暂存的回退状态".into())
                        })?;
                    (
                        staged.target_transcript_id,
                        staged.revert_files,
                        None,
                        Some(staged.checkpoint_id),
                    )
                }
            };

        // 3. 确认原生会话句柄或存活会话存在后再中止运行中回合，避免无会话时误停其他任务
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt_id);
        let has_live_or_bound = self.active_runs.active_orchestrator_session(flow_id).is_some()
            || self.warm_pool.live_session_for_key(&pool_key).is_some()
            || ctx.vendor_session_id.is_some();
        if !has_live_or_bound {
            return Err(OrchestratorError::Runtime(
                "当前会话尚未建立原生上下文，无法执行原生回退".into(),
            ));
        }

        if self.active_runs.is_busy(flow_id) {
            let _ = self.interrupt_flow(flow_id).await?;
            // 同步驱逐被中止回合在热池中尚未完全退出的 busy 槽位，避免紧随其后的暖启命中竞态误报忙碌
            let mut evict_rt = HashSet::new();
            evict_rt.insert(rt_id.to_string());
            let _ = self
                .warm_pool
                .close_scope_runtimes(flow_id, ORCH_SCOPE_KEY, &evict_rt)
                .await;
        }

        // 4. 获取或冷态暖启独占会话并调用底层原生 `session.rewind`
        let guard = self.ensure_exclusive_orchestrator_session(&ctx).await?;
        let req = RewindRequest {
            action,
            checkpoint: checkpoint_opt,
            revert_files: effective_revert_files,
        };
        let rewind_call = tokio::time::timeout(
            NATIVE_MEDIUM_RPC_TIMEOUT,
            guard.handle.session.rewind(req, InvokeOpts::default()),
        )
        .await;

        let rewind_res = match rewind_call {
            Ok(Ok(WitResult::Ok(res))) => res,
            Ok(Ok(WitResult::Err(err))) => {
                let evict = guard.handle.is_stream_ended();
                guard.finish(evict).await;
                return Err(OrchestratorError::Runtime(err));
            }
            Ok(Err(err)) => {
                guard.finish(true).await;
                return Err(OrchestratorError::Runtime(err.to_string()));
            }
            Err(_) => {
                guard.finish(true).await;
                return Err(OrchestratorError::Runtime("原生会话回退超时".into()));
            }
        };

        let new_sid = clean_opt(rewind_res.new_session_id.as_deref());
        let old_sid = ctx.vendor_session_id.clone();

        // 5. 按动作落盘状态（stage / unrevert 不删除 transcript，apply / commit 正式裁剪）
        match action {
            RewindAction::Stage => {
                let staged_state = StagedRewindState {
                    target_transcript_id: effective_target_id,
                    checkpoint_id: checkpoint_id_for_stage.unwrap_or_default(),
                    revert_files: effective_revert_files,
                    staged_at: Utc::now().to_rfc3339(),
                };
                let patch = RuntimeHandleV3Patch {
                    staged_rewind: Some(Some(staged_state.clone())),
                    ..Default::default()
                };
                self.upsert_or_patch_runtime_handle_v3_state(&ctx, &patch)?;
                let sid_changed = self.sync_rewound_vendor_session_id(
                    flow_id,
                    rt_id,
                    old_sid.as_deref(),
                    new_sid.as_deref(),
                )?;
                let evict = sid_changed || guard.handle.is_stream_ended();
                guard.finish(evict).await;
                self.notify_flow_updated(flow_id);
                Ok(RewindOrchestratorOutcome {
                    flow_id: flow_id.to_string(),
                    action: rewind_action_str(action).into(),
                    target_transcript_id: effective_target_id,
                    deleted_transcript_count: 0,
                    deleted_turn_diff_count: 0,
                    new_session_id: new_sid,
                    files_reverted: rewind_res.files_reverted,
                    staged: true,
                    reverted_files: rewind_res.reverted_files,
                    summary: rewind_res.summary,
                    staged_rewind: Some(staged_state),
                })
            }
            RewindAction::Unrevert => {
                let patch = RuntimeHandleV3Patch {
                    staged_rewind: Some(None),
                    ..Default::default()
                };
                self.upsert_or_patch_runtime_handle_v3_state(&ctx, &patch)?;
                let sid_changed = self.sync_rewound_vendor_session_id(
                    flow_id,
                    rt_id,
                    old_sid.as_deref(),
                    new_sid.as_deref(),
                )?;
                let evict = sid_changed || guard.handle.is_stream_ended();
                guard.finish(evict).await;
                self.notify_flow_updated(flow_id);
                Ok(RewindOrchestratorOutcome {
                    flow_id: flow_id.to_string(),
                    action: rewind_action_str(action).into(),
                    target_transcript_id: effective_target_id,
                    deleted_transcript_count: 0,
                    deleted_turn_diff_count: 0,
                    new_session_id: new_sid,
                    files_reverted: rewind_res.files_reverted,
                    staged: false,
                    reverted_files: rewind_res.reverted_files,
                    summary: rewind_res.summary,
                    staged_rewind: None,
                })
            }
            RewindAction::Apply | RewindAction::Commit => {
                // 紧邻回退目标之前的连续运行时切换分割线属于被回退的回合，应随之一并移除
                let delete_from_id = all_items
                    .iter()
                    .filter(|item| item.id < effective_target_id)
                    .rev()
                    .take_while(|item| is_runtime_switch_item(item))
                    .last()
                    .map(|item| item.id)
                    .unwrap_or(effective_target_id);

                let tainted_runtimes: HashSet<String> = all_items
                    .iter()
                    .filter(|item| {
                        item.id >= delete_from_id
                            && !is_runtime_switch_item(item)
                            && !is_session_boundary_item(item)
                    })
                    .filter_map(|item| clean_opt(item.runtime_id.as_deref()))
                    .collect();

                // 同时收集 turn_id 与 checkpoint_id（如 Codex 服务端 turnId 存于 checkpoint_id），
                // 确保保留轮次受保护且失效轮次 diff 被精准清理。
                let retained_turn_ids: HashSet<String> = all_items
                    .iter()
                    .filter(|item| item.id < delete_from_id)
                    .filter_map(extract_checkpoint_from_item)
                    .flat_map(|cp| [cp.turn_id, cp.checkpoint_id])
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();

                let deleted_turn_ids: Vec<String> = all_items
                    .iter()
                    .filter(|item| item.id >= delete_from_id)
                    .filter_map(extract_checkpoint_from_item)
                    .flat_map(|cp| [cp.turn_id, cp.checkpoint_id])
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty() && !retained_turn_ids.contains(t))
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();

                let earliest_deleted_ts = all_items
                    .iter()
                    .find(|item| item.id >= delete_from_id)
                    .map(|item| item.created_at.clone());

                let deleted_transcripts =
                    store.delete_transcript_items_from(flow_id, ORCH_CHANNEL, delete_from_id)?;

                let remaining_items =
                    store.list_transcript_items(flow_id, Some(ORCH_CHANNEL), None)?;
                let epoch_start = remaining_items
                    .iter()
                    .rposition(is_session_boundary_item)
                    .map(|idx| idx + 1)
                    .unwrap_or(0);
                let last_remaining = remaining_items[epoch_start..].iter().rev().find(|item| {
                    !is_session_boundary_item(item)
                        && !is_runtime_switch_item(item)
                        && (item.role == "assistant" || item.role == "human")
                });

                // 精准清理失效 turn_diffs（全部清空或按 turn_id + 时间戳下界双轨清理，保护更早轮次快照）
                let deleted_turn_diffs = if last_remaining.is_none() {
                    store.delete_turn_diffs_for_scope(flow_id, ORCH_SCOPE_KEY)?
                } else {
                    let mut removed = store.delete_turn_diffs_by_turn_ids(
                        flow_id,
                        ORCH_SCOPE_KEY,
                        &deleted_turn_ids,
                    )?;
                    if let Some(ref since_ts) = earliest_deleted_ts {
                        let extra_ids: Vec<String> = store
                            .list_turn_diffs(flow_id, Some(ORCH_SCOPE_KEY))?
                            .into_iter()
                            .filter(|d| !retained_turn_ids.contains(&d.turn_id))
                            .filter(|d| is_ts_gte(&d.updated_at, since_ts))
                            .map(|d| d.turn_id)
                            .collect();
                        if !extra_ids.is_empty() {
                            removed += store.delete_turn_diffs_by_turn_ids(
                                flow_id,
                                ORCH_SCOPE_KEY,
                                &extra_ids,
                            )?;
                        }
                    }
                    removed
                };

                // 按剩余历史精确更新 session_runtime_binding、flows.orchestrator_session_id 与热池状态
                let last_remaining_rt =
                    last_remaining.and_then(|i| clean_opt(i.runtime_id.as_deref()));
                let last_remaining_model =
                    last_remaining.and_then(|i| clean_opt(i.model_id.as_deref()));
                let last_remaining_id = last_remaining.map(|i| i.id).unwrap_or(0);

                let (next_orchestrator_sid, evict_current_warm, close_other_runtimes) =
                    if last_remaining_rt.as_deref() == Some(rt_id) {
                        // 同一运行时内回退：保留并原地刷新当前运行时句柄，仅清理其他受污染运行时
                        let mut other_tainted = tainted_runtimes.clone();
                        other_tainted.remove(rt_id);
                        let existing =
                            store.get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)?;
                        let prev_entry = existing
                            .as_ref()
                            .and_then(|b| b.handles.get(rt_id))
                            .cloned();
                        let mut next_binding = apply_prune_handles_on_revert(
                            existing,
                            flow_id,
                            ORCH_SCOPE_KEY,
                            delete_from_id,
                            &other_tainted,
                            Some(rt_id.to_string()),
                            last_remaining_model.clone(),
                        );
                        let effective_sid = new_sid
                            .clone()
                            .or_else(|| {
                                prev_entry
                                    .as_ref()
                                    .and_then(|h| clean_opt(Some(h.vendor_session_id.as_str())))
                            })
                            .or_else(|| old_sid.clone())
                            .unwrap_or_default();
                        let mut entry = prev_entry.unwrap_or_default();
                        entry.vendor_session_id = effective_sid.clone();
                        entry.synced_transcript_id = last_remaining_id;
                        entry.model_id = last_remaining_model.or(entry.model_id);
                        entry.bound_at = Utc::now().to_rfc3339();
                        // 回退后原有未来轮次的上下文占用水位与输入 token 均已过期，必须清空避免误导界面及 70% Delta 判定
                        entry.context_usage = None;
                        entry.last_input_tokens = None;
                        entry.staged_rewind = None;
                        if !effective_sid.is_empty() {
                            next_binding.handles.insert(rt_id.to_string(), entry);
                        }
                        store.upsert_session_runtime_binding(&next_binding)?;
                        let sid_changed = new_sid
                            .as_deref()
                            .is_some_and(|n| old_sid.as_deref() != Some(n));
                        (
                            clean_opt(Some(effective_sid.as_str())),
                            sid_changed || guard.handle.is_stream_ended(),
                            other_tainted,
                        )
                    } else if last_remaining_rt.is_none() && new_sid.is_some() {
                        // 回退到首轮前但运行时显式返回了新的原生会话 ID：原地刷新新句柄并清空过期水位与 staged_rewind
                        let fresh_sid = new_sid.clone().unwrap_or_default();
                        let mut binding = store
                            .get_session_runtime_binding(flow_id, ORCH_SCOPE_KEY)?
                            .unwrap_or_else(|| SessionRuntimeBindingRecord {
                                flow_id: flow_id.to_string(),
                                scope_key: ORCH_SCOPE_KEY.to_string(),
                                active_runtime_id: Some(rt_id.to_string()),
                                active_model_id: ctx.model_id.clone(),
                                context_epoch: 1,
                                handles: BTreeMap::new(),
                                pending_handoff: None,
                                updated_at: Utc::now().to_rfc3339(),
                            });
                        let mut entry = binding.handles.remove(rt_id).unwrap_or_default();
                        binding.handles.clear();
                        entry.vendor_session_id = fresh_sid.clone();
                        entry.synced_transcript_id = 0;
                        entry.bound_at = Utc::now().to_rfc3339();
                        entry.context_usage = None;
                        entry.last_input_tokens = None;
                        entry.staged_rewind = None;
                        binding.active_runtime_id = Some(rt_id.to_string());
                        binding.handles.insert(rt_id.to_string(), entry);
                        binding.pending_handoff = None;
                        binding.updated_at = Utc::now().to_rfc3339();
                        store.upsert_session_runtime_binding(&binding)?;
                        let mut other_tainted = tainted_runtimes.clone();
                        other_tainted.remove(rt_id);
                        (Some(fresh_sid), true, other_tainted)
                    } else {
                        // 回退跨越运行时切换边界或彻底清空当前纪元：复用既有精准修剪逻辑
                        let retained_sid = sync_orchestrator_binding_active_runtime_from_transcript(
                            store,
                            flow_id,
                            delete_from_id,
                            &tainted_runtimes,
                        )?;
                        let mut other_tainted = tainted_runtimes.clone();
                        other_tainted.remove(rt_id);
                        (retained_sid, true, other_tainted)
                    };

                store.update_flow_orchestrator_session(flow_id, next_orchestrator_sid.as_deref())?;
                if let Ok(Some(existing_sess)) =
                    store.latest_agent_session_for_node(flow_id, ORCH_SCOPE_KEY)
                {
                    if let Some(ref sid) = next_orchestrator_sid {
                        let _ = store.update_agent_session_vendor_id(&existing_sess.run_id, sid);
                    } else {
                        let _ = store.clear_agent_session_vendor_id(&existing_sess.run_id);
                    }
                }
                remove_scope_handoff_snapshot(flow_id, ORCH_SCOPE_KEY);

                guard.finish(evict_current_warm).await;
                if !close_other_runtimes.is_empty() {
                    let _ = self
                        .warm_pool
                        .close_scope_runtimes(flow_id, ORCH_SCOPE_KEY, &close_other_runtimes)
                        .await;
                }
                self.notify_flow_updated(flow_id);

                Ok(RewindOrchestratorOutcome {
                    flow_id: flow_id.to_string(),
                    action: rewind_action_str(action).into(),
                    target_transcript_id: effective_target_id,
                    deleted_transcript_count: deleted_transcripts,
                    deleted_turn_diff_count: deleted_turn_diffs,
                    new_session_id: new_sid,
                    files_reverted: rewind_res.files_reverted,
                    staged: false,
                    reverted_files: rewind_res.reverted_files,
                    summary: rewind_res.summary,
                    staged_rewind: None,
                })
            }
        }
    }

    /// 5. 原生编排会话分叉（同时支持 Workflow 编排对话与 PlainChat；`supports_fork=false` 时严格拒绝）。
    pub async fn fork_orchestrator_turn_v3(
        &self,
        flow_id: &str,
        target_transcript_id: i64,
        new_title: Option<String>,
    ) -> Result<ForkOrchestratorOutcome, OrchestratorError> {
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        let rt_id = ctx.runtime_id.as_str();
        if !ctx.capabilities.supports_fork {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{rt_id}` 不支持原生会话分叉（supports_fork=false）"
            )));
        }

        let store = self.engine.store();
        let target = store.get_transcript_item(target_transcript_id)?;
        if target.flow_id != flow_id || target.channel != ORCH_CHANNEL {
            return Err(OrchestratorError::Runtime(format!(
                "目标对话记录 `{target_transcript_id}` 不属于工作流 `{flow_id}` 的编排会话"
            )));
        }

        let all_items = store.list_transcript_items(flow_id, Some(ORCH_CHANNEL), None)?;
        if let Some(boundary_id) = all_items
            .iter()
            .rev()
            .find(|item| is_session_boundary_item(item))
            .map(|item| item.id)
        {
            if target_transcript_id <= boundary_id {
                return Err(OrchestratorError::Runtime(
                    "无法跨越 `/clear` 新会话边界分叉更早纪元的对话记录".into(),
                ));
            }
        }
        let has_later_turns = all_items.iter().any(|item| {
            item.id > target_transcript_id
                && !is_runtime_switch_item(item)
                && !is_session_boundary_item(item)
                && (item.role == "human" || item.role == "assistant")
        });
        let at_checkpoint = if has_later_turns {
            // 历史点分叉必须解析到有效原生锚点，绝不允许静默降级为全量分叉；
            // 采用「在此锚点之前截断」语义的运行时取第一个后续轮次锚点，其余包含式运行时取目标轮次锚点。
            let resolved_cp = if uses_exclusive_fork_checkpoint(rt_id, &ctx.adapter_id) {
                self.resolve_next_turn_checkpoint(&all_items, &target, rt_id)?
            } else {
                self.resolve_checkpoint_for_transcript(&all_items, &target, rt_id)?
            };
            let cp = resolved_cp.ok_or_else(|| {
                OrchestratorError::Runtime("该历史轮次缺少原生分叉锚点，无法按历史点分叉".into())
            })?;
            Some(stored_checkpoint_to_wit(&cp))
        } else {
            None
        };

        let lease = self.ensure_live_orchestrator_session_shared(&ctx).await?;
        let fork_call = tokio::time::timeout(
            NATIVE_MEDIUM_RPC_TIMEOUT,
            lease.session.fork(
                ForkRequest {
                    at_checkpoint,
                    ephemeral: false,
                    model_override: None,
                },
                InvokeOpts::default(),
            ),
        )
        .await;
        lease.release().await;
        let fork_res = match fork_call {
            Ok(Ok(WitResult::Ok(res))) => res,
            Ok(Ok(WitResult::Err(err))) => return Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => return Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => return Err(OrchestratorError::Runtime("原生会话分叉超时".into())),
        };

        let new_session_id = clean_opt(Some(fork_res.session_id.as_str())).ok_or_else(|| {
            OrchestratorError::Runtime(format!("运行时 `{rt_id}` 分叉返回了空的 session_id"))
        })?;

        let source_items: Vec<TranscriptItemRecord> = all_items
            .into_iter()
            .filter(|t| t.id <= target_transcript_id)
            .collect();

        let branch_title = resolve_fork_title(&ctx.flow, new_title);
        let mut forked_inputs: serde_json::Value =
            serde_json::from_str(&ctx.flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        if !forked_inputs.is_object() {
            forked_inputs = serde_json::json!({});
        }
        if let Some(obj) = forked_inputs.as_object_mut() {
            obj.insert("forked_from_flow_id".into(), serde_json::json!(flow_id));
            obj.insert(
                "forked_from_turn_id".into(),
                serde_json::json!(target_transcript_id),
            );
            if let Some(ref title) = branch_title {
                let mut updated_key = false;
                for key in ["user_request", "requirement", "bug_report"] {
                    if obj.contains_key(key) {
                        obj.insert(key.into(), serde_json::json!(title));
                        updated_key = true;
                        break;
                    }
                }
                if !updated_key {
                    obj.insert("user_request".into(), serde_json::json!(title));
                }
            }
        }

        let new_flow_id = format!(
            "{}-br-{}",
            Utc::now().format("%Y%m%d"),
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );
        let now = Utc::now().to_rfc3339();
        let is_plain = is_plain_chat_workflow_id(&ctx.flow.workflow_id);

        if is_plain {
            let new_flow = FlowRecord {
                flow_id: new_flow_id.clone(),
                workspace_id: ctx.flow.workspace_id.clone(),
                workflow_id: ctx.flow.workflow_id.clone(),
                workflow_name: ctx.flow.workflow_name.clone(),
                workflow_version: ctx.flow.workflow_version.clone(),
                status: "running".to_string(),
                workflow_yaml: ctx.flow.workflow_yaml.clone(),
                inputs_json: forked_inputs.to_string(),
                session_title: branch_title.clone(),
                orchestrator_session_id: Some(new_session_id.clone()),
                worktree_path: ctx.flow.worktree_path.clone(),
                worktree_branch: ctx.flow.worktree_branch.clone(),
                worktree_base: ctx.flow.worktree_base.clone(),
                worktree_state: ctx.flow.worktree_state.clone(),
                permission_mode: ctx.flow.permission_mode.clone(),
                interaction_mode: ctx.flow.interaction_mode.clone(),
                reasoning_effort: ctx.flow.reasoning_effort.clone(),
                extra_options: ctx.flow.extra_options.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
                ..Default::default()
            };
            store.insert_flow(&new_flow)?;
        } else {
            let created = self
                .engine
                .create_flow(&new_flow_id, &ctx.flow.workflow_yaml, forked_inputs)?;
            if let Some(pkg_root) = self.engine.flow_package_root(flow_id) {
                let _ = self.engine.attach_flow_package(&created.flow_id, &pkg_root);
            }
            store.update_flow_runtime_options_full(
                &created.flow_id,
                ctx.flow.permission_mode.as_deref(),
                Some(&ctx.flow.interaction_mode),
                ctx.flow.reasoning_effort.as_deref(),
                Some(&ctx.flow.extra_options),
            )?;
            if let Some(ref title) = branch_title {
                let _ = store.update_flow_session_title(&created.flow_id, Some(title));
            }
            if !source_items.is_empty() {
                let _ = self.engine.begin_flow(&created.flow_id);
            }
            store.update_flow_orchestrator_session(&created.flow_id, Some(&new_session_id))?;
        }

        // 复制截至目标轮次的编排对话记录与金库附件文件
        let vault = self.engine.vault();
        let mut copied_attachment_count = 0usize;
        let mut last_copied_transcript_id = 0i64;
        for item in &source_items {
            let meta_val: serde_json::Value = serde_json::from_str(&item.metadata_json)
                .unwrap_or_else(|_| serde_json::json!({}));
            if let Some(atts) = meta_val.get("attachments").and_then(|v| v.as_array()) {
                for att in atts {
                    if let Some(rel) = att.get("relative_path").and_then(|v| v.as_str()) {
                        let norm_rel = rel.trim().replace('\\', "/");
                        if norm_rel.starts_with("attachments/")
                            && !norm_rel.contains("..")
                            && !norm_rel.starts_with('/')
                        {
                            let src_truth = vault.truth_flow_dir(flow_id).join(&norm_rel);
                            let src_mirror = vault.flow_dir(flow_id).join(&norm_rel);
                            let bytes = if src_truth.is_file() {
                                fs::read(&src_truth).ok()
                            } else if src_mirror.is_file() {
                                fs::read(&src_mirror).ok()
                            } else {
                                None
                            };
                            if let Some(b) = bytes {
                                if vault.write_managed_file(&new_flow_id, &norm_rel, &b).is_ok() {
                                    copied_attachment_count += 1;
                                }
                            }
                        }
                    }
                }
            }
            let copied = store.append_transcript_item(&NewTranscriptItem {
                flow_id: &new_flow_id,
                channel: &item.channel,
                node_key: item.node_key.as_deref(),
                attempt: item.attempt,
                role: &item.role,
                runtime_id: item.runtime_id.as_deref(),
                model_id: item.model_id.as_deref(),
                content: &item.content,
                metadata: meta_val,
            })?;
            last_copied_transcript_id = copied.id;
        }

        // 将新分叉出的厂商原生 session_id 写入新 Flow 的 session_runtime_binding，开局即可原生续聊；
        // 从历史轮次分叉时清空旧末尾的 context_usage 与 last_input_tokens，避免新分支展示陈旧用量。
        let src_handle = ctx.binding.as_ref().and_then(|b| b.handles.get(rt_id));
        let inherit_usage = !has_later_turns;
        let mut new_handles = BTreeMap::new();
        new_handles.insert(
            rt_id.to_string(),
            RuntimeHandleEntry {
                vendor_session_id: new_session_id.clone(),
                synced_transcript_id: last_copied_transcript_id,
                model_id: ctx.model_id.clone(),
                bound_at: now.clone(),
                last_input_tokens: inherit_usage
                    .then(|| src_handle.and_then(|h| h.last_input_tokens))
                    .flatten(),
                account_fingerprint: src_handle.and_then(|h| h.account_fingerprint.clone()),
                agent_id: src_handle.and_then(|h| h.agent_id.clone()),
                context_usage: inherit_usage
                    .then(|| src_handle.and_then(|h| h.context_usage.clone()))
                    .flatten(),
                auto_compaction_enabled: src_handle.and_then(|h| h.auto_compaction_enabled),
                queue_steering_mode: src_handle.and_then(|h| h.queue_steering_mode.clone()),
                queue_followup_mode: src_handle.and_then(|h| h.queue_followup_mode.clone()),
                staged_rewind: None,
            },
        );
        store.upsert_session_runtime_binding(&SessionRuntimeBindingRecord {
            flow_id: new_flow_id.clone(),
            scope_key: ORCH_SCOPE_KEY.to_string(),
            active_runtime_id: Some(rt_id.to_string()),
            active_model_id: ctx.model_id.clone(),
            context_epoch: 1,
            handles: new_handles,
            pending_handoff: None,
            updated_at: now,
        })?;
        store.update_flow_orchestrator_session(&new_flow_id, Some(&new_session_id))?;

        if !is_plain {
            let _ = vault.refresh_flow_docs(&new_flow_id);
        }
        let refreshed_flow = store.get_flow(&new_flow_id)?;
        self.notify_flow_updated(&new_flow_id);

        Ok(ForkOrchestratorOutcome {
            source_flow_id: flow_id.to_string(),
            target_transcript_id,
            flow: refreshed_flow,
            runtime_id: rt_id.to_string(),
            new_session_id,
            copied_transcript_count: source_items.len(),
            copied_attachment_count,
        })
    }

    /// 6. 原生 `/btw` 支线问答（`Native` 直调与 `EphemeralFork` 临时只读分叉双路线，严格零污染主会话）。
    pub async fn ask_side_question(
        &self,
        flow_id: &str,
        question: String,
        history: Vec<SideQuestionTurn>,
    ) -> Result<SideQuestionOutcome, OrchestratorError> {
        let trimmed_q = question.trim();
        if trimmed_q.is_empty() {
            return Err(OrchestratorError::Runtime("支线问题不能为空".into()));
        }

        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        let rt_id = ctx.runtime_id.as_str();

        match ctx.capabilities.side_question {
            SideQuestionMode::None => Err(OrchestratorError::Runtime(format!(
                "运行时 `{rt_id}` 不支持 `/btw` 支线问答"
            ))),
            SideQuestionMode::Native => {
                // 主轮次运行中也可并发直调，绝不写入主会话 DB 或广播主会话变更
                let lease = self.ensure_live_orchestrator_session_shared(&ctx).await?;
                let rpc_res = tokio::time::timeout(
                    NATIVE_SIDE_QUESTION_TIMEOUT,
                    lease.session.ask_side_question(
                        SideQuestionRequest {
                            question: trimmed_q.to_string(),
                            history,
                        },
                        InvokeOpts::default(),
                    ),
                )
                .await;
                lease.release().await;
                let res = match rpc_res {
                    Ok(Ok(WitResult::Ok(ans))) => ans,
                    Ok(Ok(WitResult::Err(err))) => return Err(OrchestratorError::Runtime(err)),
                    Ok(Err(err)) => return Err(OrchestratorError::Runtime(err.to_string())),
                    Err(_) => return Err(OrchestratorError::Runtime("原生支线问答超时".into())),
                };
                Ok(SideQuestionOutcome {
                    flow_id: flow_id.to_string(),
                    runtime_id: rt_id.to_string(),
                    route: "native".to_string(),
                    answer: res.answer,
                    model_id: res.model_id,
                })
            }
            SideQuestionMode::EphemeralFork => {
                if !ctx.capabilities.supports_fork {
                    return Err(OrchestratorError::Runtime(format!(
                        "运行时 `{rt_id}` 声明了 ephemeral-fork 支线模式但未启用原生 fork 能力"
                    )));
                }
                let main_lease = self.ensure_live_orchestrator_session_shared(&ctx).await?;
                let fork_call = tokio::time::timeout(
                    NATIVE_MEDIUM_RPC_TIMEOUT,
                    main_lease.session.fork(
                        ForkRequest {
                            at_checkpoint: None,
                            ephemeral: true,
                            model_override: None,
                        },
                        InvokeOpts::default(),
                    ),
                )
                .await;
                main_lease.release().await;
                let fork_res = match fork_call {
                    Ok(Ok(WitResult::Ok(res))) => res,
                    Ok(Ok(WitResult::Err(err))) => return Err(OrchestratorError::Runtime(err)),
                    Ok(Err(err)) => return Err(OrchestratorError::Runtime(err.to_string())),
                    Err(_) => return Err(OrchestratorError::Runtime("创建临时支线分叉超时".into())),
                };
                let ephemeral_sid =
                    clean_opt(Some(fork_res.session_id.as_str())).ok_or_else(|| {
                        OrchestratorError::Runtime("临时支线分叉未返回有效的 session_id".into())
                    })?;

                let adapter = self
                    .zpf_host
                    .runtime_adapter(rt_id)
                    .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

                let stage_dir = std::env::temp_dir().join(format!(
                    "zf-btw-ephemeral-{}",
                    &uuid::Uuid::new_v4().simple().to_string()[..12]
                ));
                fs::create_dir_all(&stage_dir).map_err(|e| {
                    OrchestratorError::Runtime(format!("创建支线问答隔离暂存目录失败: {e}"))
                })?;
                let _stage_guard = TempStageDirGuard(stage_dir.clone());

                let workdir =
                    Self::resolve_flow_workdir_from_record(self.engine.workspace_root(), &ctx.flow);
                let zf_bin = crate::execenv::resolve_zf_binary(self.engine.template_root());
                let env: Vec<EnvPair> = ctx
                    .runtime_cfg
                    .as_ref()
                    .map(|c| {
                        c.env
                            .iter()
                            .map(|(k, v)| EnvPair {
                                key: k.clone(),
                                value: v.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let open_spec = SessionOpenSpec {
                    cwd: workdir.display().to_string(),
                    stage_dir: stage_dir.display().to_string(),
                    model: ctx.model_id.clone().unwrap_or_default(),
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: InteractionMode::Default,
                    extra_options: Vec::new(),
                    binary_path: ctx
                        .runtime_cfg
                        .as_ref()
                        .and_then(|c| c.binary_path.clone()),
                    extra_args: ctx
                        .runtime_cfg
                        .as_ref()
                        .map(|c| c.extra_args.clone())
                        .unwrap_or_default(),
                    system_prompt: "你正在 ZeroFlow 的临时只读支线问答（/btw）中回复用户问题。严禁调用任何工具、严禁修改文件或执行命令，仅基于已有对话上下文直接给出简洁准确的文字回答。".into(),
                    env,
                    mcp_servers: Vec::new(),
                    hooks: Vec::new(),
                    skill_roots: Vec::new(),
                    tool_policy: ToolPolicySpec {
                        allow_shell: false,
                        allow_file_write: false,
                        allowed_tools: Vec::new(),
                        disallowed_tools: vec!["*".to_string()],
                        zf_bin_path: zf_bin,
                    },
                    resume_session_id: Some(ephemeral_sid),
                };
                let turn_req = TurnRequest {
                    prompt: build_side_question_prompt(trimmed_q, &history),
                    attachments: Vec::new(),
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                };

                // 不入热池，由 run_ephemeral_single_turn 在所有退出路径（成功/失败/超时/取消）保证 close()
                let total_deadline = tokio::time::Instant::now() + NATIVE_SIDE_QUESTION_TIMEOUT;
                let out = run_ephemeral_single_turn(
                    &adapter,
                    open_spec,
                    turn_req,
                    NATIVE_MEDIUM_RPC_TIMEOUT,
                    total_deadline,
                )
                .await
                .map_err(OrchestratorError::Runtime)?
                .ok_or_else(|| OrchestratorError::Runtime("临时支线问答超时未完成".into()))?;

                if let Some(err) = out.runtime_failure {
                    return Err(OrchestratorError::Runtime(err));
                }
                let answer = if !out.text.trim().is_empty() {
                    out.text
                } else {
                    out.final_summary.unwrap_or_default()
                };
                Ok(SideQuestionOutcome {
                    flow_id: flow_id.to_string(),
                    runtime_id: rt_id.to_string(),
                    route: "ephemeral-fork".to_string(),
                    answer,
                    model_id: ctx.model_id,
                })
            }
        }
    }

    /// 内部共享：按 Workflow 物理锁规则获取原生跟进队列投递所需会话租约（仅在校验通过后返回）。
    async fn acquire_native_followup_lease(
        &self,
        ctx: &ResolvedOrchestratorRuntime,
    ) -> Result<SharedSessionLease, OrchestratorError> {
        let flow_id = ctx.flow.flow_id.as_str();
        if is_plain_chat_workflow_id(&ctx.flow.workflow_id) {
            return self.ensure_live_orchestrator_session_shared(ctx).await;
        }
        let rt_id = ctx.runtime_id.as_str();
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, rt_id);
        let live_sess = if let Some((active_ref, active_rt)) =
            self.active_runs.active_orchestrator_session(flow_id)
        {
            (active_rt == rt_id).then_some(active_ref.session)
        } else {
            None
        };
        let live_sess = match live_sess {
            Some(s) => Some(s),
            None => match self.warm_pool.live_session_for_key(&pool_key) {
                Some((sess, generation)) => {
                    let alive = matches!(
                        tokio::time::timeout(
                            WARM_HEALTH_TIMEOUT,
                            sess.health_check(InvokeOpts::default()),
                        )
                        .await,
                        Ok(Ok(health)) if health.alive
                    );
                    if alive {
                        Some(sess)
                    } else {
                        let _ = self.warm_pool.evict_generation(&pool_key, generation).await;
                        None
                    }
                }
                None => None,
            },
        };
        let sess = live_sess.ok_or_else(|| {
            OrchestratorError::Runtime(
                "工作流编排会话当前无存活热会话，拒绝冷态无锁投递原生跟进队列（请直接发送消息启动受物理锁保护的编排回合）".into(),
            )
        })?;
        Ok(SharedSessionLease::borrowed(sess))
    }

    /// 7. 向支持原生跟进队列的运行时投递跟进消息（如 Pi `follow_up` / 3B OpenCode `/inbox`）。
    /// 对 Workflow 编排会话仅允许命中已装备完整工作流物理锁的存活会话，绝不向缺物理锁的冷态暖启会话投递。
    pub async fn enqueue_native_followup(
        &self,
        flow_id: &str,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<(), OrchestratorError> {
        if message.trim().is_empty() && attachments.is_empty() {
            return Err(OrchestratorError::Runtime("跟进消息内容与附件不能同时为空".into()));
        }
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        if !ctx.capabilities.supports_native_followup_queue {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持原生跟进消息队列",
                ctx.runtime_id
            )));
        }
        let lease = self.acquire_native_followup_lease(&ctx).await?;
        let rpc_res = tokio::time::timeout(
            NATIVE_SHORT_RPC_TIMEOUT,
            lease
                .session
                .enqueue_followup(message, attachments, InvokeOpts::default()),
        )
        .await;
        lease.release().await;
        match rpc_res {
            Ok(Ok(WitResult::Ok(()))) => Ok(()),
            Ok(Ok(WitResult::Err(err))) => Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => Err(OrchestratorError::Runtime("投递原生跟进队列超时".into())),
        }
    }

    /// 7b. 面向 RPC / 桌面端上传附件的原生跟进队列入口：
    /// 先完成能力位、会话可用性与 Base64 完整性预校验，确认满足后再通过 `persist_chat_attachments` 写入金库，
    /// 彻底避免非法路径注入面与校验失败时的金库孤儿附件。
    pub async fn enqueue_native_followup_with_uploads(
        &self,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
    ) -> Result<(), OrchestratorError> {
        if message.trim().is_empty() && attachments.is_empty() {
            return Err(OrchestratorError::Runtime("跟进消息内容与附件不能同时为空".into()));
        }
        for att in attachments {
            if att.data_base64.trim().is_empty() {
                return Err(OrchestratorError::Runtime(format!(
                    "跟进附件 `{}` 缺少有效的 data_base64 内容（不支持直接传入本地磁盘路径）",
                    att.name
                )));
            }
        }
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        if !ctx.capabilities.supports_native_followup_queue {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持原生跟进消息队列",
                ctx.runtime_id
            )));
        }
        let lease = self.acquire_native_followup_lease(&ctx).await?;
        let wit_attachments = match self.persist_chat_attachments(flow_id, attachments) {
            Ok((_, runtime_atts, _)) => runtime_atts,
            Err(err) => {
                lease.release().await;
                return Err(err);
            }
        };
        let rpc_res = tokio::time::timeout(
            NATIVE_SHORT_RPC_TIMEOUT,
            lease
                .session
                .enqueue_followup(message.to_string(), wit_attachments, InvokeOpts::default()),
        )
        .await;
        lease.release().await;
        match rpc_res {
            Ok(Ok(WitResult::Ok(()))) => Ok(()),
            Ok(Ok(WitResult::Err(err))) => Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => Err(OrchestratorError::Runtime("投递原生跟进队列超时".into())),
        }
    }

    /// 8. 配置运行时原生队列投放策略（`one-at-a-time` / `all` 与可选清空）并持久化模式选择。
    pub async fn configure_native_queue(
        &self,
        flow_id: &str,
        steering_mode: Option<QueueDeliveryMode>,
        followup_mode: Option<QueueDeliveryMode>,
        clear: bool,
    ) -> Result<(), OrchestratorError> {
        let ctx = self.resolve_orchestrator_runtime_context(flow_id)?;
        if !ctx.capabilities.supports_queue_mode {
            return Err(OrchestratorError::Runtime(format!(
                "运行时 `{}` 不支持原生队列策略配置",
                ctx.runtime_id
            )));
        }
        let lease = self.ensure_live_orchestrator_session_shared(&ctx).await?;
        let rpc_res = tokio::time::timeout(
            NATIVE_SHORT_RPC_TIMEOUT,
            lease.session.configure_queue(
                steering_mode,
                followup_mode,
                clear,
                InvokeOpts::default(),
            ),
        )
        .await;
        lease.release().await;
        match rpc_res {
            Ok(Ok(WitResult::Ok(()))) => {
                if steering_mode.is_some() || followup_mode.is_some() {
                    let patch = RuntimeHandleV3Patch {
                        queue_steering_mode: steering_mode
                            .map(|m| Some(queue_delivery_mode_str(m).to_string())),
                        queue_followup_mode: followup_mode
                            .map(|m| Some(queue_delivery_mode_str(m).to_string())),
                        ..Default::default()
                    };
                    self.upsert_or_patch_runtime_handle_v3_state(&ctx, &patch)?;
                }
                self.notify_flow_updated(flow_id);
                Ok(())
            }
            Ok(Ok(WitResult::Err(err))) => Err(OrchestratorError::Runtime(err)),
            Ok(Err(err)) => Err(OrchestratorError::Runtime(err.to_string())),
            Err(_) => Err(OrchestratorError::Runtime("配置原生队列策略超时".into())),
        }
    }

    /// 9. 查询指定 Flow 编排会话的原生轮次/会话 Diff：合并存活热会话 `get_session_diff()` 与 SQLite 持久化快照按轮次升序返回。
    pub async fn get_session_turn_diffs(
        &self,
        flow_id: &str,
    ) -> Result<Vec<TurnDiffRecord>, OrchestratorError> {
        let store = self.engine.store();
        let _flow = store.get_flow(flow_id)?;
        let mut diffs = store.list_turn_diffs(flow_id, Some(ORCH_SCOPE_KEY))?;

        let Ok(ctx) = self.resolve_orchestrator_runtime_context(flow_id) else {
            return Ok(diffs);
        };
        if !ctx.capabilities.supports_turn_diff {
            return Ok(diffs);
        }

        // 仅查询已存活热会话，绝不为了只读查询冷启外部 CLI 进程
        let pool_key = SessionPoolKey::new(flow_id, ORCH_SCOPE_KEY, &ctx.runtime_id);
        let live_session = self
            .active_runs
            .active_orchestrator_session(flow_id)
            .filter(|(_, rt)| rt == &ctx.runtime_id)
            .map(|(active, _)| active.session)
            .or_else(|| self.warm_pool.live_session_for_key(&pool_key).map(|(s, _)| s));

        if let Some(session) = live_session {
            if let Ok(Ok(WitResult::Ok(Some(live_diff)))) = tokio::time::timeout(
                NATIVE_SHORT_RPC_TIMEOUT,
                session.get_session_diff(InvokeOpts::default()),
            )
            .await
            {
                let has_content = !live_diff.files.is_empty()
                    || live_diff
                        .unified_diff
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                if has_content {
                    let rec = turn_diff_event_to_record(flow_id, &ctx.runtime_id, &live_diff);
                    if let Some(existing) = diffs.iter_mut().find(|d| d.turn_id == rec.turn_id) {
                        *existing = rec;
                    } else {
                        diffs.push(rec);
                    }
                }
            }
        }
        Ok(diffs)
    }

    /// 查找 `target_transcript_id` 之后同一纪元内第一个后续轮次的当前运行时原生检查点。
    /// 用于「在此锚点之前截断」（exclusive）语义的运行时（Codex / Agy / OpenCode）按历史点分叉。
    fn resolve_next_turn_checkpoint(
        &self,
        all_items: &[TranscriptItemRecord],
        target: &TranscriptItemRecord,
        runtime_id: &str,
    ) -> Result<Option<StoredNativeCheckpoint>, OrchestratorError> {
        let store = self.engine.store();
        let Some(pos) = all_items.iter().position(|item| item.id == target.id) else {
            return Ok(None);
        };
        let mut iter = all_items[pos + 1..].iter().peekable();
        if target.role == "human" {
            while let Some(item) = iter.peek() {
                if is_session_boundary_item(item) || item.role == "human" {
                    break;
                }
                iter.next();
            }
        }
        let mut in_next_turn = false;
        let mut next_turn_started_with_human = false;
        for item in iter {
            if is_session_boundary_item(item) {
                break;
            }
            if is_runtime_switch_item(item) || (item.role != "human" && item.role != "assistant") {
                continue;
            }
            if !in_next_turn {
                in_next_turn = true;
                next_turn_started_with_human = item.role == "human";
            } else if item.role == "human" || !next_turn_started_with_human {
                break;
            }
            if let Some(cp) = store.get_transcript_native_checkpoint(item.id)? {
                if cp.runtime_id == runtime_id {
                    return Ok(Some(cp));
                }
            }
        }
        Ok(None)
    }

    /// 查找指定对话记录对应的当前运行时原生检查点；若目标为助手记录且自身缺失锚点，则向同轮紧邻的前置 `human` 记录回查。
    fn resolve_checkpoint_for_transcript(
        &self,
        all_items: &[TranscriptItemRecord],
        target: &TranscriptItemRecord,
        runtime_id: &str,
    ) -> Result<Option<StoredNativeCheckpoint>, OrchestratorError> {
        let store = self.engine.store();
        if let Some(cp) = store.get_transcript_native_checkpoint(target.id)? {
            if cp.runtime_id == runtime_id {
                return Ok(Some(cp));
            }
        }
        if target.role == "assistant" {
            if let Some(pos) = all_items.iter().position(|item| item.id == target.id) {
                for prev in all_items[..pos].iter().rev() {
                    if is_session_boundary_item(prev) || prev.role == "assistant" {
                        break;
                    }
                    if prev.role == "human" {
                        if let Some(cp) = store.get_transcript_native_checkpoint(prev.id)? {
                            if cp.runtime_id == runtime_id {
                                return Ok(Some(cp));
                            }
                        }
                        break;
                    }
                }
            }
        }
        Ok(None)
    }
}

fn turn_diff_event_to_record(
    flow_id: &str,
    runtime_id: &str,
    ev: &TurnDiffEvent,
) -> TurnDiffRecord {
    let turn_id = if ev.turn_id.trim().is_empty() {
        "_session".to_string()
    } else {
        ev.turn_id.trim().to_string()
    };
    TurnDiffRecord {
        flow_id: flow_id.to_string(),
        scope_key: ORCH_SCOPE_KEY.to_string(),
        turn_id,
        runtime_id: runtime_id.to_string(),
        unified_diff: ev.unified_diff.clone(),
        files_json: serialize_file_diff_entries_value(&ev.files).to_string(),
        is_cumulative: ev.is_cumulative,
        updated_at: Utc::now().to_rfc3339(),
    }
}

fn is_ts_gte(candidate: &str, threshold: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(candidate.trim()),
        chrono::DateTime::parse_from_rfc3339(threshold.trim()),
    ) {
        (Ok(a), Ok(b)) => a.with_timezone(&Utc) >= b.with_timezone(&Utc),
        _ => candidate.trim() >= threshold.trim(),
    }
}
