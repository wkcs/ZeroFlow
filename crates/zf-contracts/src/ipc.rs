//! 本地 IPC 请求/响应协议与基于 `ZF_RUN_TOKEN` 角色的 RBAC 权限校验。

use serde::{Deserialize, Serialize};

use crate::model::{
    ApprovalPayload, ApprovalVerdict, ArtifactType, HandoffPacket, InlineCommentThread, RunRole,
    RunTokenClaims,
};

fn default_next_output() -> String {
    "next".to_string()
}

fn default_true() -> bool {
    true
}

fn default_read_mode() -> String {
    "list".to_string()
}

fn default_empty_json_object() -> String {
    "{}".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DynamicSplitItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub brief: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// 动态子任务的全部输入（用于渲染子节点 `{{task.*}}` 模板）
    #[serde(default)]
    pub inputs: std::collections::BTreeMap<String, serde_json::Value>,
    /// 动态子任务可选写入范围前缀（透传至 `write_scope: scoped_paths`）。
    #[serde(default)]
    pub scope: Vec<String>,
    /// 动态子任务可选 L3 验证门禁清单。
    #[serde(default)]
    pub verify: Vec<crate::verifier::VerifierSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicSplitEdge {
    pub source: String,
    #[serde(default = "default_next_output")]
    pub source_output: String,
    pub target: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelope {
    pub token: String,
    pub command: IpcCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum IpcCommand {
    /// 编排 Agent 进入 start 节点后初始化工作流状态并将用户原始请求写入 README.md
    FlowInit {
        request: String,
        #[serde(default)]
        inputs_json: Option<serde_json::Value>,
        #[serde(default)]
        summary: Option<String>,
    },
    /// 查询当前工作流实时状态、节点拓扑、交付件与审批状态
    FlowStatus {
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        include_events: bool,
        #[serde(default)]
        events_limit: Option<usize>,
    },
    /// 编排 Agent 更新工作流级状态并同步刷新 README.md / RESUME.md
    FlowUpdate {
        status: String,
        #[serde(default)]
        active_node_key: Option<String>,
        #[serde(default)]
        summary: Option<String>,
    },
    /// 编排 Agent 向 README.md 备注区追加决策记录
    FlowNote {
        append: String,
    },
    /// 编排 Agent 触发指定节点定向返工
    FlowRework {
        target: String,
        reason: String,
        #[serde(default)]
        max_reworks: Option<u32>,
    },
    /// 查询工作流审计事件时间线
    FlowEvents {
        #[serde(default)]
        node_key: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// 顶层总编排 Agent 在工作流结束时更新状态并打包归档工作流
    FlowArchive {
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        out_path: Option<String>,
    },
    /// 登记节点交付件至宿主真相金库并镜像至 .zeroflow（支持 content 内联文本 / from_path / from_git）
    ArtifactRegister {
        name: String,
        #[serde(default)]
        target_node: Option<String>,
        artifact_type: Option<ArtifactType>,
        from_path: Option<String>,
        #[serde(default)]
        content: Option<String>,
        from_git: bool,
        metadata: serde_json::Value,
    },
    /// 统一只读查询交付件（合并 list / summary / section / full / diff）
    ArtifactRead {
        #[serde(default = "default_read_mode")]
        mode: String,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        node_key: Option<String>,
        #[serde(default)]
        section: Option<String>,
        #[serde(default)]
        offset: Option<usize>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        from_version: Option<u32>,
        #[serde(default)]
        to_version: Option<u32>,
        #[serde(default)]
        latest_only: bool,
    },
    /// 节点/编排一键获取聚合上下文（原始需求、当前节点契约、交付件元信息、合法出口、上游产物清单与返工批注；默认不内联模板全文）
    Context {
        #[serde(default)]
        target: Option<String>,
        /// 是否内联全部交付件模板正文（默认 false，保持上下文精简）
        #[serde(default)]
        include_templates: bool,
        /// 按需拉取单个交付件模板正文（交付件短名，如 `prd`）
        #[serde(default)]
        template: Option<String>,
    },
    /// 统一异步调度命令（合并 run / resume / cancel）
    Dispatch {
        action: String,
        target: String,
        #[serde(default)]
        brief: Option<String>,
        /// resume 动作的自定义唤醒提示词（不传时使用默认续跑提示）
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
    },
    /// 校验节点必填交付件是否齐全及 .zeroflow 文件完整性（不评审内容）
    ArtifactVerify {
        target_node: Option<String>,
        #[serde(default)]
        completeness_only: bool,
    },
    /// 渐进式召回交付件内容（summary / section / full）
    ArtifactRecall {
        target: String,
        level: RecallLevel,
        section: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    /// 查看交付件跨版本 Diff
    ArtifactDiff {
        target: String,
        from_version: Option<u32>,
        to_version: Option<u32>,
    },
    /// 列出工作流或指定节点的已登记交付件清单
    ArtifactList {
        node_key: Option<String>,
        #[serde(default)]
        latest_only: bool,
    },
    /// 查询指定交付件的详细版本元数据与评审线程状态
    ArtifactInspect {
        target: String,
        #[serde(default)]
        version: Option<u32>,
    },
    /// 查询指定节点（缺省为当前节点）的任务要求、应产交付件清单、可用出口与最近上报
    NodeInfo {
        #[serde(default)]
        target: Option<String>,
    },
    /// 节点 Agent（或子工作流编排 Agent）向直接派发它的上一级编排 Agent 上报完成消息、交付内容及选择的出口
    NodeReport {
        #[serde(default = "default_next_output")]
        output: String,
        summary: String,
        #[serde(default)]
        artifacts: Vec<String>,
        #[serde(default)]
        metadata: serde_json::Value,
        /// 可选的领域无关跨节点结构化交接包（承载于 `.zf-completion.json/.md`）
        #[serde(default)]
        handoff: Option<HandoffPacket>,
    },
    /// 节点 Agent 上报当前任务被阻断（环境问题、外部依赖或无法继续执行），使上级编排停止误判与反复重试
    NodeBlock {
        reason: String,
        #[serde(default)]
        metadata: serde_json::Value,
    },
    Ask {
        payload: ApprovalPayload,
        resume_session_id: Option<String>,
    },
    PermissionRequest {
        payload: ApprovalPayload,
        resume_session_id: Option<String>,
    },
    /// 发起产物评审（默认阻塞等待人类完成评审后返回裁决与批注）
    ReviewSubmit {
        artifact_key: String,
        patchset_version: Option<u32>,
        title: Option<String>,
        #[serde(default = "default_true")]
        wait: bool,
    },
    /// 查询人工审核交付件状态及版本/BLAKE3 绑定有效性（approved / stale / pending / missing / request_changes / commented）
    ReviewStatus {
        #[serde(default)]
        artifact: Option<String>,
        #[serde(default)]
        target_node: Option<String>,
    },
    ApprovalStatus {
        approval_id: String,
    },
    ApprovalList {
        #[serde(default)]
        pending_only: bool,
    },
    /// 异步派发目标节点（立即返回 run_id 与派发记录，节点结束后自动回传结果或由节点主动发消息）
    DispatchRun {
        target: String,
        brief: String,
    },
    /// 异步唤醒指定节点/会话继续执行（支持显式指定 session_id / run_id 与调用方 Agent 自定义唤醒提示词 `message`）
    DispatchResume {
        target: String,
        #[serde(default)]
        session_id: Option<String>,
        /// 自定义唤醒提示词（不传时使用默认续跑提示）
        #[serde(default)]
        message: Option<String>,
    },
    NodeSendMessage {
        target: String,
        message: String,
    },
    /// 通用 Agent 间点对点发消息与唤醒工具（必须指定目标会话 ID：run_id 或 vendor_session_id）
    AgentSend {
        to_session: String,
        message: String,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        artifacts: Vec<String>,
        #[serde(default)]
        metadata: serde_json::Value,
    },
    /// 查询工作流内所有已派发 Agent 的详细会话记录（含派发者、run_id、vendor_session_id、状态）
    AgentList {
        #[serde(default)]
        node_key: Option<String>,
        #[serde(default)]
        dispatched_by: Option<String>,
        #[serde(default)]
        status: Option<String>,
    },
    /// 查询单个 Agent 会话的详细信息与收发消息记录
    AgentInspect {
        session: String,
    },
    DynamicSplit {
        target: String,
        items: Vec<DynamicSplitItem>,
        #[serde(default)]
        edges: Vec<DynamicSplitEdge>,
    },
    DynamicExpand {
        target: String,
        #[serde(default = "default_true")]
        wait_for_approval: bool,
        #[serde(default)]
        items: Option<Vec<DynamicSplitItem>>,
        #[serde(default)]
        edges: Option<Vec<DynamicSplitEdge>>,
    },
    NodeComplete {
        target: String,
        #[serde(default = "default_next_output")]
        output: String,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default = "default_true")]
        wait_for_review: bool,
    },
    DispatchCancel {
        target: String,
    },
    /// `supervised` 模式下，编排在 Wave 屏障审视或活图调整后显式放行下一波次。
    WaveContinue {
        #[serde(default)]
        scope_node_key: Option<String>,
        #[serde(default)]
        focus: Option<String>,
    },
    GraphPatch {
        patch_json: serde_json::Value,
    },
    /// 原生实时钩子：工具调用前安全拦截与 ZPF 扩展 Hook 转发
    HookPreTool {
        tool_name: String,
        #[serde(default)]
        arguments_json: String,
        #[serde(default)]
        call_id: Option<String>,
    },
    /// 原生实时钩子：会话启动 / 恢复 / 上下文压缩后注入轻量状态与铁律提醒
    HookSessionStart {
        #[serde(default)]
        source: Option<String>,
    },
    /// 原生实时钩子：上下文压缩前自动创建无损恢复检查点并返回状态锚点
    HookPreCompact {
        #[serde(default)]
        trigger: Option<String>,
        #[serde(default)]
        custom_instructions: Option<String>,
    },
    /// 为节点附加 L3 运行期动态验证门禁（仅编排/人类可用）。
    NodeVerifyAttach {
        node_key: String,
        verifiers: Vec<crate::verifier::VerifierSpec>,
        #[serde(default)]
        replace: bool,
    },
    /// 运行节点验证门禁并检测既有验证结果是否过期（stale）。
    NodeVerifyRun {
        #[serde(default)]
        node_key: Option<String>,
    },
    /// 原生实时钩子：工具执行后旁路审计上报
    HookPostTool {
        tool_name: String,
        #[serde(default)]
        call_id: Option<String>,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        output_preview: String,
        /// 工具输入摘要（Shell 命令或目标文件路径，用于被动客观证据捕获）。
        #[serde(default)]
        input_preview: Option<String>,
    },
    /// 跨会话一键恢复：返回推荐下一步、禁重跑已完成节点清单、最近裁决与最新检查点
    FlowResume {
        #[serde(default)]
        node_key: Option<String>,
    },
    /// 向工作流结构化账本追加一条记录（ruling / milestone / deferred_minor / blocker / lesson / handoff / context_pressure / escalation）
    LedgerAdd {
        kind: String,
        summary: String,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        evidence_ref: Option<String>,
        #[serde(default)]
        node_key: Option<String>,
    },
    /// 查询工作流结构化账本记录
    LedgerList {
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        node_key: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// 创建跨会话上下文检查点
    CheckpointCreate {
        trigger: String,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        next_steps: Option<String>,
        #[serde(default)]
        node_key: Option<String>,
        /// 为 `true` 时在持久化检查点后清空目标节点会话 ID，下一轮以全新干净上下文启动。
        #[serde(default)]
        reset_context: bool,
    },
    /// 查询跨会话上下文检查点列表
    CheckpointList {
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        latest_only: bool,
    },
    /// 查询全过程开发日志摘要
    JournalSummary {
        #[serde(default)]
        node_key: Option<String>,
    },
    /// 分页查询全过程开发追踪 Span
    JournalSpans {
        #[serde(default)]
        node_key: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        errors_only: bool,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        offset: Option<usize>,
    },
    /// 物化并导出完整开发过程日志档案（`DEVELOPMENT_JOURNAL.md` + `summary.json`）
    JournalExport {
        #[serde(default)]
        out_path: Option<String>,
    },
    /// 按需分页回查当前工作流指定作用域的规范化会话历史（用于跨运行时截断后精准召回）
    HistoryRead {
        #[serde(default)]
        scope_key: Option<String>,
        #[serde(default)]
        after_seq: Option<i64>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        include_tools: bool,
        #[serde(default)]
        max_chars_per_item: Option<usize>,
        #[serde(default)]
        text_offset: Option<usize>,
        #[serde(default)]
        keyword: Option<String>,
    },
    /// 基于真实轨迹与事件运行 7 维度 RSI 确定性分析
    RsiAnalyze {
        #[serde(default)]
        include_spans: bool,
    },
    /// 提交带证据引用的 RSI 改进提案
    RsiPropose {
        dimension: String,
        patch_target: String,
        target_ref: String,
        root_cause: String,
        title: String,
        diagnosis: String,
        proposed_patch: String,
        expected_gain: String,
        #[serde(default)]
        regression_risk: Option<String>,
        evidence_citations: Vec<String>,
        #[serde(default)]
        parent_proposal_id: Option<String>,
    },
    /// 查询 RSI 提案列表
    RsiList {
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        patch_target: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// 查看单个 RSI 提案详情
    RsiInspect {
        proposal_id: String,
    },
    /// 对 RSI 提案执行 Critic/Pruner 与静态验证门禁校验
    RsiVerify {
        proposal_id: String,
    },
    /// RSI 提案状态流转（approve / reject / apply / rollback）
    RsiTransition {
        proposal_id: String,
        action: String,
        #[serde(default)]
        reason: Option<String>,
    },
    /// 查询全靶点演化覆写列表（v7.0 Phase 4）。
    RsiOverlays {
        #[serde(default)]
        status: Option<String>,
    },
    /// 基于黑匣子事件与 Blob 对象库执行零 Token 离线确定性重放。
    ReplayFlow {
        #[serde(default)]
        flow_id: Option<String>,
    },
    /// 从 Incident 或交付件（v1 vs vN）导出回归评估用例。
    EvalExport {
        #[serde(default)]
        incident_id: Option<String>,
        #[serde(default)]
        artifact_key: Option<String>,
    },
    /// 运行评估套件并对比 Baseline 与 Candidate Overlay。
    EvalRun {
        #[serde(default)]
        workflow_id: Option<String>,
        #[serde(default)]
        candidate_overlay_id: Option<String>,
    },
    /// 查询评估用例清单。
    EvalList {
        #[serde(default)]
        workflow_id: Option<String>,
    },
    /// 跨 Flow 统一审计聚合报告。
    FleetAudit {
        #[serde(default)]
        workflow_id: Option<String>,
        #[serde(default)]
        model_id: Option<String>,
        #[serde(default)]
        template_version: Option<String>,
        #[serde(default)]
        category: Option<String>,
    },
    /// 查询当前宿主活跃插件注册的全部自定义工具清单（供 `zf plugin-mcp` `tools/list` 调用）。
    PluginToolsList {},
    /// 经宿主安全网关执行插件自定义工具（供 `zf plugin-mcp` `tools/call` 调用）。
    PluginToolCall {
        tool_name: String,
        #[serde(default = "default_empty_json_object")]
        arguments_json: String,
        #[serde(default)]
        call_id: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallLevel {
    Summary,
    Section,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        data: serde_json::Value,
    },
    Suspended {
        approval_id: String,
        message: String,
    },
    Approved {
        approval_id: String,
        verdict: ApprovalVerdict,
        threads: Vec<InlineCommentThread>,
    },
    Err {
        code: String,
        message: String,
    },
}

fn is_descendant_of(scope: &str, target: &str) -> bool {
    target
        .strip_prefix(scope)
        .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1)
}

fn direct_parent_of(target: &str) -> Option<&str> {
    target.rsplit_once('/').map(|(parent, _)| parent)
}

fn is_direct_child_of(scope: Option<&str>, target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    match scope {
        None => !target.contains('/'),
        Some(s) => target
            .strip_prefix(s)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|child| !child.is_empty() && !child.contains('/')),
    }
}

fn check_direct_parent_resume(scope: Option<&str>, target: &str) -> Result<(), String> {
    if is_direct_child_of(scope, target) {
        return Ok(());
    }
    let parent_hint = direct_parent_of(target)
        .map(|p| format!("（请先恢复其直接父级 `{p}`）"))
        .unwrap_or_default();
    match scope {
        None => Err(format!(
            "作用域拒绝: 禁止跨层恢复子节点 `{target}`，顶层总编排仅可直接恢复顶层节点{parent_hint}"
        )),
        Some(s) => Err(format!(
            "作用域拒绝: 禁止跨层恢复节点 `{target}`，子工作流编排 Agent (`{s}`) 仅可直接恢复直接子节点 `{s}/<child>`{parent_hint}"
        )),
    }
}

/// 严格按 `ZF_RUN_TOKEN` 角色与子工作流作用域校验是否允许执行指定 IPC 命令（RBAC + 层级作用域矩阵）。
pub fn check_rbac(claims: &RunTokenClaims, cmd: &IpcCommand) -> Result<(), String> {
    match claims.role {
        RunRole::Human => Ok(()),
        RunRole::Orchestrator => {
            let Some(scope) = claims.orchestrator_scope() else {
                // 顶层总编排 Agent 拥有完整根工作流管理权限，但 RSI 的 approve/apply/rollback 须由人类把关，
                // 且恢复节点禁止跨层直接操作子节点
                match cmd {
                    IpcCommand::RsiTransition { action, .. } => {
                        let act = action.trim().to_ascii_lowercase();
                        if matches!(act.as_str(), "approve" | "apply" | "rollback") {
                            return Err(format!(
                                "权限拒绝: RSI 提案 `{act}` 必须经人类确认执行，请先通过 `zf_ask` 请求人类审阅，再由人类执行 `zf rsi {act}`"
                            ));
                        }
                    }
                    IpcCommand::DispatchResume { target, .. } => {
                        check_direct_parent_resume(None, target)?;
                    }
                    IpcCommand::Dispatch { action, target, .. }
                        if action.trim().eq_ignore_ascii_case("resume") =>
                    {
                        check_direct_parent_resume(None, target)?;
                    }
                    _ => {}
                }
                return Ok(());
            };
            // 工作流节点专属编排 Agent：严格隔离在自身子工作流作用域 `scope/*` 内，且只向直接上级回报
            match cmd {
                IpcCommand::FlowArchive { .. }
                | IpcCommand::FlowUpdate { .. }
                | IpcCommand::GraphPatch { .. } => Err(format!(
                    "权限拒绝: 子工作流编排 Agent (`{scope}`) 无权调用顶层命令 `{}`，仅顶层总编排 Agent 可执行",
                    cmd_name(cmd)
                )),
                IpcCommand::RsiTransition { action, .. } => {
                    let act = action.trim().to_ascii_lowercase();
                    if matches!(act.as_str(), "approve" | "apply" | "rollback") {
                        return Err(format!(
                            "权限拒绝: RSI 提案状态变更 `{act}` 须经人类批准执行，子工作流编排 Agent 仅可执行 analyze/propose/verify/reject"
                        ));
                    }
                    Ok(())
                }
                IpcCommand::DispatchResume { target, .. } => {
                    check_direct_parent_resume(Some(scope), target)
                }
                IpcCommand::Dispatch { action, target, .. } => {
                    if action.trim().eq_ignore_ascii_case("resume") {
                        check_direct_parent_resume(Some(scope), target)
                    } else if !is_descendant_of(scope, target) {
                        Err(format!(
                            "作用域拒绝: 子工作流编排 Agent (`{scope}`) 仅可编排内部子节点 (`{scope}/*`)，无权操作 `{target}`"
                        ))
                    } else {
                        Ok(())
                    }
                }
                IpcCommand::DispatchRun { target, .. }
                | IpcCommand::NodeSendMessage { target, .. }
                | IpcCommand::DispatchCancel { target }
                | IpcCommand::FlowRework { target, .. }
                | IpcCommand::NodeComplete { target, .. } => {
                    if !is_descendant_of(scope, target) {
                        return Err(format!(
                            "作用域拒绝: 子工作流编排 Agent (`{scope}`) 仅可编排内部子节点 (`{scope}/*`)，无权操作 `{target}`"
                        ));
                    }
                    Ok(())
                }
                IpcCommand::DynamicSplit { target, .. }
                | IpcCommand::DynamicExpand { target, .. } => {
                    if target != scope && !is_descendant_of(scope, target) {
                        return Err(format!(
                            "作用域拒绝: 子工作流编排 Agent (`{scope}`) 仅可裂化自身或内部子节点，无权操作 `{target}`"
                        ));
                    }
                    Ok(())
                }
                IpcCommand::ArtifactRegister {
                    target_node: Some(tn),
                    ..
                }
                | IpcCommand::ReviewStatus {
                    target_node: Some(tn),
                    ..
                } => {
                    if tn != scope && !is_descendant_of(scope, tn) {
                        return Err(format!(
                            "作用域拒绝: 子工作流编排 Agent (`{scope}`) 无权访问外部节点 `{tn}` 的交付件或审核状态"
                        ));
                    }
                    Ok(())
                }
                IpcCommand::HistoryRead {
                    scope_key: Some(sk),
                    ..
                } => {
                    let sk = sk.trim();
                    if !sk.is_empty() && sk != scope && !is_descendant_of(scope, sk) {
                        return Err(format!(
                            "作用域拒绝: 子工作流编排 Agent (`{scope}`) 无权回查外部作用域 `{sk}` 的会话历史"
                        ));
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        RunRole::Executor => match cmd {
            IpcCommand::FlowInit { .. }
            | IpcCommand::FlowUpdate { .. }
            | IpcCommand::FlowNote { .. }
            | IpcCommand::FlowRework { .. }
            | IpcCommand::FlowEvents { .. }
            | IpcCommand::FlowArchive { .. }
            | IpcCommand::Dispatch { .. }
            | IpcCommand::DispatchRun { .. }
            | IpcCommand::DispatchResume { .. }
            | IpcCommand::NodeSendMessage { .. }
            | IpcCommand::AgentList { .. }
            | IpcCommand::AgentInspect { .. }
            | IpcCommand::DynamicSplit { .. }
            | IpcCommand::DynamicExpand { .. }
            | IpcCommand::NodeComplete { .. }
            | IpcCommand::NodeVerifyAttach { .. }
            | IpcCommand::DispatchCancel { .. }
            | IpcCommand::WaveContinue { .. }
            | IpcCommand::GraphPatch { .. }
            | IpcCommand::RsiTransition { .. }
            | IpcCommand::RsiOverlays { .. }
            | IpcCommand::ReplayFlow { .. }
            | IpcCommand::EvalExport { .. }
            | IpcCommand::EvalRun { .. }
            | IpcCommand::EvalList { .. }
            | IpcCommand::FleetAudit { .. } => Err(format!(
                "权限拒绝: executor 角色无权调用 `{}`，仅编排 Agent 或人类可执行此操作",
                cmd_name(cmd)
            )),
            IpcCommand::LedgerAdd {
                node_key: Some(nk), ..
            }
            | IpcCommand::CheckpointCreate {
                node_key: Some(nk), ..
            } => {
                if claims.node_key.as_deref() != Some(nk.as_str()) {
                    return Err(format!(
                        "权限拒绝: executor 仅可为自身节点 `{}` 记录账本或检查点，不能越权操作 `{nk}`",
                        claims.node_key.as_deref().unwrap_or("")
                    ));
                }
                Ok(())
            }
            IpcCommand::Context {
                target: Some(t), ..
            }
            | IpcCommand::NodeInfo { target: Some(t) } => {
                if claims.node_key.as_deref() != Some(t.as_str()) {
                    return Err(format!(
                        "权限拒绝: executor 仅可查询自身节点 `{}` 上下文，不能越权查询 `{t}`",
                        claims.node_key.as_deref().unwrap_or("")
                    ));
                }
                Ok(())
            }
            IpcCommand::ArtifactVerify {
                target_node: Some(tn),
                ..
            } => {
                if claims.node_key.as_deref() != Some(tn.as_str()) {
                    return Err(format!(
                        "权限拒绝: executor 仅可校验自身节点 `{}` 交付件，不能越权校验 `{tn}`",
                        claims.node_key.as_deref().unwrap_or("")
                    ));
                }
                Ok(())
            }
            IpcCommand::ReviewSubmit { artifact_key, .. } => {
                let own_prefix = format!("{}.", claims.node_key.as_deref().unwrap_or(""));
                if claims.node_key.is_none() || !artifact_key.starts_with(&own_prefix) {
                    return Err(format!(
                        "权限拒绝: executor 仅可为自身节点交付件发起评审，不能操作 `{artifact_key}`"
                    ));
                }
                Ok(())
            }
            IpcCommand::ReviewStatus { target_node, .. } => {
                if let Some(tn) = target_node {
                    if claims.node_key.as_deref() != Some(tn.as_str()) {
                        return Err(format!(
                            "权限拒绝: executor 仅可查询自身节点 `{}` 的审核状态，不能越权查询 `{tn}`",
                            claims.node_key.as_deref().unwrap_or("")
                        ));
                    }
                }
                Ok(())
            }
            IpcCommand::HistoryRead { scope_key, .. } => {
                if let Some(sk) = scope_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if claims.node_key.as_deref() != Some(sk) {
                        return Err(format!(
                            "权限拒绝: executor 仅可回查自身节点 `{}` 的会话历史，不能越权访问 `{sk}`",
                            claims.node_key.as_deref().unwrap_or("")
                        ));
                    }
                }
                Ok(())
            }
            IpcCommand::AgentSend { to_session, .. } => {
                if claims.parent_run_id.as_deref() != Some(to_session.as_str()) {
                    return Err(format!(
                        "权限拒绝: executor 禁止向任意会话 `{to_session}` 发送消息，请仅使用 `zf_node_report` 向上级编排回报"
                    ));
                }
                Ok(())
            }
            IpcCommand::ArtifactRegister {
                name, target_node, ..
            } => {
                if let Some(tn) = target_node {
                    if claims.node_key.as_deref() != Some(tn.as_str()) {
                        return Err(format!(
                            "权限拒绝: executor 仅可为自身节点 `{}` 登记交付件，不能代 `{tn}` 登记",
                            claims.node_key.as_deref().unwrap_or("")
                        ));
                    }
                }
                if !claims.allowed_artifacts.is_empty()
                    && !claims.allowed_artifacts.iter().any(|a| a == name)
                {
                    return Err(format!(
                        "权限拒绝: 当前节点令牌无权登记交付件 `{name}`（仅允许 {:?}）",
                        claims.allowed_artifacts
                    ));
                }
                Ok(())
            }
            _ => Ok(()),
        },
    }
}

pub fn cmd_name(cmd: &IpcCommand) -> &'static str {
    match cmd {
        IpcCommand::FlowInit { .. } => "flow.init",
        IpcCommand::FlowStatus { .. } => "flow.status",
        IpcCommand::FlowUpdate { .. } => "flow.update",
        IpcCommand::FlowNote { .. } => "flow.note",
        IpcCommand::FlowRework { .. } => "flow.rework",
        IpcCommand::FlowEvents { .. } => "flow.events",
        IpcCommand::FlowArchive { .. } => "flow.archive",
        IpcCommand::ArtifactRegister { .. } => "artifact.register",
        IpcCommand::ArtifactRead { .. } => "artifact.read",
        IpcCommand::Context { .. } => "context",
        IpcCommand::Dispatch { .. } => "dispatch",
        IpcCommand::ArtifactVerify { .. } => "artifact.verify",
        IpcCommand::ArtifactRecall { .. } => "artifact.recall",
        IpcCommand::ArtifactDiff { .. } => "artifact.diff",
        IpcCommand::ArtifactList { .. } => "artifact.list",
        IpcCommand::ArtifactInspect { .. } => "artifact.inspect",
        IpcCommand::NodeInfo { .. } => "node.info",
        IpcCommand::NodeReport { .. } => "node.report",
        IpcCommand::NodeBlock { .. } => "node.block",
        IpcCommand::NodeVerifyAttach { .. } => "node.verify_attach",
        IpcCommand::NodeVerifyRun { .. } => "node.verify_run",
        IpcCommand::Ask { .. } => "approval.ask",
        IpcCommand::PermissionRequest { .. } => "approval.permission",
        IpcCommand::ReviewSubmit { .. } => "approval.review_submit",
        IpcCommand::ReviewStatus { .. } => "approval.review_status",
        IpcCommand::ApprovalStatus { .. } => "approval.status",
        IpcCommand::ApprovalList { .. } => "approval.list",
        IpcCommand::DispatchRun { .. } => "dispatch.run",
        IpcCommand::DispatchResume { .. } => "dispatch.resume",
        IpcCommand::NodeSendMessage { .. } => "node.send",
        IpcCommand::AgentSend { .. } => "agent.send",
        IpcCommand::AgentList { .. } => "agent.list",
        IpcCommand::AgentInspect { .. } => "agent.inspect",
        IpcCommand::DynamicSplit { .. } => "dynamic.split",
        IpcCommand::DynamicExpand { .. } => "dynamic.expand",
        IpcCommand::NodeComplete { .. } => "node.complete",
        IpcCommand::DispatchCancel { .. } => "dispatch.cancel",
        IpcCommand::WaveContinue { .. } => "wave.continue",
        IpcCommand::GraphPatch { .. } => "graph.patch",
        IpcCommand::HookPreTool { .. } => "hook.pre_tool",
        IpcCommand::HookSessionStart { .. } => "hook.session_start",
        IpcCommand::HookPreCompact { .. } => "hook.pre_compact",
        IpcCommand::HookPostTool { .. } => "hook.post_tool",
        IpcCommand::FlowResume { .. } => "flow.resume",
        IpcCommand::LedgerAdd { .. } => "ledger.add",
        IpcCommand::LedgerList { .. } => "ledger.list",
        IpcCommand::CheckpointCreate { .. } => "checkpoint.create",
        IpcCommand::CheckpointList { .. } => "checkpoint.list",
        IpcCommand::JournalSummary { .. } => "journal.summary",
        IpcCommand::JournalSpans { .. } => "journal.spans",
        IpcCommand::JournalExport { .. } => "journal.export",
        IpcCommand::HistoryRead { .. } => "history.read",
        IpcCommand::RsiAnalyze { .. } => "rsi.analyze",
        IpcCommand::RsiPropose { .. } => "rsi.propose",
        IpcCommand::RsiList { .. } => "rsi.list",
        IpcCommand::RsiInspect { .. } => "rsi.inspect",
        IpcCommand::RsiVerify { .. } => "rsi.verify",
        IpcCommand::RsiTransition { .. } => "rsi.transition",
        IpcCommand::RsiOverlays { .. } => "rsi.overlays",
        IpcCommand::ReplayFlow { .. } => "replay.flow",
        IpcCommand::EvalExport { .. } => "eval.export",
        IpcCommand::EvalRun { .. } => "eval.run",
        IpcCommand::EvalList { .. } => "eval.list",
        IpcCommand::FleetAudit { .. } => "fleet.audit",
        IpcCommand::PluginToolsList { .. } => "plugin.tools_list",
        IpcCommand::PluginToolCall { .. } => "plugin.tool_call",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    fn make_claims(role: RunRole, node_key: Option<&str>) -> RunTokenClaims {
        RunTokenClaims {
            token_id: "tok-test".into(),
            role,
            workspace_id: "ws-test".into(),
            flow_id: "flow-test".into(),
            node_key: node_key.map(ToString::to_string),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        }
    }

    #[test]
    fn resume_requires_direct_parent_for_orchestrators() {
        let root = make_claims(RunRole::Orchestrator, Some("_orchestrator"));
        let sub = make_claims(RunRole::Orchestrator, Some("sdd-execute"));
        let human = make_claims(RunRole::Human, None);

        // 顶层总编排：可恢复顶层节点，禁止跨层恢复子节点/孙子节点
        assert!(check_rbac(
            &root,
            &IpcCommand::DispatchResume {
                target: "sdd-execute".into(),
                session_id: None,
                message: None,
            }
        )
        .is_ok());
        assert!(check_rbac(
            &root,
            &IpcCommand::DispatchResume {
                target: "sdd-execute/task-2".into(),
                session_id: None,
                message: None,
            }
        )
        .is_err());
        assert!(check_rbac(
            &root,
            &IpcCommand::Dispatch {
                action: "resume".into(),
                target: "sdd-execute/task-2/task-review".into(),
                brief: None,
                message: None,
                session_id: None,
            }
        )
        .is_err());

        // 子工作流编排：仅可恢复直接子节点，禁止跨层恢复孙子节点、自身或兄弟节点
        assert!(check_rbac(
            &sub,
            &IpcCommand::DispatchResume {
                target: "sdd-execute/task-2".into(),
                session_id: None,
                message: None,
            }
        )
        .is_ok());
        assert!(check_rbac(
            &sub,
            &IpcCommand::DispatchResume {
                target: "sdd-execute/task-2/task-review".into(),
                session_id: None,
                message: None,
            }
        )
        .is_err());
        assert!(check_rbac(
            &sub,
            &IpcCommand::Dispatch {
                action: "RESUME".into(),
                target: "sdd-execute/task-2/task-review".into(),
                brief: None,
                message: None,
                session_id: None,
            }
        )
        .is_err());
        assert!(check_rbac(
            &sub,
            &IpcCommand::DispatchResume {
                target: "sdd-execute".into(),
                session_id: None,
                message: None,
            }
        )
        .is_err());
        assert!(check_rbac(
            &sub,
            &IpcCommand::DispatchResume {
                target: "other-stage/task-1".into(),
                session_id: None,
                message: None,
            }
        )
        .is_err());

        // 人类不受跨层限制
        assert!(check_rbac(
            &human,
            &IpcCommand::DispatchResume {
                target: "sdd-execute/task-2/task-review".into(),
                session_id: None,
                message: None,
            }
        )
        .is_ok());
    }

    #[test]
    fn history_read_rbac_scope_isolation() {
        let root = make_claims(RunRole::Orchestrator, Some("_orchestrator"));
        let sub = make_claims(RunRole::Orchestrator, Some("sdd-execute"));
        let exec = make_claims(RunRole::Executor, Some("sdd-execute/task-1"));
        let human = make_claims(RunRole::Human, None);

        let mk_cmd = |scope_key: Option<&str>| IpcCommand::HistoryRead {
            scope_key: scope_key.map(ToString::to_string),
            after_seq: None,
            limit: None,
            include_tools: false,
            max_chars_per_item: None,
            text_offset: None,
            keyword: None,
        };

        assert!(check_rbac(&root, &mk_cmd(None)).is_ok());
        assert!(check_rbac(&root, &mk_cmd(Some("_orchestrator"))).is_ok());
        assert!(check_rbac(&root, &mk_cmd(Some("sdd-execute/task-1"))).is_ok());

        assert!(check_rbac(&sub, &mk_cmd(None)).is_ok());
        assert!(check_rbac(&sub, &mk_cmd(Some("sdd-execute"))).is_ok());
        assert!(check_rbac(&sub, &mk_cmd(Some("sdd-execute/task-1"))).is_ok());
        assert!(check_rbac(&sub, &mk_cmd(Some("_orchestrator"))).is_err());
        assert!(check_rbac(&sub, &mk_cmd(Some("other-stage/task-1"))).is_err());

        assert!(check_rbac(&exec, &mk_cmd(None)).is_ok());
        assert!(check_rbac(&exec, &mk_cmd(Some("sdd-execute/task-1"))).is_ok());
        assert!(check_rbac(&exec, &mk_cmd(Some("sdd-execute/task-2"))).is_err());
        assert!(check_rbac(&exec, &mk_cmd(Some("_orchestrator"))).is_err());

        assert!(check_rbac(&human, &mk_cmd(Some("any-scope"))).is_ok());
    }

    #[test]
    fn plugin_tool_ipc_commands_rbac_and_serde_defaults() {
        let root = make_claims(RunRole::Orchestrator, Some("_orchestrator"));
        let sub = make_claims(RunRole::Orchestrator, Some("sdd-execute"));
        let exec = make_claims(RunRole::Executor, Some("sdd-execute/task-1"));
        let human = make_claims(RunRole::Human, None);

        let list_cmd = IpcCommand::PluginToolsList {};
        let call_cmd = IpcCommand::PluginToolCall {
            tool_name: "demo__ping".into(),
            arguments_json: r#"{"k":"v"}"#.into(),
            call_id: Some("c1".into()),
        };

        assert_eq!(cmd_name(&list_cmd), "plugin.tools_list");
        assert_eq!(cmd_name(&call_cmd), "plugin.tool_call");

        for claims in [&root, &sub, &exec, &human] {
            assert!(check_rbac(claims, &list_cmd).is_ok());
            assert!(check_rbac(claims, &call_cmd).is_ok());
        }

        // 省略 arguments_json 时默认反序列化为 "{}"
        let parsed: IpcCommand = serde_json::from_str(
            r#"{"method":"plugin_tool_call","params":{"tool_name":"demo__ping"}}"#,
        )
        .expect("反序列化 PluginToolCall 应成功");
        match parsed {
            IpcCommand::PluginToolCall {
                tool_name,
                arguments_json,
                call_id,
            } => {
                assert_eq!(tool_name, "demo__ping");
                assert_eq!(arguments_json, "{}");
                assert_eq!(call_id, None);
            }
            other => panic!("期望 PluginToolCall，实际: {other:?}"),
        }
    }
}
