//! ZeroFlow v8.0 CLI：`zf daemon` / `zf bot` / `zf action` 命令实现。
//!
//! 路由策略：
//! - 优先探测并连接正在运行的 `zf daemon`（通过 `DaemonClient` 走本地 IPC，确保与常驻守护进程实时同步）；
//! - 若 daemon 未运行，配置/记忆/行动项/审计 CRUD 自动回退至本地 `$ZF_HOME` 磁盘与 SQLite 直接执行；
//! - `chat` / `run-heartbeat` 需要 Runtime 宿主，若 daemon 未运行则按需初始化轻量 `WorkbenchBackend`。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use zf_bot::{
    run_bot_turn, run_heartbeat, BotManager, BotTurnRequest, CreateActionItemInput, CreateBotInput,
    CreateRoomInput, UpdateBotModeInput, UpsertChannelAccountInput,
};
use zf_contracts::bot::{
    ActionItemStatus, ActionPriority, BotWorkflowBindingConfig, BotWorkflowBindingMode, DmPolicy,
    GroupAccessPolicy,
};
use zf_store::{ActionItemFilter, Store};
use zf_workbench::daemon::{
    daemon_log_path, install_daemon_service, probe_status, run_daemon, spawn_daemon_background,
    uninstall_daemon_service, DaemonClient,
};
use zf_workbench::{
    resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir, WorkbenchBackend,
};

#[derive(Subcommand, Debug)]
pub enum DaemonCmd {
    /// 启动单例无头 `zf daemon`（默认后台静默运行）
    Start {
        /// 在前台阻塞运行（供 systemd / launchd / 调试使用）
        #[arg(long)]
        foreground: bool,
        /// 后台静默启动（默认行为）
        #[arg(long)]
        background: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        builtins_root: Option<PathBuf>,
    },
    /// 优雅停止正在运行的 `zf daemon`
    Stop {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 重启 `zf daemon`
    Restart {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        builtins_root: Option<PathBuf>,
    },
    /// 查看 `zf daemon` 运行状态、IPC 端点与在线统计
    Status {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查看 `zf daemon` 日志尾部
    Logs {
        #[arg(long, default_value_t = 100)]
        tail: usize,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 安装用户级开机自启系统服务（launchd / systemd --user / Windows 计划任务）
    InstallService {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 卸载用户级开机自启系统服务
    UninstallService {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum BotCmd {
    /// 自由创建新 Bot（无预设角色枚举）
    Create {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// 从自定义 bot.toml 文件导入初始配置
        #[arg(long)]
        from_file: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 列出全部已创建的 Bot
    List {
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        enabled_only: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查看 Bot 完整配置与记忆文件列表
    Show {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 修改 Bot 配置（支持多项常用字段与 `--set key=val`）
    Edit {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// 可重复传入 `key=val`（例如 `work_mode.heartbeat.enabled=true`）
        #[arg(long = "set")]
        sets: Vec<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 克隆现有 Bot（复制配置与记忆，清空外部通道绑定防止冲突）
    Clone {
        src_id: String,
        new_id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 删除 Bot（默认归档保留记忆，传 `--purge-memory` 彻底清理）
    Delete {
        id: String,
        #[arg(long)]
        purge_memory: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 启用 Bot
    Enable {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 禁用 Bot
    Disable {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 灵活调整 Bot 工作模式（被动响应 / Heartbeat / 静默时段 / 风格）
    Mode {
        #[command(subcommand)]
        sub: BotModeCmd,
    },
    /// 为 Bot 绑定工作流（trigger / supervisor / optimizer）
    BindWorkflow {
        id: String,
        #[arg(long)]
        workflow: String,
        #[arg(long, default_value = "trigger")]
        mode: String,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long = "event")]
        events: Vec<String>,
        #[arg(long)]
        schedule: Option<String>,
        #[arg(long)]
        notify_target: Option<String>,
        #[arg(long)]
        auto_room: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 解绑 Bot 上的工作流绑定
    UnbindWorkflow {
        id: String,
        #[arg(long)]
        binding_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 为 Bot 绑定外部 IM 通道账号（如独立飞书机器人账号 ID）
    BindChannel {
        id: String,
        #[arg(long)]
        account: String,
        #[arg(long, default_value = "pairing")]
        dm_policy: String,
        #[arg(long, default_value = "allowlist")]
        group_policy: String,
        #[arg(long)]
        primary: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 一键为指定 Bot 独立配置并绑定飞书机器人（App Secret 加密存入 ZeroFlow 内置保险箱）
    SetupFeishu {
        id: String,
        #[arg(long)]
        app_id: String,
        /// 推荐直接传入，由 ZeroFlow 内置保险箱（AES-256-GCM）加密托管
        #[arg(long)]
        app_secret: Option<String>,
        /// 高级选项：外部密钥引用（例如 `env:FEISHU_SECRET_XXX`）
        #[arg(long)]
        secret_ref: Option<String>,
        #[arg(long, default_value = "feishu")]
        region: String,
        #[arg(long, default_value = "pairing")]
        dm_policy: String,
        #[arg(long, default_value = "allowlist")]
        group_policy: String,
        /// 保存绑定后立即建立 WebSocket 长连接
        #[arg(long)]
        connect: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 解绑 Bot 上的外部通道账号绑定
    UnbindChannel {
        id: String,
        #[arg(long)]
        account: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 管理 Bot 透明文件化长期记忆
    Memory {
        #[command(subcommand)]
        sub: BotMemoryCmd,
    },
    /// 向指定 Bot 发送一条消息并获取回复（复用 Runtime 插件）
    Chat {
        id: String,
        message: String,
        #[arg(long, default_value = "cli:default")]
        session: String,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 手动立即执行一次 Bot 的 Heartbeat 周期自检
    RunHeartbeat {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查看 Bot 动作权限审计日志
    Audit {
        id: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum BotModeCmd {
    /// 快捷更新 Bot 工作模式开关
    Set {
        id: String,
        #[arg(long)]
        reactive: Option<bool>,
        /// 例如 `900` / `300s` / `15m` / `off`
        #[arg(long)]
        heartbeat_interval: Option<String>,
        #[arg(long = "quiet-hours")]
        quiet_hours: Vec<String>,
        #[arg(long)]
        style: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum BotMemoryCmd {
    /// 列出 Bot 记忆文件
    List {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 读取指定记忆文件
    Read {
        id: String,
        file: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 写入指定记忆文件（支持 `--content` 或 `--content-file`）
    Write {
        id: String,
        file: String,
        #[arg(long)]
        content: Option<String>,
        #[arg(long)]
        content_file: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ActionCmd {
    /// 新增一等行动项
    Add {
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value = "p2")]
        priority: String,
        /// 负责人：`human:<id>` 或 `bot:<id>`
        #[arg(long, default_value = "human:owner")]
        owner: String,
        #[arg(long)]
        creator_bot: Option<String>,
        #[arg(long)]
        flow: Option<String>,
        #[arg(long)]
        room: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查询行动项列表
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        flow: Option<String>,
        #[arg(long)]
        room: Option<String>,
        #[arg(long)]
        active_only: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 更新行动项状态或备注
    Update {
        id: String,
        #[arg(long)]
        status: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 将行动项标记为已完成
    Done {
        id: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ChannelCmd {
    /// 管理多外部 IM 通道账号（如多个独立飞书机器人 App）
    Account {
        #[command(subcommand)]
        sub: ChannelAccountCmd,
    },
    /// 管理陌生私聊配对码审批
    Pairing {
        #[command(subcommand)]
        sub: ChannelPairingCmd,
    },
    /// 通过指定通道账号或 Bot 主绑定账号主动发送文本消息（支持 `ou_` 私聊与 `oc_` 群聊）
    Send {
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        to: String,
        message: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 通过通道插件检索通讯录用户（获取飞书 `open_id`）
    LookupUsers {
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        query: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 列出最近互动过的外部 IM 联系人与已批准配对用户
    Contacts {
        #[arg(long)]
        account: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ChannelAccountCmd {
    /// 添加或更新 IM 通道账号
    Add {
        id: String,
        #[arg(long, default_value = "feishu")]
        kind: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "feishu")]
        region: String,
        #[arg(long)]
        app_id: String,
        /// 推荐直接传入，由 ZeroFlow 内置保险箱加密托管（绝不明文落库）
        #[arg(long)]
        app_secret: Option<String>,
        /// 高级选项：外部密钥引用（如 `env:FEISHU_SECRET_XXX`）
        #[arg(long)]
        secret_ref: Option<String>,
        #[arg(long, default_value_t = true)]
        enabled: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 列出全部 IM 通道账号与连接状态
    List {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 测试通道账号凭据有效性
    Test {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 连接通道账号长连接
    Connect {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 断开通道账号长连接
    Disconnect {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 删除通道账号
    Remove {
        id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ChannelPairingCmd {
    /// 列出私聊配对请求
    List {
        #[arg(long)]
        pending: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 批准指定 6 位配对码
    Approve {
        code: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 拒绝指定 6 位配对码
    Reject {
        code: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum RoomCmd {
    /// 创建多 Bot 协作群聊（可选绑定飞书账号真实拉群）
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        topic: String,
        #[arg(long, default_value = "")]
        goal: String,
        /// 逗号分隔的 Bot ID 列表
        #[arg(long)]
        bots: String,
        /// 逗号分隔的外部同事 ID（如飞书 open_id）
        #[arg(long)]
        members: Option<String>,
        #[arg(long)]
        primary_bot: Option<String>,
        #[arg(long)]
        bind_flow: Option<String>,
        /// 指定外部主账号 ID（如 feishu-main）以真实拉起飞书群
        #[arg(long)]
        external_account: Option<String>,
        #[arg(long)]
        max_hops: Option<u32>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 列出协作群聊
    List {
        #[arg(long)]
        archived: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查看协作群聊详情（黑板、成员、近期消息、行动项）
    Show {
        room_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 邀请更多 Bot 或外部成员入群
    Invite {
        room_id: String,
        #[arg(long)]
        bots: Option<String>,
        #[arg(long)]
        members: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 移除群成员
    Kick {
        room_id: String,
        #[arg(long)]
        bots: Option<String>,
        #[arg(long)]
        members: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 将站内协作群聊绑定到已有外部飞书群
    BindExternal {
        room_id: String,
        #[arg(long)]
        account: String,
        #[arg(long)]
        chat_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 在群聊中发送消息
    Send {
        room_id: String,
        message: String,
        #[arg(long)]
        as_bot: Option<String>,
        #[arg(long)]
        no_trigger: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 在群内执行显式 Bot → Bot 委托接力（受 max_bot_hops 防循环保护）
    Delegate {
        room_id: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        brief: String,
        #[arg(long, default_value_t = 0)]
        hop: u32,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查看群聊消息历史
    Messages {
        room_id: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 归档协作群聊（可选同时归档外部飞书群）
    Archive {
        room_id: String,
        #[arg(long)]
        archive_external: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 更新协作群聊共享黑板（目标、关联工作流 ID 与共识笔记）
    Blackboard {
        room_id: String,
        #[arg(long)]
        goal: Option<String>,
        /// 替换关联工作流 ID 列表（可重复传入）
        #[arg(long = "flow")]
        flows: Vec<String>,
        /// 替换共识笔记列表（可重复传入）
        #[arg(long = "note")]
        notes: Vec<String>,
        /// 在现有笔记末尾追加一条共识
        #[arg(long)]
        add_note: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

/// 高内聚正交控制面命令（供 Bot 与人类统一操纵 ZeroFlow 全量能力）。
#[derive(Subcommand, Debug)]
pub enum CtlCmd {
    /// 查看全局态势聚合（工作区、流数量、待审批数、活跃行动项数）
    Overview,
    /// 列出工作流实例
    Flows {
        #[arg(long)]
        workspace: Option<String>,
    },
    /// 查看单条工作流详情
    InspectFlow {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        flow: String,
    },
    /// 从 YAML 文件发起新工作流
    StartFlow {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        workflow_yaml: PathBuf,
        #[arg(long, default_value = "{}")]
        inputs: String,
    },
    /// 发起普通对话会话
    StartChat {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// 向运行中的工作流编排器发送调控指令
    SteerFlow {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        flow: String,
        message: String,
    },
    /// 恢复异常或停滞的工作流
    RecoverFlow {
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        flow: String,
    },
    /// 查看待处理审批单
    Approvals {
        #[arg(long)]
        flow: Option<String>,
    },
    /// 执行工作流优化闭环体检并生成带量化证据的 YAML 草案
    OptimizeWorkflow {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        workflow: String,
        #[arg(long)]
        instruction: Option<String>,
        #[arg(long)]
        yaml_file: Option<PathBuf>,
    },
    /// 查询工程度量摘要
    Metrics {
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        flow: Option<String>,
    },
    /// 查询 RSI 自进化改进提案
    Rsi {
        #[arg(long)]
        status: Option<String>,
    },
}

fn resolve_data_dir(opt: Option<&PathBuf>) -> PathBuf {
    match opt {
        Some(p) => p.clone(),
        None => resolve_zeroflow_home_dir(None),
    }
}

fn open_local_bot_manager(data_dir: &Path) -> Result<BotManager> {
    fs::create_dir_all(data_dir)?;
    let store = Store::open(&data_dir.join("desktop.db"))?;
    let mgr = BotManager::new(data_dir.join("bots"), store)
        .map_err(|e| anyhow!(e))?;
    let _ = mgr.sync_from_disk();
    Ok(mgr)
}

fn print_value(val: &serde_json::Value, as_json: bool) {
    if as_json {
        println!("{}", serde_json::to_string_pretty(val).unwrap_or_default());
    } else if let Some(s) = val.as_str() {
        println!("{s}");
    } else {
        println!("{}", serde_json::to_string_pretty(val).unwrap_or_default());
    }
}

fn parse_workflow_mode(s: &str) -> Result<BotWorkflowBindingMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "trigger" => Ok(BotWorkflowBindingMode::Trigger),
        "supervisor" => Ok(BotWorkflowBindingMode::Supervisor),
        "optimizer" => Ok(BotWorkflowBindingMode::Optimizer),
        other => Err(anyhow!("未知工作流绑定模式 `{other}`（可选 trigger / supervisor / optimizer）")),
    }
}

fn parse_dm_policy(s: &str) -> Result<DmPolicy> {
    match s.trim().to_ascii_lowercase().as_str() {
        "pairing" => Ok(DmPolicy::Pairing),
        "allowlist" => Ok(DmPolicy::Allowlist),
        "open" => Ok(DmPolicy::Open),
        "disabled" => Ok(DmPolicy::Disabled),
        other => Err(anyhow!("未知私聊策略 `{other}`（可选 pairing / allowlist / open / disabled）")),
    }
}

fn parse_group_policy(s: &str) -> Result<GroupAccessPolicy> {
    match s.trim().to_ascii_lowercase().as_str() {
        "allowlist" => Ok(GroupAccessPolicy::Allowlist),
        "open" => Ok(GroupAccessPolicy::Open),
        "disabled" => Ok(GroupAccessPolicy::Disabled),
        other => Err(anyhow!("未知群聊策略 `{other}`（可选 allowlist / open / disabled）")),
    }
}

fn parse_priority(s: &str) -> Result<ActionPriority> {
    match s.trim().to_ascii_lowercase().as_str() {
        "p0" => Ok(ActionPriority::P0),
        "p1" => Ok(ActionPriority::P1),
        "p2" => Ok(ActionPriority::P2),
        "p3" => Ok(ActionPriority::P3),
        other => Err(anyhow!("未知优先级 `{other}`（可选 p0 / p1 / p2 / p3）")),
    }
}

fn parse_action_status(s: &str) -> Result<ActionItemStatus> {
    match s.trim().to_ascii_lowercase().as_str() {
        "open" => Ok(ActionItemStatus::Open),
        "in_progress" => Ok(ActionItemStatus::InProgress),
        "waiting_human" => Ok(ActionItemStatus::WaitingHuman),
        "waiting_external" => Ok(ActionItemStatus::WaitingExternal),
        "done" => Ok(ActionItemStatus::Done),
        "cancelled" => Ok(ActionItemStatus::Cancelled),
        other => Err(anyhow!(
            "未知行动项状态 `{other}`（可选 open / in_progress / waiting_human / waiting_external / done / cancelled）"
        )),
    }
}

fn parse_interval_opt(raw: &str) -> Result<(Option<bool>, Option<u64>)> {
    let t = raw.trim().to_ascii_lowercase();
    if matches!(t.as_str(), "off" | "false" | "disabled" | "0") {
        return Ok((Some(false), None));
    }
    let secs = if let Some(m) = t.strip_suffix('m') {
        m.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
            * 60
    } else if let Some(h) = t.strip_suffix('h') {
        h.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
            * 3600
    } else if let Some(s) = t.strip_suffix('s') {
        s.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
    } else {
        t.parse::<u64>()
            .map_err(|_| anyhow!("无效时间间隔 `{raw}`"))?
    };
    Ok((Some(true), Some(secs)))
}

fn parse_owner(owner: &str) -> (String, String) {
    if let Some((kind, r)) = owner.split_once(':') {
        let k = if kind == "bot" { "bot" } else { "human" };
        (k.to_string(), r.trim().to_string())
    } else {
        ("human".to_string(), owner.trim().to_string())
    }
}

async fn try_daemon_call(
    data_dir: &Path,
    method: &str,
    params: serde_json::Value,
) -> Option<Result<serde_json::Value>> {
    let mut client = DaemonClient::connect(data_dir).await.ok()?;
    Some(client.call(method, params).await)
}

pub async fn run_daemon_command(sub: &DaemonCmd, as_json: bool) -> Result<()> {
    match sub {
        DaemonCmd::Start {
            foreground,
            background: _,
            data_dir,
            builtins_root,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            if *foreground {
                run_daemon(dir, builtins_root.clone()).await
            } else {
                let st = spawn_daemon_background(&dir, builtins_root.as_deref()).await?;
                print_value(&serde_json::to_value(st)?, as_json);
                Ok(())
            }
        }
        DaemonCmd::Stop { data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            if let Ok(mut client) = DaemonClient::connect(&dir).await {
                let _ = client.call("daemon_shutdown", serde_json::json!({})).await?;
                print_value(
                    &serde_json::json!({ "ok": true, "message": "已发送优雅关停信号" }),
                    as_json,
                );
            } else {
                print_value(
                    &serde_json::json!({ "ok": true, "message": "zf daemon 当前未运行" }),
                    as_json,
                );
            }
            Ok(())
        }
        DaemonCmd::Restart {
            data_dir,
            builtins_root,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            if let Ok(mut client) = DaemonClient::connect(&dir).await {
                let _ = client.call("daemon_shutdown", serde_json::json!({})).await;
                for _ in 0..30 {
                    if probe_status(&dir).await.is_none() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            let st = spawn_daemon_background(&dir, builtins_root.as_deref()).await?;
            print_value(&serde_json::to_value(st)?, as_json);
            Ok(())
        }
        DaemonCmd::Status { data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            if let Some(st) = probe_status(&dir).await {
                print_value(&serde_json::to_value(st)?, as_json);
            } else {
                let val = serde_json::json!({
                    "running": false,
                    "data_dir": dir.display().to_string(),
                    "endpoint": zf_host::daemon_socket_endpoint(&dir),
                });
                print_value(&val, as_json);
            }
            Ok(())
        }
        DaemonCmd::Logs { tail, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let path = daemon_log_path(&dir);
            if !path.is_file() {
                print_value(
                    &serde_json::json!({ "path": path.display().to_string(), "lines": [] }),
                    as_json,
                );
                return Ok(());
            }
            let text = fs::read_to_string(&path)?;
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(*tail);
            if as_json {
                print_value(
                    &serde_json::json!({ "path": path.display().to_string(), "lines": &lines[start..] }),
                    true,
                );
            } else {
                for l in &lines[start..] {
                    println!("{l}");
                }
            }
            Ok(())
        }
        DaemonCmd::InstallService { dry_run, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let dto = install_daemon_service(&dir, *dry_run)?;
            print_value(&serde_json::to_value(dto)?, as_json);
            Ok(())
        }
        DaemonCmd::UninstallService { dry_run, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let dto = uninstall_daemon_service(&dir, *dry_run)?;
            print_value(&serde_json::to_value(dto)?, as_json);
            Ok(())
        }
    }
}

pub async fn run_bot_command(sub: &BotCmd, as_json: bool) -> Result<()> {
    match sub {
        BotCmd::Create {
            id,
            name,
            description,
            runtime,
            model,
            tags,
            from_file,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let bot_toml_override = match from_file {
                Some(p) => Some(
                    fs::read_to_string(p)
                        .with_context(|| format!("读取配置模板 `{}` 失败", p.display()))?,
                ),
                None => None,
            };
            let input = CreateBotInput {
                id: id.clone(),
                name: name.clone(),
                description: description.clone(),
                avatar: None,
                tags: tags.clone(),
                runtime_id: runtime.clone(),
                model: model.clone(),
                remote: None,
                bot_toml_override,
            };
            let val = if let Some(res) =
                try_daemon_call(&dir, "bot_create", serde_json::to_value(&input)?).await
            {
                res?
            } else {
                serde_json::to_value(open_local_bot_manager(&dir)?.create_bot(input).map_err(|e| anyhow!(e))?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::List {
            tag,
            enabled_only,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_list",
                serde_json::json!({ "tag": tag, "enabled_only": enabled_only }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .list_bots(tag.as_deref(), *enabled_only)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::Show { id, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) =
                try_daemon_call(&dir, "bot_show", serde_json::json!({ "bot_id": id })).await
            {
                res?
            } else {
                serde_json::to_value(open_local_bot_manager(&dir)?.get_bot_detail(id).map_err(|e| anyhow!(e))?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::Edit {
            id,
            name,
            description,
            runtime,
            model,
            sets,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mut patches: Vec<(String, String)> = Vec::new();
            if let Some(v) = name {
                patches.push(("name".into(), v.clone()));
            }
            if let Some(v) = description {
                patches.push(("description".into(), v.clone()));
            }
            if let Some(v) = runtime {
                patches.push(("execution.runtime_id".into(), v.clone()));
            }
            if let Some(v) = model {
                patches.push(("execution.model".into(), v.clone()));
            }
            for raw in sets {
                let (k, v) = raw
                    .split_once('=')
                    .ok_or_else(|| anyhow!("`--set` 参数格式必须为 `key=value`，收到 `{raw}`"))?;
                patches.push((k.trim().to_string(), v.trim().to_string()));
            }
            if patches.is_empty() {
                return Err(anyhow!("请至少指定一个要修改的字段（如 `--name` 或 `--set key=val`）"));
            }
            let mut last = serde_json::Value::Null;
            if let Ok(mut client) = DaemonClient::connect(&dir).await {
                for (k, v) in patches {
                    last = client
                        .call(
                            "bot_patch",
                            serde_json::json!({ "bot_id": id, "key": k, "value": v }),
                        )
                        .await?;
                }
            } else {
                let mgr = open_local_bot_manager(&dir)?;
                for (k, v) in patches {
                    last = serde_json::to_value(
                        mgr.patch_bot_config(id, &k, &v).map_err(|e| anyhow!(e))?,
                    )?;
                }
            }
            print_value(&last, as_json);
            Ok(())
        }
        BotCmd::Clone {
            src_id,
            new_id,
            name,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_clone",
                serde_json::json!({ "src_bot_id": src_id, "new_bot_id": new_id, "new_name": name }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .clone_bot(src_id, new_id, name.as_deref())
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::Delete {
            id,
            purge_memory,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            if let Some(res) = try_daemon_call(
                &dir,
                "bot_delete",
                serde_json::json!({ "bot_id": id, "purge_memory": purge_memory }),
            )
            .await
            {
                res?;
            } else {
                open_local_bot_manager(&dir)?
                    .delete_bot(id, *purge_memory)
                    .map_err(|e| anyhow!(e))?;
            }
            print_value(
                &serde_json::json!({ "ok": true, "bot_id": id, "purged": purge_memory }),
                as_json,
            );
            Ok(())
        }
        BotCmd::Enable { id, data_dir } | BotCmd::Disable { id, data_dir } => {
            let enabled = matches!(sub, BotCmd::Enable { .. });
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_set_enabled",
                serde_json::json!({ "bot_id": id, "enabled": enabled }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .set_enabled(id, enabled)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::Mode { sub: mode_sub } => match mode_sub {
            BotModeCmd::Set {
                id,
                reactive,
                heartbeat_interval,
                quiet_hours,
                style,
                data_dir,
            } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let (hb_en, hb_sec) = match heartbeat_interval {
                    Some(raw) => parse_interval_opt(raw)?,
                    None => (None, None),
                };
                let input = UpdateBotModeInput {
                    reactive: *reactive,
                    heartbeat_enabled: hb_en,
                    heartbeat_interval_secs: hb_sec,
                    quiet_hours: if quiet_hours.is_empty() {
                        None
                    } else {
                        Some(quiet_hours.clone())
                    },
                    response_style: style.clone(),
                };
                let mut params = serde_json::to_value(&input)?;
                params["bot_id"] = serde_json::Value::String(id.clone());
                let val = if let Some(res) = try_daemon_call(&dir, "bot_mode_set", params).await {
                    res?
                } else {
                    serde_json::to_value(
                        open_local_bot_manager(&dir)?
                            .update_bot_mode(id, input)
                            .map_err(|e| anyhow!(e))?,
                    )?
                };
                print_value(&val, as_json);
                Ok(())
            }
        },
        BotCmd::BindWorkflow {
            id,
            workflow,
            mode,
            workspace,
            description,
            events,
            schedule,
            notify_target,
            auto_room,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let binding = BotWorkflowBindingConfig {
                id: String::new(),
                workflow_id: workflow.clone(),
                mode: parse_workflow_mode(mode)?,
                workspace_id: workspace.clone(),
                description: description.clone(),
                events: events.clone(),
                schedule: schedule.clone(),
                notify_target: notify_target.clone(),
                auto_create_room: *auto_room,
                enabled: true,
            };
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_bind_workflow",
                serde_json::json!({ "bot_id": id, "binding": binding }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .bind_workflow(id, binding)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::UnbindWorkflow {
            id,
            binding_id,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_unbind_workflow",
                serde_json::json!({ "bot_id": id, "binding_id": binding_id }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .unbind_workflow(id, binding_id)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::BindChannel {
            id,
            account,
            dm_policy,
            group_policy,
            primary,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let dm = parse_dm_policy(dm_policy)?;
            let gp = parse_group_policy(group_policy)?;
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_bind_channel",
                serde_json::json!({
                    "bot_id": id,
                    "account_id": account,
                    "dm_policy": dm,
                    "group_policy": gp,
                    "is_primary": primary,
                }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .bind_channel(id, account, dm, gp, *primary)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::UnbindChannel {
            id,
            account,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_unbind_channel",
                serde_json::json!({ "bot_id": id, "account_id": account }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .unbind_channel(id, account)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::Memory { sub: mem_sub } => match mem_sub {
            BotMemoryCmd::List { id, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) =
                    try_daemon_call(&dir, "bot_memory_list", serde_json::json!({ "bot_id": id }))
                        .await
                {
                    res?
                } else {
                    serde_json::to_value(
                        open_local_bot_manager(&dir)?
                            .list_memory_files(id)
                            .map_err(|e| anyhow!(e))?,
                    )?
                };
                print_value(&val, as_json);
                Ok(())
            }
            BotMemoryCmd::Read { id, file, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) = try_daemon_call(
                    &dir,
                    "bot_memory_read",
                    serde_json::json!({ "bot_id": id, "file": file }),
                )
                .await
                {
                    res?
                } else {
                    let content = open_local_bot_manager(&dir)?
                        .read_memory_file(id, file)
                        .map_err(|e| anyhow!(e))?;
                    serde_json::json!({ "bot_id": id, "file": file, "content": content })
                };
                if as_json {
                    print_value(&val, true);
                } else if let Some(c) = val["content"].as_str() {
                    print!("{c}");
                }
                Ok(())
            }
            BotMemoryCmd::Write {
                id,
                file,
                content,
                content_file,
                data_dir,
            } => {
                let body = match (content, content_file) {
                    (Some(c), _) => c.clone(),
                    (None, Some(p)) => fs::read_to_string(p)
                        .with_context(|| format!("读取 `{}` 失败", p.display()))?,
                    (None, None) => {
                        return Err(anyhow!("请提供 `--content` 或 `--content-file`"));
                    }
                };
                let dir = resolve_data_dir(data_dir.as_ref());
                if let Some(res) = try_daemon_call(
                    &dir,
                    "bot_memory_write",
                    serde_json::json!({ "bot_id": id, "file": file, "content": body }),
                )
                .await
                {
                    res?;
                } else {
                    open_local_bot_manager(&dir)?
                        .write_memory_file(id, file, &body)
                        .map_err(|e| anyhow!(e))?;
                }
                print_value(
                    &serde_json::json!({ "ok": true, "bot_id": id, "file": file }),
                    as_json,
                );
                Ok(())
            }
        },
        BotCmd::Chat {
            id,
            message,
            session,
            profile,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let req = BotTurnRequest {
                bot_id: id.clone(),
                message: message.clone(),
                session_scope: session.clone(),
                profile: profile.clone(),
                display_message: None,
                target_host_id: None,
            };
            let val = if let Some(res) =
                try_daemon_call(&dir, "bot_chat", serde_json::to_value(&req)?).await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let resp = run_bot_turn(&backend.zpf_host, &backend.store, &backend.bots, req)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(resp)?
            };
            if as_json {
                print_value(&val, true);
            } else if let Some(reply) = val["reply"].as_str() {
                println!("{reply}");
            }
            Ok(())
        }
        BotCmd::RunHeartbeat { id, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) =
                try_daemon_call(&dir, "bot_run_heartbeat", serde_json::json!({ "bot_id": id }))
                    .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let resp = run_heartbeat(&backend.zpf_host, &backend.store, &backend.bots, id)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(resp)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        BotCmd::SetupFeishu {
            id,
            app_id,
            app_secret,
            secret_ref,
            region,
            dm_policy,
            group_policy,
            connect,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let dm = parse_dm_policy(dm_policy)?;
            let gp = parse_group_policy(group_policy)?;
            let bot_detail = if let Some(res) =
                try_daemon_call(&dir, "bot_show", serde_json::json!({ "bot_id": id })).await
            {
                res?
            } else {
                serde_json::to_value(open_local_bot_manager(&dir)?.get_bot_detail(id).map_err(|e| anyhow!(e))?)?
            };
            let existing_acc = bot_detail["config"]["channel_bindings"]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|b| b["account_id"].as_str())
                .map(str::to_string);
            let account_id = existing_acc.unwrap_or_else(|| format!("bot-{id}-feishu"));
            let bot_name = bot_detail["config"]["name"].as_str().unwrap_or(id);

            let input = UpsertChannelAccountInput {
                id: account_id.clone(),
                kind: "feishu".to_string(),
                display_name: format!("{bot_name} · 飞书"),
                region: region.clone(),
                transport: "websocket".to_string(),
                app_id: app_id.clone(),
                secret_ref: secret_ref.clone().unwrap_or_default(),
                app_secret: app_secret.clone(),
                enabled: true,
            };

            let acc_val = if let Some(res) =
                try_daemon_call(&dir, "channel_account_upsert", serde_json::to_value(&input)?)
                    .await
            {
                let acc = res?;
                let _ = try_daemon_call(
                    &dir,
                    "bot_bind_channel",
                    serde_json::json!({
                        "bot_id": id,
                        "account_id": account_id,
                        "dm_policy": dm,
                        "group_policy": gp,
                        "is_primary": true,
                    }),
                )
                .await
                .ok_or_else(|| anyhow!("daemon 连接中断"))??;
                if *connect {
                    let _ = try_daemon_call(
                        &dir,
                        "channel_account_connect",
                        serde_json::json!({ "account_id": account_id }),
                    )
                    .await
                    .ok_or_else(|| anyhow!("daemon 连接中断"))??;
                }
                acc
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                let prev = store.get_channel_account(&account_id)?;
                let vault = zf_bot::SecretVault::new(dir.join("secrets"));
                let resolved_ref = if let Some(sec) = app_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    vault
                        .set(&format!("channel:{account_id}:app_secret"), sec)
                        .map_err(|e| anyhow!(e))?
                } else if let Some(r) = secret_ref
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    r.to_string()
                } else if let Some(p) = prev
                    .as_ref()
                    .map(|e| e.secret_ref.trim())
                    .filter(|s| !s.is_empty())
                {
                    p.to_string()
                } else {
                    return Err(anyhow!(
                        "请通过 `--app-secret` 填写飞书 App Secret（将由 ZeroFlow 内置保险箱加密保存）"
                    ));
                };
                let rec = zf_store::ChannelAccountRecord {
                    id: account_id.clone(),
                    kind: "feishu".to_string(),
                    display_name: format!("{bot_name} · 飞书"),
                    region: region.clone(),
                    transport: "websocket".to_string(),
                    app_id: app_id.clone(),
                    secret_ref: resolved_ref,
                    bot_external_id: prev.and_then(|p| p.bot_external_id),
                    enabled: true,
                    status: "disconnected".into(),
                    last_error: None,
                    updated_at: chrono::Utc::now().to_rfc3339(),
                    bound_bot_id: None,
                    bound_bot_name: None,
                };
                store.upsert_channel_account(&rec)?;
                let mgr = open_local_bot_manager(&dir)?;
                mgr.bind_channel(id, &account_id, dm, gp, true)
                    .map_err(|e| anyhow!(e))?;
                if *connect {
                    let builtins = resolve_or_materialize_builtins_root(&dir)?;
                    let backend = WorkbenchBackend::boot(dir, builtins).await?;
                    let connected = backend
                        .channels
                        .connect_account(&account_id)
                        .await
                        .map_err(|e| anyhow!(e))?;
                    backend.shutdown_shared().await;
                    serde_json::to_value(connected)?
                } else {
                    serde_json::to_value(rec)?
                }
            };
            print_value(&acc_val, as_json);
            Ok(())
        }
        BotCmd::Audit {
            id,
            limit,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_audit_list",
                serde_json::json!({ "bot_id": id, "limit": limit }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .list_audit_logs(id, *limit)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
    }
}

pub async fn run_action_command(sub: &ActionCmd, as_json: bool) -> Result<()> {
    match sub {
        ActionCmd::Add {
            title,
            description,
            priority,
            owner,
            creator_bot,
            flow,
            room,
            due,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let (owner_kind, owner_ref) = parse_owner(owner);
            let input = CreateActionItemInput {
                title: title.clone(),
                description: description.clone(),
                priority: parse_priority(priority)?,
                owner_kind,
                owner_ref,
                creator_bot_id: creator_bot.clone(),
                source: "manual".to_string(),
                linked_workspace_id: None,
                linked_flow_id: flow.clone(),
                linked_room_id: room.clone(),
                linked_external_chat_id: None,
                due_at: due.clone(),
                next_followup_at: None,
            };
            let val = if let Some(res) =
                try_daemon_call(&dir, "action_add", serde_json::to_value(&input)?).await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .create_action_item(input)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        ActionCmd::List {
            status,
            owner,
            flow,
            room,
            active_only,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let filter = ActionItemFilter {
                status: match status {
                    Some(s) => Some(parse_action_status(s)?),
                    None => None,
                },
                owner_ref: owner.clone(),
                flow_id: flow.clone(),
                room_id: room.clone(),
                active_only: *active_only,
            };
            let val = if let Some(res) =
                try_daemon_call(&dir, "action_list", serde_json::to_value(&filter)?).await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .list_action_items(&filter)
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        ActionCmd::Update {
            id,
            status,
            note,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let st = parse_action_status(status)?;
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "action_update",
                serde_json::json!({ "id": id, "status": st, "note": note }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .update_action_item_status(id, st, note.as_deref())
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
        ActionCmd::Done { id, note, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "action_done",
                serde_json::json!({ "id": id, "note": note }),
            )
            .await
            {
                res?
            } else {
                serde_json::to_value(
                    open_local_bot_manager(&dir)?
                        .update_action_item_status(id, ActionItemStatus::Done, note.as_deref())
                        .map_err(|e| anyhow!(e))?,
                )?
            };
            print_value(&val, as_json);
            Ok(())
        }
    }
}

pub async fn run_channel_command(sub: &ChannelCmd, as_json: bool) -> Result<()> {
    match sub {
        ChannelCmd::Account { sub: acc_sub } => match acc_sub {
            ChannelAccountCmd::Add {
                id,
                kind,
                name,
                region,
                app_id,
                app_secret,
                secret_ref,
                enabled,
                data_dir,
            } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let input = UpsertChannelAccountInput {
                    id: id.clone(),
                    kind: kind.clone(),
                    display_name: name.clone().unwrap_or_else(|| id.clone()),
                    region: region.clone(),
                    transport: "websocket".to_string(),
                    app_id: app_id.clone(),
                    secret_ref: secret_ref.clone().unwrap_or_default(),
                    app_secret: app_secret.clone(),
                    enabled: *enabled,
                };
                let val = if let Some(res) =
                    try_daemon_call(&dir, "channel_account_upsert", serde_json::to_value(&input)?)
                        .await
                {
                    res?
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    let prev = store.get_channel_account(&input.id)?;
                    let vault = zf_bot::SecretVault::new(dir.join("secrets"));
                    let resolved_ref = if let Some(sec) = input
                        .app_secret
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        vault
                            .set(&format!("channel:{}:app_secret", input.id), sec)
                            .map_err(|e| anyhow!(e))?
                    } else if !input.secret_ref.trim().is_empty() {
                        input.secret_ref.trim().to_string()
                    } else if let Some(p) = prev
                        .as_ref()
                        .map(|e| e.secret_ref.trim())
                        .filter(|s| !s.is_empty())
                    {
                        p.to_string()
                    } else {
                        return Err(anyhow!(
                            "请通过 `--app-secret` 填写飞书 App Secret（将由 ZeroFlow 内置保险箱加密保存）"
                        ));
                    };
                    let rec = zf_store::ChannelAccountRecord {
                        id: input.id,
                        kind: input.kind,
                        display_name: input.display_name,
                        region: input.region,
                        transport: input.transport,
                        app_id: input.app_id,
                        secret_ref: resolved_ref,
                        bot_external_id: prev.and_then(|p| p.bot_external_id),
                        enabled: input.enabled,
                        status: "disconnected".into(),
                        last_error: None,
                        updated_at: chrono::Utc::now().to_rfc3339(),
                        bound_bot_id: None,
                        bound_bot_name: None,
                    };
                    store.upsert_channel_account(&rec)?;
                    serde_json::to_value(rec)?
                };
                print_value(&val, as_json);
                Ok(())
            }
            ChannelAccountCmd::List { data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) =
                    try_daemon_call(&dir, "channel_account_list", serde_json::json!({})).await
                {
                    res?
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    serde_json::to_value(store.list_channel_accounts()?)?
                };
                print_value(&val, as_json);
                Ok(())
            }
            ChannelAccountCmd::Test { id, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_account_test",
                    serde_json::json!({ "account_id": id }),
                )
                .await
                {
                    res?
                } else {
                    let builtins = resolve_or_materialize_builtins_root(&dir)?;
                    let backend = WorkbenchBackend::boot(dir, builtins).await?;
                    let res = backend
                        .channels
                        .test_account(id)
                        .await
                        .map_err(|e| anyhow!(e))?;
                    backend.shutdown_shared().await;
                    serde_json::to_value(res)?
                };
                print_value(&val, as_json);
                Ok(())
            }
            ChannelAccountCmd::Connect { id, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let mut client = DaemonClient::connect(&dir)
                    .await
                    .context("建立长连接需要先启动 `zf daemon start`")?;
                let val = client
                    .call(
                        "channel_account_connect",
                        serde_json::json!({ "account_id": id }),
                    )
                    .await?;
                print_value(&val, as_json);
                Ok(())
            }
            ChannelAccountCmd::Disconnect { id, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_account_disconnect",
                    serde_json::json!({ "account_id": id }),
                )
                .await
                {
                    res?;
                }
                print_value(&serde_json::json!({ "ok": true, "account_id": id }), as_json);
                Ok(())
            }
            ChannelAccountCmd::Remove { id, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_account_remove",
                    serde_json::json!({ "account_id": id }),
                )
                .await
                {
                    res?;
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    store.delete_channel_account(id)?;
                }
                print_value(&serde_json::json!({ "ok": true, "account_id": id }), as_json);
                Ok(())
            }
        },
        ChannelCmd::Pairing { sub: p_sub } => match p_sub {
            ChannelPairingCmd::List { pending, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_pairing_list",
                    serde_json::json!({ "pending_only": pending }),
                )
                .await
                {
                    res?
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    serde_json::to_value(store.list_channel_pairings(*pending)?)?
                };
                print_value(&val, as_json);
                Ok(())
            }
            ChannelPairingCmd::Approve { code, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_pairing_approve",
                    serde_json::json!({ "code": code }),
                )
                .await
                {
                    res?
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    serde_json::to_value(store.resolve_channel_pairing(code, true)?)?
                };
                print_value(&val, as_json);
                Ok(())
            }
            ChannelPairingCmd::Reject { code, data_dir } => {
                let dir = resolve_data_dir(data_dir.as_ref());
                let val = if let Some(res) = try_daemon_call(
                    &dir,
                    "channel_pairing_reject",
                    serde_json::json!({ "code": code }),
                )
                .await
                {
                    res?
                } else {
                    let store = Store::open(&dir.join("desktop.db"))?;
                    serde_json::to_value(store.resolve_channel_pairing(code, false)?)?
                };
                print_value(&val, as_json);
                Ok(())
            }
        },
        ChannelCmd::Send {
            account,
            bot,
            to,
            message,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let effective_bot = bot
                .clone()
                .or_else(|| std::env::var("ZF_BOT_ID").ok().filter(|s| !s.trim().is_empty()));
            let account_id = resolve_channel_account_id(&dir, account.as_deref(), effective_bot.as_deref())?;
            if let Some(ref bid) = effective_bot {
                if let Ok(store) = Store::open(&dir.join("desktop.db")) {
                    let audit_id = format!(
                        "aud-{}",
                        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
                    );
                    let _ = store.insert_bot_audit_log(&zf_contracts::bot::BotAuditLogRecord {
                        id: audit_id,
                        bot_id: bid.clone(),
                        action: "send_external_message".into(),
                        risk_level: zf_contracts::bot::RiskLevel::L2,
                        decision: "allowed_cli".into(),
                        target_ref: Some(format!("{account_id}:{to}")),
                        payload_summary: message.chars().take(120).collect(),
                        created_at: chrono::Utc::now().to_rfc3339(),
                    });
                }
            }
            let payload = serde_json::json!({
                "account_id": account_id,
                "to": to,
                "message": message,
            });
            let val = if let Some(res) = try_daemon_call(&dir, "channel_send_message", payload).await {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let mid = backend
                    .channels
                    .send_direct_message(&account_id, to, message)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::json!({
                    "ok": true,
                    "account_id": account_id,
                    "to": to,
                    "message_id": mid,
                })
            };
            print_value(&val, as_json);
            Ok(())
        }
        ChannelCmd::LookupUsers {
            account,
            bot,
            query,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let effective_bot = bot
                .clone()
                .or_else(|| std::env::var("ZF_BOT_ID").ok().filter(|s| !s.trim().is_empty()));
            let account_id = resolve_channel_account_id(&dir, account.as_deref(), effective_bot.as_deref())?;
            let payload = serde_json::json!({
                "account_id": account_id,
                "query": query,
            });
            let val = if let Some(res) = try_daemon_call(&dir, "channel_lookup_users", payload).await {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let users = backend
                    .channels
                    .lookup_users(&account_id, query)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(users)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        ChannelCmd::Contacts {
            account,
            limit,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let store = Store::open(&dir.join("desktop.db"))?;
            let contacts = store.list_channel_contacts(account.as_deref(), *limit)?;
            let pairings = store.list_channel_pairings(false)?;
            let approved_pairings: Vec<_> = pairings
                .into_iter()
                .filter(|p| {
                    p.status == "approved"
                        && account
                            .as_deref()
                            .map(|a| a.trim().is_empty() || a == p.account_id)
                            .unwrap_or(true)
                })
                .collect();
            let val = serde_json::json!({
                "contacts": contacts,
                "approved_pairings": approved_pairings,
            });
            print_value(&val, as_json);
            Ok(())
        }
    }
}

fn resolve_channel_account_id(
    data_dir: &PathBuf,
    explicit_account: Option<&str>,
    bot_id: Option<&str>,
) -> Result<String> {
    if let Some(acc) = explicit_account.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(acc.to_string());
    }
    if let Some(bid) = bot_id.map(str::trim).filter(|s| !s.is_empty()) {
        let bm = open_local_bot_manager(data_dir)?;
        let cfg = bm.get_bot_config(bid).map_err(|e| anyhow!(e))?;
        if let Some(binding) = cfg
            .channel_bindings
            .iter()
            .find(|b| b.is_primary)
            .or_else(|| cfg.channel_bindings.first())
        {
            return Ok(binding.account_id.clone());
        }
    }
    let store = Store::open(&data_dir.join("desktop.db"))?;
    let accounts = store.list_channel_accounts()?;
    if accounts.len() == 1 {
        return Ok(accounts[0].id.clone());
    }
    Err(anyhow!(
        "请通过 `--account <账号ID>` 或 `--bot <BotID>` 指定要使用的 IM 通道账号"
    ))
}

fn split_csv(opt: Option<&str>) -> Vec<String> {
    opt.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub async fn run_room_command(sub: &RoomCmd, as_json: bool) -> Result<()> {
    match sub {
        RoomCmd::Create {
            name,
            topic,
            goal,
            bots,
            members,
            primary_bot,
            bind_flow,
            external_account,
            max_hops,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let input = CreateRoomInput {
                name: name.clone(),
                topic: topic.clone(),
                goal: goal.clone(),
                bot_ids: split_csv(Some(bots)),
                member_ids: split_csv(members.as_deref()),
                primary_bot_id: primary_bot.clone(),
                linked_workspace_id: None,
                linked_flow_id: bind_flow.clone(),
                external_account_id: external_account.clone(),
                max_bot_hops: *max_hops,
                avatar: None,
                bot_display_names: Default::default(),
            };
            let val = if let Some(res) =
                try_daemon_call(&dir, "room_create", serde_json::to_value(&input)?).await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .create_room(input)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::List { archived, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_list",
                serde_json::json!({ "include_archived": archived }),
            )
            .await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                serde_json::to_value(store.list_rooms(*archived)?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Show { room_id, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) =
                try_daemon_call(&dir, "room_show", serde_json::json!({ "room_id": room_id })).await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                let room = store
                    .get_room(room_id)?
                    .ok_or_else(|| anyhow!("群聊 `{room_id}` 不存在"))?;
                let members = store.list_room_members(room_id)?;
                let recent_messages = store.list_room_messages(room_id, 50)?;
                let active_actions = store.list_action_items(&ActionItemFilter {
                    room_id: Some(room_id.clone()),
                    active_only: true,
                    ..Default::default()
                })?;
                serde_json::json!({
                    "room": room,
                    "members": members,
                    "recent_messages": recent_messages,
                    "active_actions": active_actions,
                })
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Invite {
            room_id,
            bots,
            members,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let bot_ids = split_csv(bots.as_deref());
            let member_ids = split_csv(members.as_deref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_invite",
                serde_json::json!({ "room_id": room_id, "bot_ids": bot_ids, "member_ids": member_ids }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .invite_members(room_id, &bot_ids, &member_ids, None)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Kick {
            room_id,
            bots,
            members,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let bot_ids = split_csv(bots.as_deref());
            let member_ids = split_csv(members.as_deref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_kick",
                serde_json::json!({ "room_id": room_id, "bot_ids": bot_ids, "member_ids": member_ids }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .kick_members(room_id, &bot_ids, &member_ids)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::BindExternal {
            room_id,
            account,
            chat_id,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_bind_external",
                serde_json::json!({ "room_id": room_id, "account_id": account, "external_chat_id": chat_id }),
            )
            .await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                let acc = store
                    .get_channel_account(account)?
                    .ok_or_else(|| anyhow!("通道账号 `{account}` 不存在"))?;
                serde_json::to_value(store.bind_room_external_chat(room_id, &acc.kind, &acc.id, chat_id)?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Send {
            room_id,
            message,
            as_bot,
            no_trigger,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let (sender_kind, sender_id) = match as_bot {
                Some(b) => ("bot".to_string(), b.clone()),
                None => ("human".to_string(), "owner".to_string()),
            };
            let trigger_bots = !no_trigger && as_bot.is_none();
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_send",
                serde_json::json!({
                    "room_id": room_id,
                    "sender_kind": sender_kind,
                    "sender_id": sender_id,
                    "text": message,
                    "trigger_bots": trigger_bots,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .send_message(room_id, &sender_kind, &sender_id, message, 0, None, trigger_bots)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Delegate {
            room_id,
            from,
            to,
            brief,
            hop,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_delegate",
                serde_json::json!({
                    "room_id": room_id,
                    "from_bot_id": from,
                    "target_bot_id": to,
                    "brief": brief,
                    "current_hop_depth": hop,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .delegate_bot(room_id, from, to, brief, *hop)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Messages {
            room_id,
            limit,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_messages",
                serde_json::json!({ "room_id": room_id, "limit": limit }),
            )
            .await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                serde_json::to_value(store.list_room_messages(room_id, *limit)?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Archive {
            room_id,
            archive_external,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "room_archive",
                serde_json::json!({ "room_id": room_id, "archive_external": archive_external }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let res = backend
                    .rooms
                    .archive_room(room_id, *archive_external)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(res)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        RoomCmd::Blackboard {
            room_id,
            goal,
            flows,
            notes,
            add_note,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let val = if let Some(show_res) =
                try_daemon_call(&dir, "room_show", serde_json::json!({ "room_id": room_id })).await
            {
                let detail_val = show_res?;
                let mut bb: zf_contracts::bot::RoomBlackboard =
                    serde_json::from_value(detail_val["room"]["blackboard"].clone())
                        .unwrap_or_default();
                if let Some(g) = goal {
                    bb.goal = g.clone();
                }
                if !flows.is_empty() {
                    bb.linked_flow_ids = flows.clone();
                }
                if !notes.is_empty() {
                    bb.notes = notes.clone();
                }
                if let Some(n) = add_note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    bb.notes.push(n.to_string());
                }
                let updated = try_daemon_call(
                    &dir,
                    "room_update_blackboard",
                    serde_json::json!({ "room_id": room_id, "blackboard": bb }),
                )
                .await
                .ok_or_else(|| anyhow!("daemon 连接中断"))??;
                updated
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                let room = store
                    .get_room(room_id)?
                    .ok_or_else(|| anyhow!("群聊 `{room_id}` 不存在"))?;
                let mut bb = room.blackboard;
                if let Some(g) = goal {
                    bb.goal = g.clone();
                }
                if !flows.is_empty() {
                    bb.linked_flow_ids = flows.clone();
                }
                if !notes.is_empty() {
                    bb.notes = notes.clone();
                }
                if let Some(n) = add_note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    bb.notes.push(n.to_string());
                }
                store.update_room_blackboard(room_id, bb)?;
                let refreshed = store.get_room(room_id)?;
                serde_json::to_value(refreshed)?
            };
            print_value(&val, as_json);
            Ok(())
        }
    }
}

async fn enforce_bot_policy_if_needed(
    dir: &Path,
    as_bot: Option<&str>,
    action: &str,
    workspace: Option<&str>,
    workflow: Option<&str>,
    target_ref: Option<&str>,
    summary: &str,
    as_json: bool,
) -> Result<bool> {
    let Some(bot_id) = as_bot.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(true);
    };
    let check_val = if let Some(res) = try_daemon_call(
        dir,
        "bot_policy_check",
        serde_json::json!({
            "bot_id": bot_id,
            "action": action,
            "target_workspace": workspace,
            "target_workflow": workflow,
            "target_ref": target_ref,
            "summary": summary,
        }),
    )
    .await
    {
        res?
    } else {
        let mgr = open_local_bot_manager(dir)?;
        let cfg = mgr.get_bot_config(bot_id).map_err(|e| anyhow!(e))?;
        let store = Store::open(&dir.join("desktop.db"))?;
        let r = zf_bot::BotPolicyGuard::evaluate_and_audit(
            &store,
            &cfg,
            action,
            None,
            workspace,
            workflow,
            target_ref,
            summary,
        )
        .map_err(|e| anyhow!(e))?;
        serde_json::json!({
            "decision": match r.decision {
                zf_contracts::bot::AutonomyDecision::Allow => "allow",
                zf_contracts::bot::AutonomyDecision::Confirm => "confirm",
                zf_contracts::bot::AutonomyDecision::Deny => "deny",
            },
            "risk_level": r.risk_level,
            "reason": r.reason,
            "audit_id": r.audit_id,
        })
    };

    if check_val["decision"].as_str() != Some("allow") {
        print_value(
            &serde_json::json!({
                "status": "policy_blocked",
                "bot_id": bot_id,
                "action": action,
                "policy": check_val,
            }),
            as_json,
        );
        return Ok(false);
    }
    Ok(true)
}

pub async fn run_ctl_command(
    sub: &CtlCmd,
    as_bot: Option<&str>,
    data_dir: Option<&PathBuf>,
    as_json: bool,
) -> Result<()> {
    let dir = resolve_data_dir(data_dir);
    match sub {
        CtlCmd::Overview => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "read_state", None, None, None, "ctl overview", as_json).await? {
                return Ok(());
            }
            let val = if let Ok(mut client) = DaemonClient::connect(&dir).await {
                let workspaces = client.call("list_workspaces", serde_json::json!({})).await?;
                let flows = client.call("list_all_flows_overview", serde_json::json!({})).await?;
                let approvals = client.call("list_approvals", serde_json::json!({})).await?;
                let actions = client
                    .call("action_list", serde_json::json!({ "active_only": true }))
                    .await?;
                let bots = client.call("bot_list", serde_json::json!({})).await?;
                serde_json::json!({
                    "mode": "daemon",
                    "workspace_count": workspaces.as_array().map(|a| a.len()).unwrap_or(0),
                    "flow_count": flows.as_array().map(|a| a.len()).unwrap_or(0),
                    "pending_approvals": approvals.as_array().map(|a| a.iter().filter(|x| x["status"] == "pending").count()).unwrap_or(0),
                    "active_actions": actions.as_array().map(|a| a.len()).unwrap_or(0),
                    "bot_count": bots.as_array().map(|a| a.len()).unwrap_or(0),
                })
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                let workspaces = store.list_workspaces().unwrap_or_default();
                let mut flow_count = 0usize;
                for ws in &workspaces {
                    flow_count += store.list_flows_by_workspace(&ws.id).map(|v| v.len()).unwrap_or(0);
                }
                let active_actions = store
                    .list_action_items(&ActionItemFilter {
                        active_only: true,
                        ..Default::default()
                    })
                    .map(|v| v.len())
                    .unwrap_or(0);
                let bot_count = store.list_bots(None, false).map(|v| v.len()).unwrap_or(0);
                serde_json::json!({
                    "mode": "local",
                    "workspace_count": workspaces.len(),
                    "flow_count": flow_count,
                    "active_actions": active_actions,
                    "bot_count": bot_count,
                })
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::Flows { workspace } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "read_state", workspace.as_deref(), None, None, "ctl flows", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = match workspace {
                Some(ws) => try_daemon_call(&dir, "list_flows", serde_json::json!({ "workspace_id": ws })).await,
                None => try_daemon_call(&dir, "list_all_flows_overview", serde_json::json!({})).await,
            } {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                if let Some(ws) = workspace {
                    serde_json::to_value(store.list_flows_by_workspace(ws)?)?
                } else {
                    let mut all = Vec::new();
                    for ws in store.list_workspaces()? {
                        all.extend(store.list_flows_by_workspace(&ws.id)?);
                    }
                    serde_json::to_value(all)?
                }
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::InspectFlow { workspace, flow } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "read_state", Some(workspace), None, Some(flow), "ctl inspect-flow", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "get_flow_detail",
                serde_json::json!({ "workspace_id": workspace, "flow_id": flow }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let detail = backend.svc_get_flow_detail(workspace, flow).await.map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(detail)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::StartFlow {
            workspace,
            workflow_yaml,
            inputs,
        } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "start_workflow", Some(workspace), None, None, "ctl start-flow", as_json).await? {
                return Ok(());
            }
            let yaml = fs::read_to_string(workflow_yaml)
                .with_context(|| format!("读取工作流 YAML `{}` 失败", workflow_yaml.display()))?;
            let inputs_val: serde_json::Value = serde_json::from_str(inputs)?;
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "start_flow",
                serde_json::json!({
                    "workspace_id": workspace,
                    "workflow_yaml": yaml,
                    "inputs": inputs_val,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let out = backend
                    .svc_start_flow(workspace, &yaml, inputs_val, None)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(out)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::StartChat {
            workspace,
            runtime,
            model,
        } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "start_plain_chat", Some(workspace), None, None, "ctl start-chat", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "start_plain_chat",
                serde_json::json!({
                    "workspace_id": workspace,
                    "runtime_id": runtime,
                    "model_id": model,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let out = backend
                    .svc_start_plain_chat(workspace, runtime.as_deref(), model.as_deref())
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(out)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::SteerFlow {
            workspace,
            flow,
            message,
        } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "steer_workflow", Some(workspace), None, Some(flow), message, as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "chat_orchestrator",
                serde_json::json!({
                    "workspace_id": workspace,
                    "flow_id": flow,
                    "message": message,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let out = backend
                    .svc_chat_orchestrator(workspace, flow, message)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(out)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::RecoverFlow { workspace, flow } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "steer_workflow", Some(workspace), None, Some(flow), "ctl recover-flow", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "recover_flow",
                serde_json::json!({ "workspace_id": workspace, "flow_id": flow }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let out = backend
                    .svc_recover_flow(workspace, flow)
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(out)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::Approvals { flow } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "read_state", None, None, flow.as_deref(), "ctl approvals", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "list_approvals",
                serde_json::json!({ "flow_id": flow }),
            )
            .await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                if let Some(fid) = flow {
                    serde_json::to_value(store.list_approvals(fid)?)?
                } else {
                    let mut all = Vec::new();
                    for ws in store.list_workspaces()? {
                        for f in store.list_flows_by_workspace(&ws.id)? {
                            all.extend(store.list_approvals(&f.flow_id)?);
                        }
                    }
                    serde_json::to_value(all)?
                }
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::OptimizeWorkflow {
            bot,
            workflow,
            instruction,
            yaml_file,
        } => {
            let yaml_override = match yaml_file {
                Some(p) => Some(fs::read_to_string(p)?),
                None => None,
            };
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "bot_optimize_workflow",
                serde_json::json!({
                    "bot_id": bot,
                    "workflow_id": workflow,
                    "instruction": instruction,
                    "current_yaml_override": yaml_override,
                }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let report = backend
                    .svc_bot_optimize_workflow(
                        bot,
                        workflow,
                        instruction.as_deref(),
                        yaml_override.as_deref(),
                        None,
                    )
                    .await
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(report)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::Metrics { workspace, flow } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "metrics", workspace.as_deref(), None, flow.as_deref(), "ctl metrics", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "get_metrics_summary",
                serde_json::json!({ "workspace_id": workspace, "flow_id": flow }),
            )
            .await
            {
                res?
            } else {
                let builtins = resolve_or_materialize_builtins_root(&dir)?;
                let backend = WorkbenchBackend::boot(dir, builtins).await?;
                let out = backend
                    .svc_get_metrics_summary(flow.as_deref())
                    .map_err(|e| anyhow!(e))?;
                backend.shutdown_shared().await;
                serde_json::to_value(out)?
            };
            print_value(&val, as_json);
            Ok(())
        }
        CtlCmd::Rsi { status } => {
            if !enforce_bot_policy_if_needed(&dir, as_bot, "read_state", None, None, None, "ctl rsi", as_json).await? {
                return Ok(());
            }
            let val = if let Some(res) = try_daemon_call(
                &dir,
                "list_rsi_proposals",
                serde_json::json!({ "status": status }),
            )
            .await
            {
                res?
            } else {
                let store = Store::open(&dir.join("desktop.db"))?;
                serde_json::to_value(store.list_rsi_proposals(None, status.as_deref(), None, 50)?)?
            };
            print_value(&val, as_json);
            Ok(())
        }
    }
}
