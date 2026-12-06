//! `zf` 命令行与 `zf mcp` MCP Server 统一入口。

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse, RecallLevel};
use zf_contracts::model::ApprovalPayload;
use zf_host::send_ipc_request;
use zf_market::{
    pack_signed_workflow_dir, verify_and_extract_zfw_with_trust, LocalMarketCatalog,
    SigningKeyPair, TrustPolicy,
};

#[derive(Debug, Parser)]
#[command(name = "zf", about = "ZeroFlow 工作流状态管理、交付物金库、审批与层级编排 CLI")]
struct Cli {
    /// 本地 IPC 端点（缺省读取 ZF_SOCKET）
    #[arg(long, global = true)]
    socket: Option<String>,

    /// 作用域运行令牌（缺省读取 ZF_RUN_TOKEN）
    #[arg(long, global = true)]
    token: Option<String>,

    #[command(subcommand)]
    cmd: TopCmd,
}

#[derive(Debug, Subcommand)]
enum TopCmd {
    /// 工作流状态查询、初始化、状态更新、备注、返工、事件、归档与本地静态校验
    Flow {
        #[command(subcommand)]
        sub: FlowCmd,
    },
    /// 交付件登记、核查、查询清单、详情、召回与版本 Diff
    Artifact {
        #[command(subcommand)]
        sub: ArtifactCmd,
    },
    /// 当前节点上下文查询与向上一级编排 Agent 上报完成消息/出口
    Node {
        #[command(subcommand)]
        sub: NodeCmd,
    },
    /// 已派发 Agent 会话追踪查询与通用 Agent 间点对点发消息/唤醒
    Agent {
        #[command(subcommand)]
        sub: AgentCmd,
    },
    /// 编排派发、唤醒续跑、动态裂化与出口路由命令（仅限编排 Agent / 人类）
    Dispatch {
        #[command(subcommand)]
        sub: DispatchCmd,
    },
    /// 向审批中心发起结构化人类提问（阻塞等待人类回答完成后返回）
    Ask {
        #[arg(long)]
        json: String,
        #[arg(long, hide = true)]
        hot_wait_ms: Option<u64>,
    },
    /// 权限申请命令
    Permission {
        #[command(subcommand)]
        sub: PermissionCmd,
    },
    /// 推送交付件至 Gerrit 评审台
    Review {
        #[command(subcommand)]
        sub: ReviewCmd,
    },
    /// 审批单状态与列表查询
    Approval {
        #[command(subcommand)]
        sub: ApprovalCmd,
    },
    /// 受控工作流图补丁（需开启 security_floor.allow_orchestrator_patch）
    Graph {
        #[command(subcommand)]
        sub: GraphCmd,
    },
    /// 工作流市场打包、检索、发布与安装
    Market {
        #[command(subcommand)]
        sub: MarketCmd,
    },
    /// 以 stdio MCP Server 模式运行
    Mcp,
}

#[derive(Debug, Subcommand)]
enum MarketCmd {
    /// 生成 Ed25519 签名私钥（PKCS#8）并输出 publisher 公钥标识
    Keygen {
        #[arg(long)]
        out: PathBuf,
    },
    Pack {
        #[arg(long)]
        src: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        key: Option<PathBuf>,
    },
    Publish {
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long)]
        archive: PathBuf,
    },
    Search {
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long, default_value = "")]
        query: String,
    },
    Install {
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "latest")]
        version: String,
        #[arg(long)]
        dest: PathBuf,
    },
    Verify {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        require_signed: bool,
        #[arg(long)]
        trust_publisher: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ArtifactCmd {
    /// 登记节点交付件（写入 .zeroflow 金库并递增版本）
    Register {
        #[arg(long)]
        name: String,
        /// 可选目标节点（仅编排 Agent / 人类可为作用域内子节点代登记）
        #[arg(long)]
        target_node: Option<String>,
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        from_git: bool,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 校验必填交付件是否齐全（以及可选的文件基线完整性）
    Verify {
        #[arg(long)]
        target_node: Option<String>,
        /// 仅校验必填交付件是否齐全（不执行全量哈希扫描）
        #[arg(long)]
        completeness_only: bool,
    },
    /// 渐进式召回上游交付件内容（summary / section / full）
    Recall {
        #[arg(long)]
        target: String,
        #[arg(long, value_enum, default_value = "summary")]
        level: CliRecallLevel,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 列出工作流或指定节点的已登记交付件清单
    List {
        #[arg(long)]
        node_key: Option<String>,
        /// 仅返回每个交付件的最新版本
        #[arg(long)]
        latest_only: bool,
    },
    /// 查询单个交付件的全部版本元数据与评审线程状态
    Inspect {
        #[arg(long)]
        target: String,
        #[arg(long)]
        version: Option<u32>,
    },
    /// 查看交付件跨版本文本 Diff
    Diff {
        #[arg(long)]
        target: String,
        #[arg(long)]
        from_version: Option<u32>,
        #[arg(long)]
        to_version: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliRecallLevel {
    Summary,
    Section,
    Full,
}

impl From<CliRecallLevel> for RecallLevel {
    fn from(v: CliRecallLevel) -> Self {
        match v {
            CliRecallLevel::Summary => RecallLevel::Summary,
            CliRecallLevel::Section => RecallLevel::Section,
            CliRecallLevel::Full => RecallLevel::Full,
        }
    }
}

#[derive(Debug, Subcommand)]
enum NodeCmd {
    /// 查询节点任务要求、应产交付件清单、可用出口与最近上报（缺省为当前节点）
    Info {
        #[arg(long)]
        target: Option<String>,
    },
    /// 节点 Agent 或子工作流编排 Agent 向直接派发它的上一级编排 Agent 上报完成消息、交付内容及选择的出口
    Report {
        #[arg(long, default_value = "next")]
        output: String,
        #[arg(long)]
        summary: String,
        /// 可选逗号分隔的本次交付件 Key 列表（缺省自动汇总本节点已登记交付件）
        #[arg(long, value_delimiter = ',')]
        artifacts: Vec<String>,
        #[arg(long)]
        metadata_json: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum AgentCmd {
    /// 查询工作流内所有已派发 Agent 的详细会话记录（派发者、run_id、vendor_session_id、状态）
    List {
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        dispatched_by: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    /// 查询单个 Agent 会话的详细信息与历史消息收发记录
    Inspect {
        #[arg(long)]
        session: String,
    },
    /// 通用 Agent 间点对点发消息与唤醒工具（必须指定目标会话 ID：run_id 或 vendor_session_id）
    Send {
        /// 目标 Agent 的会话 ID（ZeroFlow `run_id` 或底层 Runtime `vendor_session_id`）
        #[arg(long)]
        to: String,
        #[arg(long)]
        message: String,
        /// 可选出口端口（节点向上级编排汇报完成时传入，如 next / error）
        #[arg(long)]
        output: Option<String>,
        #[arg(long, value_delimiter = ',')]
        artifacts: Vec<String>,
        #[arg(long)]
        metadata_json: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PermissionCmd {
    Request {
        #[arg(long)]
        json: String,
        #[arg(long, hide = true)]
        hot_wait_ms: Option<u64>,
    },
}

#[derive(Debug, Subcommand)]
enum ReviewCmd {
    /// 发起交付件评审（默认阻塞等待人类在对话页或审批中心完成评审后再返回结果）
    Submit {
        #[arg(long)]
        target: String,
        #[arg(long)]
        version: Option<u32>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, hide = true)]
        hot_wait_ms: Option<u64>,
        /// 不阻塞等待审批结果，仅建单返回
        #[arg(long)]
        no_wait: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ApprovalCmd {
    Status {
        #[arg(long)]
        id: String,
    },
    List {
        #[arg(long)]
        pending_only: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GraphCmd {
    Patch {
        #[arg(long)]
        json: String,
    },
}

#[derive(Debug, Subcommand)]
enum FlowCmd {
    /// 编排 Agent 在 start 节点初始化工作流状态并将用户原始请求写入 README.md
    Init {
        #[arg(long)]
        request: String,
        #[arg(long)]
        inputs_json: Option<String>,
        #[arg(long)]
        summary: Option<String>,
    },
    /// 查询当前工作流状态、节点拓扑、就绪节点、交付件与审批状态
    Status {
        #[arg(long)]
        scope: Option<String>,
        /// 兼容提示参数（实际以令牌绑定的 flow_id 为准）
        #[arg(long)]
        flow: Option<String>,
        #[arg(long)]
        include_events: bool,
        #[arg(long)]
        events_limit: Option<usize>,
    },
    /// 更新工作流级状态并同步刷新 README.md / RESUME.md
    Update {
        #[arg(long)]
        status: String,
        #[arg(long)]
        active_node: Option<String>,
        #[arg(long)]
        summary: Option<String>,
    },
    /// 向 README.md 编排备注区追加语义决策记录
    Note {
        #[arg(long)]
        append: String,
    },
    /// 触发指定节点定向返工
    Rework {
        #[arg(long)]
        target: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        max_reworks: Option<u32>,
    },
    /// 查询工作流审计事件日志
    Events {
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 在工作流结束时更新状态并打包归档至 .zeroflow/archives/
    Archive {
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 本地静态校验 `.zf.yaml` 工作流定义
    Validate {
        file: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum DispatchCmd {
    /// 异步派发下一个节点（或工作流节点的专属编排 Agent），立即返回 run_id 与派发记录
    Run {
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "")]
        brief: String,
    },
    /// 异步唤醒同一节点 Agent 会话（支持显式指定 --session <run_id|vendor_session_id>），立即返回回执
    Resume {
        #[arg(long)]
        target: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        message: Option<String>,
    },
    /// 向指定节点最新会话发送补充消息或打回要求（异步投递）
    Send {
        #[arg(long)]
        target: String,
        #[arg(long)]
        message: String,
    },
    /// 将 dynamic=true 节点裂化为多个子实例并编排内部连接边
    Split {
        #[arg(long)]
        target: String,
        #[arg(long)]
        items_json: String,
        #[arg(long)]
        edges_json: Option<String>,
    },
    /// 基于上游 `plan_source` 中的 `zeroflow-plan` 块自动展开 dynamic 节点（命中 Plan 门禁时默认阻塞等待审批）
    Expand {
        #[arg(long)]
        target: String,
        #[arg(long)]
        no_wait: bool,
    },
    /// 交付件核查通过后，登记节点完成状态、更新 README.md 并按所选出口路由（命中 review_gate 时默认阻塞等待评审完成）
    Complete {
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "next")]
        output: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        no_wait: bool,
    },
    /// 中止运行中的节点 Agent 并保留会话句柄
    Cancel {
        #[arg(long)]
        target: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    if let TopCmd::Flow {
        sub: FlowCmd::Validate { file },
    } = &cli.cmd
    {
        let raw = std::fs::read_to_string(file)
            .with_context(|| format!("读取 {} 失败", file.display()))?;
        let wf = parse_workflow_yaml(&raw)?;
        println!(
            "校验通过: {}@{} (共 {} 个顶层节点)",
            wf.id,
            wf.version,
            wf.nodes.len()
        );
        return Ok(());
    }

    if let TopCmd::Market { sub } = &cli.cmd {
        match sub {
            MarketCmd::Keygen { out } => {
                let (kp, pkcs8) = SigningKeyPair::generate()?;
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(out, &pkcs8)?;
                println!("publisher={}", kp.publisher_id());
                println!("key_file={}", out.display());
            }
            MarketCmd::Pack { src, out, key } => {
                let kp_opt = match key {
                    Some(k) => {
                        let bytes = std::fs::read(k)
                            .with_context(|| format!("读取签名私钥 {} 失败", k.display()))?;
                        Some(SigningKeyPair::from_pkcs8(&bytes)?)
                    }
                    None => None,
                };
                let man = pack_signed_workflow_dir(src, out, kp_opt.as_ref())?;
                println!(
                    "打包成功: {}@{} (signed={}) -> {}",
                    man.id,
                    man.version,
                    kp_opt.is_some(),
                    out.display()
                );
            }
            MarketCmd::Publish { catalog, archive } => {
                let cat = LocalMarketCatalog::open(catalog)?;
                let entry = cat.publish_archive(archive)?;
                println!("发布成功: {}@{} ({})", entry.id, entry.version, entry.blake3);
            }
            MarketCmd::Search { catalog, query } => {
                let cat = LocalMarketCatalog::open(catalog)?;
                let hits = cat.search(query)?;
                println!("{}", serde_json::to_string_pretty(&hits)?);
            }
            MarketCmd::Install {
                catalog,
                id,
                version,
                dest,
            } => {
                let cat = LocalMarketCatalog::open(catalog)?;
                let man = cat.install(id, version, dest)?;
                println!("安装成功: {}@{} -> {}", man.id, man.version, dest.display());
            }
            MarketCmd::Verify {
                archive,
                require_signed,
                trust_publisher,
            } => {
                let policy = if *require_signed {
                    TrustPolicy::strict(trust_publisher.iter().cloned())
                } else {
                    TrustPolicy {
                        allow_unsigned: true,
                        trusted_publishers: trust_publisher.iter().cloned().collect(),
                    }
                };
                let tmp = std::env::temp_dir().join(format!("zf-verify-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&tmp);
                let res = verify_and_extract_zfw_with_trust(archive, &tmp, &policy);
                let _ = std::fs::remove_dir_all(&tmp);
                let (man, signed) = res?;
                println!(
                    "验证通过: {}@{} publisher={} signed={}",
                    man.id, man.version, man.publisher, signed
                );
            }
        }
        return Ok(());
    }

    let socket = cli
        .socket
        .or_else(|| std::env::var("ZF_SOCKET").ok())
        .context("缺少本地 IPC 端点：请传入 `--socket` 或设置环境变量 `ZF_SOCKET`")?;
    let token = cli
        .token
        .or_else(|| std::env::var("ZF_RUN_TOKEN").ok())
        .context("缺少作用域令牌：请传入 `--token` 或设置环境变量 `ZF_RUN_TOKEN`")?;

    if matches!(cli.cmd, TopCmd::Mcp) {
        return zf_cli::mcp::run_stdio_mcp(socket, token).await;
    }

    let command = match cli.cmd {
        TopCmd::Flow { sub } => match sub {
            FlowCmd::Init {
                request,
                inputs_json,
                summary,
            } => {
                let parsed_inputs = match inputs_json {
                    Some(raw) => Some(serde_json::from_str(&raw)?),
                    None => None,
                };
                IpcCommand::FlowInit {
                    request,
                    inputs_json: parsed_inputs,
                    summary,
                }
            }
            FlowCmd::Status {
                scope,
                flow: _,
                include_events,
                events_limit,
            } => IpcCommand::FlowStatus {
                scope,
                include_events,
                events_limit,
            },
            FlowCmd::Update {
                status,
                active_node,
                summary,
            } => IpcCommand::FlowUpdate {
                status,
                active_node_key: active_node,
                summary,
            },
            FlowCmd::Note { append } => IpcCommand::FlowNote { append },
            FlowCmd::Rework {
                target,
                reason,
                max_reworks,
            } => IpcCommand::FlowRework {
                target,
                reason,
                max_reworks,
            },
            FlowCmd::Events { node, limit } => IpcCommand::FlowEvents {
                node_key: node,
                limit,
            },
            FlowCmd::Archive { summary, out } => IpcCommand::FlowArchive {
                summary,
                out_path: out.map(|p| p.display().to_string()),
            },
            FlowCmd::Validate { .. } => unreachable!(),
        },
        TopCmd::Artifact { sub } => match sub {
            ArtifactCmd::Register {
                name,
                target_node,
                from,
                from_git,
                metadata_json,
            } => {
                let metadata = match metadata_json {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => serde_json::json!({}),
                };
                IpcCommand::ArtifactRegister {
                    name,
                    target_node,
                    artifact_type: None,
                    from_path: from.map(|p| p.display().to_string()),
                    from_git,
                    metadata,
                }
            }
            ArtifactCmd::Verify {
                target_node,
                completeness_only,
            } => IpcCommand::ArtifactVerify {
                target_node,
                completeness_only,
            },
            ArtifactCmd::Recall {
                target,
                level,
                section,
                offset,
                limit,
            } => IpcCommand::ArtifactRecall {
                target,
                level: level.into(),
                section,
                offset,
                limit,
            },
            ArtifactCmd::List {
                node_key,
                latest_only,
            } => IpcCommand::ArtifactList {
                node_key,
                latest_only,
            },
            ArtifactCmd::Inspect { target, version } => {
                IpcCommand::ArtifactInspect { target, version }
            }
            ArtifactCmd::Diff {
                target,
                from_version,
                to_version,
            } => IpcCommand::ArtifactDiff {
                target,
                from_version,
                to_version,
            },
        },
        TopCmd::Node { sub } => match sub {
            NodeCmd::Info { target } => IpcCommand::NodeInfo { target },
            NodeCmd::Report {
                output,
                summary,
                artifacts,
                metadata_json,
            } => {
                let metadata = match metadata_json {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => serde_json::json!({}),
                };
                IpcCommand::NodeReport {
                    output,
                    summary,
                    artifacts,
                    metadata,
                }
            }
        },
        TopCmd::Agent { sub } => match sub {
            AgentCmd::List {
                node,
                dispatched_by,
                status,
            } => IpcCommand::AgentList {
                node_key: node,
                dispatched_by,
                status,
            },
            AgentCmd::Inspect { session } => IpcCommand::AgentInspect { session },
            AgentCmd::Send {
                to,
                message,
                output,
                artifacts,
                metadata_json,
            } => {
                let metadata = match metadata_json {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => serde_json::json!({}),
                };
                IpcCommand::AgentSend {
                    to_session: to,
                    message,
                    output,
                    artifacts,
                    metadata,
                }
            }
        },
        TopCmd::Ask {
            json,
            hot_wait_ms: _,
        } => {
            let payload: ApprovalPayload = serde_json::from_str(&json)?;
            IpcCommand::Ask {
                payload,
                hot_wait_ms: None,
                resume_session_id: None,
            }
        }
        TopCmd::Permission {
            sub:
                PermissionCmd::Request {
                    json,
                    hot_wait_ms: _,
                },
        } => {
            let payload: ApprovalPayload = serde_json::from_str(&json)?;
            IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms: None,
                resume_session_id: None,
            }
        }
        TopCmd::Review {
            sub:
                ReviewCmd::Submit {
                    target,
                    version,
                    title,
                    hot_wait_ms: _,
                    no_wait,
                },
        } => IpcCommand::ReviewSubmit {
            artifact_key: target,
            patchset_version: version,
            title,
            hot_wait_ms: None,
            wait: !no_wait,
        },
        TopCmd::Approval { sub } => match sub {
            ApprovalCmd::Status { id } => IpcCommand::ApprovalStatus { approval_id: id },
            ApprovalCmd::List { pending_only } => IpcCommand::ApprovalList { pending_only },
        },
        TopCmd::Graph {
            sub: GraphCmd::Patch { json },
        } => IpcCommand::GraphPatch {
            patch_json: serde_json::from_str(&json)?,
        },
        TopCmd::Dispatch { sub } => match sub {
            DispatchCmd::Run { target, brief } => IpcCommand::DispatchRun { target, brief },
            DispatchCmd::Resume {
                target,
                session,
                message,
            } => IpcCommand::DispatchResume {
                target,
                session_id: session,
                message,
            },
            DispatchCmd::Send { target, message } => {
                IpcCommand::NodeSendMessage { target, message }
            }
            DispatchCmd::Split {
                target,
                items_json,
                edges_json,
            } => {
                let items = serde_json::from_str(&items_json)?;
                let edges = match edges_json {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => Vec::new(),
                };
                IpcCommand::DynamicSplit {
                    target,
                    items,
                    edges,
                }
            }
            DispatchCmd::Expand { target, no_wait } => IpcCommand::DynamicExpand {
                target,
                wait_for_approval: !no_wait,
            },
            DispatchCmd::Complete {
                target,
                output,
                summary,
                no_wait,
            } => IpcCommand::NodeComplete {
                target,
                output,
                summary,
                wait_for_review: !no_wait,
            },
            DispatchCmd::Cancel { target } => IpcCommand::DispatchCancel { target },
        },
        TopCmd::Market { .. } | TopCmd::Mcp => unreachable!(),
    };

    let resp = send_ipc_request(&socket, &IpcEnvelope { token, command }).await?;
    println!("{}", serde_json::to_string_pretty(&resp)?);
    if matches!(resp, IpcResponse::Err { .. }) {
        std::process::exit(2);
    }
    Ok(())
}
