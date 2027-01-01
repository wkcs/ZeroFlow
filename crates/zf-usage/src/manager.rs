//! 用量引擎顶层管理器：负责 ZeroFlow 自身记账、11 类本机 CLI 日志增量扫描调度、
//! 并发扫描防重入、Worktree 主项目归并及配置持久化。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;

use crate::db::UsageDb;
use crate::model::{
    normalize_runtime_id, ExportFormat, LogDiscoveryStatus, ScanProgress, UsageError, UsageRow,
    UsageSettings, UsageSource, UsageStatusPayload, UsageSummaryPayload, UsageSummaryQuery,
    WorkspaceMapping, ZeroFlowUsageInput, UsageLogSourceStatus,
};
use crate::pricing::normalize_model;
use crate::readers::{all_readers, resolve_home_path, LogReader, ScanContext};

static AUTO_KEY_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Default)]
struct RuntimeScanSnapshot {
    found_any: bool,
    matched_files: usize,
    last_scan_at_ms: Option<i64>,
    error: Option<String>,
}

#[derive(Debug, Default)]
struct ManagerRuntimeState {
    scan_progress: Option<ScanProgress>,
    last_scan_at_ms: Option<i64>,
    runtimes: HashMap<String, RuntimeScanSnapshot>,
}

/// 用量统计引擎统一入口（线程安全，可被 `Arc<UsageManager>` 跨异步任务共享）。
pub struct UsageManager {
    db: UsageDb,
    home: PathBuf,
    env: HashMap<String, String>,
    readers: Vec<Box<dyn LogReader>>,
    scanning: AtomicBool,
    state: Mutex<ManagerRuntimeState>,
}

/// RAII 并发扫描守护器：确保扫描结束、出错或提前返回时可靠复位扫描状态与进度。
struct ScanGuard<'a> {
    manager: &'a UsageManager,
}

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.manager.state.lock() {
            st.scan_progress = None;
        }
        self.manager.scanning.store(false, Ordering::Release);
    }
}

impl UsageManager {
    /// 打开独立用量库（如 `$ZEROFLOW_HOME/usage.db`）并初始化管理器。
    pub fn open(db_path: PathBuf) -> Result<Arc<Self>, UsageError> {
        let env: HashMap<String, String> = std::env::vars().collect();
        let home = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::open_with_env(db_path, home, env)
    }

    /// 使用指定 `home` 与环境变量快照构造管理器（便于测试隔离与远程宿主注入）。
    pub fn open_with_env(
        db_path: PathBuf,
        home: PathBuf,
        env: HashMap<String, String>,
    ) -> Result<Arc<Self>, UsageError> {
        let db = UsageDb::open(&db_path)?;
        Ok(Arc::new(Self {
            db,
            home,
            env,
            readers: all_readers(),
            scanning: AtomicBool::new(false),
            state: Mutex::new(ManagerRuntimeState::default()),
        }))
    }

    /// 返回底层数据库引用（供诊断或高级维护操作使用）。
    pub fn db(&self) -> &UsageDb {
        &self.db
    }

    /// 记录一条来自 ZeroFlow 自身执行收敛点的用量（工作流 / 普通对话 / 助手 / 编排助手）。
    pub fn record_zeroflow_usage(&self, input: ZeroFlowUsageInput) -> Result<(), UsageError> {
        let at_ms = input
            .at_ms
            .unwrap_or_else(|| Utc::now().timestamp_millis());
        let runtime_id = normalize_runtime_id(&input.runtime_id);
        let model = normalize_model(&input.model);
        let key = input
            .key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .unwrap_or_else(|| {
                let seq = AUTO_KEY_SEQ.fetch_add(1, Ordering::Relaxed);
                let sid = input.session_id.as_deref().unwrap_or("nosess");
                format!(
                    "zf:{}:{}:{}:{}:{seq}",
                    input.kind.as_str(),
                    runtime_id,
                    sid,
                    at_ms
                )
            });

        let row = UsageRow {
            key,
            source: UsageSource::ZeroFlow,
            runtime_id,
            kind: input.kind,
            session_id: input
                .session_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            project_path: input
                .project_path
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            model,
            at_ms,
            input_tokens: input.input_tokens,
            output_tokens: input.output_tokens,
            reasoning_tokens: input.reasoning_tokens,
            cache_read: input.cache_read,
            cache_write: input.cache_write,
            cache_write_1h: input.cache_write_1h.min(input.cache_write),
            turns: input.turns,
            reported_cost: input.reported_cost,
            usage_unknown: input.usage_unknown,
        };
        self.db.commit_batch(&[row], None)?;
        Ok(())
    }

    /// 触发一次本机 CLI 日志增量扫描（或当 `full_rebuild = true` 时清空日志游标后全量重建索引）。
    ///
    /// 若已有扫描正在进行，直接防重入返回当前状态快照。
    pub fn scan_now(
        &self,
        runtime_id: Option<&str>,
        full_rebuild: bool,
    ) -> Result<UsageStatusPayload, UsageError> {
        let (status, _) = self.scan_now_with_count(runtime_id, full_rebuild)?;
        Ok(status)
    }

    /// 执行扫描并额外返回本次新增/更新入库的记录总数，供上层决定是否向前端推送更新事件。
    pub fn scan_now_with_count(
        &self,
        runtime_id: Option<&str>,
        full_rebuild: bool,
    ) -> Result<(UsageStatusPayload, usize), UsageError> {
        // 并发防重入：同一时刻仅允许一个扫描任务执行。
        if self
            .scanning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok((self.status(), 0));
        }
        let _guard = ScanGuard { manager: self };

        let target_rt = runtime_id
            .map(normalize_runtime_id)
            .filter(|s| !s.is_empty());

        if full_rebuild {
            self.db.clear_runtime_log_data(target_rt.as_deref())?;
            if let Ok(mut st) = self.state.lock() {
                if let Some(ref rt) = target_rt {
                    st.runtimes.remove(rt);
                } else {
                    st.runtimes.clear();
                }
            }
        }

        let settings = self.db.load_settings()?;
        let disabled: HashSet<String> = settings
            .disabled_runtimes
            .iter()
            .map(|r| normalize_runtime_id(r))
            .collect();

        if !settings.scan_local_logs {
            if full_rebuild {
                self.db.rebuild_buckets()?;
            }
            // 早退前先释放 scanning 标记，确保返回的 payload.scanning == false。
            drop(_guard);
            return Ok((self.status(), 0));
        }

        let now_ms = Utc::now().timestamp_millis();
        let mut total_committed = 0usize;

        for reader in &self.readers {
            let rt = reader.runtime_id();
            if let Some(ref target) = target_rt {
                if target != rt {
                    continue;
                }
            }
            if disabled.contains(rt) {
                continue;
            }

            if let Ok(mut st) = self.state.lock() {
                st.scan_progress = Some(ScanProgress {
                    current_runtime: Some(rt.to_string()),
                    files_total: 0,
                    files_done: 0,
                    bytes_total: 0,
                    bytes_done: 0,
                });
            }

            let custom_paths: Vec<PathBuf> = settings
                .custom_paths
                .get(rt)
                .map(|list| {
                    list.iter()
                        .map(|raw| resolve_home_path(&self.home, raw))
                        .collect()
                })
                .unwrap_or_default();

            let progress_cb = |files_done: usize,
                               files_total: usize,
                               bytes_done: u64,
                               bytes_total: u64| {
                if let Ok(mut st) = self.state.lock() {
                    st.scan_progress = Some(ScanProgress {
                        current_runtime: Some(rt.to_string()),
                        files_total,
                        files_done,
                        bytes_total,
                        bytes_done,
                    });
                }
            };

            let mut ctx = ScanContext {
                db: &self.db,
                home: self.home.clone(),
                env: self.env.clone(),
                custom_paths,
                now_ms,
                progress_cb: Some(&progress_cb),
            };

            match reader.scan(&mut ctx) {
                Ok(outcome) => {
                    total_committed += outcome.committed_rows;
                    if let Ok(mut st) = self.state.lock() {
                        st.runtimes.insert(
                            rt.to_string(),
                            RuntimeScanSnapshot {
                                found_any: outcome.found_any,
                                matched_files: outcome.matched_files,
                                last_scan_at_ms: Some(now_ms),
                                error: if outcome.warnings.is_empty() {
                                    None
                                } else {
                                    Some(outcome.warnings.join("; "))
                                },
                            },
                        );
                    }
                }
                Err(err) => {
                    if let Ok(mut st) = self.state.lock() {
                        st.runtimes.insert(
                            rt.to_string(),
                            RuntimeScanSnapshot {
                                found_any: false,
                                matched_files: 0,
                                last_scan_at_ms: Some(now_ms),
                                error: Some(err.to_string()),
                            },
                        );
                    }
                }
            }
        }

        if full_rebuild && target_rt.is_none() {
            self.db.rebuild_buckets()?;
        }

        if let Ok(mut st) = self.state.lock() {
            st.last_scan_at_ms = Some(now_ms);
            st.scan_progress = None;
        }
        // 在构造 status 前提前释放 scanning 标记，确保返回的 payload.scanning == false。
        drop(_guard);

        Ok((self.status(), total_committed))
    }

    /// 在 Tokio 阻塞线程池中异步执行增量扫描，避免阻塞异步运行时事件循环。
    pub async fn scan_now_async(
        self: &Arc<Self>,
        runtime_id: Option<String>,
        full_rebuild: bool,
    ) -> Result<(UsageStatusPayload, usize), UsageError> {
        let mgr = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            mgr.scan_now_with_count(runtime_id.as_deref(), full_rebuild)
        })
        .await
        .map_err(|e| UsageError::Other(format!("后台用量扫描任务异常终止: {e}")))?
    }

    /// 执行多维用量聚合查询，自动将 Worktree 路径归并回所属主项目路径。
    pub fn summary(
        &self,
        query: &UsageSummaryQuery,
        workspaces: &[WorkspaceMapping],
    ) -> Result<UsageSummaryPayload, UsageError> {
        let aliases = build_project_alias_map(workspaces);
        self.db.query_summary(query, &aliases)
    }

    /// 返回当前扫描进度、全局配置与 11 个本机日志源的发现/导入状态快照。
    pub fn status(&self) -> UsageStatusPayload {
        let settings = self.db.load_settings().unwrap_or_default();
        let db_stats = self.db.runtime_log_stats().unwrap_or_default();
        let first_at_ms = self.db.first_recorded_at_ms().ok().flatten();
        let disabled: HashSet<String> = settings
            .disabled_runtimes
            .iter()
            .map(|r| normalize_runtime_id(r))
            .collect();

        let scanning = self.scanning.load(Ordering::Acquire);
        let (scan_progress, last_scan_at_ms, snapshots) = match self.state.lock() {
            Ok(st) => (
                st.scan_progress.clone(),
                st.last_scan_at_ms,
                st.runtimes.clone(),
            ),
            Err(_) => (None, None, HashMap::new()),
        };

        let mut sources = Vec::with_capacity(self.readers.len());
        for reader in &self.readers {
            let rt = reader.runtime_id();
            let rt_enabled = settings.scan_local_logs && !disabled.contains(rt);
            let default_locs = reader.default_locations(&self.home, &self.env);
            let default_paths: Vec<String> = default_locs
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            let custom_paths = settings.custom_paths.get(rt).cloned().unwrap_or_default();
            let snap = snapshots.get(rt);
            let stats = db_stats.get(rt);

            let exists_on_disk = default_locs.iter().any(|p| p.exists())
                || custom_paths
                    .iter()
                    .any(|raw| resolve_home_path(&self.home, raw).exists());

            let status = if !rt_enabled {
                LogDiscoveryStatus::Disabled
            } else if snap.and_then(|s| s.error.as_ref()).is_some() {
                LogDiscoveryStatus::Error
            } else if snap.is_some_and(|s| s.found_any)
                || stats.is_some_and(|s| s.imported_requests > 0)
                || exists_on_disk
            {
                LogDiscoveryStatus::Discovered
            } else {
                LogDiscoveryStatus::NotFound
            };

            sources.push(UsageLogSourceStatus {
                runtime_id: rt.to_string(),
                enabled: rt_enabled,
                status,
                default_paths,
                custom_paths,
                matched_files: snap
                    .map(|s| s.matched_files)
                    .unwrap_or_else(|| stats.map(|d| d.cursor_count).unwrap_or(0)),
                imported_requests: stats.map(|d| d.imported_requests).unwrap_or(0),
                first_at_ms: stats.and_then(|d| d.first_at_ms),
                last_at_ms: stats.and_then(|d| d.last_at_ms),
                last_scan_at_ms: snap.and_then(|s| s.last_scan_at_ms),
                error: snap.and_then(|s| s.error.clone()),
            });
        }

        UsageStatusPayload {
            enabled: settings.scan_local_logs,
            scanning,
            scan_progress,
            last_scan_at_ms,
            first_at_ms,
            settings,
            sources,
        }
    }

    /// 持久化用户用量设置并立即返回最新状态。
    pub fn save_settings(&self, settings: UsageSettings) -> Result<UsageStatusPayload, UsageError> {
        self.db.save_settings(&settings)?;
        Ok(self.status())
    }

    /// 按当前筛选口径与 Worktree 归并规则导出 CSV 或 JSON 报表文本。
    pub fn export(
        &self,
        format: ExportFormat,
        query: &UsageSummaryQuery,
        workspaces: &[WorkspaceMapping],
    ) -> Result<String, UsageError> {
        let aliases = build_project_alias_map(workspaces);
        match format {
            ExportFormat::Csv => self.db.export_csv(query, &aliases),
            ExportFormat::Json => self.db.export_json(query, &aliases),
        }
    }
}

/// 根据工作区及其隔离 Worktree 列表构造项目路径归并映射表。
pub fn build_project_alias_map(workspaces: &[WorkspaceMapping]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for ws in workspaces {
        let main = clean_path_str(&ws.project_path);
        if main.is_empty() {
            continue;
        }
        map.insert(main.clone(), main.clone());
        for wt in &ws.worktree_paths {
            let wt_clean = clean_path_str(wt);
            if !wt_clean.is_empty() {
                map.insert(wt_clean, main.clone());
            }
        }
    }
    map
}

fn clean_path_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = Path::new(trimmed);
    let mut s = p.to_string_lossy().to_string();
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{UsageKind, UsageRangePreset, UsageScope};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn manager_merges_worktree_paths_into_main_project_and_supports_export_and_settings() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("usage.db");
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();

        // 在模拟本机写入一份位于隔离 Worktree 子目录内的 Claude Code 日志。
        let claude_proj = home.join(".claude/projects/wt-proj");
        fs::create_dir_all(&claude_proj).unwrap();
        fs::write(
            claude_proj.join("s1.jsonl"),
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:00:00Z\",\"sessionId\":\"s1\",\"cwd\":\"/work/worktrees/ZeroFlow/feat-a/apps/desktop\",\"message\":{\"id\":\"cm1\",\"model\":\"claude-sonnet-4-5\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":1000,\"output_tokens\":200,\"cache_read_input_tokens\":3000,\"cache_creation_input_tokens\":0}}}\n",
        )
        .unwrap();

        let mgr = UsageManager::open_with_env(db_path, home, HashMap::new()).unwrap();

        // 记录一条 ZeroFlow 自身在主项目内运行的 pi 对话用量，以及一条 claude-code 自身记录（验证防双计）。
        mgr.record_zeroflow_usage(ZeroFlowUsageInput {
            key: Some("zf-pi-1".to_string()),
            runtime_id: "pi".to_string(),
            kind: UsageKind::Chat,
            session_id: Some("chat-1".to_string()),
            project_path: Some("/work/ZeroFlow".to_string()),
            model: "gpt-5.4".to_string(),
            at_ms: Some(1_781_517_660_000),
            input_tokens: 400,
            output_tokens: 100,
            reasoning_tokens: 0,
            cache_read: 0,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        })
        .unwrap();
        mgr.record_zeroflow_usage(ZeroFlowUsageInput {
            key: Some("zf-claude-dup".to_string()),
            runtime_id: "claude-code".to_string(),
            kind: UsageKind::Workflow,
            session_id: Some("wf-1".to_string()),
            project_path: Some("/work/ZeroFlow".to_string()),
            model: "claude-sonnet-4-5".to_string(),
            at_ms: Some(1_781_517_600_000),
            input_tokens: 900,
            output_tokens: 150,
            reasoning_tokens: 0,
            cache_read: 2500,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        })
        .unwrap();

        // 执行增量扫描。
        let status = mgr.scan_now(None, false).unwrap();
        assert!(status.enabled);
        assert!(!status.scanning);
        assert_eq!(status.sources.len(), 11);
        let claude_src = status
            .sources
            .iter()
            .find(|s| s.runtime_id == "claude-code")
            .unwrap();
        assert_eq!(claude_src.status, LogDiscoveryStatus::Discovered);
        assert_eq!(claude_src.imported_requests, 1);

        let workspaces = vec![WorkspaceMapping {
            project_path: "/work/ZeroFlow".to_string(),
            worktree_paths: vec!["/work/worktrees/ZeroFlow/feat-a".to_string()],
        }];
        let q = UsageSummaryQuery {
            range_preset: UsageRangePreset::All,
            scope: UsageScope::All,
            now_ms: Some(1_781_600_000_000),
            ..Default::default()
        };
        let sum = mgr.summary(&q, &workspaces).unwrap();

        // 两个来源均已归并到同一个主项目 `/work/ZeroFlow` 下。
        assert_eq!(sum.breakdowns.projects.len(), 1);
        assert_eq!(sum.breakdowns.projects[0].id, "/work/ZeroFlow");
        assert_eq!(sum.breakdowns.projects[0].label, "ZeroFlow");
        // claude-code 取 log (4200) + pi 取 zeroflow (500) = 4700，未双计 zf-claude-dup。
        assert_eq!(sum.totals.total_tokens, 4700);

        // 导出 CSV / JSON 均包含归并后的主项目路径。
        let csv = mgr.export(ExportFormat::Csv, &q, &workspaces).unwrap();
        assert!(csv.contains("/work/ZeroFlow"));
        assert!(!csv.contains("feat-a"));
        let json = mgr.export(ExportFormat::Json, &q, &workspaces).unwrap();
        assert!(json.contains("\"/work/ZeroFlow\""));

        // 关闭本机日志扫描后，claude-code 自动回落到 ZeroFlow 自身记录。
        let new_status = mgr
            .save_settings(UsageSettings {
                scan_local_logs: false,
                ..Default::default()
            })
            .unwrap();
        assert!(!new_status.enabled);
        let sum_fallback = mgr.summary(&q, &workspaces).unwrap();
        assert_eq!(
            sum_fallback.sources_used.get("claude-code"),
            Some(&UsageSource::ZeroFlow)
        );
        // zf-claude-dup (3550) + zf-pi-1 (500) = 4050
        assert_eq!(sum_fallback.totals.total_tokens, 4050);

        // 开启后测试 full_rebuild 正常重建。
        mgr.save_settings(UsageSettings::default()).unwrap();
        let rebuilt = mgr.scan_now(None, true).unwrap();
        let claude_after = rebuilt
            .sources
            .iter()
            .find(|s| s.runtime_id == "claude-code")
            .unwrap();
        assert_eq!(claude_after.imported_requests, 1);
    }

    #[tokio::test]
    async fn manager_scan_now_async_runs_on_blocking_pool() {
        let dir = TempDir::new().unwrap();
        let mgr = UsageManager::open_with_env(
            dir.path().join("usage.db"),
            dir.path().join("empty-home"),
            HashMap::new(),
        )
        .unwrap();
        let (status, committed) = mgr.scan_now_async(None, false).await.unwrap();
        assert_eq!(committed, 0);
        assert!(!status.scanning);
        assert_eq!(status.sources.len(), 11);
    }

    #[test]
    fn manager_normalizes_agy_alias_and_prevents_concurrent_reentry() {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let cid = "33333333-3333-3333-3333-333333333333";
        let tr_dir = home
            .join(".gemini/antigravity/brain")
            .join(cid)
            .join(".system_generated/logs");
        fs::create_dir_all(&tr_dir).unwrap();
        fs::write(
            tr_dir.join("transcript.jsonl"),
            "{\"step_index\":0,\"model\":\"gemini-4-neon\",\"created_at\":\"2026-06-15T10:00:00Z\",\"input_tokens\":500,\"output_tokens\":100,\"cache_read_tokens\":1000}\n",
        )
        .unwrap();

        let mgr = UsageManager::open_with_env(dir.path().join("usage.db"), home, HashMap::new())
            .unwrap();
        // ZeroFlow 插件侧上报 runtime_id = "agy"
        mgr.record_zeroflow_usage(ZeroFlowUsageInput {
            key: Some("zf-agy-1".to_string()),
            runtime_id: "agy".to_string(),
            kind: UsageKind::Workflow,
            session_id: Some(cid.to_string()),
            project_path: Some("/work/ZeroFlow".to_string()),
            model: "gemini-4-neon".to_string(),
            at_ms: Some(1_781_517_600_000),
            input_tokens: 450,
            output_tokens: 90,
            reasoning_tokens: 0,
            cache_read: 900,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        })
        .unwrap();

        mgr.scan_now(Some("agy"), false).unwrap();

        let sum = mgr
            .summary(
                &UsageSummaryQuery {
                    range_preset: UsageRangePreset::All,
                    scope: UsageScope::All,
                    now_ms: Some(1_781_600_000_000),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        // "agy" 归一化为 "antigravity"，All 口径下仅采纳 log 源（1600），不与 zeroflow 源（1440）双计。
        assert_eq!(sum.totals.total_tokens, 1600);
        assert_eq!(
            sum.sources_used.get("antigravity"),
            Some(&UsageSource::Log)
        );

        // 模拟扫描进行中，并发调用应防重入直接返回当前状态且 committed = 0。
        mgr.scanning.store(true, Ordering::SeqCst);
        let (reentry_status, reentry_count) = mgr.scan_now_with_count(None, false).unwrap();
        assert!(reentry_status.scanning);
        assert_eq!(reentry_count, 0);
        mgr.scanning.store(false, Ordering::SeqCst);
    }
}
