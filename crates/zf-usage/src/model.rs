//! 用量统计核心数据模型与前后端 RPC 协议类型。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 15 分钟时间片（毫秒）。全球时区偏移均为 15 分钟的整数倍，可据此精确投影到本地日期与小时。
pub const QUARTER_MS: i64 = 900_000;

/// 每日毫秒数。
pub const DAY_MS: i64 = 86_400_000;

/// 用量引擎统一错误类型。
#[derive(Debug, Error)]
pub enum UsageError {
    #[error("SQLite 存储错误: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("文件 IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("查询参数无效: {0}")]
    InvalidQuery(String),
    #[error("数据库繁忙: {0}")]
    Busy(String),
    #[error("{0}")]
    Other(String),
}

/// 用量记录来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UsageSource {
    /// ZeroFlow 自身执行记录（工作流、对话、助手、编排助手）。
    #[serde(rename = "zeroflow")]
    ZeroFlow,
    /// 本机外部 CLI 日志增量扫描记录。
    #[serde(rename = "log")]
    Log,
}

impl UsageSource {
    /// 返回落库用的稳定字符串标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZeroFlow => "zeroflow",
            Self::Log => "log",
        }
    }

    /// 从数据库字段解析来源，未知值回落为 `ZeroFlow`。
    pub fn from_db(raw: &str) -> Self {
        match raw {
            "log" => Self::Log,
            _ => Self::ZeroFlow,
        }
    }
}

/// 用量调用场景类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UsageKind {
    /// 工作流节点或编排中枢执行。
    #[serde(rename = "workflow")]
    Workflow,
    /// 普通对话。
    #[serde(rename = "chat")]
    Chat,
    /// 助手（Bot）对话。
    #[serde(rename = "assistant")]
    Assistant,
    /// 编排工坊助手。
    #[serde(rename = "copilot")]
    Copilot,
    /// 本机外部 CLI 日志导入。
    #[serde(rename = "cli_log")]
    CliLog,
}

impl UsageKind {
    /// 返回落库与前端一致的稳定字符串标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workflow => "workflow",
            Self::Chat => "chat",
            Self::Assistant => "assistant",
            Self::Copilot => "copilot",
            Self::CliLog => "cli_log",
        }
    }

    /// 从数据库字段解析类型，未知值回落为 `Workflow`。
    pub fn from_db(raw: &str) -> Self {
        match raw {
            "chat" => Self::Chat,
            "assistant" => Self::Assistant,
            "copilot" => Self::Copilot,
            "cli_log" => Self::CliLog,
            _ => Self::Workflow,
        }
    }
}

/// 查询合并口径。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UsageScope {
    /// 日志 + ZeroFlow（同一运行时若存在日志则以日志优先，防止双倍计入）。
    #[default]
    #[serde(rename = "all")]
    All,
    /// 仅统计 ZeroFlow 自身记录。
    #[serde(rename = "zeroflow")]
    ZeroFlow,
}

/// 预设查询时间范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UsageRangePreset {
    #[serde(rename = "today")]
    Today,
    #[serde(rename = "7d")]
    Last7d,
    #[default]
    #[serde(rename = "30d")]
    Last30d,
    #[serde(rename = "90d")]
    Last90d,
    #[serde(rename = "1y")]
    Last1y,
    #[serde(rename = "all")]
    All,
    #[serde(rename = "custom")]
    Custom,
}

/// 趋势序列自适应时间粒度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeriesGranularity {
    #[serde(rename = "hour")]
    Hour,
    #[serde(rename = "day")]
    Day,
    #[serde(rename = "week")]
    Week,
}

/// 数据导出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    #[serde(rename = "csv")]
    Csv,
    #[serde(rename = "json")]
    Json,
}

/// 单个运行时的本机日志发现状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogDiscoveryStatus {
    #[serde(rename = "discovered")]
    Discovered,
    #[serde(rename = "not_found")]
    NotFound,
    #[serde(rename = "disabled")]
    Disabled,
    #[serde(rename = "error")]
    Error,
}

/// 归一化运行时 ID，保证 ZeroFlow 内部插件 ID 与本机 CLI 日志扫描器使用一致的规范标识，
/// 避免 `scope = "all"` 合并去重时出现同工具不同名称的双倍统计。
pub fn normalize_runtime_id(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "claude" | "claude-code" => "claude-code".to_string(),
        "codex" => "codex".to_string(),
        "opencode" => "opencode".to_string(),
        "pi" => "pi".to_string(),
        "agy" | "antigravity" => "antigravity".to_string(),
        "codebuddy" => "codebuddy".to_string(),
        "grok" | "grok-build" => "grok-build".to_string(),
        "deepseek" | "dsh" => "dsh".to_string(),
        "qoder" | "qoder-cn" => "qoder".to_string(),
        "gemini" | "gemini-cli" => "gemini".to_string(),
        "copilot" | "github-copilot" => "copilot".to_string(),
        _ => trimmed,
    }
}

/// 计算 UTC 毫秒时间戳对应的 15 分钟分片序号（向下取整，支持任意正负时间戳）。
#[inline]
pub fn quarter_of(at_ms: i64) -> i64 {
    at_ms.div_euclid(QUARTER_MS)
}

/// 提取项目路径的末段名称作为展示标签；路径为空时返回空串。
pub fn project_leaf_label(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// 原始去重后的单条请求或轮次用量记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRow {
    /// 跨来源全局唯一去重键。
    pub key: String,
    pub source: UsageSource,
    /// 归一化后的运行时 ID，如 `claude-code`、`codex`、`antigravity`。
    pub runtime_id: String,
    pub kind: UsageKind,
    pub session_id: Option<String>,
    /// 已归并或原始项目路径，无归属时为 `None`。
    pub project_path: Option<String>,
    /// 归一化后的模型名，未知为空串。
    pub model: String,
    /// UTC 毫秒时间戳。
    pub at_ms: i64,
    /// 非缓存新鲜输入 Token 数。
    pub input_tokens: u64,
    /// 输出 Token 数。
    pub output_tokens: u64,
    /// 仅当工具将推理 Token 独立于 `output_tokens` 上报时记录，否则为 0。
    pub reasoning_tokens: u64,
    /// 提示词缓存命中读取 Token 数。
    pub cache_read: u64,
    /// 全部缓存写入 Token 数（包含 `cache_write_1h`）。
    pub cache_write: u64,
    /// 1 小时 TTL 缓存写入 Token 数（为 `cache_write` 的子集）。
    pub cache_write_1h: u64,
    /// 轮次计数（ZeroFlow 内部记录通常为 1，外部日志请求级记录为 0）。
    pub turns: u64,
    /// 日志显式上报的确认美元费用；`None` 表示按内置价目表估算。
    pub reported_cost: Option<f64>,
    /// `true` 表示估算或未知用量：计入请求数与 `unknown_requests`，不计入精确 Token 总额。
    pub usage_unknown: bool,
}

impl UsageRow {
    /// 计算有效总 Token 数（不计入 `usage_unknown` 行的粗估值）。
    #[inline]
    pub fn total_tokens(&self) -> u64 {
        if self.usage_unknown {
            return 0;
        }
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.reasoning_tokens)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }
}

/// 外部日志文件或只读数据库的增量游标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCursor {
    /// 文件规范路径或跨归档稳定标识（如 Codex rollout 名）。
    pub cursor_id: String,
    pub runtime_id: String,
    pub size_bytes: u64,
    pub mtime_ns: i64,
    /// 已读取完整内容的字节偏移（普通 JSONL / Codex 解压流 / DSH 压缩帧边界）。
    pub offset_bytes: u64,
    /// `offset_bytes` 前最多 4 KiB 字节的 BLAKE3 64 位截断校验，用于识别日志截断或重写。
    pub tail_hash: Option<u64>,
    /// 解析器私有状态 JSON（如高水位计数、会话模型上下文等）。
    pub state_json: Option<String>,
    pub seen_at_ms: i64,
}

fn default_true() -> bool {
    true
}

/// 用户持久化的用量扫描配置（存储于 `usage_settings` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSettings {
    /// 是否启用本机外部 CLI 日志增量扫描。
    #[serde(default = "default_true")]
    pub scan_local_logs: bool,
    /// 单独停用的运行时 ID 列表。
    #[serde(default)]
    pub disabled_runtimes: Vec<String>,
    /// 按运行时配置的额外自定义日志目录或文件路径。
    #[serde(default)]
    pub custom_paths: HashMap<String, Vec<String>>,
}

impl Default for UsageSettings {
    fn default() -> Self {
        Self {
            scan_local_logs: true,
            disabled_runtimes: Vec::new(),
            custom_paths: HashMap::new(),
        }
    }
}

/// ZeroFlow 自身执行收敛点上报的单条用量输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZeroFlowUsageInput {
    /// 可选确定性幂等键；缺省时由 `UsageManager` 自动构造。
    #[serde(default)]
    pub key: Option<String>,
    pub runtime_id: String,
    pub kind: UsageKind,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub project_path: Option<String>,
    #[serde(default)]
    pub model: String,
    /// UTC 毫秒时间戳；缺省时取当前系统时间。
    #[serde(default)]
    pub at_ms: Option<i64>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub cache_write_1h: u64,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub reported_cost: Option<f64>,
    #[serde(default)]
    pub usage_unknown: bool,
}

/// 主项目与所属 Worktree 路径映射，用于将隔离工作树内的日志归并回所属主项目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMapping {
    /// 主项目根目录规范路径。
    pub project_path: String,
    /// 归属于该主项目的隔离工作树路径列表。
    #[serde(default)]
    pub worktree_paths: Vec<String>,
}

/// 用量统计汇总查询入参。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageSummaryQuery {
    #[serde(default)]
    pub range_preset: UsageRangePreset,
    /// 自定义时间范围起点（UTC 毫秒，含边界）。
    #[serde(default)]
    pub from_ms: Option<i64>,
    /// 自定义时间范围终点（UTC 毫秒，含边界）。
    #[serde(default)]
    pub to_ms: Option<i64>,
    /// 本地时钟相对 UTC 的偏移分钟数（东区为正，如 UTC+8 = `+480`，西区为负，如 UTC-5 = `-300`）。
    #[serde(default)]
    pub tz_offset_minutes: i32,
    #[serde(default)]
    pub scope: UsageScope,
    /// 按运行时下钻筛选。
    #[serde(default)]
    pub runtime_id: Option<String>,
    /// 按归一化模型名下钻筛选。
    #[serde(default)]
    pub model: Option<String>,
    /// 按主项目路径下钻筛选（空串匹配未归属项目）。
    #[serde(default)]
    pub project_path: Option<String>,
    /// 按调用类型下钻筛选。
    #[serde(default)]
    pub kind: Option<UsageKind>,
    /// 可选参考当前时间（UTC 毫秒），主要用于单元测试与时间重放；缺省取系统当前时间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now_ms: Option<i64>,
}

/// 顶部「用量统计」摘要卡数据（今日 + 近 30 天）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHeroSummary {
    pub today_tokens: u64,
    pub today_cost_usd: f64,
    pub last_30d_tokens: u64,
    pub last_30d_cost_usd: f64,
    pub daily_30d: Vec<UsageDailyMiniPoint>,
}

/// 近 30 天每日细柱微图数据点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageDailyMiniPoint {
    /// 本地日期 `YYYY-MM-DD`。
    pub date: String,
    pub tokens: u64,
    pub cost_usd: f64,
    pub is_today: bool,
}

/// 实际生效的时间区间与元信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRangeInfo {
    pub preset: UsageRangePreset,
    pub from_ms: i64,
    pub to_ms: i64,
    /// 当前筛选口径下的最早记录时间戳（UTC 毫秒）。
    pub first_at_ms: Option<i64>,
    /// 内置价目表生效日期。
    pub prices_as_of: String,
}

/// 选定范围内的总量与缓存节省指标（四联 KPI 卡数据源）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub total_tokens: u64,
    pub requests: u64,
    pub unknown_requests: u64,
    pub turns: u64,
    pub cost_usd: f64,
    pub unpriced_tokens: u64,
    pub cache_saved_usd: f64,
    /// 缓存命中占比：`cache_read / total_tokens`（范围为 `0.0..=1.0`）。
    pub cache_share: f64,
    /// 选定范围内产生过消耗的本地天数。
    pub active_days: u32,
    /// 选定范围跨越的本地总天数（至少为 1）。
    pub span_days: u32,
}

/// 四联 KPI 卡底部微柱时序数据点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSparkPoint {
    pub label: String,
    pub tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
}

/// 自适应周期堆叠趋势序列。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageTrendSeries {
    pub granularity: SeriesGranularity,
    pub points: Vec<UsageSeriesPoint>,
    pub avg_tokens: f64,
    pub active_periods: u32,
    pub total_periods: u32,
    pub peak_label: Option<String>,
    pub peak_tokens: u64,
}

/// 单个时间桶的堆叠柱数据点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSeriesPoint {
    pub key: String,
    pub label: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub total_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
    pub by_runtime: BTreeMap<String, u64>,
}

/// 各运行时汇总（用于图例排序与筛选下拉列表）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRuntimeTotal {
    pub runtime_id: String,
    pub total_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
}

/// 四维明细排行集合。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageBreakdowns {
    pub models: Vec<UsageBreakdownItem>,
    pub projects: Vec<UsageBreakdownItem>,
    pub runtimes: Vec<UsageBreakdownItem>,
    pub kinds: Vec<UsageBreakdownItem>,
}

/// 明细排行单行条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageBreakdownItem {
    /// 维度唯一标识（模型名 / 项目路径 / 运行时 ID / 类型名）。
    pub id: String,
    /// 展示标签（项目为末段目录名，其余保持规范标识交由前端友好名解析）。
    pub label: String,
    pub total_tokens: u64,
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub requests: u64,
    pub cost_usd: f64,
    pub unpriced_tokens: u64,
    /// 占当前维度总 Token 比例（`0.0..=1.0`）。
    pub share: f64,
}

/// 近 12 个月（52 周）活动热力图单日数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageActivityDay {
    /// 本地日期 `YYYY-MM-DD`。
    pub date: String,
    /// 星期几：`0 = 周一 .. 6 = 周日`。
    pub weekday: u8,
    pub total_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
    /// 5 阶热力强度等级 `0..=4`。
    pub level: u8,
    pub is_today: bool,
}

/// 0–23 时节律分布与连续 4 小时高峰窗。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHourlyDistribution {
    pub hours: Vec<UsageHourBucket>,
    /// 连续 4 小时高峰窗起点小时（`0..=20`）。
    pub peak_start: u8,
    /// 连续 4 小时高峰窗终点小时（`peak_start + 3`，含该小时桶）。
    pub peak_end: u8,
    pub peak_tokens: u64,
    pub peak_share: f64,
}

/// 单个小时桶（`0..=23`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHourBucket {
    pub hour: u8,
    pub total_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
    pub share: f64,
}

/// `get_usage_summary` 完整响应载荷。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSummaryPayload {
    pub hero: UsageHeroSummary,
    pub range: UsageRangeInfo,
    pub totals: UsageTotals,
    pub spark: Vec<UsageSparkPoint>,
    pub series: UsageTrendSeries,
    pub by_runtime_totals: Vec<UsageRuntimeTotal>,
    pub breakdowns: UsageBreakdowns,
    pub activity_12m: Vec<UsageActivityDay>,
    pub hourly: UsageHourlyDistribution,
    pub sources_used: BTreeMap<String, UsageSource>,
}

/// 当前增量扫描进度快照。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanProgress {
    pub current_runtime: Option<String>,
    pub files_total: usize,
    pub files_done: usize,
    pub bytes_total: u64,
    pub bytes_done: u64,
}

/// 单个运行时的本机日志扫描状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLogSourceStatus {
    pub runtime_id: String,
    pub enabled: bool,
    pub status: LogDiscoveryStatus,
    pub default_paths: Vec<String>,
    pub custom_paths: Vec<String>,
    pub matched_files: usize,
    pub imported_requests: u64,
    pub first_at_ms: Option<i64>,
    pub last_at_ms: Option<i64>,
    pub last_scan_at_ms: Option<i64>,
    pub error: Option<String>,
}

/// `get_usage_status` 完整响应载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageStatusPayload {
    pub enabled: bool,
    pub scanning: bool,
    pub scan_progress: Option<ScanProgress>,
    pub last_scan_at_ms: Option<i64>,
    pub first_at_ms: Option<i64>,
    pub settings: UsageSettings,
    pub sources: Vec<UsageLogSourceStatus>,
}
