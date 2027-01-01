//! 独立 SQLite 用量存储引擎（WAL 模式）、15 分钟分桶增量维护与多维聚合查询。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::model::{
    normalize_runtime_id, project_leaf_label, quarter_of, FileCursor, SeriesGranularity,
    UsageActivityDay, UsageBreakdownItem, UsageBreakdowns, UsageDailyMiniPoint, UsageError,
    UsageHeroSummary, UsageHourBucket, UsageHourlyDistribution, UsageKind, UsageRangeInfo,
    UsageRangePreset, UsageRow, UsageRuntimeTotal, UsageScope, UsageSeriesPoint, UsageSettings,
    UsageSource, UsageSparkPoint, UsageSummaryPayload, UsageSummaryQuery, UsageTotals,
    UsageTrendSeries, DAY_MS, QUARTER_MS,
};
use crate::pricing::{normalize_model, PriceBook};

/// 单个运行时的数据库落库统计摘要（供状态接口展示）。
#[derive(Debug, Clone, Default)]
pub struct RuntimeLogDbStats {
    pub imported_requests: u64,
    pub first_at_ms: Option<i64>,
    pub last_at_ms: Option<i64>,
    pub cursor_count: usize,
}

/// 独立 SQLite 用量数据库封装。内部通过 `Mutex<Connection>` 串行化并发访问。
pub struct UsageDb {
    conn: Mutex<Connection>,
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS usage_rows (
    key              TEXT PRIMARY KEY,
    source           TEXT NOT NULL,
    runtime_id       TEXT NOT NULL,
    kind             TEXT NOT NULL,
    session_id       TEXT,
    project_path     TEXT,
    model            TEXT NOT NULL,
    at_ms            INTEGER NOT NULL,
    input_tokens     INTEGER NOT NULL DEFAULT 0,
    output_tokens    INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read       INTEGER NOT NULL DEFAULT 0,
    cache_write      INTEGER NOT NULL DEFAULT 0,
    cache_write_1h   INTEGER NOT NULL DEFAULT 0,
    turns            INTEGER NOT NULL DEFAULT 0,
    reported_cost    REAL,
    usage_unknown    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_usage_rows_source_rt ON usage_rows(source, runtime_id);
CREATE INDEX IF NOT EXISTS idx_usage_rows_at ON usage_rows(at_ms);

CREATE TABLE IF NOT EXISTS usage_buckets (
    quarter          INTEGER NOT NULL,
    source           TEXT NOT NULL,
    runtime_id       TEXT NOT NULL,
    kind             TEXT NOT NULL,
    model            TEXT NOT NULL,
    project_path     TEXT NOT NULL,
    reported         INTEGER NOT NULL,
    requests         INTEGER NOT NULL DEFAULT 0,
    unknown_requests INTEGER NOT NULL DEFAULT 0,
    turns            INTEGER NOT NULL DEFAULT 0,
    input_tokens     INTEGER NOT NULL DEFAULT 0,
    output_tokens    INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read       INTEGER NOT NULL DEFAULT 0,
    cache_write      INTEGER NOT NULL DEFAULT 0,
    cache_write_1h   INTEGER NOT NULL DEFAULT 0,
    reported_cost    REAL NOT NULL DEFAULT 0.0,
    PRIMARY KEY (quarter, source, runtime_id, kind, model, project_path, reported)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS usage_cursors (
    cursor_id        TEXT PRIMARY KEY,
    runtime_id       TEXT NOT NULL,
    size_bytes       INTEGER NOT NULL DEFAULT 0,
    mtime_ns         INTEGER NOT NULL DEFAULT 0,
    offset_bytes     INTEGER NOT NULL DEFAULT 0,
    tail_hash        INTEGER,
    state_json       TEXT,
    seen_at_ms       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_cursors_rt ON usage_cursors(runtime_id);

CREATE TABLE IF NOT EXISTS usage_settings (
    key              TEXT PRIMARY KEY,
    value_json       TEXT NOT NULL
);
"#;

/// SQLite `usage_buckets` 表读取出的单条预聚合桶记录。
#[derive(Debug, Clone)]
struct BucketRecord {
    quarter: i64,
    source: UsageSource,
    runtime_id: String,
    kind: UsageKind,
    model: String,
    project_path: String,
    reported: bool,
    requests: u64,
    unknown_requests: u64,
    turns: u64,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
    reported_cost: f64,
}

#[derive(Debug, Clone, Default)]
struct DimAgg {
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    total_tokens: u64,
    requests: u64,
    cost_usd: f64,
    unpriced_tokens: u64,
}

impl DimAgg {
    fn add(
        &mut self,
        b: &BucketRecord,
        total_tokens: u64,
        cost_usd: f64,
        unpriced_tokens: u64,
    ) {
        self.input = self.input.saturating_add(b.input_tokens);
        self.output = self.output.saturating_add(b.output_tokens);
        self.reasoning = self.reasoning.saturating_add(b.reasoning_tokens);
        self.cache_read = self.cache_read.saturating_add(b.cache_read);
        self.cache_write = self.cache_write.saturating_add(b.cache_write);
        self.total_tokens = self.total_tokens.saturating_add(total_tokens);
        self.requests = self.requests.saturating_add(b.requests);
        self.cost_usd += cost_usd;
        self.unpriced_tokens = self.unpriced_tokens.saturating_add(unpriced_tokens);
    }
}

#[derive(Debug, Clone, Default)]
struct DayAgg {
    tokens: u64,
    requests: u64,
    cost_usd: f64,
}

#[derive(Debug, Clone, Default)]
struct PeriodAgg {
    total_tokens: u64,
    requests: u64,
    cost_usd: f64,
    by_runtime: BTreeMap<String, u64>,
}

impl UsageDb {
    /// 打开或创建独立用量数据库，启用 WAL 模式并初始化全部表结构。
    pub fn open(path: &Path) -> Result<Self, UsageError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(3000))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;\nPRAGMA synchronous = NORMAL;\nPRAGMA temp_store = MEMORY;",
        )?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 打开内存数据库（仅供单元测试使用）。
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, UsageError> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(Duration::from_millis(3000))?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, UsageError> {
        self.conn
            .lock()
            .map_err(|_| UsageError::Other("用量数据库互斥锁中毒".to_string()))
    }

    /// 在单个事务内幂等写入或覆盖一批 `usage_rows`，按新旧行差值同步维护 `usage_buckets`，
    /// 并可选原子更新一条 `usage_cursors` 游标记录。返回实际新增或变更的行数。
    pub fn commit_batch(
        &self,
        rows: &[UsageRow],
        cursor: Option<&FileCursor>,
    ) -> Result<usize, UsageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = commit_batch_in_tx(&tx, rows, cursor)?;
        tx.commit()?;
        Ok(changed)
    }

    /// 删除指定 `key` 的原始行并同步扣减对应分桶（若不存在则返回 `false`）。
    pub fn delete_row(&self, key: &str) -> Result<bool, UsageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_row_by_key(&tx, key)?;
        let Some(old) = existing else {
            tx.commit()?;
            return Ok(false);
        };
        tx.execute("DELETE FROM usage_rows WHERE key = ?1", params![key])?;
        apply_bucket_delta(&tx, &old, -1)?;
        tx.commit()?;
        Ok(true)
    }

    /// 从 `usage_rows` 全量重算 `usage_buckets`，用于索引修复或重建。
    pub fn rebuild_buckets(&self) -> Result<(), UsageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM usage_buckets", [])?;
        tx.execute(
            &format!(
                r#"
                INSERT INTO usage_buckets (
                    quarter, source, runtime_id, kind, model, project_path, reported,
                    requests, unknown_requests, turns,
                    input_tokens, output_tokens, reasoning_tokens,
                    cache_read, cache_write, cache_write_1h, reported_cost
                )
                SELECT
                    CASE WHEN at_ms >= 0 THEN at_ms / {QUARTER_MS}
                         ELSE (at_ms - {q_minus}) / {QUARTER_MS} END AS quarter,
                    source,
                    runtime_id,
                    kind,
                    model,
                    COALESCE(project_path, ''),
                    CASE WHEN usage_unknown = 0 AND reported_cost IS NOT NULL THEN 1 ELSE 0 END,
                    COUNT(*),
                    SUM(CASE WHEN usage_unknown != 0 THEN 1 ELSE 0 END),
                    SUM(turns),
                    SUM(CASE WHEN usage_unknown = 0 THEN input_tokens ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 THEN output_tokens ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 THEN reasoning_tokens ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 THEN cache_read ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 THEN cache_write ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 THEN cache_write_1h ELSE 0 END),
                    SUM(CASE WHEN usage_unknown = 0 AND reported_cost IS NOT NULL THEN reported_cost ELSE 0.0 END)
                FROM usage_rows
                GROUP BY
                    CASE WHEN at_ms >= 0 THEN at_ms / {QUARTER_MS}
                         ELSE (at_ms - {q_minus}) / {QUARTER_MS} END,
                    source,
                    runtime_id,
                    kind,
                    model,
                    COALESCE(project_path, ''),
                    CASE WHEN usage_unknown = 0 AND reported_cost IS NOT NULL THEN 1 ELSE 0 END
                "#,
                q_minus = QUARTER_MS - 1
            ),
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 清空指定运行时（或全部运行时）的外部日志原始行、对应分桶与文件游标。
    pub fn clear_runtime_log_data(&self, runtime_id: Option<&str>) -> Result<(), UsageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(rt) = runtime_id.map(normalize_runtime_id).filter(|s| !s.is_empty()) {
            tx.execute(
                "DELETE FROM usage_rows WHERE source = 'log' AND runtime_id = ?1",
                params![rt],
            )?;
            tx.execute(
                "DELETE FROM usage_buckets WHERE source = 'log' AND runtime_id = ?1",
                params![rt],
            )?;
            tx.execute("DELETE FROM usage_cursors WHERE runtime_id = ?1", params![rt])?;
        } else {
            tx.execute("DELETE FROM usage_rows WHERE source = 'log'", [])?;
            tx.execute("DELETE FROM usage_buckets WHERE source = 'log'", [])?;
            tx.execute("DELETE FROM usage_cursors", [])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 读取单条增量文件游标。
    pub fn get_cursor(&self, cursor_id: &str) -> Result<Option<FileCursor>, UsageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            r#"
            SELECT cursor_id, runtime_id, size_bytes, mtime_ns, offset_bytes, tail_hash, state_json, seen_at_ms
            FROM usage_cursors
            WHERE cursor_id = ?1
            "#,
            params![cursor_id],
            |row| {
                let tail_raw: Option<i64> = row.get(5)?;
                Ok(FileCursor {
                    cursor_id: row.get(0)?,
                    runtime_id: row.get(1)?,
                    size_bytes: row.get::<_, i64>(2)?.max(0) as u64,
                    mtime_ns: row.get(3)?,
                    offset_bytes: row.get::<_, i64>(4)?.max(0) as u64,
                    tail_hash: tail_raw.map(|v| v as u64),
                    state_json: row.get(6)?,
                    seen_at_ms: row.get(7)?,
                })
            },
        )
        .optional()
        .map_err(UsageError::from)
    }

    /// 持久化用户用量设置。
    pub fn save_settings(&self, settings: &UsageSettings) -> Result<(), UsageError> {
        let mut normalized = settings.clone();
        normalized.disabled_runtimes = normalized
            .disabled_runtimes
            .into_iter()
            .map(|r| normalize_runtime_id(&r))
            .filter(|r| !r.is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut norm_custom = HashMap::new();
        for (rt, paths) in normalized.custom_paths {
            let key = normalize_runtime_id(&rt);
            if key.is_empty() {
                continue;
            }
            let cleaned: Vec<String> = paths
                .into_iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            if !cleaned.is_empty() {
                norm_custom.insert(key, cleaned);
            }
        }
        normalized.custom_paths = norm_custom;

        let json = serde_json::to_string(&normalized)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO usage_settings (key, value_json) VALUES ('settings', ?1)",
            params![json],
        )?;
        Ok(())
    }

    /// 加载用户用量设置，未配置时返回默认值。
    pub fn load_settings(&self) -> Result<UsageSettings, UsageError> {
        let conn = self.lock_conn()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM usage_settings WHERE key = 'settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(text) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            None => Ok(UsageSettings::default()),
        }
    }

    /// 汇总各运行时已落库的外部日志条数与覆盖时间跨度。
    pub fn runtime_log_stats(&self) -> Result<HashMap<String, RuntimeLogDbStats>, UsageError> {
        let conn = self.lock_conn()?;
        let mut out: HashMap<String, RuntimeLogDbStats> = HashMap::new();

        {
            let mut stmt = conn.prepare(
                r#"
                SELECT runtime_id, COUNT(*), MIN(at_ms), MAX(at_ms)
                FROM usage_rows
                WHERE source = 'log'
                GROUP BY runtime_id
                "#,
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let rt: String = row.get(0)?;
                let cnt: i64 = row.get(1)?;
                let first: Option<i64> = row.get(2)?;
                let last: Option<i64> = row.get(3)?;
                let entry = out.entry(rt).or_default();
                entry.imported_requests = cnt.max(0) as u64;
                entry.first_at_ms = first;
                entry.last_at_ms = last;
            }
        }

        {
            let mut stmt = conn.prepare(
                "SELECT runtime_id, COUNT(*) FROM usage_cursors GROUP BY runtime_id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let rt: String = row.get(0)?;
                let cnt: i64 = row.get(1)?;
                out.entry(rt).or_default().cursor_count = cnt.max(0) as usize;
            }
        }

        Ok(out)
    }

    /// 查询全库最早一条记录的时间戳。
    pub fn first_recorded_at_ms(&self) -> Result<Option<i64>, UsageError> {
        let conn = self.lock_conn()?;
        let min_at: Option<i64> =
            conn.query_row("SELECT MIN(at_ms) FROM usage_rows", [], |row| row.get(0))?;
        Ok(min_at)
    }

    /// 统计总原始记录数（用于诊断与测试）。
    pub fn row_count(&self) -> Result<u64, UsageError> {
        let conn = self.lock_conn()?;
        let cnt: i64 = conn.query_row("SELECT COUNT(*) FROM usage_rows", [], |row| row.get(0))?;
        Ok(cnt.max(0) as u64)
    }

    /// 执行多维用量聚合查询：
    /// - 按 `tz_offset_minutes` 将 15 分钟分片精确投影到本地日期、星期、小时与自然周；
    /// - 按 `scope` 执行 `all` 防重合并（有日志的启用运行时用 `log` 替代 `zeroflow`，无日志回落 `zeroflow`）；
    /// - 支持 `runtime_id / model / project_path / kind` 下钻过滤与 Worktree 项目路径归并；
    /// - 同步计算顶部 30 天 Hero 摘要、四联 KPI 与微柱、自适应 `hour|day|week` 堆叠趋势、四维明细、
    ///   近 12 个月 52 周热力图以及 0–23 时节律与连续 4 小时高峰窗 `[peak_start, peak_end]`。
    pub fn query_summary(
        &self,
        query: &UsageSummaryQuery,
        project_aliases: &HashMap<String, String>,
    ) -> Result<UsageSummaryPayload, UsageError> {
        let settings = self.load_settings()?;
        let price_book = PriceBook::default_embedded();
        let now_ms = query.now_ms.unwrap_or_else(|| Utc::now().timestamp_millis());
        let tz_offset_ms = (query.tz_offset_minutes as i64) * 60_000;

        let conn = self.lock_conn()?;

        // 1. 决定每个运行时在当前 `scope` 下采用的数据源（防双计）。
        let sources_used = resolve_sources_used(&conn, query.scope, &settings)?;

        // 2. 查出在当前口径下最早的记录时间（用于 `All` 范围与 KPI 起始日期展示）。
        let first_at_ms = compute_first_at_for_sources(&conn, &sources_used)?;

        // 3. 计算本地今日与选定查询时间区间。
        let today_local_day = (now_ms + tz_offset_ms).div_euclid(DAY_MS);
        let (range_from_ms, range_to_ms) = resolve_range_bounds(
            query.range_preset,
            query.from_ms,
            query.to_ms,
            today_local_day,
            tz_offset_ms,
            first_at_ms,
        )?;

        let range_start_day = (range_from_ms + tz_offset_ms).div_euclid(DAY_MS);
        let range_end_day = (range_to_ms + tz_offset_ms).div_euclid(DAY_MS);
        let span_days = (range_end_day - range_start_day + 1).max(1) as u32;

        // Hero 近 30 天（含今日共 30 天）。
        let hero_start_day = today_local_day - 29;
        let hero_from_ms = local_day_start_utc(hero_start_day, tz_offset_ms);
        let today_end_ms = local_day_start_utc(today_local_day + 1, tz_offset_ms) - 1;

        // 12 个月热力图：从 51 周前的周一到今天（共 52 周，364~371 天）。
        let today_date = local_day_to_naive_date(today_local_day);
        let today_weekday = today_date.weekday().num_days_from_monday() as i64; // 0..=6
        let heatmap_start_day = today_local_day - today_weekday - 51 * 7;
        let heatmap_from_ms = local_day_start_utc(heatmap_start_day, tz_offset_ms);

        // 单次扫描覆盖 [min(range, hero, heatmap), max(range, today)] 的全部预聚合桶。
        let scan_from_ms = range_from_ms.min(hero_from_ms).min(heatmap_from_ms);
        let scan_to_ms = range_to_ms.max(today_end_ms);
        let scan_from_q = quarter_of(scan_from_ms);
        let scan_to_q = quarter_of(scan_to_ms);

        let buckets = load_buckets_in_quarter_range(&conn, scan_from_q, scan_to_q)?;

        // 规范化查询过滤条件。
        let filter_runtime = query
            .runtime_id
            .as_deref()
            .map(normalize_runtime_id)
            .filter(|s| !s.is_empty());
        let filter_model = query
            .model
            .as_deref()
            .map(normalize_model)
            .filter(|s| !s.is_empty());
        let filter_project = query
            .project_path
            .as_deref()
            .map(|p| resolve_project_path(p, project_aliases));
        let filter_kind = query.kind;

        // 确定趋势序列粒度。
        let granularity = if span_days <= 2 {
            SeriesGranularity::Hour
        } else if span_days <= 90 {
            SeriesGranularity::Day
        } else {
            SeriesGranularity::Week
        };

        // 聚合容器。
        let mut hero_days: HashMap<i64, DayAgg> = HashMap::new();
        let mut heatmap_days: HashMap<i64, DayAgg> = HashMap::new();
        let mut range_days: BTreeSet<i64> = BTreeSet::new();
        let mut hourly_buckets = vec![DayAgg::default(); 24];
        let mut series_map: BTreeMap<i64, PeriodAgg> = BTreeMap::new();

        let mut model_aggs: HashMap<String, DimAgg> = HashMap::new();
        let mut project_aggs: HashMap<String, DimAgg> = HashMap::new();
        let mut runtime_aggs: HashMap<String, DimAgg> = HashMap::new();
        let mut kind_aggs: HashMap<UsageKind, DimAgg> = HashMap::new();

        let mut total_input: u64 = 0;
        let mut total_output: u64 = 0;
        let mut total_reasoning: u64 = 0;
        let mut total_cache_read: u64 = 0;
        let mut total_cache_write: u64 = 0;
        let mut total_cache_write_1h: u64 = 0;
        let mut total_requests: u64 = 0;
        let mut total_unknown_requests: u64 = 0;
        let mut total_turns: u64 = 0;
        let mut total_cost_usd: f64 = 0.0;
        let mut total_unpriced_tokens: u64 = 0;
        let mut total_cache_saved_usd: f64 = 0.0;

        let range_from_q = quarter_of(range_from_ms);
        let range_to_q = quarter_of(range_to_ms);

        for b in &buckets {
            // 仅保留当前口径下为该运行时选定的数据源，杜绝双计。
            if sources_used.get(&b.runtime_id).copied() != Some(b.source) {
                continue;
            }

            let resolved_project = resolve_project_path(&b.project_path, project_aliases);

            // 计算费用与缓存节省。
            let bucket_tokens = b
                .input_tokens
                .saturating_add(b.output_tokens)
                .saturating_add(b.reasoning_tokens)
                .saturating_add(b.cache_read)
                .saturating_add(b.cache_write);

            let (cost_usd, unpriced_tokens, cache_saved_usd) = if b.reported {
                (
                    b.reported_cost.max(0.0),
                    0u64,
                    price_book.estimate_cache_saved(&b.model, b.cache_read),
                )
            } else {
                let est = price_book.compute_cost(
                    &b.model,
                    b.input_tokens,
                    b.output_tokens,
                    b.reasoning_tokens,
                    b.cache_read,
                    b.cache_write,
                    b.cache_write_1h,
                );
                (est.cost_usd, est.unpriced_tokens, est.cache_saved_usd)
            };

            let local_ms = b.quarter * QUARTER_MS + tz_offset_ms;
            let local_day = local_ms.div_euclid(DAY_MS);
            let local_hour = (local_ms.rem_euclid(DAY_MS) / 3_600_000) as usize;

            // Hero 摘要（顶部全局 30 天卡片：遵循 scope，不受工具条时间范围与下钻条件限制）。
            if local_day >= hero_start_day && local_day <= today_local_day {
                let entry = hero_days.entry(local_day).or_default();
                entry.tokens = entry.tokens.saturating_add(bucket_tokens);
                entry.requests = entry.requests.saturating_add(b.requests);
                entry.cost_usd += cost_usd;
            }

            // 应用维度下钻筛选（runtime / model / project / kind）。
            if let Some(ref rt) = filter_runtime {
                if &b.runtime_id != rt {
                    continue;
                }
            }
            if let Some(ref m) = filter_model {
                if &b.model != m {
                    continue;
                }
            }
            if let Some(ref p) = filter_project {
                if &resolved_project != p {
                    continue;
                }
            }
            if let Some(k) = filter_kind {
                if b.kind != k {
                    continue;
                }
            }

            // 近 12 个月活动热力图（遵循 scope 与下钻筛选，保持全年视图连续）。
            if local_day >= heatmap_start_day && local_day <= today_local_day {
                let entry = heatmap_days.entry(local_day).or_default();
                entry.tokens = entry.tokens.saturating_add(bucket_tokens);
                entry.requests = entry.requests.saturating_add(b.requests);
                entry.cost_usd += cost_usd;
            }

            // 选定时间区间内的统计聚合。
            if b.quarter < range_from_q || b.quarter > range_to_q {
                continue;
            }

            total_input = total_input.saturating_add(b.input_tokens);
            total_output = total_output.saturating_add(b.output_tokens);
            total_reasoning = total_reasoning.saturating_add(b.reasoning_tokens);
            total_cache_read = total_cache_read.saturating_add(b.cache_read);
            total_cache_write = total_cache_write.saturating_add(b.cache_write);
            total_cache_write_1h = total_cache_write_1h.saturating_add(b.cache_write_1h);
            total_requests = total_requests.saturating_add(b.requests);
            total_unknown_requests = total_unknown_requests.saturating_add(b.unknown_requests);
            total_turns = total_turns.saturating_add(b.turns);
            total_cost_usd += cost_usd;
            total_unpriced_tokens = total_unpriced_tokens.saturating_add(unpriced_tokens);
            total_cache_saved_usd += cache_saved_usd;

            if bucket_tokens > 0 || b.requests > 0 {
                range_days.insert(local_day);
            }

            // 24 小时节律。
            if local_hour < 24 {
                let h = &mut hourly_buckets[local_hour];
                h.tokens = h.tokens.saturating_add(bucket_tokens);
                h.requests = h.requests.saturating_add(b.requests);
                h.cost_usd += cost_usd;
            }

            // 趋势序列分桶键。
            let period_idx = match granularity {
                SeriesGranularity::Hour => local_ms.div_euclid(3_600_000),
                SeriesGranularity::Day => local_day,
                SeriesGranularity::Week => {
                    let wd = local_day_to_naive_date(local_day)
                        .weekday()
                        .num_days_from_monday() as i64;
                    local_day - wd
                }
            };
            let period = series_map.entry(period_idx).or_default();
            period.total_tokens = period.total_tokens.saturating_add(bucket_tokens);
            period.requests = period.requests.saturating_add(b.requests);
            period.cost_usd += cost_usd;
            *period.by_runtime.entry(b.runtime_id.clone()).or_insert(0) += bucket_tokens;

            // 四维明细。
            model_aggs
                .entry(b.model.clone())
                .or_default()
                .add(b, bucket_tokens, cost_usd, unpriced_tokens);
            project_aggs
                .entry(resolved_project)
                .or_default()
                .add(b, bucket_tokens, cost_usd, unpriced_tokens);
            runtime_aggs
                .entry(b.runtime_id.clone())
                .or_default()
                .add(b, bucket_tokens, cost_usd, unpriced_tokens);
            kind_aggs
                .entry(b.kind)
                .or_default()
                .add(b, bucket_tokens, cost_usd, unpriced_tokens);
        }

        let total_tokens = total_input
            .saturating_add(total_output)
            .saturating_add(total_reasoning)
            .saturating_add(total_cache_read)
            .saturating_add(total_cache_write);
        let cache_share = if total_tokens > 0 {
            (total_cache_read as f64) / (total_tokens as f64)
        } else {
            0.0
        };

        // 构造 Hero 30 天数组。
        let mut daily_30d = Vec::with_capacity(30);
        let mut last_30d_tokens: u64 = 0;
        let mut last_30d_cost_usd: f64 = 0.0;
        let mut today_tokens: u64 = 0;
        let mut today_cost_usd: f64 = 0.0;
        for d in hero_start_day..=today_local_day {
            let agg = hero_days.get(&d).cloned().unwrap_or_default();
            let is_today = d == today_local_day;
            if is_today {
                today_tokens = agg.tokens;
                today_cost_usd = agg.cost_usd;
            }
            last_30d_tokens = last_30d_tokens.saturating_add(agg.tokens);
            last_30d_cost_usd += agg.cost_usd;
            daily_30d.push(UsageDailyMiniPoint {
                date: local_day_to_naive_date(d).format("%Y-%m-%d").to_string(),
                tokens: agg.tokens,
                cost_usd: agg.cost_usd,
                is_today,
            });
        }
        let hero = UsageHeroSummary {
            today_tokens,
            today_cost_usd,
            last_30d_tokens,
            last_30d_cost_usd,
            daily_30d,
        };

        // 构造连续无缺失的趋势序列点与 KPI 微柱点。
        let series = build_trend_series(
            granularity,
            range_from_ms,
            range_to_ms,
            tz_offset_ms,
            &series_map,
        );
        let spark: Vec<UsageSparkPoint> = series
            .points
            .iter()
            .map(|p| UsageSparkPoint {
                label: p.label.clone(),
                tokens: p.total_tokens,
                requests: p.requests,
                cost_usd: p.cost_usd,
            })
            .collect();

        // 构造各运行时汇总排序。
        let mut by_runtime_totals: Vec<UsageRuntimeTotal> = runtime_aggs
            .iter()
            .map(|(rt, agg)| UsageRuntimeTotal {
                runtime_id: rt.clone(),
                total_tokens: agg.total_tokens,
                requests: agg.requests,
                cost_usd: agg.cost_usd,
            })
            .collect();
        by_runtime_totals.sort_by(|a, b| {
            b.total_tokens
                .cmp(&a.total_tokens)
                .then_with(|| a.runtime_id.cmp(&b.runtime_id))
        });

        // 构造四维明细排行。
        let breakdowns = UsageBreakdowns {
            models: finalize_breakdown(model_aggs, total_tokens, |id| id.to_string()),
            projects: finalize_breakdown(project_aggs, total_tokens, project_leaf_label),
            runtimes: finalize_breakdown(runtime_aggs, total_tokens, |id| id.to_string()),
            kinds: finalize_breakdown(
                kind_aggs
                    .into_iter()
                    .map(|(k, v)| (k.as_str().to_string(), v))
                    .collect(),
                total_tokens,
                |id| id.to_string(),
            ),
        };

        // 构造近 12 个月 52 周热力图（5 阶分位数分级）。
        let activity_12m =
            build_activity_12m(heatmap_start_day, today_local_day, &heatmap_days);

        // 构造 24 小时分布与连续 4 小时高峰窗。
        let hourly = build_hourly_distribution(&hourly_buckets);

        Ok(UsageSummaryPayload {
            hero,
            range: UsageRangeInfo {
                preset: query.range_preset,
                from_ms: range_from_ms,
                to_ms: range_to_ms,
                first_at_ms,
                prices_as_of: price_book.as_of.clone(),
            },
            totals: UsageTotals {
                input: total_input,
                output: total_output,
                reasoning: total_reasoning,
                cache_read: total_cache_read,
                cache_write: total_cache_write,
                cache_write_1h: total_cache_write_1h,
                total_tokens,
                requests: total_requests,
                unknown_requests: total_unknown_requests,
                turns: total_turns,
                cost_usd: total_cost_usd,
                unpriced_tokens: total_unpriced_tokens,
                cache_saved_usd: total_cache_saved_usd,
                cache_share,
                active_days: range_days.len() as u32,
                span_days,
            },
            spark,
            series,
            by_runtime_totals,
            breakdowns,
            activity_12m,
            hourly,
            sources_used,
        })
    }

    /// 按当前筛选口径导出 CSV 报表文本（按本地日期 × 运行时 × 来源 × 类型 × 模型 × 项目聚合）。
    pub fn export_csv(
        &self,
        query: &UsageSummaryQuery,
        project_aliases: &HashMap<String, String>,
    ) -> Result<String, UsageError> {
        let settings = self.load_settings()?;
        let price_book = PriceBook::default_embedded();
        let now_ms = query.now_ms.unwrap_or_else(|| Utc::now().timestamp_millis());
        let tz_offset_ms = (query.tz_offset_minutes as i64) * 60_000;
        let conn = self.lock_conn()?;
        let sources_used = resolve_sources_used(&conn, query.scope, &settings)?;
        let first_at_ms = compute_first_at_for_sources(&conn, &sources_used)?;
        let today_local_day = (now_ms + tz_offset_ms).div_euclid(DAY_MS);
        let (range_from_ms, range_to_ms) = resolve_range_bounds(
            query.range_preset,
            query.from_ms,
            query.to_ms,
            today_local_day,
            tz_offset_ms,
            first_at_ms,
        )?;
        let buckets = load_buckets_in_quarter_range(
            &conn,
            quarter_of(range_from_ms),
            quarter_of(range_to_ms),
        )?;

        let filter_runtime = query
            .runtime_id
            .as_deref()
            .map(normalize_runtime_id)
            .filter(|s| !s.is_empty());
        let filter_model = query
            .model
            .as_deref()
            .map(normalize_model)
            .filter(|s| !s.is_empty());
        let filter_project = query
            .project_path
            .as_deref()
            .map(|p| resolve_project_path(p, project_aliases));
        let filter_kind = query.kind;

        #[derive(Default)]
        struct CsvRowAgg {
            requests: u64,
            unknown_requests: u64,
            turns: u64,
            input: u64,
            output: u64,
            reasoning: u64,
            cache_read: u64,
            cache_write: u64,
            total_tokens: u64,
            cost_usd: f64,
            cache_saved_usd: f64,
        }

        let mut grouped: BTreeMap<(String, String, String, String, String, String), CsvRowAgg> =
            BTreeMap::new();

        for b in &buckets {
            if sources_used.get(&b.runtime_id).copied() != Some(b.source) {
                continue;
            }
            let resolved_project = resolve_project_path(&b.project_path, project_aliases);
            if let Some(ref rt) = filter_runtime {
                if &b.runtime_id != rt {
                    continue;
                }
            }
            if let Some(ref m) = filter_model {
                if &b.model != m {
                    continue;
                }
            }
            if let Some(ref p) = filter_project {
                if &resolved_project != p {
                    continue;
                }
            }
            if let Some(k) = filter_kind {
                if b.kind != k {
                    continue;
                }
            }

            let local_day = (b.quarter * QUARTER_MS + tz_offset_ms).div_euclid(DAY_MS);
            let date_str = local_day_to_naive_date(local_day)
                .format("%Y-%m-%d")
                .to_string();
            let total_tokens = b
                .input_tokens
                .saturating_add(b.output_tokens)
                .saturating_add(b.reasoning_tokens)
                .saturating_add(b.cache_read)
                .saturating_add(b.cache_write);
            let (cost_usd, cache_saved_usd) = if b.reported {
                (
                    b.reported_cost.max(0.0),
                    price_book.estimate_cache_saved(&b.model, b.cache_read),
                )
            } else {
                let est = price_book.compute_cost(
                    &b.model,
                    b.input_tokens,
                    b.output_tokens,
                    b.reasoning_tokens,
                    b.cache_read,
                    b.cache_write,
                    b.cache_write_1h,
                );
                (est.cost_usd, est.cache_saved_usd)
            };

            let key = (
                date_str,
                b.runtime_id.clone(),
                b.source.as_str().to_string(),
                b.kind.as_str().to_string(),
                b.model.clone(),
                resolved_project,
            );
            let agg = grouped.entry(key).or_default();
            agg.requests = agg.requests.saturating_add(b.requests);
            agg.unknown_requests = agg.unknown_requests.saturating_add(b.unknown_requests);
            agg.turns = agg.turns.saturating_add(b.turns);
            agg.input = agg.input.saturating_add(b.input_tokens);
            agg.output = agg.output.saturating_add(b.output_tokens);
            agg.reasoning = agg.reasoning.saturating_add(b.reasoning_tokens);
            agg.cache_read = agg.cache_read.saturating_add(b.cache_read);
            agg.cache_write = agg.cache_write.saturating_add(b.cache_write);
            agg.total_tokens = agg.total_tokens.saturating_add(total_tokens);
            agg.cost_usd += cost_usd;
            agg.cache_saved_usd += cache_saved_usd;
        }

        let mut out = String::from(
            "date,runtime_id,source,kind,model,project_path,requests,unknown_requests,turns,input_tokens,output_tokens,reasoning_tokens,cache_read,cache_write,total_tokens,cost_usd,cache_saved_usd\n",
        );
        for ((date, rt, src, kind, model, project), agg) in grouped {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.6},{:.6}\n",
                csv_escape(&date),
                csv_escape(&rt),
                csv_escape(&src),
                csv_escape(&kind),
                csv_escape(&model),
                csv_escape(&project),
                agg.requests,
                agg.unknown_requests,
                agg.turns,
                agg.input,
                agg.output,
                agg.reasoning,
                agg.cache_read,
                agg.cache_write,
                agg.total_tokens,
                agg.cost_usd,
                agg.cache_saved_usd,
            ));
        }
        Ok(out)
    }

    /// 按当前筛选口径导出格式化 JSON 报表文本。
    pub fn export_json(
        &self,
        query: &UsageSummaryQuery,
        project_aliases: &HashMap<String, String>,
    ) -> Result<String, UsageError> {
        let summary = self.query_summary(query, project_aliases)?;
        Ok(serde_json::to_string_pretty(&summary)?)
    }
}

fn commit_batch_in_tx(
    tx: &Transaction<'_>,
    rows: &[UsageRow],
    cursor: Option<&FileCursor>,
) -> Result<usize, UsageError> {
    // 若批次内包含相同 key，仅保留最后一条以减少重复写与桶抖动。
    let mut deduped: HashMap<&str, UsageRow> = HashMap::with_capacity(rows.len());
    for row in rows {
        let mut norm = row.clone();
        norm.runtime_id = normalize_runtime_id(&norm.runtime_id);
        norm.model = normalize_model(&norm.model);
        norm.project_path = norm
            .project_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        norm.cache_write_1h = norm.cache_write_1h.min(norm.cache_write);
        if let Some(c) = norm.reported_cost {
            if !c.is_finite() || c < 0.0 {
                norm.reported_cost = None;
            }
        }
        deduped.insert(row.key.as_str(), norm);
    }

    let mut changed = 0usize;
    for new_row in deduped.values() {
        let existing = load_row_by_key(tx, &new_row.key)?;
        if existing.as_ref() == Some(new_row) {
            continue;
        }
        if let Some(old_row) = existing {
            apply_bucket_delta(tx, &old_row, -1)?;
        }
        tx.execute(
            r#"
            INSERT OR REPLACE INTO usage_rows (
                key, source, runtime_id, kind, session_id, project_path, model, at_ms,
                input_tokens, output_tokens, reasoning_tokens,
                cache_read, cache_write, cache_write_1h, turns, reported_cost, usage_unknown
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
            "#,
            params![
                new_row.key,
                new_row.source.as_str(),
                new_row.runtime_id,
                new_row.kind.as_str(),
                new_row.session_id,
                new_row.project_path,
                new_row.model,
                new_row.at_ms,
                new_row.input_tokens as i64,
                new_row.output_tokens as i64,
                new_row.reasoning_tokens as i64,
                new_row.cache_read as i64,
                new_row.cache_write as i64,
                new_row.cache_write_1h as i64,
                new_row.turns as i64,
                new_row.reported_cost,
                if new_row.usage_unknown { 1i64 } else { 0i64 },
            ],
        )?;
        apply_bucket_delta(tx, new_row, 1)?;
        changed += 1;
    }

    if let Some(c) = cursor {
        let rt = normalize_runtime_id(&c.runtime_id);
        tx.execute(
            r#"
            INSERT OR REPLACE INTO usage_cursors (
                cursor_id, runtime_id, size_bytes, mtime_ns, offset_bytes, tail_hash, state_json, seen_at_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                c.cursor_id,
                rt,
                c.size_bytes as i64,
                c.mtime_ns,
                c.offset_bytes as i64,
                c.tail_hash.map(|h| h as i64),
                c.state_json,
                c.seen_at_ms,
            ],
        )?;
    }

    Ok(changed)
}

fn load_row_by_key(tx: &Transaction<'_>, key: &str) -> Result<Option<UsageRow>, UsageError> {
    tx.query_row(
        r#"
        SELECT key, source, runtime_id, kind, session_id, project_path, model, at_ms,
               input_tokens, output_tokens, reasoning_tokens,
               cache_read, cache_write, cache_write_1h, turns, reported_cost, usage_unknown
        FROM usage_rows
        WHERE key = ?1
        "#,
        params![key],
        |row| {
            let source_raw: String = row.get(1)?;
            let kind_raw: String = row.get(3)?;
            let unknown_int: i64 = row.get(16)?;
            Ok(UsageRow {
                key: row.get(0)?,
                source: UsageSource::from_db(&source_raw),
                runtime_id: row.get(2)?,
                kind: UsageKind::from_db(&kind_raw),
                session_id: row.get(4)?,
                project_path: row.get(5)?,
                model: row.get(6)?,
                at_ms: row.get(7)?,
                input_tokens: row.get::<_, i64>(8)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(9)?.max(0) as u64,
                reasoning_tokens: row.get::<_, i64>(10)?.max(0) as u64,
                cache_read: row.get::<_, i64>(11)?.max(0) as u64,
                cache_write: row.get::<_, i64>(12)?.max(0) as u64,
                cache_write_1h: row.get::<_, i64>(13)?.max(0) as u64,
                turns: row.get::<_, i64>(14)?.max(0) as u64,
                reported_cost: row.get(15)?,
                usage_unknown: unknown_int != 0,
            })
        },
    )
    .optional()
    .map_err(UsageError::from)
}

fn apply_bucket_delta(tx: &Transaction<'_>, row: &UsageRow, sign: i64) -> Result<(), UsageError> {
    let quarter = quarter_of(row.at_ms);
    let project = row.project_path.as_deref().unwrap_or("");
    let reported: i64 = if !row.usage_unknown && row.reported_cost.is_some() {
        1
    } else {
        0
    };
    let d_req = sign;
    let d_unknown = if row.usage_unknown { sign } else { 0 };
    let d_turns = (row.turns as i64) * sign;
    let (d_in, d_out, d_reason, d_cr, d_cw, d_cw1h, d_cost) = if row.usage_unknown {
        (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0.0f64)
    } else {
        (
            (row.input_tokens as i64) * sign,
            (row.output_tokens as i64) * sign,
            (row.reasoning_tokens as i64) * sign,
            (row.cache_read as i64) * sign,
            (row.cache_write as i64) * sign,
            (row.cache_write_1h as i64) * sign,
            row.reported_cost.unwrap_or(0.0) * (sign as f64),
        )
    };

    tx.execute(
        r#"
        INSERT INTO usage_buckets (
            quarter, source, runtime_id, kind, model, project_path, reported,
            requests, unknown_requests, turns,
            input_tokens, output_tokens, reasoning_tokens,
            cache_read, cache_write, cache_write_1h, reported_cost
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
        ON CONFLICT(quarter, source, runtime_id, kind, model, project_path, reported) DO UPDATE SET
            requests = requests + excluded.requests,
            unknown_requests = unknown_requests + excluded.unknown_requests,
            turns = turns + excluded.turns,
            input_tokens = input_tokens + excluded.input_tokens,
            output_tokens = output_tokens + excluded.output_tokens,
            reasoning_tokens = reasoning_tokens + excluded.reasoning_tokens,
            cache_read = cache_read + excluded.cache_read,
            cache_write = cache_write + excluded.cache_write,
            cache_write_1h = cache_write_1h + excluded.cache_write_1h,
            reported_cost = reported_cost + excluded.reported_cost
        "#,
        params![
            quarter,
            row.source.as_str(),
            row.runtime_id,
            row.kind.as_str(),
            row.model,
            project,
            reported,
            d_req,
            d_unknown,
            d_turns,
            d_in,
            d_out,
            d_reason,
            d_cr,
            d_cw,
            d_cw1h,
            d_cost,
        ],
    )?;

    if sign < 0 {
        tx.execute(
            r#"
            DELETE FROM usage_buckets
            WHERE quarter = ?1 AND source = ?2 AND runtime_id = ?3
              AND kind = ?4 AND model = ?5 AND project_path = ?6 AND reported = ?7
              AND requests <= 0
            "#,
            params![
                quarter,
                row.source.as_str(),
                row.runtime_id,
                row.kind.as_str(),
                row.model,
                project,
                reported,
            ],
        )?;
    }

    Ok(())
}

fn resolve_sources_used(
    conn: &Connection,
    scope: UsageScope,
    settings: &UsageSettings,
) -> Result<BTreeMap<String, UsageSource>, UsageError> {
    let mut has_log: BTreeSet<String> = BTreeSet::new();
    let mut has_zf: BTreeSet<String> = BTreeSet::new();
    let mut all_runtimes: BTreeSet<String> = BTreeSet::new();

    let mut stmt =
        conn.prepare("SELECT DISTINCT source, runtime_id FROM usage_buckets WHERE requests > 0")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let src: String = row.get(0)?;
        let rt: String = row.get(1)?;
        all_runtimes.insert(rt.clone());
        match UsageSource::from_db(&src) {
            UsageSource::Log => {
                has_log.insert(rt);
            }
            UsageSource::ZeroFlow => {
                has_zf.insert(rt);
            }
        }
    }

    let disabled: BTreeSet<String> = settings
        .disabled_runtimes
        .iter()
        .map(|s| normalize_runtime_id(s))
        .collect();

    let mut map = BTreeMap::new();
    for rt in all_runtimes {
        match scope {
            UsageScope::ZeroFlow => {
                if has_zf.contains(&rt) {
                    map.insert(rt, UsageSource::ZeroFlow);
                }
            }
            UsageScope::All => {
                let log_allowed = settings.scan_local_logs && !disabled.contains(&rt);
                if log_allowed && has_log.contains(&rt) {
                    map.insert(rt, UsageSource::Log);
                } else if has_zf.contains(&rt) {
                    map.insert(rt, UsageSource::ZeroFlow);
                }
            }
        }
    }
    Ok(map)
}

fn compute_first_at_for_sources(
    conn: &Connection,
    sources_used: &BTreeMap<String, UsageSource>,
) -> Result<Option<i64>, UsageError> {
    let mut earliest: Option<i64> = None;
    let mut stmt =
        conn.prepare("SELECT MIN(at_ms) FROM usage_rows WHERE source = ?1 AND runtime_id = ?2")?;
    for (rt, src) in sources_used {
        let v: Option<i64> = stmt.query_row(params![src.as_str(), rt], |row| row.get(0))?;
        if let Some(ts) = v {
            earliest = Some(match earliest {
                Some(cur) => cur.min(ts),
                None => ts,
            });
        }
    }
    Ok(earliest)
}

fn load_buckets_in_quarter_range(
    conn: &Connection,
    from_q: i64,
    to_q: i64,
) -> Result<Vec<BucketRecord>, UsageError> {
    let mut stmt = conn.prepare(
        r#"
        SELECT quarter, source, runtime_id, kind, model, project_path, reported,
               requests, unknown_requests, turns,
               input_tokens, output_tokens, reasoning_tokens,
               cache_read, cache_write, cache_write_1h, reported_cost
        FROM usage_buckets
        WHERE quarter >= ?1 AND quarter <= ?2 AND requests > 0
        "#,
    )?;
    let mut rows = stmt.query(params![from_q, to_q])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let src_str: String = row.get(1)?;
        let kind_str: String = row.get(3)?;
        let reported_int: i64 = row.get(6)?;
        out.push(BucketRecord {
            quarter: row.get(0)?,
            source: UsageSource::from_db(&src_str),
            runtime_id: row.get(2)?,
            kind: UsageKind::from_db(&kind_str),
            model: row.get(4)?,
            project_path: row.get(5)?,
            reported: reported_int != 0,
            requests: row.get::<_, i64>(7)?.max(0) as u64,
            unknown_requests: row.get::<_, i64>(8)?.max(0) as u64,
            turns: row.get::<_, i64>(9)?.max(0) as u64,
            input_tokens: row.get::<_, i64>(10)?.max(0) as u64,
            output_tokens: row.get::<_, i64>(11)?.max(0) as u64,
            reasoning_tokens: row.get::<_, i64>(12)?.max(0) as u64,
            cache_read: row.get::<_, i64>(13)?.max(0) as u64,
            cache_write: row.get::<_, i64>(14)?.max(0) as u64,
            cache_write_1h: row.get::<_, i64>(15)?.max(0) as u64,
            reported_cost: row.get::<_, f64>(16)?.max(0.0),
        });
    }
    Ok(out)
}

#[inline]
fn local_day_start_utc(local_day: i64, tz_offset_ms: i64) -> i64 {
    local_day * DAY_MS - tz_offset_ms
}

fn local_day_to_naive_date(local_day: i64) -> NaiveDate {
    DateTime::from_timestamp(local_day * 86_400, 0)
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch 有效"))
}

fn resolve_range_bounds(
    preset: UsageRangePreset,
    custom_from: Option<i64>,
    custom_to: Option<i64>,
    today_local_day: i64,
    tz_offset_ms: i64,
    first_at_ms: Option<i64>,
) -> Result<(i64, i64), UsageError> {
    let today_end = local_day_start_utc(today_local_day + 1, tz_offset_ms) - 1;
    let bounds = match preset {
        UsageRangePreset::Today => (local_day_start_utc(today_local_day, tz_offset_ms), today_end),
        UsageRangePreset::Last7d => (
            local_day_start_utc(today_local_day - 6, tz_offset_ms),
            today_end,
        ),
        UsageRangePreset::Last30d => (
            local_day_start_utc(today_local_day - 29, tz_offset_ms),
            today_end,
        ),
        UsageRangePreset::Last90d => (
            local_day_start_utc(today_local_day - 89, tz_offset_ms),
            today_end,
        ),
        UsageRangePreset::Last1y => (
            local_day_start_utc(today_local_day - 364, tz_offset_ms),
            today_end,
        ),
        UsageRangePreset::All => {
            let start_day = first_at_ms
                .map(|f| (f + tz_offset_ms).div_euclid(DAY_MS))
                .unwrap_or(today_local_day - 29)
                .min(today_local_day);
            (local_day_start_utc(start_day, tz_offset_ms), today_end)
        }
        UsageRangePreset::Custom => {
            let from = custom_from
                .unwrap_or_else(|| local_day_start_utc(today_local_day - 29, tz_offset_ms));
            let to = custom_to.unwrap_or(today_end);
            if from > to {
                return Err(UsageError::InvalidQuery(
                    "自定义时间范围起点不能晚于终点".to_string(),
                ));
            }
            (from, to)
        }
    };
    Ok(bounds)
}

/// 标准化路径用于前缀比较（统一分隔符为 `/` 并去除尾斜杠）。
pub(crate) fn normalize_path_for_match(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// 将 Worktree 或子目录路径归并回所属主项目路径。
pub(crate) fn resolve_project_path(raw: &str, aliases: &HashMap<String, String>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(exact) = aliases.get(trimmed) {
        return exact.clone();
    }
    let norm = normalize_path_for_match(trimmed);
    if let Some(exact) = aliases.get(&norm) {
        return exact.clone();
    }

    // 最长前缀匹配（处理子目录落盘在 worktree 或主项目内的情况）。
    let mut best: Option<(usize, &str)> = None;
    for (alias_key, target) in aliases {
        let key_norm = normalize_path_for_match(alias_key);
        if key_norm.is_empty() {
            continue;
        }
        let matches = norm == key_norm
            || (norm.len() > key_norm.len()
                && norm.starts_with(&key_norm)
                && norm.as_bytes()[key_norm.len()] == b'/');
        if matches && best.map_or(true, |(len, _)| key_norm.len() > len) {
            best = Some((key_norm.len(), target.as_str()));
        }
    }
    if let Some((_, target)) = best {
        return target.to_string();
    }

    // 通用兜底：若路径中包含 `/.zeroflow/worktrees/`，自动还原为其所属主仓库根路径。
    let slash_normalized = trimmed.replace('\\', "/");
    if let Some(idx) = slash_normalized.find("/.zeroflow/worktrees/") {
        if idx > 0 {
            return trimmed[..idx].to_string();
        }
    }

    trimmed.to_string()
}

fn build_trend_series(
    granularity: SeriesGranularity,
    range_from_ms: i64,
    range_to_ms: i64,
    tz_offset_ms: i64,
    map: &BTreeMap<i64, PeriodAgg>,
) -> UsageTrendSeries {
    let mut points = Vec::new();
    match granularity {
        SeriesGranularity::Hour => {
            let start_h = (range_from_ms + tz_offset_ms).div_euclid(3_600_000);
            let end_h = (range_to_ms + tz_offset_ms).div_euclid(3_600_000);
            for h in start_h..=end_h {
                let start_ms = h * 3_600_000 - tz_offset_ms;
                let end_ms = start_ms + 3_600_000 - 1;
                let day = h.div_euclid(24);
                let hour_of_day = h.rem_euclid(24);
                let date = local_day_to_naive_date(day);
                let key = format!("{} {:02}:00", date.format("%Y-%m-%d"), hour_of_day);
                let label = format!("{:02}:00", hour_of_day);
                let agg = map.get(&h);
                points.push(make_series_point(key, label, start_ms, end_ms, agg));
            }
        }
        SeriesGranularity::Day => {
            let start_d = (range_from_ms + tz_offset_ms).div_euclid(DAY_MS);
            let end_d = (range_to_ms + tz_offset_ms).div_euclid(DAY_MS);
            for d in start_d..=end_d {
                let start_ms = local_day_start_utc(d, tz_offset_ms);
                let end_ms = local_day_start_utc(d + 1, tz_offset_ms) - 1;
                let date = local_day_to_naive_date(d);
                let key = date.format("%Y-%m-%d").to_string();
                let label = date.format("%m/%d").to_string();
                let agg = map.get(&d);
                points.push(make_series_point(key, label, start_ms, end_ms, agg));
            }
        }
        SeriesGranularity::Week => {
            let start_d = (range_from_ms + tz_offset_ms).div_euclid(DAY_MS);
            let end_d = (range_to_ms + tz_offset_ms).div_euclid(DAY_MS);
            let start_wd = local_day_to_naive_date(start_d)
                .weekday()
                .num_days_from_monday() as i64;
            let mut week_monday = start_d - start_wd;
            while week_monday <= end_d {
                let start_ms = local_day_start_utc(week_monday, tz_offset_ms);
                let end_ms = local_day_start_utc(week_monday + 7, tz_offset_ms) - 1;
                let date = local_day_to_naive_date(week_monday);
                let key = date.format("%Y-%m-%d").to_string();
                let label = date.format("%m/%d").to_string();
                let agg = map.get(&week_monday);
                points.push(make_series_point(key, label, start_ms, end_ms, agg));
                week_monday += 7;
            }
        }
    }

    let total_periods = points.len() as u32;
    let mut active_periods = 0u32;
    let mut sum_tokens: u64 = 0;
    let mut peak_tokens: u64 = 0;
    let mut peak_label: Option<String> = None;

    for p in &points {
        sum_tokens = sum_tokens.saturating_add(p.total_tokens);
        if p.total_tokens > 0 {
            active_periods += 1;
        }
        if p.total_tokens > peak_tokens {
            peak_tokens = p.total_tokens;
            peak_label = Some(p.key.clone());
        }
    }

    let avg_tokens = if total_periods > 0 {
        (sum_tokens as f64) / (total_periods as f64)
    } else {
        0.0
    };

    UsageTrendSeries {
        granularity,
        points,
        avg_tokens,
        active_periods,
        total_periods,
        peak_label,
        peak_tokens,
    }
}

fn make_series_point(
    key: String,
    label: String,
    start_ms: i64,
    end_ms: i64,
    agg: Option<&PeriodAgg>,
) -> UsageSeriesPoint {
    match agg {
        Some(a) => UsageSeriesPoint {
            key,
            label,
            start_ms,
            end_ms,
            total_tokens: a.total_tokens,
            requests: a.requests,
            cost_usd: a.cost_usd,
            by_runtime: a.by_runtime.clone(),
        },
        None => UsageSeriesPoint {
            key,
            label,
            start_ms,
            end_ms,
            total_tokens: 0,
            requests: 0,
            cost_usd: 0.0,
            by_runtime: BTreeMap::new(),
        },
    }
}

fn finalize_breakdown<F>(
    map: HashMap<String, DimAgg>,
    grand_total: u64,
    label_fn: F,
) -> Vec<UsageBreakdownItem>
where
    F: Fn(&str) -> String,
{
    let mut items: Vec<UsageBreakdownItem> = map
        .into_iter()
        .map(|(id, agg)| {
            let label = label_fn(&id);
            let share = if grand_total > 0 {
                (agg.total_tokens as f64) / (grand_total as f64)
            } else {
                0.0
            };
            UsageBreakdownItem {
                id,
                label,
                total_tokens: agg.total_tokens,
                input: agg.input,
                output: agg.output,
                reasoning: agg.reasoning,
                cache_read: agg.cache_read,
                cache_write: agg.cache_write,
                requests: agg.requests,
                cost_usd: agg.cost_usd,
                unpriced_tokens: agg.unpriced_tokens,
                share,
            }
        })
        .collect();
    items.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

fn build_activity_12m(
    start_day: i64,
    today_day: i64,
    days_map: &HashMap<i64, DayAgg>,
) -> Vec<UsageActivityDay> {
    let mut non_zero: Vec<u64> = (start_day..=today_day)
        .filter_map(|d| days_map.get(&d).map(|a| a.tokens).filter(|&t| t > 0))
        .collect();
    non_zero.sort_unstable();

    // 采用四分位阈值映射 1..=4 热力强度等级，避免单日尖峰压扁全年色阶。
    let quantile = |q: f64| -> u64 {
        if non_zero.is_empty() {
            return 0;
        }
        let idx = ((non_zero.len() - 1) as f64 * q).round() as usize;
        non_zero[idx.min(non_zero.len() - 1)]
    };
    let q25 = quantile(0.25);
    let q50 = quantile(0.50);
    let q75 = quantile(0.75);

    let mut out = Vec::with_capacity((today_day - start_day + 1).max(0) as usize);
    for d in start_day..=today_day {
        let date = local_day_to_naive_date(d);
        let weekday = date.weekday().num_days_from_monday() as u8;
        let agg = days_map.get(&d).cloned().unwrap_or_default();
        let level = if agg.tokens == 0 {
            0
        } else if agg.tokens <= q25 {
            1
        } else if agg.tokens <= q50 {
            2
        } else if agg.tokens <= q75 {
            3
        } else {
            4
        };
        out.push(UsageActivityDay {
            date: date.format("%Y-%m-%d").to_string(),
            weekday,
            total_tokens: agg.tokens,
            requests: agg.requests,
            cost_usd: agg.cost_usd,
            level,
            is_today: d == today_day,
        });
    }
    out
}

fn build_hourly_distribution(buckets: &[DayAgg]) -> UsageHourlyDistribution {
    let total_tokens: u64 = buckets.iter().map(|b| b.tokens).sum();
    let hours: Vec<UsageHourBucket> = buckets
        .iter()
        .enumerate()
        .map(|(h, agg)| UsageHourBucket {
            hour: h as u8,
            total_tokens: agg.tokens,
            requests: agg.requests,
            cost_usd: agg.cost_usd,
            share: if total_tokens > 0 {
                (agg.tokens as f64) / (total_tokens as f64)
            } else {
                0.0
            },
        })
        .collect();

    // 在 0..=20 上滑动计算连续 4 小时窗口 [start, start + 3] 的最大消耗总和。
    let mut best_start: u8 = 0;
    let mut best_tokens: u64 = 0;
    for start in 0..=20usize {
        let window_sum: u64 = buckets[start..start + 4].iter().map(|b| b.tokens).sum();
        if window_sum > best_tokens {
            best_tokens = window_sum;
            best_start = start as u8;
        }
    }
    let peak_share = if total_tokens > 0 {
        (best_tokens as f64) / (total_tokens as f64)
    } else {
        0.0
    };

    UsageHourlyDistribution {
        hours,
        peak_start: best_start,
        peak_end: best_start + 3,
        peak_tokens: best_tokens,
        peak_share,
    }
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn sample_row(
        key: &str,
        source: UsageSource,
        runtime_id: &str,
        model: &str,
        at_ms: i64,
        input: u64,
        output: u64,
        cache_read: u64,
    ) -> UsageRow {
        UsageRow {
            key: key.to_string(),
            source,
            runtime_id: runtime_id.to_string(),
            kind: if source == UsageSource::Log {
                UsageKind::CliLog
            } else {
                UsageKind::Workflow
            },
            session_id: Some("sess-1".to_string()),
            project_path: Some("/workspace/demo".to_string()),
            model: model.to_string(),
            at_ms,
            input_tokens: input,
            output_tokens: output,
            reasoning_tokens: 0,
            cache_read,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        }
    }

    #[test]
    fn commit_batch_is_idempotent_and_updates_buckets_on_replace() {
        let db = UsageDb::open_in_memory().unwrap();
        let ts = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap().timestamp_millis();

        let r1 = sample_row("k1", UsageSource::Log, "claude-code", "claude-sonnet-4-5", ts, 1000, 200, 500);
        assert_eq!(db.commit_batch(&[r1.clone()], None).unwrap(), 1);
        // 幂等重复写入：应无变更，且桶不翻倍。
        assert_eq!(db.commit_batch(&[r1.clone()], None).unwrap(), 0);

        let q = UsageSummaryQuery {
            range_preset: UsageRangePreset::Last7d,
            now_ms: Some(ts + 3_600_000),
            ..Default::default()
        };
        let s1 = db.query_summary(&q, &HashMap::new()).unwrap();
        assert_eq!(s1.totals.input, 1000);
        assert_eq!(s1.totals.output, 200);
        assert_eq!(s1.totals.cache_read, 500);
        assert_eq!(s1.totals.requests, 1);

        // 覆盖同一 key，验证 usage_buckets 精确按差值更新。
        let mut r1_updated = r1;
        r1_updated.input_tokens = 2500;
        r1_updated.output_tokens = 600;
        assert_eq!(db.commit_batch(&[r1_updated], None).unwrap(), 1);
        let s2 = db.query_summary(&q, &HashMap::new()).unwrap();
        assert_eq!(s2.totals.input, 2500);
        assert_eq!(s2.totals.output, 600);
        assert_eq!(s2.totals.requests, 1);

        // rebuild_buckets 后结果应完全一致。
        db.rebuild_buckets().unwrap();
        let s3 = db.query_summary(&q, &HashMap::new()).unwrap();
        assert_eq!(s3.totals.total_tokens, s2.totals.total_tokens);

        // 删除该行后桶清零。
        assert!(db.delete_row("k1").unwrap());
        let s4 = db.query_summary(&q, &HashMap::new()).unwrap();
        assert_eq!(s4.totals.total_tokens, 0);
        assert_eq!(s4.totals.requests, 0);
    }

    #[test]
    fn query_summary_projects_local_timezone_days_and_hours() {
        let db = UsageDb::open_in_memory().unwrap();
        // UTC 2026-06-15 23:30:00 -> 在 UTC+8（+480 分钟）下为 2026-06-16 07:30:00。
        let ts = Utc
            .with_ymd_and_hms(2026, 6, 15, 23, 30, 0)
            .unwrap()
            .timestamp_millis();
        let row = sample_row("tz-1", UsageSource::Log, "codex", "gpt-5.3-codex", ts, 500, 100, 0);
        db.commit_batch(&[row], None).unwrap();

        // 当前时间定为 UTC 2026-06-16 04:00:00（北京时间 2026-06-16 12:00:00）。
        let now_ms = Utc
            .with_ymd_and_hms(2026, 6, 16, 4, 0, 0)
            .unwrap()
            .timestamp_millis();

        // 北京时间（+480）：记录应落入“今天”（2026-06-16）且位于 07 时桶。
        let q_utc8 = UsageSummaryQuery {
            range_preset: UsageRangePreset::Today,
            tz_offset_minutes: 480,
            now_ms: Some(now_ms),
            ..Default::default()
        };
        let sum_utc8 = db.query_summary(&q_utc8, &HashMap::new()).unwrap();
        assert_eq!(sum_utc8.totals.total_tokens, 600);
        assert_eq!(sum_utc8.hero.today_tokens, 600);
        assert_eq!(sum_utc8.hourly.hours[7].total_tokens, 600);
        assert_eq!(sum_utc8.hourly.hours[23].total_tokens, 0);
        assert_eq!(sum_utc8.series.granularity, SeriesGranularity::Hour);

        // UTC（0）：同一时间点在 UTC 处于 2026-06-15 23:30，不属于 UTC 的“今天（2026-06-16）”。
        let q_utc0 = UsageSummaryQuery {
            range_preset: UsageRangePreset::Today,
            tz_offset_minutes: 0,
            now_ms: Some(now_ms),
            ..Default::default()
        };
        let sum_utc0 = db.query_summary(&q_utc0, &HashMap::new()).unwrap();
        assert_eq!(sum_utc0.totals.total_tokens, 0);
        assert_eq!(sum_utc0.hero.today_tokens, 0);
    }

    #[test]
    fn query_summary_merges_log_over_zeroflow_in_all_scope_without_double_counting() {
        let db = UsageDb::open_in_memory().unwrap();
        let ts = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap().timestamp_millis();

        // claude-code 同时有 log（1000）与 zeroflow（800）；pi 仅有 zeroflow（500）。
        let rows = vec![
            sample_row("log-claude", UsageSource::Log, "claude-code", "claude-sonnet-4-5", ts, 1000, 0, 0),
            sample_row("zf-claude", UsageSource::ZeroFlow, "claude-code", "claude-sonnet-4-5", ts, 800, 0, 0),
            sample_row("zf-pi", UsageSource::ZeroFlow, "pi", "gpt-5", ts, 500, 0, 0),
        ];
        db.commit_batch(&rows, None).unwrap();

        let q_all = UsageSummaryQuery {
            range_preset: UsageRangePreset::Last7d,
            scope: UsageScope::All,
            now_ms: Some(ts + 1000),
            ..Default::default()
        };
        let s_all = db.query_summary(&q_all, &HashMap::new()).unwrap();
        // 仅计 log-claude (1000) + zf-pi (500) = 1500，绝不双计 zf-claude (800)。
        assert_eq!(s_all.totals.total_tokens, 1500);
        assert_eq!(s_all.sources_used.get("claude-code"), Some(&UsageSource::Log));
        assert_eq!(s_all.sources_used.get("pi"), Some(&UsageSource::ZeroFlow));

        let q_zf = UsageSummaryQuery {
            scope: UsageScope::ZeroFlow,
            ..q_all
        };
        let s_zf = db.query_summary(&q_zf, &HashMap::new()).unwrap();
        // ZeroFlow 口径仅计 zf-claude (800) + zf-pi (500) = 1300。
        assert_eq!(s_zf.totals.total_tokens, 1300);
        assert_eq!(s_zf.sources_used.get("claude-code"), Some(&UsageSource::ZeroFlow));
    }

    #[test]
    fn query_summary_computes_12m_activity_and_hourly_peak_window() {
        let db = UsageDb::open_in_memory().unwrap();
        let base_day = Utc.with_ymd_and_hms(2026, 6, 15, 0, 0, 0).unwrap();

        // 在 14、15、16、17 点写入高峰流量，其余时段写入较低流量。
        let mut rows = Vec::new();
        for h in [2u32, 9, 14, 15, 16, 17, 21] {
            let tokens = if (14..=17).contains(&h) { 10_000 } else { 500 };
            let ts = base_day.timestamp_millis() + (h as i64) * 3_600_000;
            rows.push(sample_row(
                &format!("h-{h}"),
                UsageSource::Log,
                "claude-code",
                "claude-sonnet-4-5",
                ts,
                tokens,
                0,
                0,
            ));
        }
        db.commit_batch(&rows, None).unwrap();

        let q = UsageSummaryQuery {
            range_preset: UsageRangePreset::Last30d,
            tz_offset_minutes: 0,
            now_ms: Some(base_day.timestamp_millis() + 23 * 3_600_000),
            ..Default::default()
        };
        let sum = db.query_summary(&q, &HashMap::new()).unwrap();
        assert!(sum.activity_12m.len() >= 358 && sum.activity_12m.len() <= 371);
        assert_eq!(sum.hourly.hours.len(), 24);
        assert_eq!(sum.hourly.peak_start, 14);
        assert_eq!(sum.hourly.peak_end, 17);
        assert_eq!(sum.hourly.peak_tokens, 40_000);
        assert!(sum.hourly.peak_share > 0.9);

        // 验证 CSV 与 JSON 导出正常产出内容。
        let csv = db.export_csv(&q, &HashMap::new()).unwrap();
        assert!(csv.starts_with("date,runtime_id,source,kind,model,project_path,"));
        assert!(csv.contains("claude-code"));
        let json = db.export_json(&q, &HashMap::new()).unwrap();
        assert!(json.contains("\"peak_start\": 14"));
    }

    #[test]
    fn query_summary_handles_drilldown_filters_unknown_usage_and_adaptive_granularity() {
        let db = UsageDb::open_in_memory().unwrap();
        let ts = Utc
            .with_ymd_and_hms(2026, 6, 15, 10, 0, 0)
            .unwrap()
            .timestamp_millis();

        let r_exact = sample_row(
            "exact-1",
            UsageSource::ZeroFlow,
            "claude-code",
            "claude-sonnet-4-5",
            ts,
            1000,
            200,
            300,
        );
        let mut r_unknown = sample_row(
            "unk-1",
            UsageSource::ZeroFlow,
            "claude-code",
            "claude-sonnet-4-5",
            ts + 60_000,
            9999,
            9999,
            0,
        );
        r_unknown.usage_unknown = true;
        let mut r_chat = sample_row(
            "chat-1",
            UsageSource::ZeroFlow,
            "pi",
            "gpt-5.4",
            ts + 120_000,
            400,
            100,
            0,
        );
        r_chat.kind = UsageKind::Chat;
        r_chat.project_path = Some("/workspace/other".to_string());

        db.commit_batch(&[r_exact, r_unknown, r_chat], None).unwrap();

        // 1. 验证 usage_unknown 行计入 requests 与 unknown_requests，但绝不污染精确 total_tokens。
        let q_all = UsageSummaryQuery {
            range_preset: UsageRangePreset::Last30d,
            scope: UsageScope::ZeroFlow,
            now_ms: Some(ts + 3_600_000),
            ..Default::default()
        };
        let sum = db.query_summary(&q_all, &HashMap::new()).unwrap();
        assert_eq!(sum.series.granularity, SeriesGranularity::Day);
        assert_eq!(sum.totals.requests, 3);
        assert_eq!(sum.totals.unknown_requests, 1);
        assert_eq!(sum.totals.total_tokens, 2000); // 1500 + 500，忽略 unk-1 的 19998

        // rebuild_buckets 后 usage_unknown 口径完全一致。
        db.rebuild_buckets().unwrap();
        let sum_rebuilt = db.query_summary(&q_all, &HashMap::new()).unwrap();
        assert_eq!(sum_rebuilt.totals.total_tokens, 2000);
        assert_eq!(sum_rebuilt.totals.unknown_requests, 1);

        // 2. 验证按 kind / project / model / runtime 下钻筛选，以及 1y 范围自动切换 Week 粒度。
        let q_drill = UsageSummaryQuery {
            range_preset: UsageRangePreset::Last1y,
            scope: UsageScope::ZeroFlow,
            runtime_id: Some("pi".to_string()),
            model: Some("openai/gpt-5.4-high".to_string()),
            project_path: Some("/workspace/other".to_string()),
            kind: Some(UsageKind::Chat),
            now_ms: Some(ts + 3_600_000),
            ..Default::default()
        };
        let drilled = db.query_summary(&q_drill, &HashMap::new()).unwrap();
        assert_eq!(drilled.series.granularity, SeriesGranularity::Week);
        assert_eq!(drilled.totals.total_tokens, 500);
        assert_eq!(drilled.totals.requests, 1);
        assert_eq!(drilled.hero.daily_30d.len(), 30);
    }
}
