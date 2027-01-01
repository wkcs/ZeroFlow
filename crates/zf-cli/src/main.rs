//! `zf` 命令行与 `zf ui-mcp` 极简 UI MCP Server 统一入口（v5.0：CLI-First 编排/交付 + 3 工具 UI MCP + 扁平 Flag / stdin / file + `zf validate` / `zf doctor` / `zf hook`）。

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use zf_cli::mcp::{parse_inline_option_str, parse_permission_payload, parse_question_payload};
use zf_cli::{
    compute_plugin_dir_fingerprint, normalize_plugin_cmd_args, resolve_plugin_cli_storage_paths,
    scaffold_plugin_project, validate_local_plugin_dev_dir, CliOutputFormat, PluginInitLang,
};
use zf_cli::wf::{
    wf_assets, wf_dry_run, wf_edge_add, wf_edge_remove, wf_init, wf_inspect, wf_lint, wf_node_add,
    wf_node_remove, wf_node_update, AssetEntry, InitPattern, InspectFormat, WfDryRunReport,
    WfLintReport, WfNodeAddArgs, WfNodeUpdateArgs,
};
use zf_contracts::dsl::{parse_workflow_yaml, NodeKind, WorktreeMode};
use zf_contracts::ipc::{
    DynamicSplitEdge, DynamicSplitItem, IpcCommand, IpcEnvelope, IpcResponse, RecallLevel,
};
use zf_contracts::model::{ApprovalPayload, AskOption, AskQuestionItem, RunRole};
use zf_host::{send_ipc_request, RunTokenSigner};
use zf_market::{
    inspect_asset_plugin_dir, pack_signed_workflow_dir, verify_and_extract_zfw_with_trust,
    LocalMarketCatalog, SigningKeyPair, TrustPolicy,
};

#[derive(Debug, Parser)]
#[command(
    name = "zf",
    about = "ZeroFlow 工作流编排设计、状态管理、交付物金库、审批、实时 Hook 与层级调度 CLI"
)]
struct Cli {
    /// 本地 IPC 端点（缺省读取 ZF_SOCKET）
    #[arg(long, global = true)]
    socket: Option<String>,

    /// 作用域运行令牌（缺省读取 ZF_RUN_TOKEN）
    #[arg(long, global = true)]
    token: Option<String>,

    /// 输出格式：未显式指定时，若存在 ZF_RUN_TOKEN 或非 TTY 管道则默认 json，人类交互终端默认 text
    #[arg(short = 'f', long, value_enum, global = true)]
    format: Option<CliOutputFormat>,

    #[command(subcommand)]
    cmd: TopCmd,
}

#[derive(Debug, Subcommand)]
enum TopCmd {
    /// 离线/工作区工作流编排与静态分析（init / inspect / assets / node / edge / lint / dry-run）
    Wf {
        #[command(subcommand)]
        sub: WfCmd,
    },
    /// 获取当前节点精简执行状态（≤ 2 KiB；传 `--template` 按需拉取单个模板）
    Status {
        #[arg(long)]
        target: Option<String>,
        /// 内联当前节点全部交付件模板正文（默认关闭以控制上下文体积）
        #[arg(long = "include-templates")]
        include_templates: bool,
        /// 按需拉取单个交付件模板正文（交付件短名，如 `prd`）
        #[arg(long)]
        template: Option<String>,
    },
    /// 统一渐进读取上游交付件（默认 summary；无 target 时列出清单）
    Read {
        /// 目标交付件 `<node>.<name>`（缺省列出清单）
        target: Option<String>,
        /// 兼容 `zf artifact read --mode list|summary|section|full|diff`
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        summary: bool,
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        full: bool,
        #[arg(long)]
        diff: bool,
        #[arg(long)]
        list: bool,
        #[arg(long)]
        node_key: Option<String>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        from_version: Option<u32>,
        #[arg(long)]
        to_version: Option<u32>,
        #[arg(long)]
        all_versions: bool,
    },
    /// 登记节点交付件（写入宿主真相库并立即执行 L1 结构校验）
    Submit {
        /// 交付件短名（如 `spec`、`changes`）
        name: String,
        #[arg(long)]
        target_node: Option<String>,
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        from_git: bool,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 统一记录裁决/延后项/阻塞/WIP 检查点（`--reset` 触发 Checkpoint + Fresh Context Reset）
    Note {
        /// 类别：ruling | minor | deferred_minor | blocker | milestone | lesson | handoff | wip
        #[arg(long, default_value = "ruling")]
        kind: String,
        /// 配合 wip/检查点清空目标节点会话句柄，下轮以全新干净上下文启动
        #[arg(long)]
        reset: bool,
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        detail: Option<String>,
        #[arg(long)]
        evidence: Option<String>,
        /// 笔记或 WIP 快照正文
        text: String,
    },
    /// 运行 L0~L3 门禁与被动证据捕获并完成节点上报（支持 `--signal replan:"..."`）
    Finish {
        #[arg(long, default_value = "next")]
        output: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        summary_file: Option<PathBuf>,
        #[arg(long)]
        summary_stdin: bool,
        #[arg(long, value_delimiter = ',')]
        artifacts: Vec<String>,
        #[arg(long)]
        metadata_json: Option<String>,
        #[arg(long)]
        handoff: Option<String>,
        #[arg(long)]
        handoff_file: Option<PathBuf>,
        #[arg(long)]
        signal: Option<String>,
    },
    /// 上报当前任务被阻断（环境/外部依赖/无法继续），避免上级误判完成或反复重试
    Block {
        #[arg(long)]
        reason: String,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 高风险操作权限申请（极简顶层别名，支持扁平 Flag、--from-file 或 --json -）
    Permit {
        #[arg(long)]
        json: Option<String>,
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
    },
    /// 展开 dynamic=true 节点为 Wave 并发执行计划
    Expand {
        #[arg(long)]
        target: String,
        #[arg(long)]
        from_file: Option<PathBuf>,
        #[arg(long)]
        items_json: Option<String>,
        #[arg(long)]
        edges_json: Option<String>,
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
    /// 一键获取当前节点聚合上下文（精简元数据，默认不内联模板正文；传 `--template <name>` 按需拉取单个模板）
    #[command(hide = true)]
    Context {
        #[arg(long)]
        target: Option<String>,
        /// 内联当前节点全部交付件模板正文（默认关闭以控制上下文体积）
        #[arg(long = "include-templates")]
        include_templates: bool,
        /// 按需拉取单个交付件模板正文（交付件短名，如 `prd`）
        #[arg(long)]
        template: Option<String>,
    },
    /// 工作流状态查询、备注、事件、归档与本地静态校验
    Flow {
        #[command(subcommand)]
        sub: FlowCmd,
    },
    /// 交付件登记、渐进读取、核查、清单、详情与 Diff
    #[command(hide = true)]
    Artifact {
        #[command(subcommand)]
        sub: ArtifactCmd,
    },
    /// 节点信息查询、完成上报、验收推进与定向返工
    #[command(hide = true)]
    Node {
        #[command(subcommand)]
        sub: NodeCmd,
    },
    /// 动态节点展开与裂化
    #[command(hide = true)]
    Dynamic {
        #[command(subcommand)]
        sub: DynamicCmd,
    },
    /// Wave 并发波次推进控制（`supervised` 屏障放行）
    Wave {
        #[command(subcommand)]
        sub: WaveCmd,
    },
    /// 编排异步派发、唤醒续跑与中止（仅限编排 Agent / 人类）
    Dispatch {
        #[command(subcommand)]
        sub: DispatchCmd,
    },
    /// 向人类发起 Claude Code 风格极简提问（支持位置参数 + `-H` + `-o "标签:说明"`，或 `--stdin` / `--from-file` / `--json`）
    Ask {
        /// 直接传入单个清晰问句（如 `zf ask "采用哪种鉴权？" -H "鉴权" -o "JWT（推荐）:无状态" -o "Session:可强踢"`）
        question: Option<String>,
        /// 短标签（<=12字，用于多题 Tab 与标题摘要）
        #[arg(short = 'H', long)]
        header: Option<String>,
        /// 候选项，可重复传入：`标签:说明`（推荐项置顶并加「（推荐）」，UI 自动提供“其他”自由输入）
        #[arg(short = 'o', long = "option")]
        options: Vec<String>,
        /// 设为多选（布尔开关）
        #[arg(long = "multi-select")]
        multi_select: bool,
        /// 从 stdin 读取 JSON 提问载荷（支持 1-4 题，含 preview）
        #[arg(long)]
        stdin: bool,
        /// JSON 载荷（传入 `-` 从 stdin 读取；可省略改用扁平 Flag）
        #[arg(long)]
        json: Option<String>,
        /// 从指定 JSON 文件读取提问载荷
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// 兼容旧参数：提问标题
        #[arg(long, hide = true)]
        title: Option<String>,
        /// 兼容旧参数：背景说明
        #[arg(long, hide = true)]
        prompt: Option<String>,
        /// 兼容旧参数：单选选项
        #[arg(long, hide = true)]
        choice: Vec<String>,
        /// 兼容旧参数：多选选项
        #[arg(long, hide = true)]
        multi: Vec<String>,
        /// 兼容旧参数：确认开关问题
        #[arg(long, hide = true)]
        confirm: Option<String>,
        /// 兼容旧参数：文本输入键名
        #[arg(long, hide = true)]
        text_key: Option<String>,
        /// 兼容旧参数：文本输入标签
        #[arg(long, hide = true)]
        text_label: Option<String>,
    },
    /// 高风险操作权限申请（支持扁平 Flag、--from-file 或 --json -）
    #[command(hide = true)]
    Permission {
        #[command(subcommand)]
        sub: PermissionCmd,
    },
    /// 推送交付件至评审台（支持扁平 `zf review <artifact>` 或 `request` / `status` 子命令）
    #[command(args_conflicts_with_subcommands = true)]
    Review {
        /// 扁平调用目标交付件名（如 `design-spec` 或 `brainstorm.design-spec`）
        artifact: Option<String>,
        #[arg(long)]
        version: Option<u32>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        message: Option<String>,
        #[arg(long)]
        no_wait: bool,
        #[command(subcommand)]
        sub: Option<ReviewCmd>,
    },
    /// 审批单状态与列表查询
    #[command(hide = true)]
    Approval {
        #[command(subcommand)]
        sub: ApprovalCmd,
    },
    /// 已派发 Agent 会话追踪查询（开发者/人工诊断）
    #[command(hide = true)]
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
    /// 以 stdio 模式运行 ZeroFlow 极简 UI 交互 MCP Server（默认 3 工具：zf_ask / zf_review_request / zf_permission_request）
    #[command(name = "ui-mcp", hide = true)]
    UiMcp {
        /// 可选裁剪暴露的工具列表（逗号分隔，例如 `ask,permission`）
        #[arg(long)]
        tools: Option<String>,
    },
    /// 以 stdio 模式运行 ZeroFlow 动态插件受控工具聚合 MCP Server（zeroflow-plugins）
    #[command(name = "plugin-mcp", hide = true)]
    PluginMcp,
    /// ZeroFlow 原生实时钩子执行器（供 Runtime PreToolUse / SessionStart / PostToolUse 调用）
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        sub: HookCmd,
    },
    /// 跨会话一键恢复：输出推荐下一步、禁重跑已完成节点清单、最近裁决与最新检查点
    #[command(hide = true)]
    Resume {
        #[arg(long)]
        node: Option<String>,
    },
    /// 工作流结构化账本（记录与查阅 Rulings / 里程碑 / 延后项 / 阻塞 / 升级）
    #[command(hide = true)]
    Ledger {
        #[command(subcommand)]
        sub: LedgerCmd,
    },
    /// 跨会话上下文检查点（创建 / 列表 / 最新快照）
    #[command(hide = true)]
    Checkpoint {
        #[command(subcommand)]
        sub: CheckpointCmd,
    },
    /// 全过程开发档案与追踪 Span 查询导出（别名：trace）
    #[command(visible_alias = "trace")]
    Journal {
        #[command(subcommand)]
        sub: JournalCmd,
    },
    /// 按需分页回查当前作用域会话历史（用于跨运行时截断后精准召回）
    History {
        #[command(subcommand)]
        sub: HistoryCmd,
    },
    /// RSI 正则化自我进化闭环（7 维度分析 / 提案 / 门禁验证 / 审批 / 应用 / 回滚）
    Rsi {
        #[command(subcommand)]
        sub: RsiCmd,
    },
    /// 零 Token 离线确定性重放工作流事件流与黑匣子 Blob 完整性
    Replay {
        /// 可选目标 flow_id（缺省取当前运行令牌所属工作流）
        flow_id: Option<String>,
    },
    /// 回归评测集导出、Before/After 对比运行与清单查询
    Eval {
        #[command(subcommand)]
        sub: EvalCmd,
    },
    /// 跨 Flow 统一审计聚合报告（首次通过率、Top Incident、模型/模板分组）
    Audit {
        #[arg(long)]
        workflow: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        template_version: Option<String>,
        #[arg(long)]
        category: Option<String>,
    },
    /// 管理 ZeroFlow 系统核心插件与可动态加载/卸载的普通插件（含运行时插件）
    Plugin {
        /// 输出格式别名（兼容 `zf plugin <subcmd> --output json|text`）
        #[arg(long = "output", value_enum, global = true)]
        output: Option<CliOutputFormat>,
        #[command(subcommand)]
        sub: PluginCmd,
    },
    /// 管理单例无头常驻守护进程（`zf daemon`，仅监听用户级本地 IPC）
    Daemon {
        #[command(subcommand)]
        sub: zf_cli::bot_cli::DaemonCmd,
    },
    /// 自由创建与管理可组合 Bot 助手（无写死角色与工作模式）
    Bot {
        #[command(subcommand)]
        sub: zf_cli::bot_cli::BotCmd,
    },
    /// 管理跨会话/跨工作流/跨群聊跟踪的一等行动项
    Action {
        #[command(subcommand)]
        sub: zf_cli::bot_cli::ActionCmd,
    },
    /// 管理多外部 IM 通道账号（如多个独立飞书机器人）与私聊配对审批
    Channel {
        #[command(subcommand)]
        sub: zf_cli::bot_cli::ChannelCmd,
    },
    /// 管理站内多 Bot 协作群聊与飞书真实拉群双向桥接
    Room {
        #[command(subcommand)]
        sub: zf_cli::bot_cli::RoomCmd,
    },
    /// 高内聚正交控制面命令（供 Bot 与人类统一操纵 ZeroFlow 全量能力）
    Ctl {
        /// 目标主机 ID（缺省或 `local` 操作本机；指定远端主机时经 HostManager 路由，绝不回退本机）
        #[arg(long, global = true)]
        host: Option<String>,
        /// 以指定 Bot 身份执行并强制经过 `BotPolicyGuard` 风险校验与审计；
        /// 缺省自动读取 `ZF_BOT_ID` 环境变量，确保 Bot 运行时内调用 `zf ctl` 自动过护栏与审计
        #[arg(long, global = true)]
        as_bot: Option<String>,
        #[arg(long, global = true)]
        data_dir: Option<PathBuf>,
        #[command(subcommand)]
        sub: zf_cli::bot_cli::CtlCmd,
    },
    /// 管理远程主机（SSH / WSL / 配对 WSS）、运维与前台端口转发
    Host {
        #[command(subcommand)]
        sub: zf_cli::remote_cmd::HostCmd,
    },
    /// 管理被控端远程 WSS 配对链接、已配对设备与本机身份
    Pair(zf_cli::remote_cmd::PairArgs),
    /// 启动 ZeroFlow 远端无头工作台服务（供桌面端 SSH / WSL 远程窗口直连，或 `--listen` 开启 TLS 1.3 配对监听）
    #[command(hide = true)]
    Serve {
        /// 以标准输入输出多路复用 JSON-RPC + 事件流模式运行（默认模式）
        #[arg(long, default_value_t = true)]
        stdio: bool,
        /// 附着到本机常驻 `zf daemon`（若未启动则自动后台拉起），供远端复用常驻 Bot 与 IM 连接
        #[arg(long, conflicts_with = "listen")]
        attach: bool,
        /// 在无头服务端模式直接启用 TLS 1.3 WSS 远程配对监听器（示例：`0.0.0.0:17860`）
        #[arg(long, conflicts_with = "attach")]
        listen: Option<String>,
        /// 允许任意公网来源接入 `--listen`（仍强制 TLS 1.3 + 配对码/令牌认证）
        #[arg(long, conflicts_with = "refuse_public")]
        allow_public: bool,
        /// 拒绝公网来源接入 `--listen`，仅允许环回、私网与 Tailscale（默认策略）
        #[arg(long, conflicts_with = "allow_public")]
        refuse_public: bool,
        /// 配置反代公开访问地址（必须以 `wss://` 开头，写入初始配对链接）
        #[arg(long)]
        pairing_address: Option<String>,
        /// 覆盖远端 ZEROFLOW_HOME 数据目录（缺省 ~/.zeroflow）
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// 覆盖内置资产根目录（缺省自动解析或释放编译期内嵌资产）
        #[arg(long)]
        builtins_root: Option<PathBuf>,
        /// 仅输出协议版本与主机平台信息 JSON 并立即退出（供远端探测使用）
        #[arg(
            long,
            conflicts_with_all = ["listen", "allow_public", "refuse_public", "pairing_address"]
        )]
        info: bool,
    },
}

#[derive(Subcommand, Debug)]
enum PluginCmd {
    /// 列出全部核心必须插件与普通动态插件状态
    List {
        /// 指定插件目录（缺省 $ZEROFLOW_HOME/plugins）
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 动态加载已安装的普通插件（并持久化为启用状态）
    Load {
        /// 插件名称（如 zf.runtime.claude）
        name: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 动态卸载普通插件（保留磁盘文件可随时重新加载；核心必须插件禁止卸载）
    Unload {
        /// 插件名称（如 zf.runtime.claude）
        name: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 从本地插件目录安装并立即动态加载普通插件
    Install {
        /// 包含 zpf.toml 与动态库产物的插件目录路径
        dir: PathBuf,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 彻底移除普通插件（先卸载再删除目录；核心必须插件禁止操作）
    Uninstall {
        /// 插件名称
        name: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 通过统一 Spec（npm: / cargo: / github: / zpk: / dir: / 本地路径）安装并热加载普通插件
    Add {
        /// 安装来源 Spec
        spec: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        /// 确认授予插件清单声明的敏感权限
        #[arg(long)]
        approve_permissions: bool,
        /// 确认允许从 Cargo 源码编译（可能执行 build.rs / proc-macro）
        #[arg(long)]
        confirm_cargo_build: bool,
        /// 可选外部 Ed25519 信任库 JSON 文件路径
        #[arg(long)]
        trust_store: Option<PathBuf>,
    },
    /// 彻底移除普通插件（与 `uninstall` 共享实现逻辑）
    Remove {
        /// 插件名称或已锁定来源 origin
        name: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 校验 `<plugins_dir>/plugins.lock.json` 中全部已锁定插件的磁盘完整性
    VerifyLock {
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 查看当前生效的插件安全模式与策略锁定状态
    Mode {
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 列出全部或指定插件声明的动态扩展清单（工具 / 斜杠命令 / 钩子 / 工作流节点 / 设置 Schema）
    Ext {
        /// 可选插件名称（省略时列出全部插件扩展快照）
        name: Option<String>,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 执行已注册的插件斜杠命令（如 `zf plugin cmd /hello world`）
    Cmd {
        /// 斜杠命令名称（支持带或不带前导 `/`）
        command: String,
        /// 传递给斜杠命令的参数列表
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        #[arg(long)]
        flow_id: Option<String>,
        #[arg(long)]
        workspace_id: Option<String>,
    },
    /// 管理 `zf.bundle` 环境组合包（列出、导出、应用与 Profile 切换）
    Bundle {
        #[command(subcommand)]
        sub: PluginBundleCmd,
    },
    /// 一键生成开箱即用的 ZeroFlow 插件脚手架（支持 js / ts / rust 与可选 L1+L2 UI 面板）
    Init {
        /// 插件名称（支持 `my-plugin` 或 `@scope/my-plugin`）
        name: String,
        /// 插件实现语言（默认免构建 js）
        #[arg(long, value_enum, default_value_t = PluginInitLang::Js)]
        lang: PluginInitLang,
        /// 同时生成 L1 声明式侧边栏 + L2 `ui/dist/index.html` 隔离面板与 `--zf-*` 主题桥示例
        #[arg(long)]
        with_ui: bool,
        /// 输出目录（缺省当前目录下 `./<dir_slug>`；拒绝写入已存在非空目录）
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// 本地插件热加载与结构化烟雾自测（严格服从 SecurityPolicy；支持 `--once` 与文件变更监听）
    Dev {
        /// 本地插件源码目录
        dir: PathBuf,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        /// 单次安装/热重载并执行完整烟雾自测后立即退出（适合 AI Agent 与 CI 自动化验收）
        #[arg(long)]
        once: bool,
        /// 确认授予开发插件声明的敏感权限
        #[arg(long)]
        approve_permissions: bool,
        /// 持续监听模式的文件指纹轮询间隔毫秒数（最小钳制 250ms）
        #[arg(long, default_value_t = 1000)]
        poll_ms: u64,
    },
}

#[derive(Subcommand, Debug)]
enum PluginBundleCmd {
    /// 列出已保存的全部环境组合包
    List {
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        #[arg(long)]
        bundles_dir: Option<PathBuf>,
    },
    /// 将当前宿主的普通插件与脱敏非敏感配置导出为 TOML 组合包配方
    Export {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "0.1.0")]
        version: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// 解析并按安全门禁应用本地 TOML/JSON 组合包文件
    Apply {
        /// 组合包配方文件路径（TOML 或 JSON）
        file: PathBuf,
        #[arg(long)]
        profile: Option<String>,
        /// 确认授予组合包中插件清单声明的敏感权限
        #[arg(long)]
        approve_permissions: bool,
        /// 确认允许从 Cargo 源码编译（可能执行 build.rs / proc-macro）
        #[arg(long)]
        confirm_cargo_build: bool,
        /// 可选外部 Ed25519 信任库 JSON 文件路径
        #[arg(long)]
        trust_store: Option<PathBuf>,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        #[arg(long)]
        bundles_dir: Option<PathBuf>,
    },
    /// 在已保存组合包的不同 Profile 间热切换普通插件启停与非敏感配置覆盖
    Switch {
        /// 已保存组合包 ID
        bundle_id: String,
        /// 目标 Profile 名称（省略时恢复默认基础配置）
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        #[arg(long)]
        bundles_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliInitPattern {
    Linear,
    Parallel,
    ReviewLoop,
}

impl From<CliInitPattern> for InitPattern {
    fn from(v: CliInitPattern) -> Self {
        match v {
            CliInitPattern::Linear => InitPattern::Linear,
            CliInitPattern::Parallel => InitPattern::Parallel,
            CliInitPattern::ReviewLoop => InitPattern::ReviewLoop,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliInspectView {
    Json,
    Tree,
    Mermaid,
}

impl From<CliInspectView> for InspectFormat {
    fn from(v: CliInspectView) -> Self {
        match v {
            CliInspectView::Json => InspectFormat::Json,
            CliInspectView::Tree => InspectFormat::Tree,
            CliInspectView::Mermaid => InspectFormat::Mermaid,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliNodeKind {
    Start,
    End,
    Task,
    Workflow,
}

impl From<CliNodeKind> for NodeKind {
    fn from(v: CliNodeKind) -> Self {
        match v {
            CliNodeKind::Start => NodeKind::Start,
            CliNodeKind::End => NodeKind::End,
            CliNodeKind::Task => NodeKind::Task,
            CliNodeKind::Workflow => NodeKind::Workflow,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliWorktreeMode {
    Inherit,
    Isolated,
    None,
}

impl From<CliWorktreeMode> for WorktreeMode {
    fn from(v: CliWorktreeMode) -> Self {
        match v {
            CliWorktreeMode::Inherit => WorktreeMode::Inherit,
            CliWorktreeMode::Isolated => WorktreeMode::Isolated,
            CliWorktreeMode::None => WorktreeMode::None,
        }
    }
}

#[derive(Debug, Subcommand)]
enum WfCmd {
    /// 生成目标导向的合法 `zeroflow/v1` 工作流骨架（linear / parallel / review-loop）
    Init {
        /// 输出的 `.zf.yaml` 文件路径
        file: PathBuf,
        /// 工作流唯一标识 ID
        #[arg(long)]
        id: String,
        /// 工作流显示名称（缺省同 --id）
        #[arg(long)]
        name: Option<String>,
        /// 骨架拓扑模式
        #[arg(long, value_enum, default_value = "linear")]
        pattern: CliInitPattern,
        /// 若目标文件已存在则允许覆盖
        #[arg(long)]
        force: bool,
    },
    /// 以结构化 JSON、树状摘要或 Mermaid 拓扑图检视 `.zf.yaml`
    Inspect {
        file: PathBuf,
        /// 检视视图（json / tree / mermaid）；缺省按全局 --format 决定
        #[arg(long, value_enum)]
        view: Option<CliInspectView>,
    },
    /// 列出工作区与内置目录中真实可用的 agents / skills / workflows / templates（杜绝编造 ID）
    Assets {
        /// 资产过滤：all / agent / skill / workflow / template / mcp
        #[arg(long)]
        kind: Option<String>,
        /// 目标项目工作区目录（缺省当前目录）
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// 内置资产目录（可选覆盖）
        #[arg(long)]
        builtins_root: Option<PathBuf>,
    },
    /// 增删改工作流节点（自动维护拓扑与合法性校验）
    Node {
        #[command(subcommand)]
        sub: WfNodeCmd,
    },
    /// 增删节点间出口连线（即时执行环检测）
    Edge {
        #[command(subcommand)]
        sub: WfEdgeCmd,
    },
    /// 静态工程检查（Schema/DAG、交付件与审核闭环、出口连通性、资产引用真实性、Harness/Loop）
    Lint {
        /// `.zf.yaml` 文件路径或 `.zfw` 插件包目录
        path: PathBuf,
        /// 目标项目工作区目录（缺省自动推断）
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// 内置资产目录（可选覆盖）
        #[arg(long)]
        builtins_root: Option<PathBuf>,
    },
    /// 静态执行推演（拓扑分层、并发批次与人工审核关口清单）
    DryRun {
        file: PathBuf,
        /// 模拟输入参数 JSON（传入 `-` 从 stdin 读取）
        #[arg(long)]
        inputs: Option<String>,
        /// 从 JSON 文件读取模拟输入参数
        #[arg(long)]
        inputs_file: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum WfNodeCmd {
    /// 新增节点并可选自动插入到 --after / --before 之间
    Add {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum, default_value = "task")]
        kind: CliNodeKind,
        #[arg(long)]
        agent: Option<String>,
        /// 在该节点之后接入（可带端口如 `plan:next`）
        #[arg(long)]
        after: Option<String>,
        /// 接入到该目标节点之前（若同时指定 --after 则自动拆边插入）
        #[arg(long)]
        before: Option<String>,
        /// 必填交付件声明，可重复：`name:type[:required|optional][:review][:template=<tpl>][:desc=<说明>]`
        #[arg(long = "deliverable", alias = "artifact")]
        deliverables: Vec<String>,
        /// 自定义出口声明，可重复：`name[:kind][:description]`
        #[arg(long = "output")]
        outputs: Vec<String>,
        /// 标记为动态展开节点（dynamic: true）
        #[arg(long)]
        dynamic: bool,
        /// 工作目录模式（inherit / isolated / none）
        #[arg(long, value_enum, default_value = "inherit")]
        worktree: CliWorktreeMode,
        /// 节点任务简报
        #[arg(long)]
        prompt_brief: Option<String>,
    },
    /// 更新已有节点的名称、Agent、交付件、审核要求或任务简报
    Update {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        /// 追加交付件声明（格式同 `wf node add --deliverable`）
        #[arg(long = "add-deliverable")]
        add_deliverables: Vec<String>,
        /// 为指定交付件名称开启 `review_required` 与人工审核关口
        #[arg(long = "require-review")]
        require_review: Vec<String>,
        #[arg(long)]
        prompt_brief: Option<String>,
        #[arg(long, value_enum)]
        worktree: Option<CliWorktreeMode>,
    },
    /// 移除节点（`--rewire` 自动将上游入边桥接到下游出边）
    Remove {
        file: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        rewire: bool,
    },
}

#[derive(Debug, Subcommand)]
enum WfEdgeCmd {
    /// 新增节点出口连线（from 支持 `node_id` 或 `node_id:output`）
    Add {
        file: PathBuf,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// 删除节点出口连线（from 支持 `node_id` 或 `node_id:output`）
    Remove {
        file: PathBuf,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
}

#[derive(Debug, Subcommand)]
enum HookCmd {
    /// 工具执行前实时安全拦截（禁原生 Ask + 精准保护 .zeroflow 只读 + 敏感凭证读保护 + 转发 ZPF Hook）
    PreTool,
    /// 会话启动 / 恢复 / 压缩后注入极简节点状态、禁重跑清单、裁决与推荐下一步
    SessionStart,
    /// 上下文压缩前自动创建无损检查点并返回必须保留的状态锚点
    PreCompact,
    /// 工具执行后旁路审计上报、Prompt Injection 扫描与上下文压力监控
    PostTool,
}

#[derive(Debug, Subcommand)]
enum LedgerCmd {
    /// 向工作流账本追加一条结构化记录
    Add {
        /// 记录类别：ruling / milestone / deferred_minor / blocker / lesson / handoff / context_pressure / escalation
        #[arg(long)]
        kind: String,
        #[arg(long)]
        summary: String,
        #[arg(long)]
        detail: Option<String>,
        #[arg(long)]
        evidence_ref: Option<String>,
        #[arg(long)]
        node: Option<String>,
    },
    /// 列出工作流账本记录
    List {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
}

#[derive(Debug, Subcommand)]
enum CheckpointCmd {
    /// 创建一个跨会话上下文恢复检查点
    Create {
        #[arg(long, default_value = "manual")]
        trigger: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        next_steps: Option<String>,
        #[arg(long)]
        node: Option<String>,
        /// 保存检查点后清空目标节点会话 ID，下一轮以全新干净上下文启动
        #[arg(long)]
        reset: bool,
    },
    /// 列出全部检查点
    List {
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 查看最新检查点
    Latest,
}

#[derive(Debug, Subcommand)]
enum JournalCmd {
    /// 查看本次开发过程指标与轨迹摘要
    Summary {
        #[arg(long)]
        node: Option<String>,
    },
    /// 分页查看细粒度 Trace Span（含工具调用、报错与 Hook 拦截）
    Spans {
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        errors_only: bool,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        offset: Option<usize>,
    },
    /// 物化并导出完整开发过程档案 `DEVELOPMENT_JOURNAL.md`
    Export {
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum HistoryCmd {
    /// 分页按需回查当前会话历史（支持游标翻页、工具证据开关、长文本字符切片与关键词过滤）
    Read {
        /// 目标作用域（缺省自动按当前令牌决定：总编排为 `_orchestrator`，节点为自身 node_key）
        #[arg(long)]
        scope: Option<String>,
        /// 仅返回 seq 大于该值的条目（用于向后翻页）
        #[arg(long)]
        after_seq: Option<i64>,
        /// 单页最多返回条数（默认 10，上限 50）
        #[arg(long)]
        limit: Option<usize>,
        /// 附带每轮的工具调用摘要
        #[arg(long)]
        include_tools: bool,
        /// 单条消息正文最大字符数（默认 4000）
        #[arg(long)]
        max_chars: Option<usize>,
        /// 单条超长正文的分段字符偏移（默认 0）
        #[arg(long)]
        text_offset: Option<usize>,
        /// 按关键词过滤（大小写不敏感）
        #[arg(long)]
        keyword: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
#[allow(clippy::large_enum_variant)]
enum RsiCmd {
    /// 基于真实轨迹运行 7 维度 RSI 确定性分析
    Analyze {
        #[arg(long)]
        include_spans: bool,
    },
    /// 提交带证据引用的 RSI 改进提案（支持 --from-file / --json 或扁平参数）
    Propose {
        #[arg(long)]
        dimension: Option<String>,
        #[arg(long)]
        patch_target: Option<String>,
        #[arg(long)]
        target_ref: Option<String>,
        #[arg(long)]
        root_cause: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        diagnosis: Option<String>,
        #[arg(long)]
        proposed_patch: Option<String>,
        #[arg(long)]
        expected_gain: Option<String>,
        #[arg(long)]
        regression_risk: Option<String>,
        #[arg(long = "evidence", value_delimiter = ',')]
        evidence_citations: Vec<String>,
        #[arg(long)]
        parent_proposal_id: Option<String>,
        #[arg(long)]
        json: Option<String>,
        #[arg(long)]
        from_file: Option<PathBuf>,
    },
    /// 列出 RSI 提案
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        patch_target: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 查看指定 RSI 提案详情
    Inspect {
        #[arg(long)]
        id: String,
    },
    /// 运行 Critic/Pruner 与静态验证门禁校验
    Verify {
        #[arg(long)]
        id: String,
    },
    /// 人类批准已通过校验的提案
    Approve {
        #[arg(long)]
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// 拒绝提案
    Reject {
        #[arg(long)]
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// 将已批准提案应用至 Playbook 或补丁目录
    Apply {
        #[arg(long)]
        id: String,
    },
    /// 一键回滚已应用的提案
    Rollback {
        #[arg(long)]
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// 列出全靶点演化覆写（Overlay）记录与自然选择状态
    Overlays {
        #[arg(long)]
        status: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum EvalCmd {
    /// 从故障 Incident 或交付件（v1 vs vN）导出回归评估用例
    Export {
        #[arg(long)]
        incident: Option<String>,
        #[arg(long)]
        artifact: Option<String>,
    },
    /// 运行评估套件并对比 Baseline 与 Candidate Overlay
    Run {
        #[arg(long)]
        workflow: Option<String>,
        #[arg(long)]
        candidate_overlay: Option<String>,
    },
    /// 列出已保存的评估用例
    List {
        #[arg(long)]
        workflow: Option<String>,
    },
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
    /// 登记节点交付件（写入宿主真相库并单向镜像至 .zeroflow；支持 --content / --stdin / --from / --from-git）
    Register {
        #[arg(long)]
        name: String,
        /// 可选目标节点（仅编排 Agent / 人类可为作用域内子节点代登记）
        #[arg(long)]
        target_node: Option<String>,
        /// 直接传入文本/Markdown 内容（传入 `-` 从 stdin 读取，免写临时文件）
        #[arg(long)]
        content: Option<String>,
        /// 从 stdin 读取文本/Markdown 内容（等价于 `--content -`，便于单引号 heredoc）
        #[arg(long)]
        stdin: bool,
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
    /// 只读预检查当前节点或指定节点的必填交付件与完整性（不通知上级）
    Check {
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        completeness_only: bool,
    },
    /// 节点 Agent 或子工作流编排 Agent 主动触发完成检查并向直接上级回报所选出口与总结（别名：report）
    #[command(visible_alias = "report")]
    Finish {
        #[arg(long, default_value = "next")]
        output: String,
        #[arg(long)]
        summary: Option<String>,
        /// 从指定文件读取任务总结文本
        #[arg(long)]
        summary_file: Option<PathBuf>,
        /// 从 stdin 读取任务总结文本
        #[arg(long)]
        summary_stdin: bool,
        #[arg(long, value_delimiter = ',')]
        artifacts: Vec<String>,
        #[arg(long)]
        metadata_json: Option<String>,
        /// 可选的跨节点交接说明或 JSON（写入 `.zf-completion.json/.md` 并直连注入下游）
        #[arg(long)]
        handoff: Option<String>,
        /// 从指定文件读取跨节点交接说明或 JSON
        #[arg(long)]
        handoff_file: Option<PathBuf>,
        /// 可选的控制面刹车信号：`replan[:<原因>]` 或 `escalate[:<原因>]`
        #[arg(long)]
        signal: Option<String>,
    },
    /// 上报当前任务被阻断（环境问题、外部依赖或无法继续执行），通知上级编排停止误判完成与反复重试
    Block {
        /// 阻断原因（传 `-` 从 stdin 读取）
        #[arg(long)]
        reason: String,
        #[arg(long)]
        metadata_json: Option<String>,
    },
    /// 编排 Agent 审阅节点完成交付件后接受节点并路由（别名：complete）
    #[command(visible_alias = "complete")]
    Accept {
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
    /// 试跑节点晚绑定验证门禁（检查 stale），或由编排/人类挂载 L3 动态命令验证器
    Verify {
        #[arg(long)]
        node: Option<String>,
        /// 附加一条 L3 运行期命令验证器（需配合 --node 与可选 --id）
        #[arg(long)]
        attach_cmd: Option<String>,
        /// 附加验证器的唯一 ID（缺省自动生成）
        #[arg(long)]
        id: Option<String>,
        /// 是否替换既有运行期动态验证器列表
        #[arg(long)]
        replace: bool,
    },
}

#[derive(Debug, Subcommand)]
enum WaveCmd {
    /// 在 `supervised` Wave 屏障审视或活图调整后放行下一波次
    Continue {
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        focus: Option<String>,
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
    },
}

#[derive(Debug, Subcommand)]
enum ReviewCmd {
    /// 节点 Agent 主动发起交付件人工审核（别名：submit；默认阻塞等待人类完成评审）
    #[command(visible_alias = "submit")]
    Request {
        /// 交付件名称（如 prd，自动补齐当前节点前缀）或完整键名（如 clarify.prd）
        #[arg(long, alias = "target")]
        artifact: String,
        #[arg(long)]
        version: Option<u32>,
        #[arg(long)]
        title: Option<String>,
        /// 可选附带给评审人的说明
        #[arg(long)]
        message: Option<String>,
        #[arg(long)]
        no_wait: bool,
    },
    /// 查询人工审核交付件及版本/BLAKE3 绑定有效性（approved / stale / pending / missing）
    Status {
        /// 交付件短名（如 prd）或完整键名（如 clarify.prd），缺省查询当前节点全部待审交付件
        #[arg(long)]
        artifact: Option<String>,
        /// 目标节点 key（缺省为当前节点）
        #[arg(long)]
        target: Option<String>,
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
        #[arg(long, alias = "focus", default_value = "")]
        brief: String,
    },
    /// 异步唤醒同一节点 Agent 会话继续执行（--message 可指定自定义唤醒提示词）
    Resume {
        #[arg(long)]
        target: String,
        #[arg(long)]
        session: Option<String>,
        /// 调用方 Agent 自定义的唤醒提示词（不传时使用默认续跑提示）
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

fn run_offline_validate(path: &Path) -> Result<()> {
    let pkg_dir = if path.is_dir() {
        Some(path.to_path_buf())
    } else if path.file_name().and_then(|f| f.to_str()) == Some("zfw.toml") {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    };

    if let Some(dir) = pkg_dir {
        let loaded = inspect_asset_plugin_dir(&dir)
            .with_context(|| format!("资产插件包 {} 校验失败", dir.display()))?;
        println!(
            "资产插件包校验通过: {}@{} (namespace={}:, workflows={}, agents={}, skills={}, mcps={}, hooks={}, templates={})",
            loaded.manifest.id,
            loaded.manifest.version,
            loaded.manifest.id,
            loaded.workflows.len(),
            loaded.agents.len(),
            loaded.skills.len(),
            loaded.mcps.len(),
            loaded.hooks.total_count(),
            loaded.templates.len(),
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
        let out = zf_vault::proc::hidden_command(bin).arg("--version").output();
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

fn is_readonly_plugin_subcmd(sub: &PluginCmd) -> bool {
    matches!(
        sub,
        PluginCmd::List { .. }
            | PluginCmd::Ext { .. }
            | PluginCmd::Mode { .. }
            | PluginCmd::VerifyLock { .. }
            | PluginCmd::Bundle {
                sub: PluginBundleCmd::List { .. } | PluginBundleCmd::Export { .. },
            }
    )
}

fn open_plugin_cli_storage(
    sub: &PluginCmd,
    plugins_dir: &Path,
    rt_tmp: &Path,
) -> Result<(zf_store::Store, PathBuf)> {
    // 组合包配置必须跨进程生效，桌面端首次启动前也要打开同一持久库。
    if matches!(sub, PluginCmd::Bundle { .. }) {
        let home = plugins_dir
            .parent()
            .context("无法确定插件目录的上级数据目录")?;
        let mut db = home.join("desktop.db");
        let mut secrets_dir = home.join("secrets");
        if is_readonly_plugin_subcmd(sub) {
            // 仅确实缺库时允许空快照。损坏库、目录、断链或权限错误均不能静默导出空配置。
            match std::fs::symlink_metadata(&db) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    db = rt_tmp.join("cli-plugin.db");
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("无法检查数据库 `{}`", db.display()));
                }
                Ok(_) if !db.is_file() => bail!("数据库 `{}` 不是普通文件", db.display()),
                Ok(_) => {}
            }
            if !secrets_dir.is_dir() {
                secrets_dir = rt_tmp.join("secrets");
            }
        }
        let store = zf_store::Store::open(&db)
            .with_context(|| format!("无法打开组合包数据库 `{}`", db.display()))?;
        return Ok((store, secrets_dir));
    }

    let paths =
        resolve_plugin_cli_storage_paths(plugins_dir, rt_tmp, is_readonly_plugin_subcmd(sub));
    let store = zf_store::Store::open(&paths.db_path)
        .or_else(|_| zf_store::Store::open(&rt_tmp.join("cli-plugin.db")))?;
    Ok((store, paths.secrets_dir))
}

fn resolve_bundles_dir(plugins_dir: &Path, explicit: Option<&PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.clone();
    }
    if let Some(parent) = plugins_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        return parent.join("bundles");
    }
    std::env::temp_dir().join("zeroflow").join("bundles")
}

/// 单项插件开发烟雾自测结果记录。
#[derive(Debug, Clone, serde::Serialize)]
struct PluginDevSmokeCheck {
    kind: String,
    target: String,
    ok: bool,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<usize>,
}

/// 单次 `zf plugin dev` 热加载与结构化烟雾自测报告。
#[derive(Debug, Clone, serde::Serialize)]
struct PluginDevReport {
    ok: bool,
    reload_seq: u64,
    dir: String,
    plugin_name: String,
    version: String,
    loader: Option<String>,
    trust_level: Option<String>,
    locked_origin: String,
    tools: Vec<zf_host::IndexedTool>,
    commands: Vec<zf_host::IndexedCommand>,
    hooks: Vec<zf_host::IndexedHook>,
    workflow_nodes: Vec<zf_host::IndexedWorkflowNode>,
    ui_slots: Vec<zf_host::IndexedUiSlot>,
    has_settings_schema: bool,
    smoke_checks: Vec<PluginDevSmokeCheck>,
}

/// 单次 `zf plugin dev` 执行结果（由调用方按 `--once` / watch 模式统一输出格式）。
#[derive(Debug, Clone)]
enum PluginDevCycleOutcome {
    Completed(PluginDevReport),
    PermissionApprovalRequired {
        reload_seq: u64,
        plugin_name: String,
        origin: String,
        permissions: serde_json::Value,
    },
}

/// 执行单次本地热安装/热重载与 L1/L2 结构化烟雾自测（严格经过 `install_plugin_spec` 与 `SecurityPolicy`）。
async fn execute_plugin_dev_cycle(
    host: &zf_host::ZeroFlowZpfHost,
    canonical_dir: &Path,
    approve_permissions: bool,
    reload_seq: u64,
) -> Result<PluginDevCycleOutcome> {
    let spec = format!("dir:{}", canonical_dir.display());
    let outcome = host
        .install_plugin_spec(&zf_host::InstallPluginRequest {
            spec,
            approve_permissions,
            confirm_cargo_build: false,
            trust_store_path: None,
        })
        .await
        .with_context(|| {
            let mode = host.security_policy_status().mode;
            format!(
                "热加载本地插件 `{}` 失败（当前安全模式：{mode}；strict 模式下禁止未签名本地目录）",
                canonical_dir.display()
            )
        })?;

    let (plugin, locked_origin) = match outcome {
        zf_host::InstallPluginOutcome::Installed {
            plugin,
            locked_origin,
        } => (plugin, locked_origin),
        zf_host::InstallPluginOutcome::PermissionApprovalRequired {
            plugin_name,
            origin,
            permissions,
        } => {
            return Ok(PluginDevCycleOutcome::PermissionApprovalRequired {
                reload_seq,
                plugin_name,
                origin,
                permissions,
            });
        }
        zf_host::InstallPluginOutcome::CargoBuildConfirmationRequired {
            crate_name,
            reasons,
        } => {
            bail!(
                "Cargo 插件 `{crate_name}` 需要编译期风险确认（{}），`zf plugin dev` 不会静默跳过安全门禁",
                reasons.join("；")
            );
        }
    };

    let mut smoke_checks: Vec<PluginDevSmokeCheck> = Vec::new();
    let active_ok = plugin.loaded && plugin.state == "Active";
    smoke_checks.push(PluginDevSmokeCheck {
        kind: "plugin_active".into(),
        target: plugin.name.clone(),
        ok: active_ok,
        detail: format!("state={}, loaded={}", plugin.state, plugin.loaded),
        content_type: None,
        bytes: None,
    });

    let snap = host.extension_hub().snapshot_plugin(&plugin.name);
    let (tools, commands, hooks, workflow_nodes, ui_slots, has_settings_schema) = match snap {
        Some(s) => (
            s.tools,
            s.commands,
            s.hooks,
            s.workflow_nodes,
            s.ui_slots,
            s.settings_schema_json.is_some(),
        ),
        None => (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), false),
    };

    // 对所有声明的 UI 插槽执行 L1 声明式渲染与 L2 静态资产解析烟雾自测
    for slot in &ui_slots {
        if slot.layer == "declarative" {
            match host
                .render_plugin_declarative_ui(&plugin.name, &slot.slot_id, "{}")
                .await
            {
                Ok(rendered) => smoke_checks.push(PluginDevSmokeCheck {
                    kind: "l1_declarative_render".into(),
                    target: slot.slot_id.clone(),
                    ok: true,
                    detail: format!("L1 声明式渲染成功（{} 字节 JSON 对象）", rendered.len()),
                    content_type: Some("application/json".into()),
                    bytes: Some(rendered.len()),
                }),
                Err(err) => smoke_checks.push(PluginDevSmokeCheck {
                    kind: "l1_declarative_render".into(),
                    target: slot.slot_id.clone(),
                    ok: false,
                    detail: format!("L1 声明式渲染失败: {err}"),
                    content_type: None,
                    bytes: None,
                }),
            }
        } else if slot.layer == "iframe" {
            let entry_rel = slot.entry_rel_path.as_deref().unwrap_or("");
            match host.resolve_plugin_ui_asset(&slot.plugin_slug, entry_rel) {
                Ok(asset) => smoke_checks.push(PluginDevSmokeCheck {
                    kind: "l2_ui_asset_resolve".into(),
                    target: format!("{}:{entry_rel}", slot.slot_id),
                    ok: true,
                    detail: format!(
                        "L2 静态入口校验通过（MIME={}，{} 字节，白名单网络主机 {} 项）",
                        asset.content_type,
                        asset.bytes.len(),
                        asset.allowed_net_hosts.len()
                    ),
                    content_type: Some(asset.content_type.to_string()),
                    bytes: Some(asset.bytes.len()),
                }),
                Err(err) => smoke_checks.push(PluginDevSmokeCheck {
                    kind: "l2_ui_asset_resolve".into(),
                    target: format!("{}:{entry_rel}", slot.slot_id),
                    ok: false,
                    detail: format!("L2 静态入口解析失败: {err}"),
                    content_type: None,
                    bytes: None,
                }),
            }
        }
    }

    let all_ok = smoke_checks.iter().all(|c| c.ok);
    Ok(PluginDevCycleOutcome::Completed(PluginDevReport {
        ok: all_ok,
        reload_seq,
        dir: canonical_dir.display().to_string(),
        plugin_name: plugin.name,
        version: plugin.version,
        loader: plugin.loader,
        trust_level: plugin.trust_level,
        locked_origin,
        tools,
        commands,
        hooks,
        workflow_nodes,
        ui_slots,
        has_settings_schema,
        smoke_checks,
    }))
}

/// 按 `--once`（pretty JSON）或 watch 模式（单行 NDJSON）统一输出结构化 JSON。
fn print_plugin_dev_json<T: serde::Serialize>(val: &T, ndjson: bool) -> Result<()> {
    if ndjson {
        println!("{}", serde_json::to_string(val)?);
    } else {
        println!("{}", serde_json::to_string_pretty(val)?);
    }
    Ok(())
}

/// 按输出格式统一打印单次 `zf plugin dev` 执行结果（杜绝重复输出与格式混杂）。
fn print_plugin_dev_outcome(
    outcome: &PluginDevCycleOutcome,
    output_format: CliOutputFormat,
    ndjson: bool,
) -> Result<()> {
    match outcome {
        PluginDevCycleOutcome::Completed(report) => {
            if matches!(output_format, CliOutputFormat::Json) {
                print_plugin_dev_json(report, ndjson)?;
            } else {
                let status_tag = if report.ok { "OK" } else { "FAIL" };
                println!(
                    "[{status_tag}] 第 {} 次热加载 `{}` (v{}, loader={}, trust={})",
                    report.reload_seq,
                    report.plugin_name,
                    report.version,
                    report.loader.as_deref().unwrap_or("-"),
                    report.trust_level.as_deref().unwrap_or("-"),
                );
                println!(
                    "  扩展摘要: tools={}, commands={}, hooks={}, workflow_nodes={}, ui_slots={}, settings_schema={}",
                    report.tools.len(),
                    report.commands.len(),
                    report.hooks.len(),
                    report.workflow_nodes.len(),
                    report.ui_slots.len(),
                    if report.has_settings_schema { "是" } else { "否" },
                );
                for check in &report.smoke_checks {
                    let tag = if check.ok { "PASS" } else { "FAIL" };
                    println!("  [{tag}] {} ({}) — {}", check.kind, check.target, check.detail);
                }
            }
        }
        PluginDevCycleOutcome::PermissionApprovalRequired {
            reload_seq,
            plugin_name,
            origin,
            permissions,
        } => {
            if matches!(output_format, CliOutputFormat::Json) {
                print_plugin_dev_json(
                    &serde_json::json!({
                        "ok": false,
                        "reload_seq": reload_seq,
                        "status": "permission_approval_required",
                        "plugin_name": plugin_name,
                        "origin": origin,
                        "permissions": permissions,
                        "hint": "请复核敏感权限后附加 `--approve-permissions` 重新运行 `zf plugin dev`",
                    }),
                    ndjson,
                )?;
            } else {
                println!(
                    "[需要权限审批] 开发插件 `{plugin_name}` (origin={origin}) 声明了敏感权限：{permissions}"
                );
                println!("请复核权限风险后附加 `--approve-permissions` 重新执行 `zf plugin dev`。");
            }
        }
    }
    Ok(())
}

async fn run_plugin_command(sub: &PluginCmd, output_format: CliOutputFormat) -> Result<()> {
    // `zf plugin init` 为纯离线脚手架生成，无需启动内核或触碰宿主存储目录
    if let PluginCmd::Init {
        name,
        lang,
        with_ui,
        dir,
    } = sub
    {
        let created = scaffold_plugin_project(name, *lang, *with_ui, dir.as_deref())?;
        if matches!(output_format, CliOutputFormat::Json) {
            println!("{}", serde_json::to_string_pretty(&created)?);
        } else {
            println!(
                "[OK] 已生成 ZeroFlow 插件脚手架 `{}` (lang={}, with_ui={}) 至 {}",
                created.name, created.lang, created.with_ui, created.dir
            );
            for file in &created.files {
                println!("  - {file}");
            }
            if matches!(lang, PluginInitLang::Js | PluginInitLang::Ts) {
                println!(
                    "下一步：运行 `zf plugin dev {} --once --format json` 执行热加载与烟雾自测",
                    created.dir
                );
            }
        }
        return Ok(());
    }

    // `zf plugin dev` 先同步校验本地插件目录合法性，避免无效路径白启动宿主
    let validated_dev_dir = match sub {
        PluginCmd::Dev { dir, .. } => Some(validate_local_plugin_dev_dir(dir)?),
        _ => None,
    };

    let normalized_cmd = match sub {
        PluginCmd::Cmd {
            args,
            plugins_dir,
            flow_id,
            workspace_id,
            ..
        } => Some(normalize_plugin_cmd_args(
            args,
            plugins_dir,
            flow_id,
            workspace_id,
            output_format,
        )?),
        _ => None,
    };
    let output_format = normalized_cmd
        .as_ref()
        .map(|n| n.output_format)
        .unwrap_or(output_format);

    let plugins_dir = match sub {
        PluginCmd::Init { .. } => unreachable!("PluginCmd::Init 已在启动宿主前提前返回"),
        PluginCmd::Cmd { .. } => normalized_cmd
            .as_ref()
            .and_then(|n| n.plugins_dir.clone())
            .unwrap_or_else(zf_host::default_plugins_dir),
        PluginCmd::List { plugins_dir }
        | PluginCmd::Load { plugins_dir, .. }
        | PluginCmd::Unload { plugins_dir, .. }
        | PluginCmd::Install { plugins_dir, .. }
        | PluginCmd::Uninstall { plugins_dir, .. }
        | PluginCmd::Add { plugins_dir, .. }
        | PluginCmd::Remove { plugins_dir, .. }
        | PluginCmd::VerifyLock { plugins_dir }
        | PluginCmd::Mode { plugins_dir }
        | PluginCmd::Ext { plugins_dir, .. }
        | PluginCmd::Dev { plugins_dir, .. }
        | PluginCmd::Bundle {
            sub:
                PluginBundleCmd::List { plugins_dir, .. }
                | PluginBundleCmd::Export { plugins_dir, .. }
                | PluginBundleCmd::Apply { plugins_dir, .. }
                | PluginBundleCmd::Switch { plugins_dir, .. },
        } => plugins_dir
            .clone()
            .unwrap_or_else(zf_host::default_plugins_dir),
    };
    // 统一相对路径的父目录，确保 `--plugins-dir plugins` 下读写命令使用同一库与组合包目录。
    let plugins_dir = if matches!(sub, PluginCmd::Bundle { .. }) && plugins_dir.is_relative() {
        std::env::current_dir()?.join(plugins_dir)
    } else {
        plugins_dir
    };
    // 仅监听模式接管 Ctrl-C，在创建临时目录前注册，覆盖宿主启动和已有插件自动装载。
    let dev_interrupt = if matches!(sub, PluginCmd::Dev { once: false, .. }) {
        #[cfg(unix)]
        let interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        #[cfg(windows)]
        let interrupt = tokio::signal::windows::ctrl_c();
        Some(interrupt.context("监听 Ctrl-C 信号失败")?)
    } else {
        None
    };
    let rt_tmp = std::env::temp_dir().join(format!(
        "zf-plugin-cli-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let _ = std::fs::create_dir_all(&rt_tmp);
    let cwd = std::env::current_dir().unwrap_or_else(|_| rt_tmp.clone());

    // 宿主会创建传入的插件目录。首次只读查询使用运行目录，避免初始化用户数据。
    let host_plugins_dir = if matches!(sub, PluginCmd::Bundle { .. })
        && is_readonly_plugin_subcmd(sub)
        && matches!(plugins_dir.try_exists(), Ok(false))
    {
        None
    } else {
        Some(plugins_dir.clone())
    };
    let host = match zf_host::ZeroFlowZpfHost::boot_with_options(
        &rt_tmp,
        &cwd,
        zf_host::HostBootOptions {
            market_dir: None,
            plugins_dir: host_plugins_dir,
            bundled_plugins_dir: zf_host::detect_bundled_plugins_dir(),
            autoload_dynamic_plugins: false,
        },
        &[],
    )
    .await
    {
        Ok(host) => host,
        Err(err) => {
            // 启动阶段报错（如未知安全模式 fail-closed）也必须清理临时运行目录
            let _ = std::fs::remove_dir_all(&rt_tmp);
            return Err(err);
        }
    };

    let result: Result<()> = async {
        // 存储初始化失败也要走统一的宿主关闭与临时目录清理流程。
        let (store, secrets_dir) = open_plugin_cli_storage(sub, &plugins_dir, &rt_tmp)?;
        let store = std::sync::Arc::new(store);
        host.attach_host_services(store.clone(), zf_vault::SecretVault::new(secrets_dir), None);
        host.autoload_enabled_dynamic_plugins().await;

        match sub {
            PluginCmd::List { .. } => {
                let list = host.list_plugins();
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!(
                        "插件目录: {} (target={})",
                        plugins_dir.display(),
                        zf_host::host_target_triple()
                    );
                    println!(
                        "{:<24} {:<8} {:<16} {:<10} {:<8} {:<8} {:<10} {:<28} Description",
                        "Name",
                        "Tier",
                        "Category",
                        "State",
                        "Version",
                        "Loader",
                        "Trust",
                        "Origin"
                    );
                    println!("{}", "-".repeat(136));
                    for p in list {
                        println!(
                            "{:<24} {:<8} {:<16} {:<10} {:<8} {:<8} {:<10} {:<28} {}",
                            p.name,
                            p.tier,
                            p.category,
                            p.state,
                            p.version,
                            p.loader.as_deref().unwrap_or("-"),
                            p.trust_level.as_deref().unwrap_or("-"),
                            p.origin.as_deref().unwrap_or("-"),
                            p.description
                        );
                    }
                }
            }
            PluginCmd::Load { name, .. } => {
                let desc = host.load_plugin(name).await?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::to_string_pretty(&desc)?);
                } else {
                    println!(
                        "[OK] 已动态加载普通插件 `{}` (v{}, {})",
                        desc.name, desc.version, desc.state
                    );
                }
            }
            PluginCmd::Unload { name, .. } => {
                host.unload_plugin(name).await?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::json!({ "ok": true, "unloaded": name }));
                } else {
                    println!("[OK] 已动态卸载普通插件 `{name}`（保留磁盘文件，可随时通过 `zf plugin load {name}` 重新加载）");
                }
            }
            PluginCmd::Install { dir, .. } => {
                let desc = host.install_plugin_from_dir(dir).await?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::to_string_pretty(&desc)?);
                } else {
                    println!(
                        "[OK] 已安装并动态加载普通插件 `{}` (v{}) 至 {}",
                        desc.name,
                        desc.version,
                        plugins_dir.display()
                    );
                }
            }
            PluginCmd::Uninstall { name, .. } | PluginCmd::Remove { name, .. } => {
                host.uninstall_plugin(name).await?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::json!({ "ok": true, "uninstalled": name }));
                } else {
                    println!("[OK] 已彻底移除普通插件 `{name}`");
                }
            }
            PluginCmd::Add {
                spec,
                approve_permissions,
                confirm_cargo_build,
                trust_store,
                ..
            } => {
                let outcome = host
                    .install_plugin_spec(&zf_host::InstallPluginRequest {
                        spec: spec.clone(),
                        approve_permissions: *approve_permissions,
                        confirm_cargo_build: *confirm_cargo_build,
                        trust_store_path: trust_store.clone(),
                    })
                    .await?;
                match &outcome {
                    zf_host::InstallPluginOutcome::Installed {
                        plugin,
                        locked_origin,
                    } => {
                        if matches!(output_format, CliOutputFormat::Json) {
                            println!("{}", serde_json::to_string_pretty(&outcome)?);
                        } else {
                            let loader = plugin.loader.as_deref().unwrap_or("-");
                            let trust_level = plugin.trust_level.as_deref().unwrap_or("-");
                            let origin = plugin.origin.as_deref().unwrap_or(locked_origin.as_str());
                            println!(
                                "[OK] 已安装并热加载插件 `{}` (v{}, loader={}, trust_level={}, origin={}) 至 {}",
                                plugin.name,
                                plugin.version,
                                loader,
                                trust_level,
                                origin,
                                plugins_dir.display()
                            );
                        }
                    }
                    zf_host::InstallPluginOutcome::PermissionApprovalRequired {
                        plugin_name,
                        origin,
                        permissions,
                    } => {
                        if matches!(output_format, CliOutputFormat::Json) {
                            println!("{}", serde_json::to_string_pretty(&outcome)?);
                        } else {
                            println!(
                                "[需要权限审批] 插件 `{plugin_name}` (origin={origin}) 请求授予以下权限："
                            );
                            if let Some(obj) = permissions.as_object() {
                                if obj.is_empty() {
                                    println!("  - (空权限表)");
                                } else {
                                    for (key, val) in obj {
                                        println!("  - {key}: {val}");
                                    }
                                }
                            } else {
                                println!("  - {permissions}");
                            }
                            println!(
                                "请复核上述权限风险后，附加 `--approve-permissions` 重新执行安装。"
                            );
                        }
                        bail!("插件 `{plugin_name}` 安装未完成：等待权限审批");
                    }
                    zf_host::InstallPluginOutcome::CargoBuildConfirmationRequired {
                        crate_name,
                        reasons,
                    } => {
                        if matches!(output_format, CliOutputFormat::Json) {
                            println!("{}", serde_json::to_string_pretty(&outcome)?);
                        } else {
                            println!(
                                "[需要编译期风险确认] Cargo crate `{crate_name}` 存在编译期执行风险："
                            );
                            if reasons.is_empty() {
                                println!("  - 触发 Cargo 源码构建安全确认策略");
                            } else {
                                for reason in reasons {
                                    println!("  - {reason}");
                                }
                            }
                            println!(
                                "请确认源码可信后，附加 `--confirm-cargo-build` 重新执行安装。"
                            );
                        }
                        bail!("Cargo crate `{crate_name}` 安装未完成：等待编译期风险确认");
                    }
                }
            }
            PluginCmd::VerifyLock { .. } => {
                host.verify_plugins_lock()?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::json!({ "ok": true }));
                } else {
                    println!("[OK] plugins.lock.json 校验通过");
                }
            }
            PluginCmd::Mode { .. } => {
                let status = host.security_policy_status();
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!("mode: {}", status.mode);
                    println!("locked_by_policy: {}", status.locked_by_policy);
                    println!(
                        "lock_reason: {}",
                        status.lock_reason.as_deref().unwrap_or("-")
                    );
                    println!(
                        "allowed_sources: {}",
                        if status.allowed_sources.is_empty() {
                            "-".to_string()
                        } else {
                            status.allowed_sources.join(", ")
                        }
                    );
                    println!("require_locked: {}", status.require_locked);
                    println!("require_auditor: {}", status.require_auditor);
                    println!("allow_unsigned_native: {}", status.allow_unsigned_native);
                    println!(
                        "allow_cargo_source_build: {}",
                        status.allow_cargo_source_build
                    );
                    println!("npm_ignore_scripts: {}", status.npm_ignore_scripts);
                    if status.warnings.is_empty() {
                        println!("warnings: -");
                    } else {
                        println!("warnings:");
                        for warning in &status.warnings {
                            println!("  - {warning}");
                        }
                    }
                }
            }
            PluginCmd::Ext { name, .. } => {
                let snapshots: Vec<zf_host::PluginExtensionSnapshot> = match name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(target) => host
                        .extension_hub()
                        .snapshot_plugin(target)
                        .into_iter()
                        .collect(),
                    None => host.extension_hub().list_snapshots(),
                };
                if matches!(output_format, CliOutputFormat::Json) {
                    println!("{}", serde_json::to_string_pretty(&snapshots)?);
                } else if snapshots.is_empty() {
                    if let Some(target) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        println!("插件 `{target}` 未声明动态扩展能力（或尚未加载）");
                    } else {
                        println!("当前未发现声明动态扩展能力的已加载插件");
                    }
                } else {
                    for (idx, snap) in snapshots.iter().enumerate() {
                        if idx > 0 {
                            println!();
                        }
                        println!("插件: {}", snap.plugin_name);
                        if !snap.tools.is_empty() {
                            println!("  工具 ({}):", snap.tools.len());
                            for tool in &snap.tools {
                                println!("    - {} — {}", tool.qualified_name, tool.description);
                            }
                        }
                        if !snap.commands.is_empty() {
                            println!("  斜杠命令 ({}):", snap.commands.len());
                            for cmd in &snap.commands {
                                let hint = cmd
                                    .argument_hint
                                    .as_deref()
                                    .map(|h| format!(" {h}"))
                                    .unwrap_or_default();
                                println!("    - {}{} — {}", cmd.command, hint, cmd.description);
                            }
                        }
                        if !snap.hooks.is_empty() {
                            println!("  生命周期钩子 ({}):", snap.hooks.len());
                            for hook in &snap.hooks {
                                println!("    - {} (priority={})", hook.point, hook.priority);
                            }
                        }
                        if !snap.workflow_nodes.is_empty() {
                            println!("  工作流节点 ({}):", snap.workflow_nodes.len());
                            for node in &snap.workflow_nodes {
                                println!(
                                    "    - {} ({}) — {}",
                                    node.node_type, node.display_name, node.description
                                );
                            }
                        }
                        if snap.settings_schema_json.is_some() {
                            println!("  设置 Schema: 已声明");
                        }
                    }
                }
            }
            PluginCmd::Cmd { command, .. } => {
                let norm = normalized_cmd
                    .as_ref()
                    .expect("PluginCmd::Cmd 参数规范化结果应存在");
                let trimmed_cmd = command.trim();
                if trimmed_cmd.is_empty() {
                    bail!("插件斜杠命令不能为空");
                }
                let indexed = host
                    .extension_hub()
                    .get_command(trimmed_cmd)
                    .with_context(|| format!("未找到已注册的插件斜杠命令 `{trimmed_cmd}`"))?;
                let args_str = norm.args.join(" ");
                let ctx_json = serde_json::json!({
                    "flow_id": norm.flow_id,
                    "workspace_id": norm.workspace_id,
                    "source": "cli",
                })
                .to_string();
                let output = host
                    .execute_plugin_command(&indexed.command, &args_str, &ctx_json)
                    .await?;
                if matches!(output_format, CliOutputFormat::Json) {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "command": indexed.command,
                            "plugin_name": indexed.plugin_name,
                            "output": output,
                        }))?
                    );
                } else {
                    println!("{output}");
                }
            }
            PluginCmd::Bundle { sub: bundle_sub } => match bundle_sub {
                PluginBundleCmd::List { bundles_dir, .. } => {
                    let bdir = resolve_bundles_dir(&plugins_dir, bundles_dir.as_ref());
                    let bstore = zf_host::BundleStore::new(bdir.clone());
                    let list = bstore.list()?;
                    if matches!(output_format, CliOutputFormat::Json) {
                        println!("{}", serde_json::to_string_pretty(&list)?);
                    } else if list.is_empty() {
                        println!("组合包目录 `{}` 中暂无已保存组合包", bdir.display());
                    } else {
                        println!(
                            "{:<20} {:<24} {:<10} {:<16} {:<8} {:<8} UpdatedAt",
                            "ID", "Name", "Version", "ActiveProfile", "Plugins", "Assets"
                        );
                        println!("{}", "-".repeat(112));
                        for rec in list {
                            println!(
                                "{:<20} {:<24} {:<10} {:<16} {:<8} {:<8} {}",
                                rec.manifest.id,
                                rec.manifest.name,
                                rec.manifest.version,
                                rec.active_profile.as_deref().unwrap_or("(默认)"),
                                rec.manifest.plugins.len(),
                                rec.manifest.asset_packages.len(),
                                rec.updated_at
                            );
                        }
                    }
                }
                PluginBundleCmd::Export {
                    id,
                    name,
                    version,
                    description,
                    out,
                    ..
                } => {
                    let asset_packages: Vec<zf_host::BundleAssetRef> = store
                        .list_asset_plugins()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|rec| zf_host::BundleAssetRef {
                            id: rec.plugin_id,
                            version: Some(rec.version),
                            source: None,
                            enabled: rec.enabled,
                        })
                        .collect();
                    let (manifest, toml_content) = zf_host::export_current_bundle(
                        &host,
                        id,
                        name,
                        version,
                        description,
                        None,
                        asset_packages,
                    )?;
                    if let Some(out_path) = out {
                        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty())
                        {
                            std::fs::create_dir_all(parent).with_context(|| {
                                format!("创建导出目标目录 `{}` 失败", parent.display())
                            })?;
                        }
                        std::fs::write(out_path, &toml_content).with_context(|| {
                            format!("写入导出组合包文件 `{}` 失败", out_path.display())
                        })?;
                        if matches!(output_format, CliOutputFormat::Json) {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&serde_json::json!({
                                    "manifest": manifest,
                                    "out": out_path.display().to_string(),
                                    "toml_content": toml_content,
                                }))?
                            );
                        } else {
                            println!(
                                "[OK] 已导出组合包 `{}` (v{}, 插件 {} 项) 至 {}（已自动剥离全部敏感密钥）",
                                manifest.id,
                                manifest.version,
                                manifest.plugins.len(),
                                out_path.display()
                            );
                        }
                    } else if matches!(output_format, CliOutputFormat::Json) {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "manifest": manifest,
                                "toml_content": toml_content,
                            }))?
                        );
                    } else {
                        print!("{toml_content}");
                    }
                }
                PluginBundleCmd::Apply {
                    file,
                    profile,
                    approve_permissions,
                    confirm_cargo_build,
                    trust_store,
                    bundles_dir,
                    ..
                } => {
                    let meta = std::fs::metadata(file).with_context(|| {
                        format!("无法访问组合包文件 `{}`", file.display())
                    })?;
                    if !meta.is_file() {
                        bail!("组合包路径 `{}` 不是普通文件", file.display());
                    }
                    if meta.len() > zf_host::MAX_BUNDLE_CONTENT_BYTES as u64 {
                        bail!(
                            "组合包文件 `{}` 体积（{} 字节）超过上限（最大 {} 字节）",
                            file.display(),
                            meta.len(),
                            zf_host::MAX_BUNDLE_CONTENT_BYTES
                        );
                    }
                    let raw = std::fs::read_to_string(file).with_context(|| {
                        format!("读取组合包文件 `{}` 失败", file.display())
                    })?;
                    let manifest = zf_host::parse_bundle_manifest(&raw)?;
                    let installed_assets: std::collections::BTreeSet<String> = store
                        .list_asset_plugins()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|rec| rec.plugin_id)
                        .collect();
                    let bdir = resolve_bundles_dir(&plugins_dir, bundles_dir.as_ref());
                    let bstore = zf_host::BundleStore::new(bdir);
                    let outcome = zf_host::apply_bundle(
                        &host,
                        &bstore,
                        manifest,
                        &zf_host::BundleApplyOptions {
                            profile: profile.clone(),
                            approve_permissions: *approve_permissions,
                            confirm_cargo_build: *confirm_cargo_build,
                            trust_store_path: trust_store.clone(),
                        },
                        &installed_assets,
                    )
                    .await?;

                    if matches!(output_format, CliOutputFormat::Json) {
                        println!("{}", serde_json::to_string_pretty(&outcome)?);
                    } else {
                        println!(
                            "组合包 `{}` 应用完成（Profile: {}）",
                            outcome.bundle_id,
                            outcome.active_profile.as_deref().unwrap_or("(默认)")
                        );
                        for item in &outcome.plugin_results {
                            match item {
                                zf_host::BundlePluginApplyStatus::Applied {
                                    plugin_name,
                                    enabled,
                                    config_applied,
                                    warnings,
                                    ..
                                } => {
                                    println!(
                                        "  [OK] {plugin_name} (enabled={enabled}, config_applied={config_applied})"
                                    );
                                    for w in warnings {
                                        println!("       [告警] {w}");
                                    }
                                }
                                zf_host::BundlePluginApplyStatus::PermissionApprovalRequired {
                                    plugin_name,
                                    origin,
                                    permissions,
                                    ..
                                } => {
                                    println!(
                                        "  [需要权限审批] {plugin_name} (origin={origin}): {permissions}"
                                    );
                                    println!("       请核查风险后附加 `--approve-permissions` 重试。");
                                }
                                zf_host::BundlePluginApplyStatus::CargoBuildConfirmationRequired {
                                    crate_name,
                                    reasons,
                                    ..
                                } => {
                                    println!(
                                        "  [需要编译确认] Cargo crate `{crate_name}`: {}",
                                        reasons.join("；")
                                    );
                                    println!("       请确认源码可信后附加 `--confirm-cargo-build` 重试。");
                                }
                                zf_host::BundlePluginApplyStatus::Failed {
                                    spec,
                                    plugin_name,
                                    error,
                                } => {
                                    let label = plugin_name.as_deref().unwrap_or(spec.as_str());
                                    println!("  [失败] {label}: {error}");
                                }
                            }
                        }
                        for w in &outcome.asset_warnings {
                            println!("  [资产告警] {w}");
                        }
                    }

                    if outcome.requires_confirmation {
                        bail!("组合包 `{}` 应用暂停：存在待审批权限或待确认的 Cargo 构建项", outcome.bundle_id);
                    }
                    if !outcome.all_succeeded {
                        bail!("组合包 `{}` 应用未全部成功，请检查上方失败详情", outcome.bundle_id);
                    }
                }
                PluginBundleCmd::Switch {
                    bundle_id,
                    profile,
                    bundles_dir,
                    ..
                } => {
                    let bdir = resolve_bundles_dir(&plugins_dir, bundles_dir.as_ref());
                    let bstore = zf_host::BundleStore::new(bdir);
                    let outcome = zf_host::switch_bundle_profile(
                        &host,
                        &bstore,
                        bundle_id,
                        profile.as_deref(),
                    )
                    .await?;
                    if matches!(output_format, CliOutputFormat::Json) {
                        println!("{}", serde_json::to_string_pretty(&outcome)?);
                    } else {
                        println!(
                            "[OK] 组合包 `{}` 已切换至 Profile `{}`",
                            outcome.bundle_id,
                            outcome.active_profile.as_deref().unwrap_or("(默认)")
                        );
                        if !outcome.loaded_plugins.is_empty() {
                            println!("  已热加载: {}", outcome.loaded_plugins.join(", "));
                        }
                        if !outcome.unloaded_plugins.is_empty() {
                            println!("  已热卸载: {}", outcome.unloaded_plugins.join(", "));
                        }
                        if !outcome.skipped_core_plugins.is_empty() {
                            println!(
                                "  已保护跳过核心插件: {}",
                                outcome.skipped_core_plugins.join(", ")
                            );
                        }
                        for w in &outcome.warnings {
                            println!("  [告警] {w}");
                        }
                    }
                }
            },
            PluginCmd::Init { .. } => unreachable!("PluginCmd::Init 已提前处理"),
            PluginCmd::Dev {
                once,
                approve_permissions,
                poll_ms,
                ..
            } => {
                let canon_dir = validated_dev_dir
                    .as_ref()
                    .expect("PluginCmd::Dev 已预校验插件目录");
                let watch = if let Some(mut interrupt) = dev_interrupt {
                    // 自动装载已完成。若启动期间收到信号，直接走统一清理路径，不开始新安装。
                    tokio::select! {
                        biased;
                        _ = interrupt.recv() => return Ok(()),
                        _ = std::future::ready(()) => {}
                    }
                    // 先采集目录指纹，避免漏掉首次安装期间的保存。
                    Some((interrupt, compute_plugin_dir_fingerprint(canon_dir)?))
                } else {
                    None
                };
                let mut reload_seq: u64 = 1;
                let first_outcome =
                    execute_plugin_dev_cycle(&host, canon_dir, *approve_permissions, reload_seq)
                        .await?;
                print_plugin_dev_outcome(&first_outcome, output_format, watch.is_some())?;
                match first_outcome {
                    PluginDevCycleOutcome::PermissionApprovalRequired { plugin_name, .. } => {
                        bail!(
                            "开发插件 `{plugin_name}` 等待敏感权限审批，请附加 `--approve-permissions` 重试"
                        );
                    }
                    PluginDevCycleOutcome::Completed(report) if *once && !report.ok => {
                        bail!(
                            "开发插件 `{}` 烟雾自测存在失败项，请查看上方详情",
                            report.plugin_name
                        );
                    }
                    _ => {}
                }
                if let Some((mut interrupt, mut last_fp)) = watch {
                    let interval_ms = (*poll_ms).max(250);
                    if !matches!(output_format, CliOutputFormat::Json) {
                        println!(
                            "[监听中] 正在以 {}ms 间隔轮询 `{}` 变更（按 Ctrl-C 优雅退出）…",
                            interval_ms,
                            canon_dir.display()
                        );
                    }
                    let mut ticker =
                        tokio::time::interval(std::time::Duration::from_millis(interval_ms));
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    // 跳过立即触发的首个 tick
                    ticker.tick().await;
                    loop {
                        tokio::select! {
                            // 等当前安装和报告完成后优先停机，避免积压的 tick 再触发一次安装。
                            biased;
                            _ = interrupt.recv() => {
                                if !matches!(output_format, CliOutputFormat::Json) {
                                    println!("\n[停止] 收到退出信号，正在优雅停机并清理开发宿主…");
                                }
                                break;
                            }
                            _ = ticker.tick() => {
                                match compute_plugin_dir_fingerprint(canon_dir) {
                                    Ok(cur_fp) if cur_fp != last_fp => {
                                        last_fp = cur_fp;
                                        reload_seq += 1;
                                        match execute_plugin_dev_cycle(
                                            &host,
                                            canon_dir,
                                            *approve_permissions,
                                            reload_seq,
                                        )
                                        .await
                                        {
                                            Ok(outcome) => {
                                                let _ = print_plugin_dev_outcome(
                                                    &outcome,
                                                    output_format,
                                                    true,
                                                );
                                            }
                                            Err(err) => {
                                                // 输出完整错误链（含底层语法错误、加载器故障与回滚详情），避免只显示外层包装文案
                                                let detail = format!("{err:#}");
                                                if matches!(output_format, CliOutputFormat::Json) {
                                                    let _ = print_plugin_dev_json(
                                                        &serde_json::json!({
                                                            "ok": false,
                                                            "reload_seq": reload_seq,
                                                            "error": detail,
                                                        }),
                                                        true,
                                                    );
                                                } else {
                                                    eprintln!("[FAIL] 第 {reload_seq} 次热重载失败: {detail}");
                                                }
                                            }
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        eprintln!("[WARN] 计算目录指纹失败（稍后重试）: {err}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    .await;

    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&rt_tmp);
    result
}

async fn run_offline_doctor() {
    println!(
        "ZeroFlow Doctor — 本机工具链、插件与 Runtime 能力诊断 (v{})",
        env!("CARGO_PKG_VERSION")
    );
    println!("================================================================================");

    let git_status = probe_cli_version(&["git", "git.exe"]);
    match &git_status {
        Some((bin, ver)) => println!("[OK] git ({bin}): {ver} — 支持独立节点 Git Worktree 物理隔离"),
        None => println!("[WARN] git: 未检测到，多节点并发隔离与 from_git 代码采集将不可用"),
    }

    let plugins_dir = zf_host::default_plugins_dir();
    let rt_tmp = std::env::temp_dir().join(format!(
        "zf-doctor-host-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&rt_tmp);
    let cwd = std::env::current_dir().unwrap_or_else(|_| rt_tmp.clone());

    println!("\n[插件目录] {} (target={})", plugins_dir.display(), zf_host::host_target_triple());
    match zf_host::ZeroFlowZpfHost::boot_with_options(
        &rt_tmp,
        &cwd,
        zf_host::HostBootOptions {
            market_dir: None,
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: zf_host::detect_bundled_plugins_dir(),
            autoload_dynamic_plugins: true,
        },
        &[],
    )
    .await
    {
        Ok(host) => {
            let plugins = host.list_plugins();
            let core_count = plugins.iter().filter(|p| p.tier == "core").count();
            let normal_loaded = plugins.iter().filter(|p| p.tier != "core" && p.loaded).count();
            let normal_total = plugins.iter().filter(|p| p.tier != "core").count();
            println!(
                "已加载核心必须插件: {core_count} | 普通动态插件: {normal_loaded}/{normal_total} 已加载"
            );
            println!();
            println!(
                "{:<16} {:<10} {:<8} {:<10} {:<10} Version / Notes",
                "Runtime", "Status", "MCP", "Hooks", "Policy"
            );
            println!("{}", "-".repeat(94));

            let runtimes = host.probe_all_runtimes().await.unwrap_or_default();
            if runtimes.is_empty() {
                println!(
                    "(当前未加载任何动态运行时插件；请运行 `node scripts/build-plugins.mjs` 构建同步或使用 `zf plugin load <name>` 加载)"
                );
            } else {
                for rt in runtimes {
                    let status = if rt.online { "READY" } else { "MISSING" };
                    let mcp = if rt.capabilities.supports_mcp { "YES" } else { "NO" };
                    let hook_cnt = [
                        rt.capabilities.hooks.pre_tool_use,
                        rt.capabilities.hooks.post_tool_use,
                        rt.capabilities.hooks.session_start,
                        rt.capabilities.hooks.pre_compact,
                    ]
                    .into_iter()
                    .filter(|b| *b)
                    .count();
                    let hooks = if hook_cnt > 0 {
                        format!("YES ({hook_cnt}-ev)")
                    } else {
                        "NO".into()
                    };
                    let policy = if rt.capabilities.supports_tool_policy {
                        "YES"
                    } else {
                        "NO"
                    };
                    let detail = format!(
                        "{} | {} | {}",
                        rt.display_name,
                        rt.cli_version.as_deref().unwrap_or("未检测到 CLI"),
                        rt.status_message.as_deref().unwrap_or("")
                    );
                    println!(
                        "{:<16} {:<10} {:<8} {:<10} {:<10} {}",
                        rt.id, status, mcp, hooks, policy, detail
                    );
                }
            }
            host.shutdown().await;
        }
        Err(err) => {
            println!("[WARN] 启动 ZPF 宿主探测动态插件失败: {err}");
        }
    }
    let _ = std::fs::remove_dir_all(&rt_tmp);

    let zf_home = std::env::var_os("ZEROFLOW_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".zeroflow"))
        });
    println!();
    if let Some(home) = zf_home {
        let pb = home.join("rsi").join("playbook.json");
        let pb_status = if pb.is_file() {
            let count = std::fs::read_to_string(&pb)
                .ok()
                .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(&raw).ok())
                .map(|v| v.len())
                .unwrap_or(0);
            format!("ACTIVE ({count} lessons at {})", pb.display())
        } else {
            "EMPTY (尚未沉淀经验，运行 `zf rsi analyze` 开启复盘进化)".into()
        };
        println!("[OK] ZEROFLOW_HOME: {}", home.display());
        println!("[OK] RSI Playbook : {pb_status}");
    }
}

/// 根据 IPC 响应计算 v5 规范退出码（对齐 ADR-010 §2.2）：
/// - 0: 成功 / 已批准
/// - 1: 系统 / IPC 通信或内部错误
/// - 2: 参数错误 / 业务状态非法 / 人类拒绝
/// - 3: 交付件、人工审核或子节点客观检查失败 / 篡改检测失败
/// - 4: RBAC 权限不足、令牌未授权或子工作流作用域越权
/// - 5: 操作已提交人工审批（如运行期改图补丁），等待审批中心的异步裁决
fn exit_code_for_ipc_response(resp: &IpcResponse) -> i32 {
    match resp {
        IpcResponse::Ok { .. } | IpcResponse::Approved { .. } => 0,
        IpcResponse::Suspended { .. } => 5,
        IpcResponse::Err { code, .. } => match code.as_str() {
            "CHECK_FAILED" | "TAMPER_DETECTED" | "MISSING_ARTIFACTS" | "REVIEW_REQUIRED" => 3,
            "FORBIDDEN" | "UNAUTHORIZED" | "OUT_OF_SCOPE" | "SCOPE_VIOLATION" => 4,
            "INTERNAL_ERROR" | "IPC_TRANSPORT_ERROR" => 1,
            _ => 2,
        },
    }
}

fn print_lint_report(report: &WfLintReport, format: CliOutputFormat) -> Result<()> {
    match format {
        CliOutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(report)?);
        }
        CliOutputFormat::Text => {
            let status = if report.passed { "PASS" } else { "FAIL" };
            println!(
                "[{}] {}@{} ({}) — {} errors, {} warnings, {} info",
                status,
                report.workflow_id,
                report.workflow_version,
                report.path,
                report.error_count,
                report.warning_count,
                report.info_count
            );
            for issue in &report.issues {
                let loc = issue
                    .node_id
                    .as_deref()
                    .map(|n| format!(" [node={n}]"))
                    .unwrap_or_default();
                println!(
                    "  - [{}][{}]{}: {}",
                    issue.severity.to_uppercase(),
                    issue.dimension,
                    loc,
                    issue.message
                );
            }
        }
    }
    Ok(())
}

fn print_assets_report(entries: &[AssetEntry], format: CliOutputFormat) -> Result<()> {
    match format {
        CliOutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(entries)?);
        }
        CliOutputFormat::Text => {
            if entries.is_empty() {
                println!("（未发现匹配资产）");
                return Ok(());
            }
            println!("{:<12} {:<36} {:<16} Detail", "Kind", "ID", "Source");
            println!("{}", "-".repeat(90));
            for e in entries {
                println!("{:<12} {:<36} {:<16} {}", e.kind, e.id, e.source, e.detail);
            }
        }
    }
    Ok(())
}

fn print_dry_run_report(report: &WfDryRunReport, format: CliOutputFormat) -> Result<()> {
    match format {
        CliOutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(report)?);
        }
        CliOutputFormat::Text => {
            println!(
                "工作流推演: {} ({}) — 共 {} 个阶段",
                report.workflow_name, report.workflow_id, report.total_stages
            );
            if !report.human_review_gates.is_empty() {
                println!("人工审核关口: {}", report.human_review_gates.join(", "));
            }
            for stage in &report.stages {
                let mode = if stage.parallel { "并发" } else { "串行" };
                println!("\nStage {} ({}):", stage.stage, mode);
                for n in &stage.nodes {
                    let dyn_tag = if n.dynamic { " [dynamic]" } else { "" };
                    println!(
                        "  - {} ({}, kind={}, agent={}){}",
                        n.id, n.name, n.kind, n.agent, dyn_tag
                    );
                    if !n.deliverables.is_empty() {
                        println!("      交付件: {}", n.deliverables.join(", "));
                    }
                    if !n.review_artifacts.is_empty() {
                        println!("      人工审核: {}", n.review_artifacts.join(", "));
                    }
                    if !n.outputs.is_empty() {
                        println!("      出口: {}", n.outputs.join(", "));
                    }
                }
            }
        }
    }
    Ok(())
}

fn print_history_read_text(data: &serde_json::Value) {
    let scope = data["scope_key"].as_str().unwrap_or("_orchestrator");
    let channel = data["channel"].as_str().unwrap_or("orchestrator");
    let total_in_epoch = data["total_in_epoch"].as_u64().unwrap_or(0);
    let total_matching = data["total_matching"].as_u64().unwrap_or(0);
    let returned = data["returned"].as_u64().unwrap_or(0);
    let has_more = data["has_more"].as_bool().unwrap_or(false);
    println!(
        "会话历史回查 [scope={scope}, channel={channel}] 返回 {returned} 条（匹配 {total_matching} / 当前纪元共 {total_in_epoch} 条）"
    );
    if let Some(items) = data["items"].as_array() {
        for item in items {
            let seq = item["seq"].as_i64().unwrap_or(0);
            let role = item["role"].as_str().unwrap_or("unknown");
            let rt = item["runtime_id"].as_str().unwrap_or("");
            let interrupted = item["interrupted"].as_bool().unwrap_or(false);
            let header = match (rt.is_empty(), interrupted) {
                (false, true) => format!("#{seq} [{role} · {rt} · 已中止]"),
                (false, false) => format!("#{seq} [{role} · {rt}]"),
                (true, true) => format!("#{seq} [{role} · 已中止]"),
                (true, false) => format!("#{seq} [{role}]"),
            };
            println!("\n{header}");
            if let Some(text) = item["text"].as_str() {
                if !text.is_empty() {
                    println!("{text}");
                }
            }
            if item["truncated"].as_bool().unwrap_or(false) {
                let total_chars = item["total_chars"].as_u64().unwrap_or(0);
                let next_offset = item["next_text_offset"].as_u64().unwrap_or(0);
                println!(
                    "（正文已截断，总长 {total_chars} 字符；续读请传 `--text-offset {next_offset}`）"
                );
            }
            if let Some(atts) = item["attachments"].as_array() {
                if !atts.is_empty() {
                    let names: Vec<&str> = atts.iter().filter_map(|v| v.as_str()).collect();
                    println!("附件: {}", names.join(", "));
                }
            }
            if let Some(tools) = item["tools"].as_array() {
                for tool in tools {
                    let name = tool["name"].as_str().unwrap_or("tool");
                    let err_tag = if tool["is_error"].as_bool().unwrap_or(false) {
                        " [错误]"
                    } else {
                        ""
                    };
                    let target = tool["target"].as_str().unwrap_or("");
                    if target.is_empty() {
                        println!("  - 工具 `{name}`{err_tag}");
                    } else {
                        println!("  - 工具 `{name}`: {target}{err_tag}");
                    }
                    if let Some(inp) = tool["input_preview"].as_str().filter(|s| !s.is_empty()) {
                        println!("    入参: {inp}");
                    }
                    if let Some(out) = tool["output_preview"].as_str().filter(|s| !s.is_empty()) {
                        println!("    输出: {out}");
                    }
                }
            }
        }
    }
    if has_more {
        if let Some(next_seq) = data["next_after_seq"].as_i64() {
            println!("\n（还有更多记录；继续翻页请运行: zf history read --after-seq {next_seq}）");
        }
    }
}

fn print_ipc_response(resp: &IpcResponse, format: CliOutputFormat) -> Result<()> {
    match format {
        CliOutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(resp)?);
        }
        CliOutputFormat::Text => match resp {
            IpcResponse::Ok { data } => {
                println!("{}", serde_json::to_string_pretty(data)?);
            }
            IpcResponse::Approved {
                approval_id,
                verdict,
                threads,
            } => {
                println!(
                    "[APPROVED] approval_id={approval_id}\n{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "verdict": verdict,
                        "threads": threads,
                    }))?
                );
            }
            IpcResponse::Suspended {
                approval_id,
                message,
            } => {
                println!("[SUSPENDED] approval_id={approval_id}: {message}");
            }
            IpcResponse::Err { code, message } => {
                eprintln!("[ERROR:{code}] {message}");
            }
        },
    }
    Ok(())
}

fn run_wf_command(sub: &WfCmd, format: CliOutputFormat) -> Result<i32> {
    match sub {
        WfCmd::Init {
            file,
            id,
            name,
            pattern,
            force,
        } => {
            let display_name = name.as_deref().unwrap_or(id.as_str());
            let val = wf_init(file, id, display_name, (*pattern).into(), *force)?;
            if format == CliOutputFormat::Json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                println!("已生成工作流骨架: {} (id={id})", file.display());
            }
            Ok(0)
        }
        WfCmd::Inspect { file, view } => {
            let fmt = match view {
                Some(v) => (*v).into(),
                None => match format {
                    CliOutputFormat::Json => InspectFormat::Json,
                    CliOutputFormat::Text => InspectFormat::Tree,
                },
            };
            let out = wf_inspect(file, fmt)?;
            println!("{out}");
            Ok(0)
        }
        WfCmd::Assets {
            kind,
            workspace,
            builtins_root,
        } => {
            let entries = wf_assets(
                workspace.as_deref(),
                kind.as_deref(),
                builtins_root.as_deref(),
            )?;
            print_assets_report(&entries, format)?;
            Ok(0)
        }
        WfCmd::Node { sub } => {
            let val = match sub {
                WfNodeCmd::Add {
                    file,
                    id,
                    name,
                    kind,
                    agent,
                    after,
                    before,
                    deliverables,
                    outputs,
                    dynamic,
                    worktree,
                    prompt_brief,
                } => wf_node_add(
                    file,
                    WfNodeAddArgs {
                        id: id.clone(),
                        name: name.clone().unwrap_or_else(|| id.clone()),
                        kind: (*kind).into(),
                        agent: agent.clone(),
                        after: after.clone(),
                        before: before.clone(),
                        deliverables: deliverables.clone(),
                        outputs: outputs.clone(),
                        dynamic: *dynamic,
                        worktree: (*worktree).into(),
                        prompt_brief: prompt_brief.clone(),
                    },
                )?,
                WfNodeCmd::Update {
                    file,
                    id,
                    name,
                    agent,
                    add_deliverables,
                    require_review,
                    prompt_brief,
                    worktree,
                } => wf_node_update(
                    file,
                    WfNodeUpdateArgs {
                        id: id.clone(),
                        name: name.clone(),
                        agent: agent.clone(),
                        add_deliverables: add_deliverables.clone(),
                        require_review: require_review.clone(),
                        prompt_brief: prompt_brief.clone(),
                        worktree: worktree.map(Into::into),
                    },
                )?,
                WfNodeCmd::Remove { file, id, rewire } => wf_node_remove(file, id, *rewire)?,
            };
            println!("{}", serde_json::to_string_pretty(&val)?);
            Ok(0)
        }
        WfCmd::Edge { sub } => {
            let val = match sub {
                WfEdgeCmd::Add {
                    file,
                    from,
                    to,
                    label,
                } => wf_edge_add(file, from, to, label.clone())?,
                WfEdgeCmd::Remove { file, from, to } => wf_edge_remove(file, from, to)?,
            };
            println!("{}", serde_json::to_string_pretty(&val)?);
            Ok(0)
        }
        WfCmd::Lint {
            path,
            workspace,
            builtins_root,
        } => {
            let report = wf_lint(path, workspace.as_deref(), builtins_root.as_deref())?;
            print_lint_report(&report, format)?;
            Ok(if report.passed { 0 } else { 3 })
        }
        WfCmd::DryRun {
            file,
            inputs,
            inputs_file,
        } => {
            let inputs_str = if let Some(p) = inputs_file {
                Some(
                    std::fs::read_to_string(p)
                        .with_context(|| format!("读取输入 JSON 文件 {} 失败", p.display()))?,
                )
            } else if let Some(raw) = inputs {
                Some(read_text_arg_or_stdin(raw)?)
            } else {
                None
            };
            let report = wf_dry_run(file, inputs_str.as_deref())?;
            print_dry_run_report(&report, format)?;
            Ok(0)
        }
    }
}

fn resolve_output_format(explicit: Option<CliOutputFormat>) -> CliOutputFormat {
    if let Some(fmt) = explicit {
        return fmt;
    }
    let has_run_token = std::env::var("ZF_RUN_TOKEN")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    if has_run_token || !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        CliOutputFormat::Json
    } else {
        CliOutputFormat::Text
    }
}

/// 当检测到 ZF_RUN_TOKEN 时，按当前令牌角色生成顶部命令速查横幅（对齐 Doc 05 §4.1）。
fn role_aware_help_banner() -> Option<String> {
    let tok = std::env::var("ZF_RUN_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let claims = RunTokenSigner::decode_claims_unverified(&tok)?;
    let vm = match claims.role {
        RunRole::Executor => zf_contracts::prompts::HookAdvisoryVm {
            kind: "role_banner_executor".into(),
            node: claims.node_key.as_deref().unwrap_or("<node>").to_string(),
            ..Default::default()
        },
        RunRole::Orchestrator => {
            if let Some(scope) = claims.orchestrator_scope() {
                zf_contracts::prompts::HookAdvisoryVm {
                    kind: "role_banner_sub_orchestrator".into(),
                    scope: scope.to_string(),
                    ..Default::default()
                }
            } else {
                zf_contracts::prompts::HookAdvisoryVm {
                    kind: "role_banner_root".into(),
                    ..Default::default()
                }
            }
        }
        RunRole::Human => zf_contracts::prompts::HookAdvisoryVm {
            kind: "role_banner_human".into(),
            ..Default::default()
        },
    };
    Some(
        zf_contracts::prompts::render_prompt(
            zf_contracts::prompts::PromptTemplate::HookAdvisories,
            &vm,
        )
        .text,
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut cmd = Cli::command();
    if let Some(banner) = role_aware_help_banner() {
        cmd = cmd.before_help(banner);
    }
    let matches = cmd.get_matches();
    let cli = Cli::from_arg_matches(&matches)?;
    let output_format = resolve_output_format(cli.format);

    if let TopCmd::Wf { sub } = &cli.cmd {
        let code = run_wf_command(sub, output_format)?;
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }

    if let TopCmd::Validate { path } = &cli.cmd {
        return run_offline_validate(path);
    }

    if let TopCmd::Doctor = &cli.cmd {
        run_offline_doctor().await;
        return Ok(());
    }

    if let TopCmd::Plugin { output, sub } = &cli.cmd {
        let plugin_format = resolve_output_format(output.or(cli.format));
        return run_plugin_command(sub, plugin_format).await;
    }

    if let TopCmd::Daemon { sub } = &cli.cmd {
        return zf_cli::bot_cli::run_daemon_command(sub, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Bot { sub } = &cli.cmd {
        return zf_cli::bot_cli::run_bot_command(sub, output_format == CliOutputFormat::Json).await;
    }

    if let TopCmd::Action { sub } = &cli.cmd {
        return zf_cli::bot_cli::run_action_command(sub, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Channel { sub } = &cli.cmd {
        return zf_cli::bot_cli::run_channel_command(sub, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Room { sub } = &cli.cmd {
        return zf_cli::bot_cli::run_room_command(sub, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Host { sub } = &cli.cmd {
        return zf_cli::remote_cmd::run_host_command(sub, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Pair(args) = &cli.cmd {
        return zf_cli::remote_cmd::run_pair_command(args, output_format == CliOutputFormat::Json)
            .await;
    }

    if let TopCmd::Ctl {
        host,
        as_bot,
        data_dir,
        sub,
    } = &cli.cmd
    {
        // 未显式指定 --as-bot 时自动读取 ZF_BOT_ID 环境变量，确保 Bot 子进程强制过护栏与审计
        let resolved_bot = as_bot
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("ZF_BOT_ID")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        // 当 --host 非空且不等于 "local" 时路由至目标远端主机，严禁回退本机
        if let Some(remote_host_id) = zf_cli::remote_cmd::resolve_remote_host_target(host.as_deref())
        {
            return zf_cli::remote_cmd::run_ctl_remote_command(
                remote_host_id,
                sub,
                resolved_bot.as_deref(),
                data_dir.as_ref(),
                output_format == CliOutputFormat::Json,
            )
            .await;
        }
        return zf_cli::bot_cli::run_ctl_command(
            sub,
            resolved_bot.as_deref(),
            data_dir.as_ref(),
            output_format == CliOutputFormat::Json,
        )
        .await;
    }

    if let TopCmd::Serve {
        stdio: _,
        attach,
        listen,
        allow_public,
        refuse_public,
        pairing_address,
        data_dir,
        builtins_root,
        info,
    } = &cli.cmd
    {
        if *info {
            if listen.is_some() || *allow_public || *refuse_public || pairing_address.is_some() {
                bail!(
                    "`--info` 与 `--listen`、`--allow-public`、`--refuse-public`、`--pairing-address` 互斥，不能同时指定"
                );
            }
            // 透传 --data-dir，确保远端探针准确反映目标目录的 daemon_running / daemon_pid / has_prev_backup
            println!(
                "{}",
                zf_workbench::server::server_info_json_for(data_dir.as_deref())
            );
            return Ok(());
        }
        if let Some(listen_args) = zf_cli::remote_cmd::validate_serve_listen_args(
            listen.as_deref(),
            *attach,
            *allow_public,
            *refuse_public,
            pairing_address.as_deref(),
        )? {
            return zf_cli::remote_cmd::run_serve_listen(
                listen_args,
                data_dir.clone(),
                builtins_root.clone(),
                output_format == CliOutputFormat::Json,
            )
            .await;
        }
        if *attach {
            let dir = data_dir
                .clone()
                .unwrap_or_else(|| zf_workbench::resolve_zeroflow_home_dir(None));
            return zf_workbench::daemon::attach_stdio_to_daemon(dir, builtins_root.clone()).await;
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
            HookCmd::PreCompact => zf_cli::hook::HookEventKind::PreCompact,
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

    if let TopCmd::UiMcp { tools } = cli.cmd {
        return zf_cli::mcp::run_stdio_mcp_with_tools(socket, token, tools.as_deref()).await;
    }

    if let TopCmd::PluginMcp = cli.cmd {
        return zf_cli::mcp::run_stdio_plugin_mcp(socket, token).await;
    }

    let command = match cli.cmd {
        TopCmd::Status {
            target,
            include_templates,
            template,
        }
        | TopCmd::Context {
            target,
            include_templates,
            template,
        } => IpcCommand::Context {
            target,
            include_templates,
            template,
        },
        TopCmd::Read {
            target,
            mode: mode_arg,
            summary,
            section,
            full,
            diff,
            list,
            node_key,
            offset,
            limit,
            from_version,
            to_version,
            all_versions,
        } => {
            let mode = if let Some(m) = mode_arg.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                m
            } else if list || target.is_none() {
                "list"
            } else if diff {
                "diff"
            } else if full {
                "full"
            } else if section.is_some() {
                "section"
            } else if summary {
                "summary"
            } else {
                "summary"
            };
            IpcCommand::ArtifactRead {
                mode: mode.to_string(),
                target,
                node_key,
                section,
                offset,
                limit,
                from_version,
                to_version,
                latest_only: !all_versions,
            }
        }
        TopCmd::Submit {
            name,
            target_node,
            content,
            stdin,
            from,
            from_git,
            metadata_json,
        } => build_artifact_register_cmd(
            name,
            target_node,
            content,
            stdin,
            from,
            from_git,
            metadata_json,
        )?,
        TopCmd::Note {
            kind,
            reset,
            node,
            detail,
            evidence,
            text,
        } => {
            let norm = kind.trim().to_ascii_lowercase();
            if norm == "wip" || reset {
                IpcCommand::CheckpointCreate {
                    trigger: "wip_note".into(),
                    summary: Some(text),
                    next_steps: detail,
                    node_key: node,
                    reset_context: reset,
                }
            } else {
                let mapped_kind = if norm == "minor" {
                    "deferred_minor".into()
                } else {
                    norm
                };
                IpcCommand::LedgerAdd {
                    kind: mapped_kind,
                    summary: text,
                    detail,
                    evidence_ref: evidence,
                    node_key: node,
                }
            }
        }
        TopCmd::Finish {
            output,
            summary,
            summary_file,
            summary_stdin,
            artifacts,
            metadata_json,
            handoff,
            handoff_file,
            signal,
        } => build_node_report_cmd(
            output,
            summary,
            summary_file,
            summary_stdin,
            artifacts,
            metadata_json,
            handoff,
            handoff_file,
            signal,
        )?,
        TopCmd::Block {
            reason,
            metadata_json,
        } => build_node_block_cmd(reason, metadata_json)?,
        TopCmd::Permit {
            json,
            from_file,
            title,
            action,
            resource,
            reason,
        } => build_permission_cmd(json, from_file, title, action, resource, reason)?,
        TopCmd::Expand {
            target,
            from_file,
            items_json,
            edges_json,
            no_wait,
        } => build_dynamic_expand_cmd(target, from_file, items_json, edges_json, no_wait)?,
        TopCmd::Rework {
            target,
            reason,
            max_reworks,
        } => IpcCommand::FlowRework {
            target,
            reason,
            max_reworks,
        },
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
                stdin,
                from,
                from_git,
                metadata_json,
            } => build_artifact_register_cmd(
                name,
                target_node,
                content,
                stdin,
                from,
                from_git,
                metadata_json,
            )?,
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
            NodeCmd::Check {
                target,
                completeness_only,
            } => IpcCommand::ArtifactVerify {
                target_node: target,
                completeness_only,
            },
            NodeCmd::Finish {
                output,
                summary,
                summary_file,
                summary_stdin,
                artifacts,
                metadata_json,
                handoff,
                handoff_file,
                signal,
            } => build_node_report_cmd(
                output,
                summary,
                summary_file,
                summary_stdin,
                artifacts,
                metadata_json,
                handoff,
                handoff_file,
                signal,
            )?,
            NodeCmd::Block {
                reason,
                metadata_json,
            } => build_node_block_cmd(reason, metadata_json)?,
            NodeCmd::Accept {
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
            NodeCmd::Verify {
                node,
                attach_cmd,
                id,
                replace,
            } => {
                if let Some(cmd_str) = attach_cmd {
                    let target_node = node
                        .ok_or_else(|| anyhow::anyhow!("使用 --attach-cmd 时必须指定 --node"))?;
                    let vid = id.unwrap_or_else(|| {
                        let nanos = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        format!("rt-{:x}", nanos & 0xffff_ffff)
                    });
                    IpcCommand::NodeVerifyAttach {
                        node_key: target_node,
                        verifiers: vec![zf_contracts::verifier::VerifierSpec {
                            id: vid,
                            name: None,
                            kind: zf_contracts::verifier::VerifierKind::Command {
                                command: cmd_str,
                                timeout_secs: None,
                                cwd: None,
                                expect_exit_code: None,
                            },
                            required: true,
                        }],
                        replace,
                    }
                } else {
                    IpcCommand::NodeVerifyRun { node_key: node }
                }
            }
        },
        TopCmd::Wave { sub } => match sub {
            WaveCmd::Continue { scope, focus } => IpcCommand::WaveContinue {
                scope_node_key: scope,
                focus,
            },
        },
        TopCmd::Dynamic { sub } => match sub {
            DynamicCmd::Expand {
                target,
                from_file,
                items_json,
                edges_json,
                no_wait,
            } => build_dynamic_expand_cmd(target, from_file, items_json, edges_json, no_wait)?,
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
            question,
            header,
            options,
            multi_select,
            stdin,
            json,
            from_file,
            title,
            prompt,
            choice,
            multi,
            confirm,
            text_key,
            text_label,
        } => {
            let effective_json = if stdin { Some("-") } else { json.as_deref() };
            let payload = if let Some(val) =
                read_json_value_from_args(effective_json, from_file.as_deref())?
            {
                parse_question_payload(&val).map_err(anyhow::Error::msg)?
            } else if let Some(q_text) = question {
                let q_trimmed = q_text.trim().to_string();
                if q_trimmed.is_empty() {
                    bail!("问句不能为空");
                }
                let hdr = header
                    .map(|h| h.trim().to_string())
                    .filter(|h| !h.is_empty())
                    .unwrap_or_else(|| q_trimmed.chars().take(12).collect());
                let parsed_opts: Vec<AskOption> = options
                    .iter()
                    .map(|s| parse_inline_option_str(s))
                    .collect();
                ApprovalPayload::ask(vec![AskQuestionItem {
                    header: hdr,
                    question: q_trimmed,
                    options: parsed_opts,
                    multi_select,
                }])
            } else {
                // 兼容旧版 `--title / --prompt / --choice / --multi / --confirm` 写法，统一转为新版 AskQuestionItem
                let t = title.context(
                    "缺少问句位置参数（例如 `zf ask \"希望用哪种方案？\" -H \"方案\" -o \"A（推荐）:说明\" -o \"B:说明\"`），或改用 `--stdin` / `--from-file` / `--json`",
                )?;
                let p = prompt.unwrap_or_else(|| t.clone());
                let mut items: Vec<AskQuestionItem> = Vec::new();
                if !choice.is_empty() {
                    items.push(AskQuestionItem {
                        header: t.clone(),
                        question: p.clone(),
                        options: choice.iter().map(|s| parse_inline_option_str(s)).collect(),
                        multi_select: false,
                    });
                }
                if !multi.is_empty() {
                    items.push(AskQuestionItem {
                        header: t.clone(),
                        question: p.clone(),
                        options: multi.iter().map(|s| parse_inline_option_str(s)).collect(),
                        multi_select: true,
                    });
                }
                if let Some(lbl) = confirm {
                    items.push(AskQuestionItem {
                        header: "确认".into(),
                        question: lbl,
                        options: vec![
                            AskOption {
                                label: "是 / 确认".into(),
                                description: String::new(),
                                preview: None,
                            },
                            AskOption {
                                label: "否 / 取消".into(),
                                description: String::new(),
                                preview: None,
                            },
                        ],
                        multi_select: false,
                    });
                }
                if let Some(tk) = text_key {
                    items.push(AskQuestionItem {
                        header: tk.clone(),
                        question: text_label.unwrap_or(tk),
                        options: Vec::new(),
                        multi_select: false,
                    });
                }
                if items.is_empty() {
                    items.push(AskQuestionItem {
                        header: t.clone(),
                        question: p,
                        options: Vec::new(),
                        multi_select: false,
                    });
                }
                ApprovalPayload::ask(items)
            };
            IpcCommand::Ask {
                payload,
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
                },
        } => build_permission_cmd(json, from_file, title, action, resource, reason)?,
        TopCmd::Review {
            artifact,
            version,
            title,
            message,
            no_wait,
            sub,
        } => {
            let resolve_key = |raw: &str| {
                let trimmed = raw.trim();
                if trimmed.contains('.') {
                    trimmed.to_string()
                } else if let Ok(node_id) = std::env::var("ZF_NODE_ID") {
                    let nid = node_id.trim();
                    if !nid.is_empty() && nid != "_orchestrator" {
                        format!("{nid}.{trimmed}")
                    } else {
                        trimmed.to_string()
                    }
                } else {
                    trimmed.to_string()
                }
            };
            match sub {
                Some(ReviewCmd::Request {
                    artifact,
                    version,
                    title,
                    message,
                    no_wait,
                }) => IpcCommand::ReviewSubmit {
                    artifact_key: resolve_key(&artifact),
                    patchset_version: version,
                    title: title.or(message),
                    wait: !no_wait,
                },
                Some(ReviewCmd::Status { artifact, target }) => IpcCommand::ReviewStatus {
                    artifact,
                    target_node: target,
                },
                None => {
                    let target = artifact
                        .context("请提供交付件名称（如 `zf review design-spec`）或使用 `zf review request|status`")?;
                    IpcCommand::ReviewSubmit {
                        artifact_key: resolve_key(&target),
                        patchset_version: version,
                        title: title.or(message),
                        wait: !no_wait,
                    }
                }
            }
        }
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
        TopCmd::Resume { node } => IpcCommand::FlowResume { node_key: node },
        TopCmd::Ledger { sub } => match sub {
            LedgerCmd::Add {
                kind,
                summary,
                detail,
                evidence_ref,
                node,
            } => IpcCommand::LedgerAdd {
                kind,
                summary,
                detail,
                evidence_ref,
                node_key: node,
            },
            LedgerCmd::List { kind, node, limit } => IpcCommand::LedgerList {
                kind,
                node_key: node,
                limit,
            },
        },
        TopCmd::Checkpoint { sub } => match sub {
            CheckpointCmd::Create {
                trigger,
                summary,
                next_steps,
                node,
                reset,
            } => IpcCommand::CheckpointCreate {
                trigger,
                summary,
                next_steps,
                node_key: node,
                reset_context: reset,
            },
            CheckpointCmd::List { limit } => IpcCommand::CheckpointList {
                limit,
                latest_only: false,
            },
            CheckpointCmd::Latest => IpcCommand::CheckpointList {
                limit: Some(1),
                latest_only: true,
            },
        },
        TopCmd::Journal { sub } => match sub {
            JournalCmd::Summary { node } => IpcCommand::JournalSummary { node_key: node },
            JournalCmd::Spans {
                node,
                kind,
                errors_only,
                limit,
                offset,
            } => IpcCommand::JournalSpans {
                node_key: node,
                kind,
                errors_only,
                limit,
                offset,
            },
            JournalCmd::Export { out } => IpcCommand::JournalExport {
                out_path: out.map(|p| p.display().to_string()),
            },
        },
        TopCmd::History { sub } => match sub {
            HistoryCmd::Read {
                scope,
                after_seq,
                limit,
                include_tools,
                max_chars,
                text_offset,
                keyword,
            } => IpcCommand::HistoryRead {
                scope_key: scope,
                after_seq,
                limit,
                include_tools,
                max_chars_per_item: max_chars,
                text_offset,
                keyword,
            },
        },
        TopCmd::Rsi { sub } => match sub {
            RsiCmd::Analyze { include_spans } => IpcCommand::RsiAnalyze { include_spans },
            RsiCmd::Propose {
                dimension,
                patch_target,
                target_ref,
                root_cause,
                title,
                diagnosis,
                proposed_patch,
                expected_gain,
                regression_risk,
                evidence_citations,
                parent_proposal_id,
                json,
                from_file,
            } => {
                if let Some(val) = read_json_value_from_args(json.as_deref(), from_file.as_deref())?
                {
                    let cites: Vec<String> = val
                        .get("evidence_citations")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(ToString::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    IpcCommand::RsiPropose {
                        dimension: val["dimension"].as_str().unwrap_or("").to_string(),
                        patch_target: val["patch_target"].as_str().unwrap_or("").to_string(),
                        target_ref: val["target_ref"].as_str().unwrap_or("").to_string(),
                        root_cause: val["root_cause"].as_str().unwrap_or("").to_string(),
                        title: val["title"].as_str().unwrap_or("").to_string(),
                        diagnosis: val["diagnosis"].as_str().unwrap_or("").to_string(),
                        proposed_patch: val["proposed_patch"].as_str().unwrap_or("").to_string(),
                        expected_gain: val["expected_gain"].as_str().unwrap_or("").to_string(),
                        regression_risk: val
                            .get("regression_risk")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string),
                        evidence_citations: cites,
                        parent_proposal_id: val
                            .get("parent_proposal_id")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string),
                    }
                } else {
                    IpcCommand::RsiPropose {
                        dimension: dimension.context("缺少 --dimension")?,
                        patch_target: patch_target.context("缺少 --patch-target")?,
                        target_ref: target_ref.context("缺少 --target-ref")?,
                        root_cause: root_cause.context("缺少 --root-cause")?,
                        title: title.context("缺少 --title")?,
                        diagnosis: diagnosis.context("缺少 --diagnosis")?,
                        proposed_patch: proposed_patch.context("缺少 --proposed-patch")?,
                        expected_gain: expected_gain.context("缺少 --expected-gain")?,
                        regression_risk,
                        evidence_citations,
                        parent_proposal_id,
                    }
                }
            }
            RsiCmd::List {
                status,
                patch_target,
                limit,
            } => IpcCommand::RsiList {
                status,
                patch_target,
                limit,
            },
            RsiCmd::Inspect { id } => IpcCommand::RsiInspect { proposal_id: id },
            RsiCmd::Verify { id } => IpcCommand::RsiVerify { proposal_id: id },
            RsiCmd::Approve { id, reason } => IpcCommand::RsiTransition {
                proposal_id: id,
                action: "approve".into(),
                reason,
            },
            RsiCmd::Reject { id, reason } => IpcCommand::RsiTransition {
                proposal_id: id,
                action: "reject".into(),
                reason,
            },
            RsiCmd::Apply { id } => IpcCommand::RsiTransition {
                proposal_id: id,
                action: "apply".into(),
                reason: None,
            },
            RsiCmd::Rollback { id, reason } => IpcCommand::RsiTransition {
                proposal_id: id,
                action: "rollback".into(),
                reason,
            },
            RsiCmd::Overlays { status } => IpcCommand::RsiOverlays { status },
        },
        TopCmd::Replay { flow_id } => IpcCommand::ReplayFlow { flow_id },
        TopCmd::Eval { sub } => match sub {
            EvalCmd::Export { incident, artifact } => IpcCommand::EvalExport {
                incident_id: incident,
                artifact_key: artifact,
            },
            EvalCmd::Run {
                workflow,
                candidate_overlay,
            } => IpcCommand::EvalRun {
                workflow_id: workflow,
                candidate_overlay_id: candidate_overlay,
            },
            EvalCmd::List { workflow } => IpcCommand::EvalList {
                workflow_id: workflow,
            },
        },
        TopCmd::Audit {
            workflow,
            model,
            template_version,
            category,
        } => IpcCommand::FleetAudit {
            workflow_id: workflow,
            model_id: model,
            template_version,
            category,
        },
        TopCmd::Wf { .. }
        | TopCmd::Validate { .. }
        | TopCmd::Doctor
        | TopCmd::Serve { .. }
        | TopCmd::Daemon { .. }
        | TopCmd::Bot { .. }
        | TopCmd::Action { .. }
        | TopCmd::Channel { .. }
        | TopCmd::Room { .. }
        | TopCmd::Ctl { .. }
        | TopCmd::Host { .. }
        | TopCmd::Pair(_)
        | TopCmd::Market { .. }
        | TopCmd::UiMcp { .. }
        | TopCmd::PluginMcp
        | TopCmd::Hook { .. }
        | TopCmd::Plugin { .. } => unreachable!(),
    };

    let is_history_read = matches!(command, IpcCommand::HistoryRead { .. });
    let resp = match send_ipc_request(&socket, &IpcEnvelope { token, command }).await {
        Ok(r) => r,
        Err(err) => {
            if output_format == CliOutputFormat::Json {
                let err_json = serde_json::json!({
                    "status": "err",
                    "code": "IPC_TRANSPORT_ERROR",
                    "message": format!("{err:#}"),
                });
                println!("{}", serde_json::to_string_pretty(&err_json)?);
            } else {
                eprintln!("[ERROR:IPC_TRANSPORT_ERROR] {err:#}");
            }
            std::process::exit(1);
        }
    };
    if is_history_read && output_format == CliOutputFormat::Text {
        if let IpcResponse::Ok { ref data } = resp {
            print_history_read_text(data);
        } else {
            print_ipc_response(&resp, output_format)?;
        }
    } else {
        print_ipc_response(&resp, output_format)?;
    }
    let code = exit_code_for_ipc_response(&resp);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn build_artifact_register_cmd(
    name: String,
    target_node: Option<String>,
    content: Option<String>,
    stdin: bool,
    from: Option<PathBuf>,
    from_git: bool,
    metadata_json: Option<String>,
) -> Result<IpcCommand> {
    let content_resolved = if stdin {
        Some(read_text_arg_or_stdin("-")?)
    } else {
        match content {
            Some(raw) => Some(read_text_arg_or_stdin(&raw)?),
            None => None,
        }
    };
    if content_resolved.is_none() && from.is_none() && !from_git {
        bail!("请至少指定 --content <text|->、--stdin、--from <path> 或 --from-git 之一");
    }
    let metadata = match metadata_json {
        Some(raw) => serde_json::from_str(&raw)?,
        None => serde_json::json!({}),
    };
    Ok(IpcCommand::ArtifactRegister {
        name,
        target_node,
        artifact_type: None,
        from_path: from.map(|p| p.display().to_string()),
        content: content_resolved,
        from_git,
        metadata,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_node_report_cmd(
    output: String,
    summary: Option<String>,
    summary_file: Option<PathBuf>,
    summary_stdin: bool,
    artifacts: Vec<String>,
    metadata_json: Option<String>,
    handoff: Option<String>,
    handoff_file: Option<PathBuf>,
    signal: Option<String>,
) -> Result<IpcCommand> {
    let resolved_summary = if summary_stdin {
        read_text_arg_or_stdin("-")?
    } else if let Some(path) = summary_file {
        std::fs::read_to_string(&path)
            .with_context(|| format!("读取摘要文件 {} 失败", path.display()))?
    } else if let Some(s) = summary {
        s
    } else {
        bail!("请提供 --summary <text>、--summary-file <path> 或 --summary-stdin 之一");
    };
    let metadata = match metadata_json {
        Some(raw) => serde_json::from_str(&raw)?,
        None => serde_json::json!({}),
    };
    let mut handoff_pkt = if let Some(path) = handoff_file {
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("读取交接文件 {} 失败", path.display()))?;
        Some(zf_contracts::model::HandoffPacket::parse_or_wrap(&raw))
    } else {
        handoff.map(|raw| zf_contracts::model::HandoffPacket::parse_or_wrap(&raw))
    };
    if let Some(sig_raw) = signal {
        let (sig_kind_str, sig_reason) = match sig_raw.split_once(':') {
            Some((k, r)) => (
                k.trim(),
                Some(r.trim().to_string()).filter(|s| !s.is_empty()),
            ),
            None => (sig_raw.trim(), None),
        };
        let sig_kind = match sig_kind_str.to_ascii_lowercase().as_str() {
            "replan" => zf_contracts::model::HandoffSignalKind::Replan,
            "escalate" => zf_contracts::model::HandoffSignalKind::Escalate,
            "none" => zf_contracts::model::HandoffSignalKind::None,
            other => bail!("不支持的 --signal 类型 `{other}`（支持 replan | escalate | none）"),
        };
        let pkt = handoff_pkt.unwrap_or_else(|| {
            zf_contracts::model::HandoffPacket::from_summary(&resolved_summary)
        });
        handoff_pkt = Some(pkt.with_signal(sig_kind, sig_reason));
    }
    Ok(IpcCommand::NodeReport {
        output,
        summary: resolved_summary,
        artifacts,
        metadata,
        handoff: handoff_pkt,
    })
}

fn build_node_block_cmd(reason: String, metadata_json: Option<String>) -> Result<IpcCommand> {
    let resolved_reason = if reason == "-" {
        read_text_arg_or_stdin("-")?
    } else {
        reason
    };
    let metadata = match metadata_json {
        Some(raw) => serde_json::from_str(&raw)?,
        None => serde_json::json!({}),
    };
    Ok(IpcCommand::NodeBlock {
        reason: resolved_reason,
        metadata,
    })
}

fn build_permission_cmd(
    json: Option<String>,
    from_file: Option<PathBuf>,
    title: Option<String>,
    action: Option<String>,
    resource: Option<String>,
    reason: Option<String>,
) -> Result<IpcCommand> {
    let payload = if let Some(val) = read_json_value_from_args(json.as_deref(), from_file.as_deref())?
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
    Ok(IpcCommand::PermissionRequest {
        payload,
        resume_session_id: None,
    })
}

fn build_dynamic_expand_cmd(
    target: String,
    from_file: Option<PathBuf>,
    items_json: Option<String>,
    edges_json: Option<String>,
    no_wait: bool,
) -> Result<IpcCommand> {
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

    Ok(IpcCommand::DynamicExpand {
        target,
        wait_for_approval: !no_wait,
        items,
        edges,
    })
}

#[cfg(test)]
mod v7_cli_tests {
    use super::*;

    #[test]
    fn parse_minimal_6_plus_4_and_hidden_aliases() {
        assert!(matches!(
            Cli::try_parse_from(["zf", "status"]).unwrap().cmd,
            TopCmd::Status { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "read", "n1.spec"]).unwrap().cmd,
            TopCmd::Read { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "submit", "spec", "--content", "ok"])
                .unwrap()
                .cmd,
            TopCmd::Submit { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "note", "--kind", "wip", "--reset", "进度"])
                .unwrap()
                .cmd,
            TopCmd::Note { reset: true, .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "finish", "--output", "next", "--summary", "完成"])
                .unwrap()
                .cmd,
            TopCmd::Finish { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "block", "--reason", "缺依赖"])
                .unwrap()
                .cmd,
            TopCmd::Block { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "expand", "--target", "wave-execute"])
                .unwrap()
                .cmd,
            TopCmd::Expand { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "rework", "--target", "n1", "--reason", "返工"])
                .unwrap()
                .cmd,
            TopCmd::Rework { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "zf",
                "dispatch",
                "run",
                "--target",
                "n1",
                "--focus",
                "聚焦接口",
            ])
            .unwrap()
            .cmd,
            TopCmd::Dispatch { .. }
        ));
        // 隐藏兼容旧命令仍可正常解析
        assert!(matches!(
            Cli::try_parse_from(["zf", "context"]).unwrap().cmd,
            TopCmd::Context { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "artifact", "register", "--name", "spec", "--content", "x"])
                .unwrap()
                .cmd,
            TopCmd::Artifact { .. }
        ));
        // P2 扁平别名：zf review <artifact> / zf review request / zf trace summary
        assert!(matches!(
            Cli::try_parse_from(["zf", "review", "design-spec"])
                .unwrap()
                .cmd,
            TopCmd::Review {
                artifact: Some(_),
                sub: None,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "review", "request", "--artifact", "design-spec"])
                .unwrap()
                .cmd,
            TopCmd::Review {
                sub: Some(ReviewCmd::Request { .. }),
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "trace", "summary"]).unwrap().cmd,
            TopCmd::Journal {
                sub: JournalCmd::Summary { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "zf",
                "history",
                "read",
                "--limit",
                "5",
                "--include-tools",
                "--keyword",
                "auth",
            ])
            .unwrap()
            .cmd,
            TopCmd::History {
                sub: HistoryCmd::Read {
                    limit: Some(5),
                    include_tools: true,
                    ..
                }
            }
        ));
    }

    #[test]
    fn parse_remote_host_pair_serve_and_ctl_commands() {
        use zf_cli::remote_cmd::{HostCmd, PairSubCmd};

        assert!(matches!(
            Cli::try_parse_from(["zf", "host", "list"]).unwrap().cmd,
            TopCmd::Host {
                sub: HostCmd::List { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "host", "add-ssh", "alice@devbox:2222"])
                .unwrap()
                .cmd,
            TopCmd::Host {
                sub: HostCmd::AddSsh { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "host", "stop", "ssh:devbox", "--force"])
                .unwrap()
                .cmd,
            TopCmd::Host {
                sub: HostCmd::Stop { force: true, .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "host", "update", "ssh:devbox", "--force"])
                .unwrap()
                .cmd,
            TopCmd::Host {
                sub: HostCmd::Update { force: true, .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "host", "forward", "ssh:devbox", "8080:3000"])
                .unwrap()
                .cmd,
            TopCmd::Host {
                sub: HostCmd::Forward { .. }
            }
        ));

        // zf pair 参数与子命令解析（含 global --data-dir 位置兼容性）
        assert!(matches!(
            Cli::try_parse_from([
                "zf",
                "pair",
                "--enable",
                "--ttl",
                "300",
                "--allow-public",
                "--url",
                "wss://dev.example.com",
                "--data-dir",
                "/tmp/zf-home",
            ])
            .unwrap()
            .cmd,
            TopCmd::Pair(ref args)
                if args.enable
                    && args.allow_public
                    && args.ttl == Some(300)
                    && args.sub.is_none()
                    && args.data_dir.is_some()
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "pair", "list", "--data-dir", "/tmp/zf-home"])
                .unwrap()
                .cmd,
            TopCmd::Pair(ref args)
                if matches!(args.sub, Some(PairSubCmd::List)) && args.data_dir.is_some()
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "pair", "revoke", "dev-abc123"])
                .unwrap()
                .cmd,
            TopCmd::Pair(ref args)
                if matches!(args.sub, Some(PairSubCmd::Revoke { ref id }) if id == "dev-abc123")
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "pair", "reset-identity"])
                .unwrap()
                .cmd,
            TopCmd::Pair(ref args) if matches!(args.sub, Some(PairSubCmd::ResetIdentity))
        ));
        // --allow-public 与 --refuse-public 必须互斥
        assert!(Cli::try_parse_from(["zf", "pair", "--allow-public", "--refuse-public"]).is_err());

        // zf serve --listen 参数解析与互斥校验
        assert!(matches!(
            Cli::try_parse_from([
                "zf",
                "serve",
                "--listen",
                "0.0.0.0:17860",
                "--allow-public",
                "--pairing-address",
                "wss://dev.example.com",
            ])
            .unwrap()
            .cmd,
            TopCmd::Serve {
                listen: Some(_),
                allow_public: true,
                refuse_public: false,
                pairing_address: Some(_),
                ..
            }
        ));
        assert!(Cli::try_parse_from(["zf", "serve", "--attach", "--listen", "127.0.0.1:0"]).is_err());
        assert!(Cli::try_parse_from([
            "zf",
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--allow-public",
            "--refuse-public",
        ])
        .is_err());
        // --info 与监听参数必须互斥
        assert!(Cli::try_parse_from(["zf", "serve", "--info", "--listen", "127.0.0.1:0"]).is_err());
        assert!(Cli::try_parse_from(["zf", "serve", "--info", "--allow-public"]).is_err());
        assert!(Cli::try_parse_from(["zf", "serve", "--info", "--refuse-public"]).is_err());
        assert!(Cli::try_parse_from([
            "zf",
            "serve",
            "--info",
            "--pairing-address",
            "wss://dev.example.com",
        ])
        .is_err());

        // zf ctl --host 支持子命令前与子命令后两种书写顺序
        assert!(matches!(
            Cli::try_parse_from(["zf", "ctl", "--host", "ssh:devbox", "overview"])
                .unwrap()
                .cmd,
            TopCmd::Ctl {
                host: Some(ref h),
                ..
            } if h == "ssh:devbox"
        ));
        assert!(matches!(
            Cli::try_parse_from(["zf", "ctl", "overview", "--host", "pair:inst-1"])
                .unwrap()
                .cmd,
            TopCmd::Ctl {
                host: Some(ref h),
                ..
            } if h == "pair:inst-1"
        ));
    }
}
