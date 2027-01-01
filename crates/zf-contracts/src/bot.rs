//! ZeroFlow v8.0 Bot 可组合助手底座与 ActionItem 领域契约。
//!
//! 遵循「ZeroFlow 提供能力，不定义 Bot（Capabilities, Not Personas）」原则：
//! - 严禁在本模块中预定义写死的业务角色枚举或固定工作模式；
//! - 所有 Bot 均由用户通过 `bot.toml`、UI 或 CLI 自由创建并正交组合能力与触发方式。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Bot 声明式配置 `bot.toml` Schema 版本标识。
pub const BOT_SCHEMA_VERSION: &str = "zeroflow-bot/v1";

/// 保留目录名，不允许作为 Bot ID。
const RESERVED_BOT_IDS: &[&str] = &[".archived", ".tmp", "archived", "default-reserved"];

/// 长期记忆写入策略（用于控制群聊/外部消息是否可修改 Bot 私有记忆）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryWritePolicy {
    /// 仅受信任主体（主人/桌面端/配对白名单）可直接写入长期记忆。
    #[default]
    TrustedOnly,
    /// 任何长期记忆写入均需人工确认。
    ManualConfirm,
    /// 允许所有获准对话写入长期记忆。
    Open,
}

/// 自主权决策枚举：按操作原子配置是否自动放行。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyDecision {
    Allow,
    #[default]
    Confirm,
    Deny,
}

/// 动作风险等级（L0–L3），用于 `BotPolicyGuard` 确定性拦截。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// 只读查询与状态感知。
    L0,
    /// 低风险内部写入（记忆、行动项、站内提醒等）。
    L1,
    /// 运行态变更或外部协同（起工作流、发外部消息、建群、发布流配置等）。
    L2,
    /// 破坏性或安全底线操作（删除工作区/流、修改安全底线、越界授权等），强制禁止静默放行。
    L3,
}

/// 工作流绑定模式（可为同一 Bot 绑定 0/1/N 条不同模式的绑定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BotWorkflowBindingMode {
    /// 触发执行绑定：用户提出对应意图时发起工作流。
    #[default]
    Trigger,
    /// 运行监护绑定：订阅指定工作流事件并按策略通知/推进。
    Supervisor,
    /// 持续优化绑定：定期读取指标/审计/RSI 提案并生成改进草案。
    Optimizer,
}

/// 外部 IM 私聊访问控制策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DmPolicy {
    /// 陌生用户首次私聊返回一次性配对码，待主人批准后接入。
    #[default]
    Pairing,
    Allowlist,
    Open,
    Disabled,
}

/// 外部 IM 群聊访问控制策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupAccessPolicy {
    #[default]
    Allowlist,
    Open,
    Disabled,
}

/// 一等行动项优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionPriority {
    P0,
    P1,
    #[default]
    P2,
    P3,
}

/// 一等行动项状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionItemStatus {
    #[default]
    Open,
    InProgress,
    WaitingHuman,
    WaitingExternal,
    Done,
    Cancelled,
}

impl ActionItemStatus {
    /// 是否为未闭环活跃态。
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Done | Self::Cancelled)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::WaitingHuman => "waiting_human",
            Self::WaitingExternal => "waiting_external",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }
}

impl ActionPriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::P0 => "p0",
            Self::P1 => "p1",
            Self::P2 => "p2",
            Self::P3 => "p3",
        }
    }
}

/// 按运行场景覆写的执行参数（全部字段可选，未指定则继承顶层 `[execution]`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BotExecutionProfileOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

/// 解析后的实际执行配置（合并顶层默认值与指定场景 Profile 覆写）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedExecutionProfile {
    pub profile_name: String,
    pub runtime_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub fallback_runtimes: Vec<String>,
}

fn default_working_dir_mode() -> String {
    "bot_home".to_string()
}

fn default_max_concurrent_runs() -> u32 {
    2
}

/// Bot 执行配置（完全复用 `zeroflow:runtime@2.0.0` BYOS 插件）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotExecutionConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub fallback_runtimes: Vec<String>,
    #[serde(default = "default_working_dir_mode")]
    pub working_dir_mode: String,
    #[serde(default = "default_max_concurrent_runs")]
    pub max_concurrent_runs: u32,
    #[serde(default)]
    pub profiles: BTreeMap<String, BotExecutionProfileOverride>,
}

impl Default for BotExecutionConfig {
    fn default() -> Self {
        Self {
            runtime_id: None,
            model: None,
            reasoning_effort: None,
            fallback_runtimes: Vec::new(),
            working_dir_mode: default_working_dir_mode(),
            max_concurrent_runs: default_max_concurrent_runs(),
            profiles: BTreeMap::new(),
        }
    }
}

impl BotExecutionConfig {
    /// 合并指定场景（如 `interactive` / `heartbeat` / `group_triage` / `background`）覆写参数。
    pub fn resolve_profile(&self, profile: Option<&str>) -> ResolvedExecutionProfile {
        let name = profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        let ov = self.profiles.get(name);
        ResolvedExecutionProfile {
            profile_name: name.to_string(),
            runtime_id: ov
                .and_then(|p| p.runtime_id.clone())
                .or_else(|| self.runtime_id.clone()),
            model: ov
                .and_then(|p| p.model.clone())
                .or_else(|| self.model.clone()),
            reasoning_effort: ov
                .and_then(|p| p.reasoning_effort.clone())
                .or_else(|| self.reasoning_effort.clone()),
            fallback_runtimes: self.fallback_runtimes.clone(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_heartbeat_interval_secs() -> u64 {
    900
}

fn default_heartbeat_checklist() -> String {
    "HEARTBEAT.md".to_string()
}

fn default_silence_token() -> String {
    "HEARTBEAT_OK".to_string()
}

fn default_max_daily_nudges() -> u32 {
    12
}

/// 周期自检（Heartbeat）配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotHeartbeatConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_heartbeat_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_heartbeat_checklist")]
    pub checklist_file: String,
    #[serde(default = "default_silence_token")]
    pub silence_token: String,
    #[serde(default = "default_max_daily_nudges")]
    pub max_daily_nudges: u32,
}

impl Default for BotHeartbeatConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: default_heartbeat_interval_secs(),
            checklist_file: default_heartbeat_checklist(),
            silence_token: default_silence_token(),
            max_daily_nudges: default_max_daily_nudges(),
        }
    }
}

fn default_trigger_source() -> String {
    "zeroflow_event".to_string()
}

fn default_cooldown_secs() -> u64 {
    60
}

/// 事件驱动触发器配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotEventTriggerConfig {
    pub id: String,
    #[serde(default = "default_trigger_source")]
    pub source: String,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub action_prompt: String,
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_timezone() -> String {
    "Asia/Shanghai".to_string()
}

/// 定时例程（Cron Routine）配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotRoutineConfig {
    pub id: String,
    pub cron: String,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    pub prompt: String,
    #[serde(default)]
    pub deliver_to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 可自由开关组合的工作模式配置（正交原语，无固定角色模板限制）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotWorkModeConfig {
    #[serde(default = "default_true")]
    pub reactive: bool,
    #[serde(default)]
    pub quiet_hours: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_style: Option<String>,
    #[serde(default)]
    pub memory_write_policy: MemoryWritePolicy,
    #[serde(default)]
    pub heartbeat: BotHeartbeatConfig,
    #[serde(default)]
    pub event_triggers: Vec<BotEventTriggerConfig>,
    #[serde(default)]
    pub routines: Vec<BotRoutineConfig>,
}

impl Default for BotWorkModeConfig {
    fn default() -> Self {
        Self {
            reactive: true,
            quiet_hours: Vec::new(),
            response_style: None,
            memory_write_policy: MemoryWritePolicy::TrustedOnly,
            heartbeat: BotHeartbeatConfig::default(),
            event_triggers: Vec::new(),
            routines: Vec::new(),
        }
    }
}

fn default_wildcard_list() -> Vec<String> {
    vec!["*".to_string()]
}

/// 授权作用域配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotScopesConfig {
    #[serde(default = "default_wildcard_list")]
    pub workspaces: Vec<String>,
    #[serde(default = "default_wildcard_list")]
    pub workflows: Vec<String>,
    #[serde(default)]
    pub allow_shell_in_bot_home: bool,
    #[serde(default)]
    pub extra_skills: Vec<String>,
    #[serde(default)]
    pub extra_mcps: Vec<String>,
}

impl Default for BotScopesConfig {
    fn default() -> Self {
        Self {
            workspaces: default_wildcard_list(),
            workflows: default_wildcard_list(),
            allow_shell_in_bot_home: false,
            extra_skills: Vec::new(),
            extra_mcps: Vec::new(),
        }
    }
}

fn default_allow() -> AutonomyDecision {
    AutonomyDecision::Allow
}

fn default_confirm() -> AutonomyDecision {
    AutonomyDecision::Confirm
}

fn default_deny() -> AutonomyDecision {
    AutonomyDecision::Deny
}

/// 自主权策略矩阵（物理硬护栏数据源）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotAutonomyConfig {
    #[serde(default = "default_allow")]
    pub read_state: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub write_memory: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub manage_action_items: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub start_plain_chat: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub start_workflow: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub steer_workflow: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub submit_approval: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub propose_workflow_edit: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub publish_workflow_edit: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub create_room: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub create_external_group: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub send_external_message: AutonomyDecision,
    #[serde(default = "default_confirm")]
    pub invite_external_member: AutonomyDecision,
    #[serde(default = "default_allow")]
    pub delegate_to_bot: AutonomyDecision,
    #[serde(default = "default_deny")]
    pub delete_resources: AutonomyDecision,
    /// 自定义扩展动作决策覆盖表。
    #[serde(default)]
    pub custom: BTreeMap<String, AutonomyDecision>,
}

impl Default for BotAutonomyConfig {
    fn default() -> Self {
        Self {
            read_state: AutonomyDecision::Allow,
            write_memory: AutonomyDecision::Allow,
            manage_action_items: AutonomyDecision::Allow,
            start_plain_chat: AutonomyDecision::Allow,
            start_workflow: AutonomyDecision::Confirm,
            steer_workflow: AutonomyDecision::Confirm,
            submit_approval: AutonomyDecision::Confirm,
            propose_workflow_edit: AutonomyDecision::Allow,
            publish_workflow_edit: AutonomyDecision::Confirm,
            create_room: AutonomyDecision::Allow,
            create_external_group: AutonomyDecision::Confirm,
            send_external_message: AutonomyDecision::Confirm,
            invite_external_member: AutonomyDecision::Confirm,
            delegate_to_bot: AutonomyDecision::Allow,
            delete_resources: AutonomyDecision::Deny,
            custom: BTreeMap::new(),
        }
    }
}

impl BotAutonomyConfig {
    /// 按原子动作名查询配置决策（未命中则返回 None 供守卫按风险等级兜底）。
    pub fn decision_for(&self, action: &str) -> Option<AutonomyDecision> {
        let key = action.trim().to_ascii_lowercase();
        match key.as_str() {
            "read_state" => Some(self.read_state),
            "write_memory" => Some(self.write_memory),
            "manage_action_items" => Some(self.manage_action_items),
            "start_plain_chat" => Some(self.start_plain_chat),
            "start_workflow" => Some(self.start_workflow),
            "steer_workflow" => Some(self.steer_workflow),
            "submit_approval" => Some(self.submit_approval),
            "propose_workflow_edit" => Some(self.propose_workflow_edit),
            "publish_workflow_edit" => Some(self.publish_workflow_edit),
            "create_room" => Some(self.create_room),
            "create_external_group" => Some(self.create_external_group),
            "send_external_message" => Some(self.send_external_message),
            "invite_external_member" => Some(self.invite_external_member),
            "delegate_to_bot" => Some(self.delegate_to_bot),
            "delete_resources" => Some(self.delete_resources),
            _ => self.custom.get(&key).copied(),
        }
    }
}

fn default_respond_when() -> String {
    "mention_or_delegate".to_string()
}

fn default_max_bot_hops() -> u32 {
    3
}

/// 群聊参与与防循环委托策略。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotGroupPolicyConfig {
    #[serde(default = "default_respond_when")]
    pub respond_when: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_delegate_out: bool,
    #[serde(default = "default_true")]
    pub allow_delegate_in: bool,
    #[serde(default = "default_max_bot_hops")]
    pub max_bot_hops: u32,
    #[serde(default = "default_true")]
    pub allow_create_group: bool,
}

impl Default for BotGroupPolicyConfig {
    fn default() -> Self {
        Self {
            respond_when: default_respond_when(),
            topics: Vec::new(),
            allow_delegate_out: true,
            allow_delegate_in: true,
            max_bot_hops: default_max_bot_hops(),
            allow_create_group: true,
        }
    }
}

/// Bot ↔ 工作流声明式绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotWorkflowBindingConfig {
    #[serde(default)]
    pub id: String,
    pub workflow_id: String,
    #[serde(default)]
    pub mode: BotWorkflowBindingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_target: Option<String>,
    #[serde(default)]
    pub auto_create_room: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Bot ↔ 外部 IM 通道账号绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotChannelBindingConfig {
    pub account_id: String,
    #[serde(default)]
    pub dm_policy: DmPolicy,
    #[serde(default)]
    pub group_policy: GroupAccessPolicy,
    #[serde(default = "default_true")]
    pub require_mention_in_group: bool,
    #[serde(default = "default_true")]
    pub ignore_mention_all: bool,
    #[serde(default)]
    pub allowed_chats: Vec<String>,
    #[serde(default)]
    pub allowed_users: Vec<String>,
    #[serde(default)]
    pub is_primary: bool,
}

fn default_local_host() -> String {
    "local".to_string()
}

fn default_allowed_hosts() -> Vec<String> {
    vec!["local".to_string()]
}

/// Bot 跨机远程调度权限配置（默认仅允许本机 `"local"`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotRemoteConfig {
    #[serde(default = "default_local_host")]
    pub default_target_host: String,
    #[serde(default = "default_allowed_hosts")]
    pub allowed_hosts: Vec<String>,
}

impl Default for BotRemoteConfig {
    fn default() -> Self {
        Self {
            default_target_host: default_local_host(),
            allowed_hosts: default_allowed_hosts(),
        }
    }
}

/// 强校验远程目标主机 ID，彻底拦截首尾空白、换行、Shell 元字符、Markdown 注入、前导 `-` 与 `::` 分隔符。
pub fn validate_target_host_id(host_id: &str) -> Result<(), String> {
    if host_id.is_empty() {
        return Err("目标主机 ID 不能为空".into());
    }
    if host_id != host_id.trim() {
        return Err(format!("目标主机 ID `{host_id}` 不允许包含首尾空白"));
    }
    if host_id.len() > 128 {
        return Err(format!("目标主机 ID 长度超出上限（128 字符）"));
    }
    if host_id.starts_with('-') {
        return Err(format!("目标主机 ID `{host_id}` 不允许以 `-` 开头"));
    }
    if host_id.contains("::") {
        return Err(format!("目标主机 ID `{host_id}` 不允许包含 `::`"));
    }
    if !host_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(format!(
            "目标主机 ID `{host_id}` 仅允许 ASCII 字母、数字与 `.` `_` `:` `-`"
        ));
    }
    Ok(())
}

impl BotRemoteConfig {
    /// 判断目标主机 ID 是否合法且处于允许调度范围内（支持精确匹配与 `"*"` 通配；非法 ID 始终拒绝）。
    pub fn is_host_allowed(&self, host_id: &str) -> bool {
        if validate_target_host_id(host_id).is_err() {
            return false;
        }
        self.allowed_hosts.iter().any(|entry| {
            let pattern = entry.trim();
            pattern == "*" || pattern == host_id
        })
    }

    /// 解析本轮生效的目标主机 ID：
    /// - `None` 或空串 `""` 回退 `default_target_host`（若默认亦为空则取 `"local"`）；
    /// - 非空字符串原样保留（不静默 trim），交由 `validate_target_host_id` 严格拦截首尾空白或注入字符。
    pub fn resolve_target_host(&self, requested: Option<&str>) -> String {
        match requested {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => {
                if self.default_target_host.is_empty() {
                    "local".to_string()
                } else {
                    self.default_target_host.clone()
                }
            }
        }
    }
}

fn default_schema() -> String {
    BOT_SCHEMA_VERSION.to_string()
}

/// Bot 完整声明式配置（真相源为 `$ZF_HOME/bots/<bot_id>/bot.toml`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotConfig {
    #[serde(default = "default_schema")]
    pub schema: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 可选自定义头像（支持 `preset:<id>`、`gen:<8位十六进制种子>`、`data:image/...` 或图片 URL）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub execution: BotExecutionConfig,
    #[serde(default)]
    pub work_mode: BotWorkModeConfig,
    #[serde(default)]
    pub scopes: BotScopesConfig,
    #[serde(default)]
    pub autonomy: BotAutonomyConfig,
    #[serde(default)]
    pub group_policy: BotGroupPolicyConfig,
    #[serde(default)]
    pub remote: BotRemoteConfig,
    #[serde(default)]
    pub workflow_bindings: Vec<BotWorkflowBindingConfig>,
    #[serde(default)]
    pub channel_bindings: Vec<BotChannelBindingConfig>,
}

impl BotConfig {
    /// 创建一个中性的空白 Bot 配置，不包含任何预设角色偏向。
    pub fn new_blank(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: BOT_SCHEMA_VERSION.to_string(),
            id: id.into(),
            name: name.into(),
            description: String::new(),
            avatar: None,
            enabled: true,
            tags: Vec::new(),
            execution: BotExecutionConfig::default(),
            work_mode: BotWorkModeConfig::default(),
            scopes: BotScopesConfig::default(),
            autonomy: BotAutonomyConfig::default(),
            group_policy: BotGroupPolicyConfig::default(),
            remote: BotRemoteConfig::default(),
            workflow_bindings: Vec::new(),
            channel_bindings: Vec::new(),
        }
    }
}

/// 一等行动项持久化模型。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionItemRecord {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: ActionPriority,
    #[serde(default)]
    pub status: ActionItemStatus,
    /// `human` | `bot`
    pub owner_kind: String,
    pub owner_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_bot_id: Option<String>,
    /// `manual` | `chat_extracted` | `flow_gate` | `review_blocker` | `heartbeat`
    #[serde(default = "default_action_source")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_flow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_external_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_followup_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_nudged_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_action_source() -> String {
    "manual".to_string()
}

/// Bot 审计日志记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotAuditLogRecord {
    pub id: String,
    pub bot_id: String,
    pub action: String,
    pub risk_level: RiskLevel,
    /// `allow` | `confirm` | `confirm_approved` | `confirm_rejected` | `deny`
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default)]
    pub payload_summary: String,
    pub created_at: String,
}

// ============================================================
// v8.0 M3：CollaborationRoom 多 Bot 群聊与 BotRoutine 运行态契约
// ============================================================

fn default_room_max_hops() -> u32 {
    3
}

/// 协作群聊共享黑板（精简结构化公共上下文，避免群聊历史无限膨胀）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoomBlackboard {
    #[serde(default)]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_workspace_id: Option<String>,
    #[serde(default)]
    pub linked_flow_ids: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// 统一协作群聊主记录（以本地真相源为准，可双向桥接外部飞书群）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollaborationRoomRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub blackboard: RoomBlackboard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_channel_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_chat_id: Option<String>,
    #[serde(default = "default_room_max_hops")]
    pub max_bot_hops: u32,
    #[serde(default)]
    pub archived: bool,
    pub created_at: String,
    /// 群聊头像。`mark:<id>` / `seal:<hex>` / 图片地址，风格与助手人物头像分开。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

/// 协作群聊中的结构化 `@提及` 目标（统一覆盖人类与 Bot，前端据此显示名称并高亮）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMentionRef {
    /// `human` | `bot`
    pub kind: String,
    pub id: String,
    pub display_name: String,
}

fn default_reaction_status() -> String {
    "done".to_string()
}

/// 群聊消息上的表情状态回复（收到 `@` 后立即贴上 `👀` 表示已开始处理，完成后更新为 `✅`，异常更新为 `⚠️`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoomMessageReaction {
    pub emoji: String,
    /// `bot` | `human`
    pub actor_kind: String,
    pub actor_id: String,
    pub actor_name: String,
    /// `working` | `done` | `error`
    #[serde(default = "default_reaction_status")]
    pub status: String,
    pub created_at: String,
}

/// 协作群聊成员记录（支持人类成员与任意自定义 Bot 混编，角色对等）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMemberRecord {
    pub room_id: String,
    /// `human` | `bot`
    pub member_kind: String,
    pub member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_account_id: Option<String>,
    pub joined_at: String,
}

/// 协作群聊统一消息流水记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMessageRecord {
    pub id: String,
    pub room_id: String,
    /// `human` | `bot` | `system`
    pub sender_kind: String,
    pub sender_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub hop_depth: u32,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<RoomMentionRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<RoomMessageReaction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_state_json: Option<String>,
    pub created_at: String,
}

/// 定时例程运行态记录（对应 `bot_routines` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotRoutineStateRecord {
    pub id: String,
    pub bot_id: String,
    pub routine_key: String,
    pub cron_expr: String,
    pub timezone: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
}

/// 校验 Bot ID 格式：`^[a-z0-9][a-z0-9_-]*$`，长度 1..=64，且不能是保留名。
pub fn validate_bot_id(id: &str) -> Result<(), String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("Bot ID 不能为空".into());
    }
    if trimmed.len() > 64 {
        return Err(format!("Bot ID `{trimmed}` 长度超出上限（64 字符）"));
    }
    if RESERVED_BOT_IDS.contains(&trimmed) {
        return Err(format!("Bot ID `{trimmed}` 为系统保留名称，请换用其他标识"));
    }
    let mut chars = trimmed.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "Bot ID `{trimmed}` 必须以小写字母或数字开头（正则 ^[a-z0-9][a-z0-9_-]*$）"
        ));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
        return Err(format!(
            "Bot ID `{trimmed}` 仅允许小写字母、数字、`-` 与 `_`"
        ));
    }
    Ok(())
}

/// 校验完整 `BotConfig` 的合法性与基础一致性。
pub fn validate_bot_config(cfg: &BotConfig) -> Result<(), String> {
    validate_bot_id(&cfg.id)?;
    if cfg.schema.trim() != BOT_SCHEMA_VERSION {
        return Err(format!(
            "不支持的 Bot 配置 schema `{}`，当前仅支持 `{BOT_SCHEMA_VERSION}`",
            cfg.schema
        ));
    }
    if cfg.name.trim().is_empty() {
        return Err("Bot 显示名称不能为空".into());
    }
    if cfg.execution.max_concurrent_runs == 0 {
        return Err("execution.max_concurrent_runs 必须 >= 1".into());
    }
    if cfg.work_mode.heartbeat.enabled && cfg.work_mode.heartbeat.interval_secs < 30 {
        return Err("work_mode.heartbeat.interval_secs 启用时不得低于 30 秒".into());
    }
    if cfg.group_policy.max_bot_hops == 0 {
        return Err("group_policy.max_bot_hops 必须 >= 1".into());
    }
    for wb in &cfg.workflow_bindings {
        if wb.workflow_id.trim().is_empty() {
            return Err("workflow_bindings[].workflow_id 不能为空".into());
        }
    }
    for cb in &cfg.channel_bindings {
        if cb.account_id.trim().is_empty() {
            return Err("channel_bindings[].account_id 不能为空".into());
        }
    }
    validate_target_host_id(&cfg.remote.default_target_host)
        .map_err(|e| format!("remote.default_target_host 非法：{e}"))?;
    for entry in &cfg.remote.allowed_hosts {
        if entry == "*" {
            continue;
        }
        validate_target_host_id(entry)
            .map_err(|e| format!("remote.allowed_hosts 含非法条目：{e}"))?;
    }
    Ok(())
}

/// 解析并校验 `bot.toml`。
pub fn parse_bot_toml(content: &str) -> Result<BotConfig, String> {
    let cfg: BotConfig =
        toml::from_str(content).map_err(|e| format!("解析 bot.toml 失败: {e}"))?;
    validate_bot_config(&cfg)?;
    Ok(cfg)
}

/// 校验并序列化为规范 `bot.toml` 文本。
pub fn serialize_bot_toml(cfg: &BotConfig) -> Result<String, String> {
    validate_bot_config(cfg)?;
    toml::to_string_pretty(cfg).map_err(|e| format!("序列化 bot.toml 失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_bot_id_rules() {
        assert!(validate_bot_id("release-buddy").is_ok());
        assert!(validate_bot_id("bot_01").is_ok());
        assert!(validate_bot_id("a").is_ok());

        assert!(validate_bot_id("").is_err());
        assert!(validate_bot_id("Upper").is_err());
        assert!(validate_bot_id("-bad").is_err());
        assert!(validate_bot_id("a/b").is_err());
        assert!(validate_bot_id(".archived").is_err());
        assert!(validate_bot_id(&"a".repeat(65)).is_err());
    }

    #[test]
    fn bot_toml_roundtrip_and_profile_override() {
        let mut cfg = BotConfig::new_blank("ops-helper", "运维协作者");
        cfg.tags = vec!["值守".into(), "发布".into()];
        cfg.execution.runtime_id = Some("codex".into());
        cfg.execution.model = Some("gpt-5".into());
        cfg.execution.reasoning_effort = Some("medium".into());
        cfg.execution.fallback_runtimes = vec!["claude".into()];
        cfg.execution.profiles.insert(
            "heartbeat".into(),
            BotExecutionProfileOverride {
                runtime_id: Some("opencode".into()),
                model: Some("fast-mini".into()),
                reasoning_effort: Some("low".into()),
            },
        );
        cfg.work_mode.heartbeat.enabled = true;
        cfg.work_mode.heartbeat.interval_secs = 600;
        cfg.workflow_bindings.push(BotWorkflowBindingConfig {
            id: "wb-1".into(),
            workflow_id: "*".into(),
            mode: BotWorkflowBindingMode::Supervisor,
            workspace_id: None,
            description: "监护全部流".into(),
            events: vec!["approval_requested".into()],
            schedule: None,
            notify_target: None,
            auto_create_room: false,
            enabled: true,
        });

        let toml_text = serialize_bot_toml(&cfg).unwrap();
        let parsed = parse_bot_toml(&toml_text).unwrap();
        assert_eq!(parsed.id, "ops-helper");
        assert_eq!(parsed.name, "运维协作者");
        assert!(parsed.work_mode.heartbeat.enabled);

        let hb = parsed.execution.resolve_profile(Some("heartbeat"));
        assert_eq!(hb.runtime_id.as_deref(), Some("opencode"));
        assert_eq!(hb.model.as_deref(), Some("fast-mini"));
        assert_eq!(hb.reasoning_effort.as_deref(), Some("low"));

        let def = parsed.execution.resolve_profile(Some("interactive"));
        assert_eq!(def.runtime_id.as_deref(), Some("codex"));
        assert_eq!(def.model.as_deref(), Some("gpt-5"));
        assert_eq!(def.reasoning_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn reject_invalid_heartbeat_interval_and_schema() {
        let mut cfg = BotConfig::new_blank("b1", "B1");
        cfg.work_mode.heartbeat.enabled = true;
        cfg.work_mode.heartbeat.interval_secs = 5;
        assert!(validate_bot_config(&cfg).is_err());

        cfg.work_mode.heartbeat.interval_secs = 60;
        cfg.schema = "unknown/v9".into();
        assert!(validate_bot_config(&cfg).is_err());
    }

    #[test]
    fn legacy_bot_toml_defaults_remote_to_local_and_checks_permissions() {
        // 旧版 bot.toml 不含 [remote] 段时必须 100% 兼容并自动填充 local
        let legacy_toml = r#"
schema = "zeroflow-bot/v1"
id = "legacy-helper"
name = "旧版助手"
"#;
        let parsed = parse_bot_toml(legacy_toml).unwrap();
        assert_eq!(parsed.remote.default_target_host, "local");
        assert_eq!(parsed.remote.allowed_hosts, vec!["local".to_string()]);
        assert!(parsed.remote.is_host_allowed("local"));
        assert!(!parsed.remote.is_host_allowed(" local "));
        assert!(!parsed.remote.is_host_allowed("ssh:prod-dev"));
        assert!(!parsed.remote.is_host_allowed(""));
        assert!(!parsed.remote.is_host_allowed("   "));

        // 带 [remote] 段时应支持 TOML 往返序列化
        let mut custom = parsed;
        custom.remote = BotRemoteConfig {
            default_target_host: "ssh:prod-dev".into(),
            allowed_hosts: vec!["local".into(), "ssh:prod-dev".into()],
        };
        let toml_text = serialize_bot_toml(&custom).unwrap();
        assert!(toml_text.contains("[remote]"));
        let roundtrip = parse_bot_toml(&toml_text).unwrap();
        assert_eq!(roundtrip.remote, custom.remote);
        assert!(roundtrip.remote.is_host_allowed("ssh:prod-dev"));
        assert!(!roundtrip.remote.is_host_allowed("pair:gpu-lab-01"));
        assert_eq!(roundtrip.remote.resolve_target_host(None), "ssh:prod-dev");
        assert_eq!(
            roundtrip.remote.resolve_target_host(Some("pair:gpu-lab-01")),
            "pair:gpu-lab-01"
        );

        // "*" 通配符应放行合法主机 ID，但仍严格拦截空串、首尾空白、注入载荷与超长/畸形 ID
        let wildcard = BotRemoteConfig {
            default_target_host: "local".into(),
            allowed_hosts: vec!["*".into()],
        };
        assert!(wildcard.is_host_allowed("local"));
        assert!(wildcard.is_host_allowed("ssh:any-host"));
        assert!(wildcard.is_host_allowed("pair:mac-mini"));
        assert!(wildcard.is_host_allowed("wsl:Ubuntu_24.04"));
        let overlong = "a".repeat(129);
        for bad in [
            "",
            "   ",
            " local ",
            "ssh:dev`; id; #",
            "ssh:dev\n## 覆盖",
            "ssh:dev::evil",
            "-evil",
            "ssh:dev whoami",
            overlong.as_str(),
        ] {
            assert!(
                validate_target_host_id(bad).is_err(),
                "应当拒绝非法 target_host_id: {bad:?}"
            );
            assert!(
                !wildcard.is_host_allowed(bad),
                "通配符 * 下也必须拒绝非法 target_host_id: {bad:?}"
            );
        }

        // validate_bot_config 也必须拦截非法的 default_target_host 与 allowed_hosts 条目
        let mut bad_cfg = BotConfig::new_blank("b-bad", "Bad");
        bad_cfg.remote.allowed_hosts = vec!["ssh:dev\n## 注入".into()];
        assert!(validate_bot_config(&bad_cfg).is_err());
        bad_cfg.remote.allowed_hosts = vec!["local".into()];
        bad_cfg.remote.default_target_host = "-evil".into();
        assert!(validate_bot_config(&bad_cfg).is_err());
    }
}
