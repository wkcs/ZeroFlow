//! `zf` 命令行与 `zf mcp` MCP Server 统一入口（v3.0：1:1 对齐 14 工具 + 扁平 Flag / stdin / file + `zf validate` / `zf doctor` / `zf hook`）。

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use zf_cli::mcp::{parse_permission_payload, parse_question_payload};
use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::ipc::{
    DynamicSplitEdge, DynamicSplitItem, IpcCommand, IpcEnvelope, IpcResponse, RecallLevel,
};
use zf_contracts::model::{ApprovalPayload, QuestionField, QuestionFieldType};
use zf_host::send_ipc_request;
use zf_market::{
    pack_signed_workflow_dir, validate_workflow_package_dir, verify_and_extract_zfw_with_trust,
    LocalMarketCatalog, SigningKeyPair, TrustPolicy,
};

#[derive(Debug, Parser)]
#[command(
    name = "zf",
    about = "ZeroFlow 工作流状态管理、交付物金库、审批、实时 Hook 与层级编排 CLI"
)]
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
    /// 一键获取当前节点聚合上下文（目标、必填交付件与模板、合法出口、上游产物与返工批注）
    Context {
        #[arg(long)]
        target: Option<String>,
    },
    /// 工作流状态查询、备注、事件、归档与本地静态校验
    Flow {
        #[command(subcommand)]
        sub: FlowCmd,
    },
    /// 交付件登记、渐进读取、核查、清单、详情与 Diff
    Artifact {
        #[command(subcommand)]
        sub: ArtifactCmd,
    },
    /// 节点信息查询、完成上报、验收推进与定向返工
    Node {
        #[command(subcommand)]
        sub: NodeCmd,
    },
    /// 动态节点展开与裂化
    Dynamic {
        #[command(subcommand)]
        sub: DynamicCmd,
    },
    /// 编排异步派发、唤醒续跑与中止（仅限编排 Agent / 人类）
    Dispatch {
        #[command(subcommand)]
        sub: DispatchCmd,
    },
    /// 向审批中心发起结构化人类提问（支持扁平 Flag、--from-file 或 --json -）
    Ask {
        /// JSON 载荷（传入 `-` 从 stdin 读取；可省略改用扁平 Flag）
        #[arg(long)]
        json: Option<String>,
        /// 从指定 JSON 文件读取提问载荷
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// 扁平写法：提问标题
        #[arg(long)]
        title: Option<String>,
        /// 扁平写法：背景说明
        #[arg(long)]
        prompt: Option<String>,
        /// 扁平写法：可重复传入单选选项（推荐项放首位）
        #[arg(long)]
        choice: Vec<String>,
        /// 扁平写法：可重复传入多选选项
        #[arg(long)]
        multi: Vec<String>,
        /// 扁平写法：增加一个确认开关问题
        #[arg(long)]
        confirm: Option<String>,
        /// 扁平写法：增加一个文本输入问题键名
        #[arg(long)]
        text_key: Option<String>,
        /// 扁平写法：文本输入问题标签
        #[arg(long)]
        text_label: Option<String>,
        /// 热等待超时毫秒数（缺省读取 ZF_APPROVAL_HOT_WAIT_MS）
        #[arg(long)]
        hot_wait_ms: Option<u64>,
    },
    /// 高风险操作权限申请（支持扁平 Flag、--from-file 或 --json -）
    Permission {
        #[command(subcommand)]
        sub: PermissionCmd,
    },
    /// 推送交付件至评审台（开发者/人工工具）
    Review {
        #[command(subcommand)]
        sub: ReviewCmd,
    },
    /// 审批单状态与列表查询
    Approval {
        #[command(subcommand)]
        sub: ApprovalCmd,
    },
    /// 已派发 Agent 会话追踪查询（开发者/人工诊断）
    Agent {
        #[command(subcommand)]
        sub: AgentCmd,
    },
    /// 受控工作流图补丁（需开启 security_floor.allow_orchestrator_patch）
    Graph {
        #[command(subcommand)]
        sub: GraphCmd,
    },
    /// 离线校验 `.zf.yaml` 工作流文件或 `.zfw` 插件包目录（含 agents / skills / templates）
    Validate {
        path: PathBuf,
    },
    /// 离线检查本机 Runtime CLI 环境、版本与真实能力分级矩阵（Tier 1 / Tier 2）
    Doctor,
    /// 工作流市场打包、检索、发布、校验与安装
    Market {
        #[command(subcommand)]
        sub: MarketCmd,
    },
    /// 以 stdio MCP Server 模式运行（14 正交工具 + 按角色裁剪）
    Mcp,
    /// ZeroFlow 原生实时钩子执行器（供 Runtime PreToolUse / SessionStart / Stop / PostToolUse 调用）
    Hook {
        #[command(subcommand)]
        sub: HookCmd,
    },
    /// 启动 ZeroFlow 远端无头工作台服务（供桌面端 SSH / WSL 远程窗口直连，零开放端口）
    Serve {
        /// 以标准输入输出多路复用 JSON-RPC + 事件流模式运行（默认模式）
        #[arg(long, default_value_t = true)]
        stdio: bool,
        /// 覆盖远端 ZEROFLOW_HOME 数据目录（缺省 ~/.zeroflow）
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// 覆盖内置资产根目录（缺省自动解析或释放编译期内嵌资产）
        #[arg(long)]
        builtins_root: Option<PathBuf>,
        /// 仅输出协议版本与主机平台信息 JSON 并立即退出（供远端探测使用）
        #[arg(long)]
        info: bool,
    },
}

#[derive(Debug, Subcommand)]
enum HookCmd {
    /// 工具执行前实时安全拦截（禁原生 Ask + 精准保护 .zeroflow 只读 + 转发 ZPF Hook）
    PreTool,
    /// 会话启动 / 恢复 / 压缩后注入极简节点状态与核心铁律
    SessionStart,
    /// 执行节点退出前检查必填交付件与上报状态
    Stop,
    /// 工具执行后旁路审计上报
    PostTool,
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
    /// 登记节点交付件（写入宿主真相库并单向镜像至 .zeroflow；支持 --content / --from / --from-git）
    Register {
        #[arg(long)]
        name: String,
        /// 可选目标节点（仅编排 Agent / 人类可为作用域内子节点代登记）
        #[arg(long)]
        target_node: Option<String>,
        /// 直接传入文本/Markdown 内容（传入 `-` 从 stdin 读取，免写临时文件）
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        from_git: bool,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 统一渐进式只读查询交付件（mode: list | summary | section | full | diff）
    Read {
        #[arg(long, value_enum, default_value = "list")]
        mode: CliReadMode,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        node_key: Option<String>,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        from_version: Option<u32>,
        #[arg(long)]
        to_version: Option<u32>,
        /// mode=list 时返回全部历史版本而非仅最新版本
        #[arg(long)]
        all_versions: bool,
    },
    /// 校验必填交付件是否齐全（以及可选的文件基线完整性）
    Verify {
        #[arg(long)]
        target_node: Option<String>,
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
enum CliReadMode {
    List,
    Summary,
    Section,
    Full,
    Diff,
}

impl CliReadMode {
    fn as_str(self) -> &'static str {
        match self {
            CliReadMode::List => "list",
            CliReadMode::Summary => "summary",
            CliReadMode::Section => "section",
            CliReadMode::Full => "full",
            CliReadMode::Diff => "diff",
        }
    }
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
        #[arg(long, value_delimiter = ',')]
        artifacts: Vec<String>,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 编排 Agent 确认节点齐全后提交完成并路由（命中 review_gate 时默认阻塞等待评审）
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
    /// 编排 Agent 触发指定节点定向返工
    Rework {
        #[arg(long)]
        target: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        max_reworks: Option<u32>,
    },
}

#[derive(Debug, Subcommand)]
enum DynamicCmd {
    /// 展开 dynamic=true 节点（可自动解析上游 plan_source，也可通过 --from-file 或 --items-json 显式裂化）
    Expand {
        #[arg(long)]
        target: String,
        /// 包含 items/edges（或直接为 items 数组）的 JSON 文件
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// 显式子任务清单 JSON（传入 `-` 从 stdin 读取）
        #[arg(long)]
        items_json: Option<String>,
        /// 显式内部边 JSON（传入 `-` 从 stdin 读取）
        #[arg(long)]
        edges_json: Option<String>,
        #[arg(long)]
        no_wait: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AgentCmd {
    /// 查询工作流内所有已派发 Agent 的详细会话记录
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
    /// 向指定会话发送点对点消息与唤醒
    Send {
        #[arg(long)]
        to: String,
        #[arg(long)]
        message: String,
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
        /// JSON 载荷（传入 `-` 从 stdin 读取；可省略改用扁平 Flag）
        #[arg(long)]
        json: Option<String>,
        /// 从指定 JSON 文件读取权限申请载荷
        #[arg(long)]
        from_file: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        action: Option<String>,
        #[arg(long)]
        resource: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        hot_wait_ms: Option<u64>,
    },
}

#[derive(Debug, Subcommand)]
enum ReviewCmd {
    /// 发起交付件评审（默认阻塞等待人类完成评审后返回）
    Submit {
        #[arg(long)]
        target: String,
        #[arg(long)]
        version: Option<u32>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        hot_wait_ms: Option<u64>,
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
        /// 节点补丁 JSON（传入 `-` 从 stdin 读取）
        #[arg(long)]
        json: Option<String>,
        /// 从 JSON 文件读取节点补丁
        #[arg(long)]
        from_file: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum FlowCmd {
    /// 查询当前工作流状态、节点拓扑、就绪节点、交付件与审批状态
    Status {
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        include_events: bool,
        #[arg(long)]
        events_limit: Option<usize>,
    },
    /// 向 README.md 编排备注区追加语义决策记录
    Note {
        #[arg(long)]
        append: String,
    },
    /// 触发指定节点定向返工（同 `zf node rework`）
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
    /// 在工作流结束时打包归档至 .zeroflow/archives/
    Archive {
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 本地静态校验 `.zf.yaml` 工作流定义或插件包目录
    Validate {
        path: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum DispatchCmd {
    /// 异步派发目标节点，立即返回 run_id
    Run {
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "")]
        brief: String,
    },
    /// 异步唤醒同一节点 Agent 会话继续执行
    Resume {
        #[arg(long)]
        target: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        message: Option<String>,
    },
    /// 中止运行中的节点 Agent 并保留会话句柄
    Cancel {
        #[arg(long)]
        target: String,
    },
    /// 兼容：向指定节点最新会话发送补充消息
    Send {
        #[arg(long)]
        target: String,
        #[arg(long)]
        message: String,
    },
    /// 兼容：将 dynamic=true 节点裂化为多个子实例（推荐使用 `zf dynamic expand`）
    Split {
        #[arg(long)]
        target: String,
        #[arg(long)]
        items_json: String,
        #[arg(long)]
        edges_json: Option<String>,
    },
    /// 兼容：展开 dynamic 节点（同 `zf dynamic expand`）
    Expand {
        #[arg(long)]
        target: String,
        #[arg(long)]
        no_wait: bool,
    },
    /// 兼容：验收并完成节点（同 `zf node complete`）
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
}

fn read_text_arg_or_stdin(raw: &str) -> Result<String> {
    if raw == "-" {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("从 stdin 读取输入失败")?;
        Ok(buf)
    } else {
        Ok(raw.to_string())
    }
}

fn read_json_value_from_args(
    json: Option<&str>,
    from_file: Option<&Path>,
) -> Result<Option<serde_json::Value>> {
    if let Some(p) = from_file {
        let raw = std::fs::read_to_string(p)
            .with_context(|| format!("读取 JSON 文件 {} 失败", p.display()))?;
        let val = serde_json::from_str(&raw)
            .with_context(|| format!("解析 JSON 文件 {} 失败", p.display()))?;
        return Ok(Some(val));
    }
    if let Some(raw_arg) = json {
        let raw = read_text_arg_or_stdin(raw_arg)?;
        let val = serde_json::from_str(&raw).context("解析 --json 参数失败")?;
        return Ok(Some(val));
    }
    Ok(None)
}

fn resolve_hot_wait_ms(cli_val: Option<u64>) -> Option<u64> {
    cli_val
        .or_else(|| {
            std::env::var("ZF_APPROVAL_HOT_WAIT_MS")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
        })
        .filter(|&ms| ms > 0)
}

fn run_offline_validate(path: &Path) -> Result<()> {
    let pkg_dir = if path.is_dir() {
        Some(path.to_path_buf())
    } else if path.file_name().and_then(|f| f.to_str()) == Some("zfw.toml") {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    };

    if let Some(dir) = pkg_dir {
        let (manifest, wf) = validate_workflow_package_dir(&dir)
            .with_context(|| format!("工作流插件包 {} 校验失败", dir.display()))?;
        println!(
            "插件包校验通过: {}@{} (workflow={}, 顶层节点 {} 个, agents={}, skills={}, templates={})",
            manifest.id,
            manifest.version,
            wf.id,
            wf.nodes.len(),
            manifest.assets.agents_dir.as_deref().unwrap_or("agents"),
            manifest.assets.skills_dir.as_deref().unwrap_or("skills"),
            manifest.assets.templates_dir.as_deref().unwrap_or("templates"),
        );
        return Ok(());
    }

    let raw =
        std::fs::read_to_string(path).with_context(|| format!("读取 {} 失败", path.display()))?;
    let wf = parse_workflow_yaml(&raw)?;
    println!(
        "工作流校验通过: {}@{} (共 {} 个顶层节点)",
        wf.id,
        wf.version,
        wf.nodes.len()
    );
    Ok(())
}

fn probe_cli_version(candidates: &[&str]) -> Option<(String, String)> {
    for bin in candidates {
        let out = std::process::Command::new(bin).arg("--version").output();
        if let Ok(o) = out {
            if o.status.success() {
                let text = String::from_utf8_lossy(&o.stdout);
                let first_line = text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .or_else(|| {
                        let err = String::from_utf8_lossy(&o.stderr);
                        if !err.trim().is_empty() {
                            Some("installed")
                        } else {
                            None
                        }
                    })
                    .unwrap_or("installed")
                    .trim()
                    .to_string();
                return Some(((*bin).to_string(), first_line));
            }
        }
    }
    None
}

fn run_offline_doctor() {
    println!("ZeroFlow Doctor — 本机工具链与 Runtime 能力诊断 (v{})", env!("CARGO_PKG_VERSION"));
    println!("================================================================================");

    let git_status = probe_cli_version(&["git", "git.exe"]);
    match &git_status {
        Some((bin, ver)) => println!("[OK] git ({bin}): {ver} — 支持独立节点 Git Worktree 物理隔离"),
        None => println!("[WARN] git: 未检测到，多节点并发隔离与 from_git 代码采集将不可用"),
    }
    println!();
    println!(
        "{:<14} {:<8} {:<10} {:<6} {:<12} {:<10} Version / Notes",
        "Runtime", "Tier", "Status", "MCP", "NativeHook", "Blacklist"
    );
    println!("{}", "-".repeat(92));

    struct RuntimeCheck {
        id: &'static str,
        tier: &'static str,
        bins: &'static [&'static str],
        mcp: &'static str,
        hooks: &'static str,
        blacklist: &'static str,
        note: &'static str,
    }

    let checks = [
        RuntimeCheck {
            id: "claude-code",
            tier: "Tier 1",
            bins: &["claude", "claude.cmd", "claude.exe"],
            mcp: "YES",
            hooks: "YES (4-ev)",
            blacklist: "YES",
            note: "全能力：MCP + 原生 PreTool/SessionStart/Stop/PostTool Hook + 工具黑名单",
        },
        RuntimeCheck {
            id: "opencode",
            tier: "Tier 1",
            bins: &["opencode", "opencode.cmd", "opencode.exe"],
            mcp: "YES",
            hooks: "PARTIAL",
            blacklist: "NO",
            note: "支持 MCP + instructions 注入，宿主真相金库兜底防篡改",
        },
        RuntimeCheck {
            id: "codex",
            tier: "Tier 2",
            bins: &["codex", "codex.cmd", "codex.exe"],
            mcp: "YES",
            hooks: "NO",
            blacklist: "NO",
            note: "MCP + app-server JSON-RPC，无原生 Hook（宿主真相金库 + 提示约束）",
        },
        RuntimeCheck {
            id: "cursor-cli",
            tier: "Tier 2",
            bins: &["cursor-agent", "cursor-agent.cmd", "cursor-agent.exe"],
            mcp: "NO",
            hooks: "NO",
            blacklist: "NO",
            note: "通过 `zf` CLI 交互，无托管 MCP/Hook（宿主真相金库兜底）",
        },
    ];

    for c in checks {
        let (status, detail) = match probe_cli_version(c.bins) {
            Some((bin, ver)) => ("READY", format!("{bin}: {ver} | {}", c.note)),
            None => ("MISSING", format!("未安装 CLI | {}", c.note)),
        };
        println!(
            "{:<14} {:<8} {:<10} {:<6} {:<12} {:<10} {}",
            c.id, c.tier, status, c.mcp, c.hooks, c.blacklist, detail
        );
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    if let TopCmd::Validate { path } = &cli.cmd {
        return run_offline_validate(path);
    }

    if let TopCmd::Doctor = &cli.cmd {
        run_offline_doctor();
        return Ok(());
    }

    if let TopCmd::Serve {
        stdio: _,
        data_dir,
        builtins_root,
        info,
    } = &cli.cmd
    {
        if *info {
            println!("{}", zf_workbench::server::server_info_json());
            return Ok(());
        }
        return zf_workbench::server::run_stdio_server(data_dir.clone(), builtins_root.clone())
            .await;
    }

    if let TopCmd::Flow {
        sub: FlowCmd::Validate { path },
    } = &cli.cmd
    {
        return run_offline_validate(path);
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

    if let TopCmd::Hook { sub } = &cli.cmd {
        let ev = match sub {
            HookCmd::PreTool => zf_cli::hook::HookEventKind::PreTool,
            HookCmd::SessionStart => zf_cli::hook::HookEventKind::SessionStart,
            HookCmd::Stop => zf_cli::hook::HookEventKind::Stop,
            HookCmd::PostTool => zf_cli::hook::HookEventKind::PostTool,
        };
        return zf_cli::hook::run_hook_cli(ev, cli.socket, cli.token).await;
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
        TopCmd::Context { target } => IpcCommand::Context { target },
        TopCmd::Flow { sub } => match sub {
            FlowCmd::Status {
                scope,
                include_events,
                events_limit,
            } => IpcCommand::FlowStatus {
                scope,
                include_events,
                events_limit,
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
                content,
                from,
                from_git,
                metadata_json,
            } => {
                let content_resolved = match content {
                    Some(raw) => Some(read_text_arg_or_stdin(&raw)?),
                    None => None,
                };
                if content_resolved.is_none() && from.is_none() && !from_git {
                    bail!("请至少指定 --content <text|->、--from <path> 或 --from-git 之一");
                }
                let metadata = match metadata_json {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => serde_json::json!({}),
                };
                IpcCommand::ArtifactRegister {
                    name,
                    target_node,
                    artifact_type: None,
                    from_path: from.map(|p| p.display().to_string()),
                    content: content_resolved,
                    from_git,
                    metadata,
                }
            }
            ArtifactCmd::Read {
                mode,
                target,
                node_key,
                section,
                offset,
                limit,
                from_version,
                to_version,
                all_versions,
            } => IpcCommand::ArtifactRead {
                mode: mode.as_str().to_string(),
                target,
                node_key,
                section,
                offset,
                limit,
                from_version,
                to_version,
                latest_only: !all_versions,
            },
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
            NodeCmd::Complete {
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
            NodeCmd::Rework {
                target,
                reason,
                max_reworks,
            } => IpcCommand::FlowRework {
                target,
                reason,
                max_reworks,
            },
        },
        TopCmd::Dynamic { sub } => match sub {
            DynamicCmd::Expand {
                target,
                from_file,
                items_json,
                edges_json,
                no_wait,
            } => {
                let mut items: Option<Vec<DynamicSplitItem>> = None;
                let mut edges: Option<Vec<DynamicSplitEdge>> = None;

                if let Some(val) = read_json_value_from_args(None, from_file.as_deref())? {
                    if val.is_array() {
                        items = Some(serde_json::from_value(val)?);
                    } else if let Some(obj) = val.as_object() {
                        if let Some(iv) = obj.get("items") {
                            items = Some(serde_json::from_value(iv.clone())?);
                        }
                        if let Some(ev) = obj.get("edges") {
                            edges = Some(serde_json::from_value(ev.clone())?);
                        }
                    } else {
                        bail!("--from-file 内容须为包含 items/edges 的 JSON 对象或 items 数组");
                    }
                }
                if let Some(raw_items) = items_json {
                    let s = read_text_arg_or_stdin(&raw_items)?;
                    items = Some(serde_json::from_str(&s)?);
                }
                if let Some(raw_edges) = edges_json {
                    let s = read_text_arg_or_stdin(&raw_edges)?;
                    edges = Some(serde_json::from_str(&s)?);
                }

                IpcCommand::DynamicExpand {
                    target,
                    wait_for_approval: !no_wait,
                    items,
                    edges,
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
            from_file,
            title,
            prompt,
            choice,
            multi,
            confirm,
            text_key,
            text_label,
            hot_wait_ms,
        } => {
            let payload = if let Some(val) =
                read_json_value_from_args(json.as_deref(), from_file.as_deref())?
            {
                parse_question_payload(&val).map_err(anyhow::Error::msg)?
            } else {
                let title = title.context("缺少提问标题 --title（或改用 --json / --from-file）")?;
                let prompt = prompt.unwrap_or_else(|| title.clone());
                let mut fields: Vec<QuestionField> = Vec::new();
                if !choice.is_empty() {
                    let default_value = choice.first().cloned().map(serde_json::Value::String);
                    fields.push(QuestionField {
                        key: "choice".into(),
                        label: prompt.clone(),
                        field_type: QuestionFieldType::SingleSelect,
                        required: true,
                        options: choice,
                        default_value,
                    });
                }
                if !multi.is_empty() {
                    fields.push(QuestionField {
                        key: "choices".into(),
                        label: prompt.clone(),
                        field_type: QuestionFieldType::MultiSelect,
                        required: true,
                        options: multi,
                        default_value: None,
                    });
                }
                if let Some(lbl) = confirm {
                    fields.push(QuestionField {
                        key: "confirm".into(),
                        label: lbl,
                        field_type: QuestionFieldType::Confirm,
                        required: true,
                        options: Vec::new(),
                        default_value: Some(serde_json::Value::Bool(true)),
                    });
                }
                if let Some(tk) = text_key {
                    fields.push(QuestionField {
                        key: tk.clone(),
                        label: text_label.unwrap_or(tk),
                        field_type: QuestionFieldType::Text,
                        required: true,
                        options: Vec::new(),
                        default_value: None,
                    });
                }
                if fields.is_empty() {
                    fields.push(QuestionField {
                        key: "answer".into(),
                        label: prompt.clone(),
                        field_type: QuestionFieldType::Text,
                        required: true,
                        options: Vec::new(),
                        default_value: None,
                    });
                }
                ApprovalPayload::Question {
                    title,
                    prompt,
                    fields,
                }
            };
            IpcCommand::Ask {
                payload,
                hot_wait_ms: resolve_hot_wait_ms(hot_wait_ms),
                resume_session_id: None,
            }
        }
        TopCmd::Permission {
            sub:
                PermissionCmd::Request {
                    json,
                    from_file,
                    title,
                    action,
                    resource,
                    reason,
                    hot_wait_ms,
                },
        } => {
            let payload = if let Some(val) =
                read_json_value_from_args(json.as_deref(), from_file.as_deref())?
            {
                parse_permission_payload(&val).map_err(anyhow::Error::msg)?
            } else {
                ApprovalPayload::Permission {
                    title: title.context("缺少 --title（或改用 --json / --from-file）")?,
                    action: action.context("缺少 --action")?,
                    resource: resource.context("缺少 --resource")?,
                    reason: reason.context("缺少 --reason")?,
                }
            };
            IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms: resolve_hot_wait_ms(hot_wait_ms),
                resume_session_id: None,
            }
        }
        TopCmd::Review {
            sub:
                ReviewCmd::Submit {
                    target,
                    version,
                    title,
                    hot_wait_ms,
                    no_wait,
                },
        } => IpcCommand::ReviewSubmit {
            artifact_key: target,
            patchset_version: version,
            title,
            hot_wait_ms: resolve_hot_wait_ms(hot_wait_ms),
            wait: !no_wait,
        },
        TopCmd::Approval { sub } => match sub {
            ApprovalCmd::Status { id } => IpcCommand::ApprovalStatus { approval_id: id },
            ApprovalCmd::List { pending_only } => IpcCommand::ApprovalList { pending_only },
        },
        TopCmd::Graph {
            sub: GraphCmd::Patch { json, from_file },
        } => {
            let val = read_json_value_from_args(json.as_deref(), from_file.as_deref())?
                .context("请提供 --json <json|-> 或 --from-file <path>")?;
            let patch_json = val
                .get("node")
                .or_else(|| val.get("patch"))
                .cloned()
                .unwrap_or(val);
            IpcCommand::GraphPatch { patch_json }
        }
        TopCmd::Dispatch { sub } => match sub {
            DispatchCmd::Run { target, brief } => IpcCommand::Dispatch {
                action: "run".into(),
                target,
                brief: Some(brief),
                message: None,
                session_id: None,
            },
            DispatchCmd::Resume {
                target,
                session,
                message,
            } => IpcCommand::Dispatch {
                action: "resume".into(),
                target,
                brief: None,
                message,
                session_id: session,
            },
            DispatchCmd::Cancel { target } => IpcCommand::Dispatch {
                action: "cancel".into(),
                target,
                brief: None,
                message: None,
                session_id: None,
            },
            DispatchCmd::Send { target, message } => {
                IpcCommand::NodeSendMessage { target, message }
            }
            DispatchCmd::Split {
                target,
                items_json,
                edges_json,
            } => {
                let items = serde_json::from_str(&read_text_arg_or_stdin(&items_json)?)?;
                let edges = match edges_json {
                    Some(raw) => serde_json::from_str(&read_text_arg_or_stdin(&raw)?)?,
                    None => Vec::new(),
                };
                IpcCommand::DynamicExpand {
                    target,
                    wait_for_approval: false,
                    items: Some(items),
                    edges: Some(edges),
                }
            }
            DispatchCmd::Expand { target, no_wait } => IpcCommand::DynamicExpand {
                target,
                wait_for_approval: !no_wait,
                items: None,
                edges: None,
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
        },
        TopCmd::Validate { .. }
        | TopCmd::Doctor
        | TopCmd::Serve { .. }
        | TopCmd::Market { .. }
        | TopCmd::Mcp
        | TopCmd::Hook { .. } => unreachable!(),
    };

    let resp = send_ipc_request(&socket, &IpcEnvelope { token, command }).await?;
    println!("{}", serde_json::to_string_pretty(&resp)?);
    if matches!(resp, IpcResponse::Err { .. }) {
        std::process::exit(2);
    }
    Ok(())
}
