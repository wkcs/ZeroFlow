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
#[command(name = "zf", about = "ZeroFlow 工作流金库、审批与编排 CLI")]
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
    /// 交付件登记、核查、召回、清单与 Diff
    Artifact {
        #[command(subcommand)]
        sub: ArtifactCmd,
    },
    /// 向审批中心发起结构化人类提问
    Ask {
        #[arg(long)]
        json: String,
        #[arg(long)]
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
    /// 工作流状态、备注、返工与本地静态校验
    Flow {
        #[command(subcommand)]
        sub: FlowCmd,
    },
    /// 编排派发命令（仅限 orchestrator / human）
    Dispatch {
        #[command(subcommand)]
        sub: DispatchCmd,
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
    Register {
        #[arg(long)]
        name: String,
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        from_git: bool,
    },
    Verify {
        #[arg(long)]
        target_node: Option<String>,
    },
    Recall {
        #[arg(long)]
        target: String,
        #[arg(long, value_enum, default_value = "summary")]
        level: CliRecallLevel,
        #[arg(long)]
        section: Option<String>,
    },
    List {
        #[arg(long)]
        node_key: Option<String>,
    },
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
enum PermissionCmd {
    Request {
        #[arg(long)]
        json: String,
        #[arg(long)]
        hot_wait_ms: Option<u64>,
    },
}

#[derive(Debug, Subcommand)]
enum ReviewCmd {
    Submit {
        #[arg(long)]
        target: String,
        #[arg(long)]
        version: Option<u32>,
        #[arg(long)]
        title: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum FlowCmd {
    Status,
    Note {
        #[arg(long)]
        append: String,
    },
    Rework {
        #[arg(long)]
        target: String,
        #[arg(long)]
        reason: String,
    },
    Validate {
        file: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum DispatchCmd {
    Run {
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "")]
        brief: String,
    },
    Resume {
        #[arg(long)]
        target: String,
    },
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
        println!("校验通过: {}@{} (共 {} 个顶层节点)", wf.id, wf.version, wf.nodes.len());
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
        TopCmd::Artifact { sub } => match sub {
            ArtifactCmd::Register {
                name,
                from,
                from_git,
            } => IpcCommand::ArtifactRegister {
                name,
                artifact_type: None,
                from_path: from.map(|p| p.display().to_string()),
                from_git,
                metadata: serde_json::json!({}),
            },
            ArtifactCmd::Verify { target_node } => IpcCommand::ArtifactVerify { target_node },
            ArtifactCmd::Recall {
                target,
                level,
                section,
            } => IpcCommand::ArtifactRecall {
                target,
                level: level.into(),
                section,
                offset: None,
                limit: None,
            },
            ArtifactCmd::List { node_key } => IpcCommand::ArtifactList { node_key },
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
        TopCmd::Ask { json, hot_wait_ms } => {
            let payload: ApprovalPayload = serde_json::from_str(&json)?;
            IpcCommand::Ask {
                payload,
                hot_wait_ms,
                resume_session_id: None,
            }
        }
        TopCmd::Permission {
            sub: PermissionCmd::Request { json, hot_wait_ms },
        } => {
            let payload: ApprovalPayload = serde_json::from_str(&json)?;
            IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms,
                resume_session_id: None,
            }
        }
        TopCmd::Review {
            sub:
                ReviewCmd::Submit {
                    target,
                    version,
                    title,
                },
        } => IpcCommand::ReviewSubmit {
            artifact_key: target,
            patchset_version: version,
            title,
        },
        TopCmd::Flow { sub } => match sub {
            FlowCmd::Status => IpcCommand::FlowStatus,
            FlowCmd::Note { append } => IpcCommand::FlowNote { append },
            FlowCmd::Rework { target, reason } => IpcCommand::FlowRework { target, reason },
            FlowCmd::Validate { .. } => unreachable!(),
        },
        TopCmd::Dispatch { sub } => match sub {
            DispatchCmd::Run { target, brief } => IpcCommand::DispatchRun { target, brief },
            DispatchCmd::Resume { target } => IpcCommand::DispatchResume { target },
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
