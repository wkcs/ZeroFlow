# ZeroFlow 导航定位重构、告警迁入设置与用量统计重设计（第一阶段）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成 ZeroFlow 桌面端导航重命名（总览 / 收件箱）、将「IM 告警通知」完整迁入设置弹窗并新增「用量统计」日志源设置、构建支持本机 CLI 增量日志扫描与 ZeroFlow 全量自身记录的独立 Rust 用量引擎（`crates/zf-usage`），并在「运维与度量 → 用量」落地高密度工程用量可视化面板。

**Architecture:** 后端新增独立 workspace crate `crates/zf-usage`，采用独立 WAL 模式 SQLite 数据库（`$ZEROFLOW_HOME/usage.db`）存储请求级去重明细、15 分钟时间片预聚合桶（`QUARTER_MS = 900_000`）及外部日志增量游标，经 `zf-workbench` 统一 RPC 暴露并天然兼容本地与 SSH 远端宿主；前端按职责拆分为独立设置面板与一组纯 SVG/CSS 变量令牌化的用量图表组件，全部复用 ZeroFlow Design System v2 规范。

**Tech Stack:** Rust (`rusqlite` bundled, `zstd`, `chrono`, `serde_json`, `blake3`, `tokio`), Tauri v2, React 18, TypeScript, Vite, CSS Custom Properties (Design System v2), `lucide-react`.

## Global Constraints

- 参考规格文档：`docs/superpowers/specs/2027-01-01-navigation-and-usage-redesign.md`
- 零硬编码色值：所有图表系列色、热力阶梯色、缓存分项色必须在 `apps/desktop/src/styles/tokens.css` 同时定义亮/暗两套 CSS 语义变量，兼容全部 5 套主题。
- 排版与中文规范：最小字号 `11px`（`--zf-text-2xs`），仅用 `400 / 500 / 600` 字重，禁止斜体、全大写拉宽标签、感叹号与装饰 Emoji；全站数字必须带 `.zf-tabular`。
- 友好名称规范：所有运行时和模型显示名统一经 `apps/desktop/src/utils/runtimeDisplay.ts` 解析，原始 ID 仅作未命中兜底并在 `title` 中保留 `友好名 (原始ID)`。
- 动效与无障碍：禁止 `transition: all`；纯图标按钮必须具备 `title` 与 `aria-label`；自定义可交互控件具备 `:focus-visible` 焦点环。
- 跨平台子进程红线：Rust 侧任何子进程调用必须走 `zf_vault::proc::hidden_command` 或 `CREATE_NO_WINDOW`，严禁裸 `Command::new`。
- 文档与代码注释中不引入外部竞品名称，保持 ZeroFlow 自身技术命名一致。
- 只在本地分支提交，禁止 `git push`。

---

## 文件结构总览

### 后端（Rust）
- Modify: `Cargo.toml`（注册 workspace member & dependency `zf-usage`）
- Create: `crates/zf-usage/Cargo.toml`
- Create: `crates/zf-usage/data/prices.json`（模型单价内置表）
- Create: `crates/zf-usage/src/lib.rs`、`model.rs`、`pricing.rs`、`db.rs`、`cursor.rs`、`manager.rs`
- Create: `crates/zf-usage/src/readers/mod.rs`、`claude.rs`、`codex.rs`、`opencode.rs`、`pi.rs`、`antigravity.rs`、`codebuddy.rs`、`grok.rs`、`dsh.rs`、`qoder.rs`、`gemini.rs`、`copilot.rs`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`（捕获 `output_tokens` 与 `cache_read_tokens` 并向上暴露统一用量回调）
- Modify: `crates/zf-bot/src/executor.rs`（捕获 `AgentEvent::Usage` 并回调记录助手用量）
- Modify: `crates/zf-workbench/Cargo.toml`、`src/state.rs`、`src/service.rs`、`src/protocol.rs`、`src/copilot.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`、`apps/desktop/src-tauri/src/lib.rs`

### 前端（React / TypeScript / CSS）
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts`、`en.ts`
- Modify: `apps/desktop/src/App.tsx`、`types.ts`、`api.ts`、`preview/mockBackend.ts`
- Modify: `apps/desktop/src/views/ControlTowerView.tsx`、`ApprovalCenterView.tsx`、`OpsConsoleView.tsx`、`SettingsView.tsx`
- Modify: `apps/desktop/src/components/CommandPalette.tsx`、`SettingsModal.tsx`
- Create: `apps/desktop/src/components/config/NotificationSettingsPane.tsx`
- Create: `apps/desktop/src/components/config/UsageSettingsPane.tsx`
- Create: `apps/desktop/src/components/ops/usageFormat.ts`、`UsageHeroCards.tsx`、`UsageToolbar.tsx`、`UsageKpiGrid.tsx`、`UsageTrendChart.tsx`、`UsageBreakdownCard.tsx`、`UsageActivityHeatmap.tsx`、`UsageHourlyChart.tsx`、`UsageDashboardPane.tsx`
- Modify: `apps/desktop/src/styles/tokens.css`、`apps/desktop/src/styles/layout.css`

---

### Task 1: 导航重命名与全站文案统一

**Files:**
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts`
- Modify: `apps/desktop/src/i18n/messages/en.ts`
- Modify: `apps/desktop/src/App.tsx`
- Modify: `apps/desktop/src/views/ControlTowerView.tsx`
- Modify: `apps/desktop/src/views/ApprovalCenterView.tsx`
- Modify: `apps/desktop/src/components/CommandPalette.tsx`

**Interfaces:**
- Consumes: 现有 `useI18n` 与 `App.tsx` 导航回调（`setTab`、`openSettingsSection`、`setOpsInitialSection`）
- Produces:
  - 中文导航与页面名：`nav.tower = "总览"`、`nav.approvals = "收件箱"`、`nav.ops = "运维与度量"`
  - 英文导航与页面名：`nav.tower = "Overview"`、`nav.approvals = "Inbox"`、`nav.ops = "Operations"`
  - `CommandPalette` 扩展可选回调：`onOpenOpsSection?: (section: "health" | "usage" | "worktrees" | "audit") => void`、`onOpenSettingsSection?: (section: SettingsSection) => void`

- [ ] **Step 1: 更新中英文 i18n 词条**

修改 `apps/desktop/src/i18n/messages/zh-Hans.ts`：
```ts
"nav.tower": "总览",
"nav.approvals": "收件箱",
"nav.ops": "运维与度量",
"cmdk.towerSub": "跨项目全局工作流状态、待办与恢复",
"cmdk.approvalsSub": "AI 提问、权限审批、展开计划与产物评审",
"cmdk.opsSub": "运行健康、算力用量、Worktree 与审计演化",
"settings.tabUsage": "用量统计",
"settings.tabNotifications": "告警通知",
```
同步修改 `apps/desktop/src/i18n/messages/en.ts`：
```ts
"nav.tower": "Overview",
"nav.approvals": "Inbox",
"nav.ops": "Operations",
"cmdk.towerSub": "Cross-project workflow status and recovery",
"cmdk.approvalsSub": "Questions, permissions, plans, and reviews",
"cmdk.opsSub": "Health, usage, worktrees, and audit",
"settings.tabUsage": "Usage",
"settings.tabNotifications": "Alert Notifications",
```
检查并替换两个词典文件里所有残留的 `"运行态势"`、`"决策收件箱"`、`"工程度量"`。

- [ ] **Step 2: 更新 `ControlTowerView.tsx`、`ApprovalCenterView.tsx`、`App.tsx` 与 `CommandPalette.tsx`**

1. 在 `ControlTowerView.tsx` 中将 `<Sheet ariaLabel=...>` 与 `<SheetHeader>` 标题统一读取 `t("nav.tower")`（「总览」）。
2. 在 `ApprovalCenterView.tsx` 中将 `<Sheet ariaLabel=...>` 与 `<SheetHeader>` 标题统一读取 `t("nav.approvals")`（「收件箱」），默认 `backLabel` 改为 `"返回总览"`。
3. 在 `App.tsx` 中：
   - 将跳转收件箱时传入的 `backLabel` 改为 `"返回总览"`；
   - 将 `opsInitialSection` 类型同步更新为 `"health" | "usage" | "worktrees" | "audit"`；
   - 传给 `CommandPalette` 的直达回调支持直接打开「用量」「设置 · 告警通知」「设置 · 用量统计」。
4. 在 `CommandPalette.tsx` 中：
   - 更新 `nav-tower`、`nav-approvals`、`nav-ops` 的关键词（如 `overview 总览`、`inbox 收件箱`、`usage 用量 token`），移除 `nav-ops` 中的告警关键词；
   - 新增直达条目：`nav-usage`（标题「用量」，直达 `ops` → `usage`）、`settings-notifications`（标题「告警通知」，直达设置 `notifications`）、`settings-usage`（标题「用量统计设置」，直达设置 `usage`）。

- [ ] **Step 3: 静态检索旧文案与类型检查**

Run:
```bash
grep -rnE "运行态势|决策收件箱" apps/desktop/src/ --include="*.ts" --include="*.tsx" || true
cd apps/desktop && npx tsc --noEmit
```
Expected: 无面向用户的旧文案残留（注释可同步清理），`tsc --noEmit` 退出码为 0。

- [ ] **Step 4: Commit**

```bash
git add apps/desktop/src/i18n/ apps/desktop/src/App.tsx apps/desktop/src/views/ControlTowerView.tsx apps/desktop/src/views/ApprovalCenterView.tsx apps/desktop/src/components/CommandPalette.tsx
git commit -m "refactor(nav): 重命名总览与收件箱并更新命令面板直达入口"
```

---

### Task 2: 将「告警通知」从「运维与度量」拆入设置弹窗

**Files:**
- Create: `apps/desktop/src/components/config/NotificationSettingsPane.tsx`
- Modify: `apps/desktop/src/views/SettingsView.tsx`
- Modify: `apps/desktop/src/components/SettingsModal.tsx`
- Modify: `apps/desktop/src/views/OpsConsoleView.tsx`
- Modify: `apps/desktop/src/App.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: `api.listNotificationChannels`, `api.saveNotificationChannel`, `api.deleteNotificationChannel`, `api.testNotificationChannel`, `api.listChannelAccounts`, `api.listChannelPlugins`, `api.listRooms`, `api.listChannelContacts`
- Produces:
  - `SettingsSection = "appearance" | "usage" | "runtimes" | "prompts" | "channels" | "notifications" | "extensions"`
  - `NotificationSettingsPane({ onJumpToChannels?: () => void, onEnabledCountChange?: (count: number) => void })`
  - `OpsSection = "health" | "usage" | "worktrees" | "audit"`（彻底移除 `"notifications"`）

- [ ] **Step 1: 创建 `NotificationSettingsPane.tsx`**

将原 `OpsConsoleView.tsx` 中第 5 个分页（IM 告警通知的全部状态、拉取逻辑、列表卡片与右侧编辑器、保存/测试/删除操作）完整抽离至 `apps/desktop/src/components/config/NotificationSettingsPane.tsx`：
- 顶部横幅说明文字末尾的「管理全局 IM 账号」按钮触发 `onJumpToChannels?.()`，直接在同一设置弹窗内切换到 `channels`；
- 顶部提供「新建告警规则」按钮（当 `selectedChId !== null` 时显示）；
- 加载/保存/删除后回调 `onEnabledCountChange?.(list.filter((c) => c.enabled).length)` 更新设置侧栏徽标；
- 保持所有样式使用现有令牌（无硬编码色值、无 `transition: all`）。

- [ ] **Step 2: 扩展 `SettingsSection` 与 `SettingsModal.tsx`**

1. 在 `apps/desktop/src/views/SettingsView.tsx` 将 `SettingsSection` 更新为：
```ts
export type SettingsSection =
  | "appearance"
  | "usage"
  | "runtimes"
  | "prompts"
  | "channels"
  | "notifications"
  | "extensions";
```
2. 在 `apps/desktop/src/components/SettingsModal.tsx` 中：
   - 左侧 `navItems` 在「常规」分组下追加 `usage`（图标 `<BarChart3 size={15} strokeWidth={1.5} />`，label `t("settings.tabUsage")`）；
   - 在「集成」分组下紧邻 `channels` 之后追加 `notifications`（图标 `<Bell size={15} strokeWidth={1.5} />`，label `t("settings.tabNotifications")`，description `"通过已配置的全局 IM 账号直发工作流待审批、失败与完成等告警通知"`，badge 显示已启用告警规则数量）；
   - 右侧滚动区渲染 `section === "notifications"` → `<NotificationSettingsPane onJumpToChannels={() => setSection("channels")} onEnabledCountChange={setEnabledNotifCount} />`；
   - 为 `section === "usage"` 预留轻量加载占位（Task 6 替换为完整 `UsageSettingsPane`）。

- [ ] **Step 3: 清理 `OpsConsoleView.tsx` 并更新导航顺序**

1. `OpsSection` 改为 `"health" | "usage" | "worktrees" | "audit"`。
2. 移除 `OpsConsoleView` 中所有通知通道 state、effect、import、handler、JSX 与 `isSplitSection` 全出血分支。
3. 顶部 `opsNavItems` 顺序调整为：
   - `health`（运行健康）
   - `usage`（用量）
   - `worktrees`（Worktree）
   - `audit`（审计与演化）
4. 新增 prop `onOpenUsageSettings?: () => void`，供后续「用量」页工具条一键跳转到设置弹窗 `usage` 分区；在 `App.tsx` 中将 `onOpenUsageSettings` 接入 `openSettings("usage")`，删除已不再需要的 `onOpenChannelSettings` 传参。

- [ ] **Step 4: 类型检查与构建验证**

Run:
```bash
cd apps/desktop && npx tsc --noEmit && npm run build
```
Expected: 0 errors，产物构建成功。

- [ ] **Step 5: Commit**

```bash
git add apps/desktop/src/components/config/NotificationSettingsPane.tsx apps/desktop/src/views/SettingsView.tsx apps/desktop/src/components/SettingsModal.tsx apps/desktop/src/views/OpsConsoleView.tsx apps/desktop/src/App.tsx apps/desktop/src/styles/layout.css
git commit -m "refactor(settings): 将告警通知迁入设置弹窗并精简运维与度量分页"
```

---

### Task 3: 新建 `crates/zf-usage`——独立 SQLite 存储、15 分钟分桶与模型定价引擎（TDD）

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/zf-usage/Cargo.toml`
- Create: `crates/zf-usage/data/prices.json`
- Create: `crates/zf-usage/src/lib.rs`
- Create: `crates/zf-usage/src/model.rs`
- Create: `crates/zf-usage/src/pricing.rs`
- Create: `crates/zf-usage/src/db.rs`

**Interfaces:**
- Consumes: workspace `rusqlite`, `serde`, `serde_json`, `chrono`, `thiserror`, `blake3`, `zstd`, `tokio`
- Produces:
  - `pub const QUARTER_MS: i64 = 900_000;`
  - `UsageRow`, `UsageSource`, `UsageKind`, `UsageScope`, `FileCursor`, `UsageSettings`, `UsageSummaryQuery`, `UsageSummaryPayload`, `UsageStatusPayload`, `UsageLogSourceStatus`
  - `normalize_model(raw: &str) -> String`
  - `PriceBook::default_embedded() -> &'static PriceBook`
  - `PriceBook::compute_cost(&self, model: &str, input: u64, output: u64, reasoning: u64, cache_read: u64, cache_write: u64, cache_write_1h: u64) -> CostEstimate`
  - `UsageDb::open(path: &Path) -> Result<Self, UsageError>`
  - `UsageDb::commit_batch(&self, rows: &[UsageRow], cursor: Option<&FileCursor>) -> Result<usize, UsageError>`
  - `UsageDb::query_summary(&self, query: &UsageSummaryQuery, project_aliases: &HashMap<String, String>) -> Result<UsageSummaryPayload, UsageError>`

- [ ] **Step 1: 在根 `Cargo.toml` 注册 `crates/zf-usage` 并创建 `crates/zf-usage/Cargo.toml`**

在 `Cargo.toml` 的 `[workspace.members]` 与 `[workspace.dependencies]` 加入 `crates/zf-usage` / `zf-usage = { path = "crates/zf-usage" }`。
`crates/zf-usage/Cargo.toml` 仅复用 workspace 已有依赖：
```toml
[package]
name = "zf-usage"
version.workspace = true
edition.workspace = true
license-file.workspace = true

[dependencies]
blake3.workspace = true
chrono.workspace = true
rusqlite.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
tokio.workspace = true
zstd.workspace = true

[dev-dependencies]
tempfile.workspace = true
```

- [ ] **Step 2: 准备内置模型价目表 `crates/zf-usage/data/prices.json` 与 `pricing.rs`（先写失败单测）**

1. 构造 `crates/zf-usage/data/prices.json`，包含 `as_of`（如 `"2026-12-31"`）与主流模型家族单价（Claude 3.5/3.7/4 Sonnet/Opus/Haiku、GPT-4o/4.1/5/o3/o4-mini/codex、Gemini 2.5/3/4 Pro/Flash、DeepSeek R1/V3、Grok 3/4、Qwen3 Coder、Kimi K2、MiniMax 等，按每 token USD 存储 `input / output / cache_read / cache_write / cache_write_1h`）。
2. 在 `pricing.rs` 中先编写单元测试：
   - `normalize_model_strips_effort_and_provider_prefixes`（如 `anthropic/claude-sonnet-4-5-high` → `claude-sonnet-4-5`，`gpt-5-codex (xhigh)` → `gpt-5-codex`）
   - `compute_cost_calculates_cache_savings_and_unpriced_tokens`（验证 `cache_saved_usd = cache_read * max(0, input - cache_read)`，未知模型返回 `priced = false` 且 `unpriced_tokens = total`）
3. 运行 `cargo test -p zf-usage pricing` 确认失败，再实现 `pricing.rs` 使测试通过。

- [ ] **Step 3: 编写 `model.rs` 与 `db.rs`（先写失败单测，再实现增量桶维护与时区投影）**

在 `db.rs` 中先编写单元测试：
1. `commit_batch_is_idempotent_and_updates_buckets_on_replace`：同一 `key` 重复写入不翻倍；同一 `key` 修改 token 后 `usage_buckets` 精确按差值更新，删除行后桶清零。
2. `query_summary_projects_local_timezone_days_and_hours`：给定 UTC 23:30 的记录，在 `tz_offset_minutes = +480`（UTC+8）下正确落入次日 `07:30`（`hour = 7`）而非 UTC 当日。
3. `query_summary_merges_log_over_zeroflow_in_all_scope_without_double_counting`：同一运行时同时存在 `source = "log"` 与 `source = "zeroflow"` 行时，`scope = All` 仅计 `log`；另一无日志运行时自动计 `zeroflow`；`scope = ZeroFlow` 仅计 `zeroflow`。
4. `query_summary_computes_12m_activity_and_hourly_peak_window`：验证 52 周热力图数组、24 小时桶以及高峰 4 小时窗口计算。

实现 `db.rs`：
- 创建 `usage_rows`、`usage_buckets`（`WITHOUT ROWID`）、`usage_cursors`、`usage_settings` 四表（开启 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 3000;`）。
- 实现事务内 `commit_batch`（查旧行 → 写入新行 → 差值更新 `usage_buckets` → 更新 `usage_cursors`）。
- 实现 `rebuild_buckets`、`clear_runtime_log_data`、`query_summary`、`export_csv`、`export_json`。

- [ ] **Step 4: 运行单元测试验证通过**

Run:
```bash
cargo test -p zf-usage
```
Expected: 所有 `pricing` 与 `db` 测试全部 PASS，0 warnings。

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/zf-usage/
git commit -m "feat(usage): 新增 zf-usage 独立存储引擎、15 分钟分桶与模型定价模块"
```

---

### Task 4: `crates/zf-usage`——11 个本机 CLI 增量日志解析器与扫描调度器（TDD）

**Files:**
- Create: `crates/zf-usage/src/cursor.rs`
- Create: `crates/zf-usage/src/readers/mod.rs`
- Create: `crates/zf-usage/src/readers/claude.rs`
- Create: `crates/zf-usage/src/readers/codex.rs`
- Create: `crates/zf-usage/src/readers/opencode.rs`
- Create: `crates/zf-usage/src/readers/pi.rs`
- Create: `crates/zf-usage/src/readers/antigravity.rs`
- Create: `crates/zf-usage/src/readers/codebuddy.rs`
- Create: `crates/zf-usage/src/readers/grok.rs`
- Create: `crates/zf-usage/src/readers/dsh.rs`
- Create: `crates/zf-usage/src/readers/qoder.rs`
- Create: `crates/zf-usage/src/readers/gemini.rs`
- Create: `crates/zf-usage/src/readers/copilot.rs`
- Create: `crates/zf-usage/src/manager.rs`
- Modify: `crates/zf-usage/src/lib.rs`

**Interfaces:**
- Consumes: Task 3 的 `UsageDb`, `UsageRow`, `FileCursor`, `UsageSettings`, `normalize_model`
- Produces:
  - `trait LogReader: Send + Sync { fn runtime_id(&self) -> &'static str; fn default_locations(&self, home: &Path) -> Vec<PathBuf>; fn scan(&self, ctx: &mut ScanContext) -> Result<ReaderScanOutcome, UsageError>; }`
  - `UsageManager::open(db_path: PathBuf) -> Result<Arc<Self>, UsageError>`
  - `UsageManager::record_zeroflow_usage(&self, input: ZeroFlowUsageInput) -> Result<(), UsageError>`
  - `UsageManager::scan_now(&self, runtime_id: Option<&str>, full_rebuild: bool) -> Result<UsageStatusPayload, UsageError>`
  - `UsageManager::summary(&self, query: &UsageSummaryQuery, workspaces: &[WorkspaceMapping]) -> Result<UsageSummaryPayload, UsageError>`
  - `UsageManager::status(&self) -> UsageStatusPayload`
  - `UsageManager::save_settings(&self, settings: UsageSettings) -> Result<UsageStatusPayload, UsageError>`
  - `UsageManager::export(&self, format: ExportFormat, query: &UsageSummaryQuery, workspaces: &[WorkspaceMapping]) -> Result<String, UsageError>`

- [ ] **Step 1: 实现增量行游标工具 `cursor.rs`（含单测）**

实现：
- `file_fingerprint(path) -> (size, mtime_ns)`
- `compute_tail_hash(file, offset) -> Option<u64>`（对 `offset` 前最多 4096 字节计算 blake3 前 8 字节）
- `resolve_resume_offset(file, prev: Option<&FileCursor>) -> u64`（若文件被截断或 tail_hash 不一致则回退从 0 重读；未变化则直接跳过）
- `read_jsonl_lines_incremental(path, prev_cursor, max_bytes_guard)`（自动识别 `.zst` / `.zstd` 并用 `zstd::Decoder` 流式逐行读取，单行损坏安全跳过）。
- 编写单测覆盖：首次扫描、追加新行仅读增量、文件截断回退重读、`.zst` 压缩日志增量读取。

- [ ] **Step 2: 逐一实现 11 个只读增量日志解析器（均附合成 fixture 单元测试）**

在 `crates/zf-usage/src/readers/` 下按规格实现全部 11 个解析器：
1. `claude.rs`（`claude-code`）：扫 `$CLAUDE_CONFIG_DIR` / `~/.claude/projects/**/*.jsonl`，提取 `message.usage`（含 `cache_read_input_tokens`、`cache_creation_input_tokens`、`cache_creation.ephemeral_1h_input_tokens`），过滤 `forkedFrom` 与 `isApiErrorMessage`。
2. `codex.rs`（`codex`）：扫 `$CODEX_HOME` / `~/.codex/{sessions,archived_sessions}/**/*.jsonl(.zst)`，在 `cursor.state_json` 保存累计高水位与当前模型，对单调递增的累计用量做差值计算并忽略 fork 回放片段。
3. `opencode.rs`（`opencode`）：使用 `Connection::open_with_flags(..., OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)` + `busy_timeout(1000ms)` 查询 `opencode.db` 消息表的增量行。
4. `pi.rs`（`pi`）：扫 `$PI_CODING_AGENT_SESSION_DIR` / `$PI_CODING_AGENT_DIR` / `~/.pi/agent/sessions/**/*.jsonl`。
5. `antigravity.rs`（`antigravity`）：扫 `$AGY_APP_DATA_DIR` / `~/.gemini/antigravity/` 下只读会话库 `conversations/*.db`，缺失时回退 `brain/*/.system_generated/logs/transcript*.jsonl`。
6. `codebuddy.rs`（`codebuddy`）：扫 `$CODEBUDDY_CONFIG_DIR` / `~/.codebuddy/projects/**/*.jsonl`（含 `subagents/`），解析 `providerData.rawUsage` 与标准 `usage`。
7. `grok.rs`（`grok-build`）：扫 `$GROK_HOME` / `~/.grok/{sessions,archived_sessions}/**/updates.jsonl` 与 `agent-host/sessions/*/usage.json`（单 JSON 限 32 MiB）。
8. `dsh.rs`（`dsh`）：扫 `$DSH_HOME` / `~/.dsh/sessions/**/*.jsonl(.zstd)`，支持多帧拼接 `.zstd`。
9. `qoder.rs`（`qoder`）：扫 `$QODER_CONFIG_DIR` / `~/.qoder/projects` 与 `$QODERCN_CONFIG_DIR` / `~/.qoder-cn/projects`。
10. `gemini.rs`（`gemini`）：扫 `$GEMINI_CLI_HOME` / `~/.gemini/tmp/*/chats/session-*.json(l)`。
11. `copilot.rs`（`copilot`）：扫 `$COPILOT_HOME` / `~/.copilot/session-state/*/events.jsonl`。

每个解析器均包含至少 1 个基于 `tempfile::TempDir` 的真实格式合成样例单测，验证字段解析、去重 key 幂等性、以及第二次扫描跳过未变更文件。

- [ ] **Step 3: 实现 `manager.rs`（Worktree 归属归并 + 并发扫描保护 + 状态上报）**

- 维护运行中扫描原子标记与进度快照（`ScanProgress`）和每个运行时的 `UsageLogSourceStatus`；
- 实现 `resolve_project_alias(raw_path, workspaces)`：将工作树目录路径（包括 `.zeroflow/worktrees/...`、`worktrees/<repo>/...` 或通过已注册工作区 git worktree 前缀映射）归并回所属主项目路径，使「明细 → 项目」聚合准确；
- 支持 `full_rebuild = true` 清空指定或全部运行时的 `usage_cursors` 与 `source = 'log'` 行并重建桶表。

- [ ] **Step 4: 运行全套 `zf-usage` 单元测试**

Run:
```bash
cargo test -p zf-usage
```
Expected: 全部单元测试 PASS，0 warnings。

- [ ] **Step 5: Commit**

```bash
git add crates/zf-usage/
git commit -m "feat(usage): 实现 11 个本机 CLI 增量日志解析器与 UsageManager"
```

---

### Task 5: 接入 ZeroFlow 全量自身用量记录、后台调度与 `zf-workbench` / Tauri RPC

**Files:**
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`
- Modify: `crates/zf-bot/src/executor.rs`
- Modify: `crates/zf-workbench/Cargo.toml`
- Modify: `crates/zf-workbench/src/state.rs`
- Modify: `crates/zf-workbench/src/copilot.rs`
- Modify: `crates/zf-workbench/src/service.rs`
- Modify: `crates/zf-workbench/src/protocol.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: Task 4 的 `zf_usage::UsageManager`, `ZeroFlowUsageInput`, `UsageSummaryQuery`, `UsageSettings`, `ExportFormat`
- Produces:
  - `WorkbenchBackend::usage: Arc<zf_usage::UsageManager>`
  - 5 个本地 + 远程通用 RPC 方法：`get_usage_summary`、`get_usage_status`、`trigger_usage_scan`、`save_usage_settings`、`export_usage_data`
  - 实时广播事件：`zeroflow://usage-updated`

- [ ] **Step 1: 在 `zf-orchestrator` 与 `zf-bot` 补齐真实 Token 捕获与回调**

1. 在 `crates/zf-orchestrator/src/orchestrator.rs` 中：
   - 扩展 `RunOutcome` 与 `PlainChatRunOutcome`，新增 `output_tokens: u64`（对 `PlainChatRunOutcome`）与 `cache_read_tokens: u64`；
   - 在 `AgentEvent::Usage(u)` 两处（约第 4074 行普通对话、第 10864 行工作流/编排轮次）同步累加 `output_tokens` 与 `cache_read_tokens`；
   - 为 `Orchestrator` 新增可选用量回调 `UsageRecordedCallback`，在工作流节点、编排中枢对话、普通对话结束时触发回传（附 `kind: "workflow" | "chat"`、`runtime_id`、`model_id`、`session_id`、`project_path`、`input_tokens`、`output_tokens`、`cache_read_tokens`、`usage_unknown`）。
2. 在 `crates/zf-bot/src/executor.rs` 事件循环中补充 `Ok(AgentEvent::Usage(u))` 分支，轮次结束后回调上报（`kind: "assistant"`）。
3. 在 `crates/zf-workbench/src/copilot.rs` 两处事件循环补充 `AgentEvent::Usage(u)` 分支，轮次结束后上报（`kind: "copilot"`）。

- [ ] **Step 2: 在 `zf-workbench` 挂载 `UsageManager`、后台定时扫描与 5 个 RPC**

1. `crates/zf-workbench/Cargo.toml` 添加 `zf-usage.workspace = true`。
2. `crates/zf-workbench/src/state.rs`：
   - 在 `WorkbenchBackend` 新增字段 `pub usage: Arc<zf_usage::UsageManager>`，初始化路径为 `data_dir.join("usage.db")`；
   - 在工作区/助手/编排器创建时注入用量写入回调，写入成功后按运行时发起 1.5s 防抖增量扫描并广播 `WorkbenchEvent { event: "zeroflow://usage-updated", payload: json!({}) }`；
   - 启动后台 `tokio::spawn` 扫描任务：启动 5 秒后首次增量扫描，之后每 5 分钟定时增量扫描，每次有新入库行时广播 `zeroflow://usage-updated`。
3. `crates/zf-workbench/src/service.rs` 与 `protocol.rs`：
   - 实现 `svc_get_usage_summary`（自动拉取已注册 `workspaces` 列表及 git worktree 路径映射传入 `UsageManager::summary`）、`svc_get_usage_status`、`svc_trigger_usage_scan`、`svc_save_usage_settings`、`svc_export_usage_data`；
   - 在 `protocol.rs` 的 RPC 分发匹配中注册上述 5 个方法名，确保 SSH 远程模式透明可用。
4. `apps/desktop/src-tauri/src/commands.rs` 与 `lib.rs`：
   - 注册对应 5 个 `#[tauri::command]` 命令（按现有 `WindowBackend::Local / Remote` 路由模式实现）并加入 `tauri::generate_handler!`。

- [ ] **Step 3: 编写后端集成测试与编译检查**

Run:
```bash
cargo test -p zf-usage -p zf-workbench --lib
cargo check -p zf-orchestrator -p zf-bot -p zf-workbench -p zeroflow-desktop
```
Expected: 全部编译与测试 PASS，0 warnings，且 `grep -rn "Command::new" crates/zf-usage/` 无裸调用。

- [ ] **Step 4: Commit**

```bash
git add crates/zf-orchestrator/ crates/zf-bot/ crates/zf-workbench/ apps/desktop/src-tauri/
git commit -m "feat(workbench): 接入全量自身用量采集、后台日志扫描调度与用量 RPC"
```

---

### Task 6: 前端类型契约、API、Mock 预览数据与设置弹窗「用量统计」面板

**Files:**
- Modify: `apps/desktop/src/types.ts`
- Modify: `apps/desktop/src/api.ts`
- Modify: `apps/desktop/src/preview/mockBackend.ts`
- Create: `apps/desktop/src/components/config/UsageSettingsPane.tsx`
- Modify: `apps/desktop/src/components/SettingsModal.tsx`

**Interfaces:**
- Consumes: Task 5 的 5 个 Tauri/RPC 命令与 `zeroflow://usage-updated` 事件
- Produces:
  - TypeScript 类型：`UsageRangePreset`, `UsageScope`, `UsageSummaryQuery`, `UsageSummaryPayload`, `UsageStatusPayload`, `UsageLogSourceStatus`, `UsageSettingsInput`, `UsageBreakdownItem`
  - `api.getUsageSummary`, `api.getUsageStatus`, `api.triggerUsageScan`, `api.saveUsageSettings`, `api.exportUsageData`
  - `UsageSettingsPane({ runtimeConfigs: RuntimeView[] })`

- [ ] **Step 1: 定义前端类型与 API 封装**

1. 在 `apps/desktop/src/types.ts` 精确声明与后端序列化一一对应的用量数据结构。
2. 在 `apps/desktop/src/api.ts` 增加 5 个方法，同时支持 Tauri 桌面端调用与预览模式回落 `mockBackend`。

- [ ] **Step 2: 在 `preview/mockBackend.ts` 补齐高仿真 Mock 用量数据**

生成 365 天分布自然的模拟多运行时（`claude-code`、`codex`、`antigravity`、`opencode`、`codebuddy`、`grok-build`、`dsh`、`pi`）用量数据，涵盖：
- 真实的缓存读取占比与节省费用；
- 多模型（含少量无单价模型以检验「没有价格」展示）、多项目、多调用类型（`workflow / chat / assistant / copilot / cli_log`）；
- 支持全部筛选条件（时间范围、自定义区间、单运行时、`all` vs `zeroflow`、模型/项目/类型下钻）与 CSV/JSON 导出；
- 模拟 `getUsageStatus` / `saveUsageSettings` / `triggerUsageScan` 状态响应。

- [ ] **Step 3: 实现 `UsageSettingsPane.tsx` 并接入 `SettingsModal.tsx`**

实现 `apps/desktop/src/components/config/UsageSettingsPane.tsx`：
- 顶部主卡片：开关「扫描本机 CLI 日志」、当前扫描进度/上次同步时间提示、「立即扫描」与「重建日志索引」按钮；
- 日志源卡片列表：展示每个支持扫描的运行时（通过 `resolveRuntimeDisplayName` 展示友好名，原始 ID 置于 `title`），显示默认日志路径、发现状态 `<Badge>`、已导入请求数、覆盖日期跨度、异常错误信息、单运行时启用开关，以及可展开添加/删除的自定义日志目录列表；
- 接入 `SettingsModal.tsx` 中 `section === "usage"` 槽位，传入 `runtimeConfigs`。

- [ ] **Step 4: 类型检查与构建验证**

Run:
```bash
cd apps/desktop && npx tsc --noEmit
```
Expected: 0 errors。

- [ ] **Step 5: Commit**

```bash
git add apps/desktop/src/types.ts apps/desktop/src/api.ts apps/desktop/src/preview/mockBackend.ts apps/desktop/src/components/config/UsageSettingsPane.tsx apps/desktop/src/components/SettingsModal.tsx
git commit -m "feat(desktop): 接入用量 API 契约、预览模拟数据与设置页用量日志源配置"
```

---

### Task 7: 图表双模式语义令牌与用量格式化工具（`tokens.css` + `usageFormat.ts`）

**Files:**
- Modify: `apps/desktop/src/styles/tokens.css`
- Create: `apps/desktop/src/components/ops/usageFormat.ts`

**Interfaces:**
- Consumes: `apps/desktop/src/styles/tokens.css` 现有亮/暗双模式体系、`resolveRuntimeDisplayName`
- Produces:
  - CSS 令牌：`--zf-chart-series-1..8`、`--zf-chart-other`、`--zf-chart-cache-read/input/output/reasoning`、`--zf-chart-heat-0..4`、`--zf-chart-grid`、`--zf-chart-avg-line`、`--zf-chart-peak-band`
  - `formatCompactTokens(n: number): string`（中文 `亿 / 万`，千以下整数）
  - `formatExactNumber(n: number): string`
  - `formatUsd(amount: number | null, compact?: boolean): string`
  - `formatDateRangeText(fromMs: number, toMs: number): string`
  - `getSeriesColorVar(index: number): string`
  - `getKindDisplayLabel(kind: string): string`

- [ ] **Step 1: 在 `tokens.css` 的 `[data-mode="dark"]` 与 `[data-mode="light"]` 添加全套图表令牌**

确保每个系列色在对应亮/暗表面上具备清晰对比度且低饱和克制（不刺眼、不霓虹）：
- `[data-mode="light"]`：沉稳工程蓝、灰紫、青松、琥珀、靛灰、赤陶、苔绿、玫瑰褐；热力图 5 阶采用温润赤陶/暖橙浅到深阶梯（0 阶为表面浅灰槽）；
- `[data-mode="dark"]`：提亮明度、略降饱和度以保证深底高清晰可读；
- 同样定义 `--zf-chart-cache-read / input / output / reasoning`、`--zf-chart-grid`、`--zf-chart-avg-line`、`--zf-chart-peak-band`。

- [ ] **Step 2: 创建 `apps/desktop/src/components/ops/usageFormat.ts`**

实现以下纯函数（零外部依赖、严格边界保护）：
- `formatCompactTokens(n)`：`>= 1e8` 显示 `X.X亿`、`>= 1e4` 显示 `X.X万`（保留 1 位小数，整除省略 `.0`），`< 1e4` 千分位整数；
- `formatUsd(amount, compact)`：`null` 返回 `—`；`>= 100` 取整 `$8,654`；`>= 1` 保留 2 位 `$12.40`；`< 1` 保留 2~3 位 `$0.05`；
- `formatPercent(ratio)`：统一 1 位小数或整百分比；
- `formatDateRangeText`、`formatSingleDayCn`、`getKindDisplayLabel`（`workflow → 工作流`、`chat → 普通对话`、`assistant → 助手`、`copilot → 编排助手`、`cli_log → 本机 CLI 日志`）；
- `getSeriesColorVar(idx)`：返回 `var(--zf-chart-series-N)`；
- `downloadTextFile(filename, content, mime)`：安全触发前端导出下载。

- [ ] **Step 3: 类型检查**

Run:
```bash
cd apps/desktop && npx tsc --noEmit
```
Expected: 0 errors。

- [ ] **Step 4: Commit**

```bash
git add apps/desktop/src/styles/tokens.css apps/desktop/src/components/ops/usageFormat.ts
git commit -m "style(tokens): 新增亮暗双模式图表语义令牌与用量格式化工具"
```

---

### Task 8: 「用量」页面上半区——双摘要卡、吸顶筛选条与四联 KPI 卡

**Files:**
- Create: `apps/desktop/src/components/ops/UsageHeroCards.tsx`
- Create: `apps/desktop/src/components/ops/UsageToolbar.tsx`
- Create: `apps/desktop/src/components/ops/UsageKpiGrid.tsx`

**Interfaces:**
- Consumes: Task 6 `UsageSummaryPayload`, `FlowMetricsSummary`, `RuntimeView[]`, `FlowOverview[]`; Task 7 `usageFormat.ts`
- Produces:
  - `UsageHeroCards({ summary, metrics, flowOverviews, metricsFlowId, onChangeMetricsFlowId })`
  - `UsageToolbar({ rangePreset, customRange, onChangeRange, runtimeFilter, availableRuntimes, runtimeConfigs, scope, onChangeScope, rangeText, scanning, onRefresh, onExport, onOpenUsageSettings, activeDrilldown, onClearDrilldown })`
  - `UsageKpiGrid({ summary })`

- [ ] **Step 1: 实现 `UsageHeroCards.tsx`**

2 列等宽顶部摘要卡：
1. **左卡「用量统计」**：
   - 标题行：克制图标 + `用量统计`；
   - 左列：今日总 Token 大数字（`26px`、`600`、`.zf-tabular`，带 `title` 精确值）+ 行内标签 `今天的 token`，第二行 `近 30 天 {compact} · 约 {usd}`；
   - 右列：30 根极简圆角 SVG 柱状微图（近 30 天每日总 Token，前 29 天采用中性灰令牌，最后一天「今日」采用 `--zf-accent`，悬浮展示日期与当日用量）。
2. **右卡「工作流效率」**：
   - 标题行：克制图标 + `工作流效率` + 右侧安静 `<Select size="sm" variant="quiet">` 筛选「全部项目聚合 / 单个工作流」；
   - 左列：主指标 `一次通过率`（如 `94.2%`，无记录时显示 `—`）+ 副行 `{total_runs} 次执行 · 均耗 {avg} · 重试/返工 {retries}/{reworks}`；
   - 右列：简洁 SVG 环形进度（一次通过率）+ 最多 3 条最慢节点紧凑摘要（`node_key` + 均耗，单行截断不换行）。

- [ ] **Step 2: 实现 `UsageToolbar.tsx`**

吸顶工具条（`position: sticky; top: 0; z-index: 12`）：
- 左侧：时间分段 `今天 | 7 天 | 30 天 | 90 天 | 1 年 | 全部`（采用 `<SegmentedControl size="sm" />`）+ 自定义日期图标按钮（点击弹出日期范围输入 Popover，支持起止日期与一键应用）；
- 中部：运行时筛选 `<Select>`（全部运行时 + 列表内使用 `resolveRuntimeDisplayName` 展示友好名）+ 数据源下拉（`日志 + ZeroFlow`、`仅 ZeroFlow`）及安静图标按钮「配置日志源」（带 `title` 与 `aria-label`，点击直达设置弹窗 `usage` 分区）；
- 右侧：当前时间区间文本（`.zf-tabular`）+ 扫描状态微弱提示 + 手动刷新图标按钮 + 导出按钮（点击弹出 `导出 CSV` / `导出 JSON` 轻量菜单）；
- 第二行（仅当下钻过滤激活时渲染）：安静显示已选下钻条件（模型 / 项目 / 运行时 / 类型）与「清除筛选」按钮。

- [ ] **Step 3: 实现 `UsageKpiGrid.tsx`**

4 列等宽等高卡片网格（发丝线卡片，统一 `16px` 内边距、`14px` 圆角）：
1. **Token 卡**：右上角显示 `自 YYYY年M月D日 起`；大数 `formatCompactTokens(total_tokens)`；右下轻量 SVG 趋势微柱；底部 `每天 X · 用了 M/N 天`。
2. **请求数 卡**：右上角同上起始日期；大数 `formatCompactTokens(requests)`；右下微柱；底部 `每天 X 次 · 每次 Y token`。
3. **估算费用 卡**：大数 `formatUsd(cost_usd, true)`；右下微柱；底部 `每次请求 $X.XX` + 若 `unpriced_tokens > 0` 附安静次级文字 `· X 没有价格`。
4. **来自缓存 卡**：右上角语义绿 `--zf-ok-fg` 展示 `节省 $X,XXX`；大数缓存占比（如 `94.2%`）；中部 4 项极简色点图例（读取 / 输入 / 输出 / 推理）+ 4 色分段圆角构成条（严格按比例渲染，零渐变）；底部 `读取 X · 写入 Y`。

- [ ] **Step 4: 类型检查**

Run:
```bash
cd apps/desktop && npx tsc --noEmit
```
Expected: 0 errors。

- [ ] **Step 5: Commit**

```bash
git add apps/desktop/src/components/ops/UsageHeroCards.tsx apps/desktop/src/components/ops/UsageToolbar.tsx apps/desktop/src/components/ops/UsageKpiGrid.tsx
git commit -m "feat(usage-ui): 实现用量页顶部双摘要卡、吸顶筛选条与四联 KPI 卡片"
```

---

### Task 9: 「用量」页面核心图表区组装与样式精修

**Files:**
- Create: `apps/desktop/src/components/ops/UsageTrendChart.tsx`
- Create: `apps/desktop/src/components/ops/UsageBreakdownCard.tsx`
- Create: `apps/desktop/src/components/ops/UsageActivityHeatmap.tsx`
- Create: `apps/desktop/src/components/ops/UsageHourlyChart.tsx`
- Create: `apps/desktop/src/components/ops/UsageDashboardPane.tsx`
- Modify: `apps/desktop/src/views/OpsConsoleView.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: Task 6–8 全部数据类型、格式化工具、组件及 `api`
- Produces:
  - `UsageDashboardPane({ flowOverviews, runtimeConfigs, onOpenUsageSettings })` 挂载于 `OpsConsoleView` 的 `section === "usage"` 分区

- [ ] **Step 1: 实现 `UsageTrendChart.tsx`（周期堆叠柱状图）**

- 标题按后端返回粒度自动显示：`每小时用量` / `每日用量` / `每周用量`；
- 顶部右侧展示多运行时色点图例（友好名 + 该运行时总量），支持点击图例项聚焦/切换显隐某一运行时，并在末尾显示虚线图例 `--- 周期均值`；
- SVG 绘图区：3 条极细水平网格线（`--zf-chart-grid`）、Y 轴中文简写刻度、按运行时稳定色板堆叠的柱体（顶部圆角 `3px`）、全宽水平虚线均值标尺（`--zf-chart-avg-line`）、最高柱顶部标注精确峰值（如 `70.3亿`）；
- 交互：鼠标悬停任意柱体高亮当前列并在卡片内定位清晰浮动 Tooltip（日期区间、总量、按运行时分项、费用）；
- 底部一行沉静摘要：`最忙 {区间} · {峰值} · {总周期} 中有 {活跃周期} 有用量 · 均值 {均值}`。

- [ ] **Step 2: 实现 `UsageBreakdownCard.tsx`（四维环形明细卡）**

- 头部：左 `明细`，右 `<SegmentedControl size="sm" />` 切换 `模型 | 项目 | 运行时 | 类型`；
- 中部概览：左侧 `104×104` 空心环形 SVG 图（按 Top 5 +「其他」分段着色，悬停某段/某行双向联动高亮），右侧三行信息：总 Token 大数字（`.zf-tabular`）、`N 个模型 / 项目 / 运行时 / 类型`、`按 API 价格 $X,XXX`；
- 下方明细表：固定表头（名称 / Token / 费用 / 占比），左对齐色点+名称（模型/运行时统一用 `resolveRuntimeDisplayName` 与探测缓存映射友好名，项目显示目录末段名且 `title` 保留完整路径），右侧三列等宽数字严格右对齐；
- 默认展示前 5 项 + 聚合「其他 N 项」行，超过 5 项时底部显示「展开全部 N 项 / 收起」安静文字按钮；点击具体条目触发下钻筛选回调 `onDrilldown`。

- [ ] **Step 3: 实现 `UsageActivityHeatmap.tsx`（近 12 个月活动热力图）与 `UsageHourlyChart.tsx`（24 小时分布）**

1. `UsageActivityHeatmap.tsx`：
   - 标题 `活动` + 次级文本 `近 12 个月`，右上角 5 阶图例 `少 [0][1][2][3][4] 多`；
   - SVG 52–53 列 × 7 行方格（圆角 `3px`），左侧标注 `周一 / 周三 / 周五`，顶部按实际首周标注 `1月..12月`；
   - 仅采用 `--zf-chart-heat-0..4` 令牌着色，今日方格加细框标识；悬停显示该日日期、Token、请求数与估算费用。
2. `UsageHourlyChart.tsx`：
   - 标题 `按小时的分布` + 次级区间文本；
   - SVG 24 根柱体（`0–23` 时，X 轴稀疏标注 `00`、`06`、`12`、`18`、`23`）；
   - 在计算出的活跃高峰连续区间 `[peak_start, peak_end]` 背后绘制柔和色带（`--zf-chart-peak-band`）；悬停显示该小时累计 Token、请求数与占比。

- [ ] **Step 4: 组装 `UsageDashboardPane.tsx` 并接入 `OpsConsoleView.tsx` 与 `layout.css`**

1. `UsageDashboardPane.tsx` 负责：
   - 管理时间范围、自定义区间、运行时筛选、数据源（默认 `all`）、下钻筛选、工作流效率筛选等状态；
   - 并发请求 `api.getUsageSummary`、`api.getUsageStatus`、`api.getMetricsSummary`；
   - 订阅 `zeroflow://usage-updated` 防抖静默刷新；
   - 处理导出（调用 `api.exportUsageData` 并触发文件保存 + `toast.ok`）；
   - 无数据时呈现沉静空状态引导（含一键跳转「配置日志源」按钮）。
2. 在 `OpsConsoleView.tsx` 中用 `<UsageDashboardPane ... />` 替换原 `section === "metrics"` 块（绑定到 `section === "usage"`），并将 `OpsConsoleView` 纸页顶部容器在 `section === "usage"` 时使用 `zf-usage-container`（`max-width: 1180px`）。
3. 在 `apps/desktop/src/styles/layout.css` 追加完整的 `.zf-usage-*` 样式区块（全令牌、4px 栅格、响应式断点 `<= 1040px` 折行、严禁 `transition: all` 与硬编码色值）。

- [ ] **Step 5: 前端类型检查与生产构建验证**

Run:
```bash
cd apps/desktop && npx tsc --noEmit && npm run build
```
Expected: 0 errors，产物构建成功。

- [ ] **Step 6: Commit**

```bash
git add apps/desktop/src/components/ops/ apps/desktop/src/views/OpsConsoleView.tsx apps/desktop/src/styles/layout.css
git commit -m "feat(usage-ui): 完成用量页全量图表组件、交互下钻与双模式样式"
```

---

### Task 10: 全量回归验证、静态规范巡检与双模式浏览器实景验收

**Files:**
- Verify only（若发现细微视觉或边界瑕疵则就地修复并追加提交）

- [ ] **Step 1: 全量 Rust 测试与编译检查**

Run:
```bash
cargo test -p zf-usage -p zf-workbench --lib
cargo check -p zf-usage -p zf-orchestrator -p zf-bot -p zf-workbench -p zeroflow-desktop
```
Expected: 全部测试 PASS，编译 0 errors 0 warnings。

- [ ] **Step 2: 静态红线巡检**

Run:
```bash
grep -rn "Command::new" crates/zf-usage/ || true
grep -rnE "运行态势|决策收件箱|工程度量" apps/desktop/src/ --include="*.ts" --include="*.tsx" || true
grep -rn "transition:\s*all\|transition-all" apps/desktop/src/components/ops/ apps/desktop/src/components/config/NotificationSettingsPane.tsx apps/desktop/src/components/config/UsageSettingsPane.tsx || true
grep -rnE "#[0-9a-fA-F]{3,8}\b|rgba?\(" apps/desktop/src/components/ops/Usage*.tsx apps/desktop/src/components/config/UsageSettingsPane.tsx apps/desktop/src/components/config/NotificationSettingsPane.tsx || true
cd apps/desktop && npx tsc --noEmit && npm run build
```
Expected: 前 4 条巡检零违规命中，前端构建 0 errors。

- [ ] **Step 3: 桌面预览模式（`http://localhost:1420`）亮/暗双模式视觉与交互实景验收**

启动 `cd apps/desktop && npm run dev`，在浏览器检查以下全部项（含亮色与暗色模式、控制台零错误）：
1. 左侧栏一级导航显示「总览」「助手」「收件箱」「运维与度量」「编排工坊」「资产中心」，命令面板搜索与跳转全部正确；
2. 点击「运维与度量」确认顶部分段仅为「运行健康 | 用量 | Worktree | 审计与演化」，原告警分页已移除；
3. 打开设置弹窗确认左侧出现「常规 → 用量统计」与「集成 → 告警通知」，搜索过滤准确，在告警通知页点击「管理全局 IM 账号」可直接在弹窗内切换至「IM 通道与配对」，按 `Esc` 正常关闭；
4. 进入「运维与度量 → 用量」逐项检验：
   - 顶部双摘要卡高度齐平（左：今日 Token + 近 30 天柱图；右：工作流效率 + 通过率环 + 最慢节点）；
   - 吸顶筛选条时间段切换、自定义日期区间、运行时筛选、数据源切换（`日志 + ZeroFlow` / `仅 ZeroFlow`）、导出 CSV/JSON；
   - 四联 KPI 卡对齐，缓存卡四色构成条与节省金额显示正常；
   - 周期堆叠柱状图图例点击显隐、峰值标注、均值虚线、悬浮 Tooltip；
   - 明细卡 `模型 | 项目 | 运行时 | 类型` 切换、环形图联动、展开全部、点击行触发全页下钻与一键清除；
   - 近 12 个月活动热力图与 24 小时节律分布（含高峰带与悬浮提示）清晰可读，亮/暗双模式对比度舒适、无溢出裁切。

- [ ] **Step 4: 若验收中修复了微调项，补交最终 Commit 并确认 `git status` 干净**

```bash
git status -s
```
Expected: 工作区干净（无未跟踪临时文件）。
