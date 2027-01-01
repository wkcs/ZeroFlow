//! ZeroFlow 独立用量统计引擎（`zf-usage`）。
//!
//! 职责：
//! - 独立 WAL SQLite 存储（`usage_rows` / 15 分钟预聚合 `usage_buckets` / `usage_cursors` / `usage_settings`）；
//! - 模型名称归一化、内置价目表与提示词缓存节省金额计算；
//! - 本机 11 类 CLI 运行时日志只读增量扫描、Worktree 项目归属归并及并发防重入调度。

pub mod cursor;
pub mod db;
pub mod manager;
pub mod model;
pub mod pricing;
pub mod readers;

pub use cursor::{
    compute_tail_hash_from_file, compute_tail_hash_from_slice, file_fingerprint, is_unchanged,
    read_json_file_guarded, read_jsonl_lines_incremental, read_zstd_frames_incremental,
    resolve_resume_offset, scan_zstd_frames, IncrementalReadResult, MAX_JSON_FILE_BYTES,
    MAX_LINE_BYTES, MAX_ZSTD_INFLATED_BYTES, TAIL_BYTES,
};
pub use db::{RuntimeLogDbStats, UsageDb};
pub use manager::{build_project_alias_map, UsageManager};
pub use model::{
    normalize_runtime_id, project_leaf_label, quarter_of, ExportFormat, FileCursor,
    LogDiscoveryStatus, ScanProgress, SeriesGranularity, UsageActivityDay, UsageBreakdownItem,
    UsageBreakdowns, UsageDailyMiniPoint, UsageError, UsageHeroSummary, UsageHourBucket,
    UsageHourlyDistribution, UsageKind, UsageLogSourceStatus, UsageRangeInfo, UsageRangePreset,
    UsageRow, UsageRuntimeTotal, UsageScope, UsageSeriesPoint, UsageSettings, UsageSource,
    UsageSparkPoint, UsageStatusPayload, UsageSummaryPayload, UsageSummaryQuery, UsageTotals,
    UsageTrendSeries, WorkspaceMapping, ZeroFlowUsageInput, DAY_MS, QUARTER_MS,
};
pub use pricing::{normalize_model, CostEstimate, ModelPrice, PriceBook};
pub use readers::{all_readers, LogReader, ReaderScanOutcome, ScanContext};
