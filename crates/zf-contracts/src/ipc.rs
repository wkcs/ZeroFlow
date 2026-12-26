//! 本地 IPC 请求/响应协议与基于 `ZF_RUN_TOKEN` 角色的 RBAC 权限校验。

use serde::{Deserialize, Serialize};

use crate::model::{
    ApprovalPayload, ApprovalVerdict, ArtifactType, InlineCommentThread, RunRole, RunTokenClaims,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// 节点/编排一键获取聚合上下文（原始需求、当前节点目标、必填交付件含模板内容、合法出口、上游产物清单与返工批注）
    Context {
        #[serde(default)]
        target: Option<String>,
    },
    /// 统一异步调度命令（合并 run / resume / cancel）
    Dispatch {
        action: String,
        target: String,
        #[serde(default)]
        brief: Option<String>,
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
    },
    Ask {
        payload: ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
    },
    PermissionRequest {
        payload: ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
    },
    /// 发起产物评审（默认阻塞等待人类完成评审后返回裁决与批注）
    ReviewSubmit {
        artifact_key: String,
        patchset_version: Option<u32>,
        title: Option<String>,
        #[serde(default)]
        hot_wait_ms: Option<u64>,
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
    /// 异步唤醒指定节点/会话继续执行（支持显式指定 session_id / run_id）
    DispatchResume {
        target: String,
        #[serde(default)]
        session_id: Option<String>,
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
    /// 原生实时钩子：执行节点退出前检查必填交付件与上报状态
    HookStop {
        #[serde(default)]
        stop_hook_active: bool,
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

/// 严格按 `ZF_RUN_TOKEN` 角色与子工作流作用域校验是否允许执行指定 IPC 命令（RBAC + 层级作用域矩阵）。
pub fn check_rbac(claims: &RunTokenClaims, cmd: &IpcCommand) -> Result<(), String> {
    match claims.role {
        RunRole::Human => Ok(()),
        RunRole::Orchestrator => {
            let Some(scope) = claims.orchestrator_scope() else {
                // 顶层总编排 Agent 拥有完整根工作流管理权限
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
                IpcCommand::Dispatch { target, .. }
                | IpcCommand::DispatchRun { target, .. }
                | IpcCommand::DispatchResume { target, .. }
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
            | IpcCommand::DispatchCancel { .. }
            | IpcCommand::GraphPatch { .. } => Err(format!(
                "权限拒绝: executor 角色无权调用 `{}`，仅编排 Agent 或人类可执行此操作",
                cmd_name(cmd)
            )),
            IpcCommand::Context { target: Some(t) }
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
        IpcCommand::GraphPatch { .. } => "graph.patch",
        IpcCommand::HookPreTool { .. } => "hook.pre_tool",
        IpcCommand::HookSessionStart { .. } => "hook.session_start",
        IpcCommand::HookStop { .. } => "hook.stop",
        IpcCommand::HookPostTool { .. } => "hook.post_tool",
    }
}
