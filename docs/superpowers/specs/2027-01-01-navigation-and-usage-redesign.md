# ZeroFlow 导航定位重构、告警迁入设置与用量统计重设计规格（第一阶段）

**日期**：2027-01-01  
**范围**：信息架构重命名与职责收敛、告警通知迁入设置弹窗、独立用量统计引擎（`zf-usage`）与桌面端「用量」可视化面板重构  
**分期说明**：本规格覆盖第一阶段改动；工作树（Worktree）使用方式与生命周期管理体系将在第二阶段单独设计并落地。

---

## 一、背景与目标

当前 ZeroFlow 桌面端的一级导航与运维模块存在三类核心问题：

1. **命名拗口且职责重叠**：「运行态势」「决策收件箱」偏内部技术术语；「运维与度量」内同时堆叠了实时监控（运行健康）、环境资产（Worktree）、统计图表（工程度量）与系统配置（IM 告警通知），用户心智负担高。
2. **度量统计口径残缺**：现有 `node_metrics` 仅在工作流节点完成时记录基础 `input_tokens` / `output_tokens`（且经常按文本长度粗估），缺失 `cache_read`、`cache_write`、`reasoning` 分项，未纳入普通对话、编排中枢、助手与编排助手消耗，也未采集本机外部 CLI 运行时的本地会话日志。
3. **可视化层次不足**：原「工程度量」仅由 4 张静态数字砖和 2 组简单条形排行构成，缺乏时间维度的趋势分析、缓存节省拆解、多维占比明细与活动节律呈现。

本阶段目标：
- 将「决策收件箱」精简为**「收件箱」**，将「运行态势」精简为**「总览」**；
- 保留**「运维与度量」**名称，将「IM 告警通知」完整迁入独立设置弹窗 `SettingsModal`；
- 将「工程度量」升级为**「用量」**，构建支持**本机 CLI 增量日志扫描 + ZeroFlow 全量自身记录**的双源统计引擎与高信息密度、沉静克制的工程用量视图。

---

## 二、Unslop 审计与设计方向

### 2.1 设计方向（Direction）

- **Product**：面向工程师的本地与远端多智能体工作流调度、审批与算力用量观测台。
- **Character**：沉静、精密、克制（calm, exact, unhurried）。
- **World**：建筑制图桌与精密纸面仪器——中性低饱和底座托起纯净圆角纸页，依靠 `6%` 极细发丝线和浅灰静谧槽建立空间层级。
- **Moments**：将色彩与视觉丰富度仅赋予真实数据时刻——周期堆叠趋势柱图、四段式缓存构成条、多维明细环形图、近 12 个月活动热力图与 24 小时节律分布；侧栏、筛选工具条与卡片外壳保持绝对安静。
- **Signature**：贯穿全站的等宽数字标尺（`.zf-tabular`）与低饱和运行时色点图例。

### 2.2 工程与样式红线

- **零硬编码色值**：所有图表系列色、热力阶梯色、缓存分项色必须在 `apps/desktop/src/styles/tokens.css` 中同时定义亮色与暗色语义令牌，兼容全部 5 套主题。
- **排版与中文规范**：全站最小字号 `11px`（`--zf-text-2xs`），仅用 `400 / 500 / 600` 字重，禁用斜体、禁用全大写拉宽标签、禁用感叹号与装饰 Emoji，全站数字使用 `.zf-tabular` 与统一中文数字格式（如 `5.1亿`、`19.2万`、`$8,654`，悬浮提示精确值）。
- **友好名称规范**：所有展示运行时与模型名称的位置统一走 `apps/desktop/src/utils/runtimeDisplay.ts` 映射，仅未命中时回退等宽原始 ID，并在 `title` 中保留 `友好名 (原始ID)`。
- **动效与交互规范**：禁止 `transition: all`；所有纯图标按钮提供 `title` 与 `aria-label`；自定义控件具备清晰 `:focus-visible` 环。
- **跨平台进程规范**：后端若有任何子进程调用，严格使用 `zf_vault::proc::hidden_command` 或 `CREATE_NO_WINDOW`。

---

## 三、模块一：导航重命名与职责收敛

### 3.1 全站命名与职责映射

| 原名称（中文 / 英文） | 新名称（中文 / 英文） | 页面定位 |
| :--- | :--- | :--- |
| 运行态势 / Control Tower | **总览** / **Overview** | 跨项目全局工作流状态、待处理摘要、断点恢复与快速启动 |
| 决策收件箱 / Inbox | **收件箱** / **Inbox** | 需要人工介入的 AI 提问、权限审批、展开计划与产物评审 |
| 运维与度量 / Operations | **运维与度量** / **Operations**（不变） | 运行健康监控、算力用量统计、Worktree 隔离池、审计与演化 |
| 工程度量（子页） | **用量** / **Usage** | 算力消耗双源统计、费用与缓存分析、趋势与活动节律、工作流效率概览 |
| IM 告警通知（子页） | 迁入 **设置 → 告警通知** / **Alert Notifications** | 基于全局 IM 账号的事件直发推送规则配置 |

### 3.2 同步改造范围

- **国际化词条**：`apps/desktop/src/i18n/messages/zh-Hans.ts` 与 `en.ts`（`nav.tower`、`nav.approvals`、`cmdk.*`、`tower.*` 等词条同步更新，英文 `nav.tower` 改为 `"Overview"`，中文 `nav.tower` 改为 `"总览"`、`nav.approvals` 改为 `"收件箱"`）。
- **主外壳与侧栏**：`apps/desktop/src/App.tsx` 中侧栏提示、快捷键标签、从总览跳至收件箱时的返回文案改为「返回总览」。
- **页面标题与命令面板**：
  - `ControlTowerView.tsx`：`<Sheet ariaLabel="总览">` 及 `<SheetHeader>` 标题更新为「总览」。
  - `ApprovalCenterView.tsx`：`<Sheet ariaLabel="收件箱">` 及 `<SheetHeader>` 标题更新为「收件箱」。
  - `CommandPalette.tsx`：命令条目与子描述同步更新，并新增直达「用量」「设置 · 告警通知」「设置 · 用量统计」的命令入口。
  - `OpsConsoleView.tsx`：移除 `"notifications"` 分区，`OpsSection` 明确收缩为 `"health" | "usage" | "worktrees" | "audit"`（默认分区保持 `"health"`，命令面板支持一键直达 `"usage"`）；顶部分段导航顺序固定为：**`运行健康 | 用量 | Worktree | 审计与演化`**。

---

## 四、模块二：设置弹窗扩展（告警通知与用量配置）

### 4.1 设置左侧分类结构

扩展 `SettingsSection` 为：
`"appearance" | "usage" | "runtimes" | "prompts" | "channels" | "notifications" | "extensions"`

`SettingsModal.tsx` 左侧分组调整如下：
- **常规**：
  - `外观与主题`（`appearance`）
  - `用量统计`（`usage`，新增）：关键词 `usage token cost log scan cache 用量 统计 日志 扫描 缓存 价格`
- **引擎**：
  - `运行时`（`runtimes`）
  - `提示词覆写`（`prompts`）
- **集成**：
  - `IM 通道与配对`（`channels`）
  - `告警通知`（`notifications`，新增）：关键词 `alert notification webhook im push 告警 通知 推送 飞书 钉钉`
  - `系统扩展`（`extensions`）

### 4.2 `NotificationSettingsPane`（告警通知面板）

将原 `OpsConsoleView.tsx` 中第 5 个标签页完整抽离为独立组件 `apps/desktop/src/components/config/NotificationSettingsPane.tsx`：
- 顶部保留安静说明条（复用全局 IM 账号直发、不经 AI、零 Token 消耗），右侧「管理全局 IM 账号」按钮直接调用回调 `onJumpToChannels()`，在同一设置弹窗内切换至 `channels` 分区；
- 保留左右分栏结构（左侧已配置规则列表 `<ListItem bordered>` + 右侧表单编辑器与测试推送/删除操作），并在面板顶部工具区提供「新建告警规则」按钮；
- `SettingsModal` 导航栏可为「告警通知」显示已启用规则数量徽标。

### 4.3 `UsageSettingsPane`（用量统计设置面板）

新增独立组件 `apps/desktop/src/components/config/UsageSettingsPane.tsx`：
- **总开关**：「扫描本机 CLI 日志」（开启后按增量游标自动汇总本机支持的各运行时日志，关闭则仅使用 ZeroFlow 自身记录）；
- **操作栏**：「立即增量扫描」「强制重建日志索引」按钮及当前扫描进度/上次同步时间；
- **运行时日志源列表**：按运行时逐行展示友好名、自动发现的日志目录/文件、发现状态（已发现 / 未检测到 / 已停用 / 读取异常）、已导入请求数、覆盖时间跨度；支持单运行时独立开关，以及添加/删除额外自定义日志路径（持久化至 `usage_settings`）。

---

## 五、模块三：后端用量统计引擎（`crates/zf-usage`）

### 5.1 架构与独立存储

新建 workspace crate `crates/zf-usage`，在 `$ZEROFLOW_HOME/usage.db` 建立独立 SQLite WAL 数据库，与主业务库 `zeroflow.db` 解耦，彻底消除大文件日志扫描与工作流状态写入之间的锁竞争。

核心表结构：

```sql
-- 1. 原始去重请求/轮次记录表
CREATE TABLE IF NOT EXISTS usage_rows (
    key              TEXT PRIMARY KEY,
    source           TEXT NOT NULL,          -- 'zeroflow' | 'log'
    runtime_id       TEXT NOT NULL,          -- 归一化运行时 ID，如 'claude-code' / 'codex'
    kind             TEXT NOT NULL,          -- 'workflow' | 'chat' | 'assistant' | 'copilot' | 'cli_log'
    session_id       TEXT,
    project_path     TEXT,                   -- 已归并 Worktree 后的主项目规范路径，无归属为 NULL
    model            TEXT NOT NULL,          -- 归一化后的模型名，未知为空串
    at_ms            INTEGER NOT NULL,       -- UTC 毫秒时间戳
    input_tokens     INTEGER NOT NULL DEFAULT 0,
    output_tokens    INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read       INTEGER NOT NULL DEFAULT 0,
    cache_write      INTEGER NOT NULL DEFAULT 0,
    cache_write_1h   INTEGER NOT NULL DEFAULT 0,
    turns            INTEGER NOT NULL DEFAULT 0,
    reported_cost    REAL,                   -- 日志显式上报的确认费用；NULL 表示按价目表估算
    usage_unknown    INTEGER NOT NULL DEFAULT 0 -- 1 表示估算或未知用量，不计入精确总额但统计请求数
);
CREATE INDEX IF NOT EXISTS idx_usage_rows_source_rt ON usage_rows(source, runtime_id);
CREATE INDEX IF NOT EXISTS idx_usage_rows_at ON usage_rows(at_ms);

-- 2. 15 分钟时间片预聚合桶表（QUARTER_MS = 900_000）
CREATE TABLE IF NOT EXISTS usage_buckets (
    quarter          INTEGER NOT NULL,       -- at_ms / 900_000
    source           TEXT NOT NULL,
    runtime_id       TEXT NOT NULL,
    kind             TEXT NOT NULL,
    model            TEXT NOT NULL,
    project_path     TEXT NOT NULL,          -- 空串表示无项目
    reported         INTEGER NOT NULL,       -- 0 = 价目表估算, 1 = 日志上报固定费用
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

-- 3. 外部日志文件增量读取游标表
CREATE TABLE IF NOT EXISTS usage_cursors (
    cursor_id        TEXT PRIMARY KEY,       -- 文件规范路径或稳定归档名（支持 Codex 压缩后延续）
    runtime_id       TEXT NOT NULL,
    size_bytes       INTEGER NOT NULL DEFAULT 0,
    mtime_ns         INTEGER NOT NULL DEFAULT 0,
    offset_bytes     INTEGER NOT NULL DEFAULT 0,
    tail_hash        INTEGER,                -- offset 前 4KB 的 CRC32/Blake3 截断校验，防日志截断重写
    state_json       TEXT,                   -- 解析器私有状态（如累计高水位、会话模型上下文）
    seen_at_ms       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_cursors_rt ON usage_cursors(runtime_id);

-- 4. 元信息与用户配置表
CREATE TABLE IF NOT EXISTS usage_settings (
    key              TEXT PRIMARY KEY,
    value_json       TEXT NOT NULL
);
```

### 5.2 增量更新与时区投影

- **写时增量维护桶表**：每次写入或覆盖一批 `usage_rows` 时，在同一事务中计算新旧行差值并 `UPSERT` 更新对应 `usage_buckets`；重建索引时可一键由 `usage_rows` 全量重算 `usage_buckets`。
- **15 分钟时间片本地时区投影**：由于全球时区偏移均为 15 分钟整数倍，查询接口接收前端传入的本地时区偏移 `tz_offset_minutes`（以及夏令时分段列表 `tz_zones`，可选），将每个 `quarter` 精确映射到用户的本地日期（`day_index`）和本地小时（`0..23`），确保「今天」「每日/每周」「按小时分布」「近 12 个月热力图」全部与用户本地时钟严格对齐。

### 5.3 模型归一化、价目表与缓存节省

- **模型归一化**：去除尾部的 reasoning effort 标记（如 `-high`、`-xhigh`、`(medium)`、`[1m]`）与提供商路由前缀，映射已知别名到标准价目键。
- **内置价目表（`crates/zf-usage/data/prices.json`）**：以 `include_str!` 编译内嵌，包含 `as_of` 日期与主流模型每 token 单价（`input`、`output`、`cache_read`、`cache_write`、`cache_write_1h`）。
- **费用与缓存公式**：
  - 有效总 Token：`total = input + output + reasoning + cache_read + cache_write`
  - 若 `reported == 1` 则采用 `reported_cost`，否则查价目表计算；查不到价格时累加至 `unpriced_tokens`（前端展示「X 没有价格」）。
  - 缓存占比：`cache_share = cache_read / total`（当 `total > 0`）。
  - 缓存节省金额：`cache_saved_usd = cache_read × max(0, input_price - cache_read_price)`。

### 5.4 双数据源采集规范

#### 源 1：ZeroFlow 自身全量记录（`source = "zeroflow"`）
- 扩展运行时返回字段与适配器透传（在 `zf-contracts` / `zf-runtime-kit` 及现有运行时解析路径中补充 `cache_read_tokens`、`cache_write_tokens`、`reasoning_tokens`，缺失时默认为 `0`）。
- 在以下 5 个执行收敛点统一异步写入 `UsageService::record_zeroflow_usage(...)`：
  1. 工作流节点执行完成（`kind = "workflow"`）
  2. 编排中枢对话轮次完成（`kind = "workflow"`）
  3. 普通对话轮次完成（`kind = "chat"`）
  4. 助手（Bot）对话轮次完成（`kind = "assistant"`）
  5. 编排助手（Studio Copilot）轮次完成（`kind = "copilot"`）
- 仅当运行时回传了真实 Token 时标记 `usage_unknown = 0`；若完全缺失需按字符粗估，则标记 `usage_unknown = 1`，避免污染精确统计总额，同时仍计入 `unknown_requests` 并在 UI 提示。

#### 源 2：本机外部 CLI 日志增量扫描器（`source = "log"`, `kind = "cli_log"`）
内置 11 个只读增量解析器，全部基于文件游标（`(size, mtime_ns, offset, tail_hash)`）跳过未变化文件，单行/单文件设置读取上限防止超大异常文件阻塞：

| 运行时 ID | 默认扫描路径（遵循对应环境变量） | 日志格式与关键解析规则 |
| :--- | :--- | :--- |
| `claude-code` | `$CLAUDE_CONFIG_DIR` 或 `~/.claude/projects/**/*.jsonl` | 解析含 `"usage"` 的 assistant 消息行（提取 `input/output/cache_read/cache_creation/ephemeral_1h`），忽略 `forkedFrom` 复制行 |
| `codex` | `$CODEX_HOME` 或 `~/.codex/{sessions,archived_sessions}/**/*.jsonl(.zst)` | 使用 `zstd` 透明流式解压，按会话累计高水位做差值计算，过滤子代理/fork 重放片段 |
| `opencode` | `$OPENCODE_DB` 或 XDG 数据目录 `opencode.db` | 使用 SQLite `SQLITE_OPEN_READ_ONLY` + `busy_timeout` 按主键/时间戳增量游标查询消息表 |
| `pi` | `$PI_CODING_AGENT_SESSION_DIR` / `$PI_CODING_AGENT_DIR` / `~/.pi/agent/sessions/**/*.jsonl` | 增量读取 JSONL 用量字段 |
| `antigravity` | `$AGY_APP_DATA_DIR` 或 `~/.gemini/antigravity/`（`conversations/*.db` 及 `brain/*/.system_generated/logs/transcript*.jsonl`） | 只读查询会话库用量记录，缺失时回退增量解析 transcript 用量块 |
| `codebuddy` | `$CODEBUDDY_CONFIG_DIR` 或 `~/.codebuddy/projects/**/*.jsonl`（含 `subagents/`） | 增量解析 `providerData.rawUsage` 与标准 usage 字段 |
| `grok-build` | `$GROK_HOME` 或 `~/.grok/{sessions,archived_sessions}/**/updates.jsonl` 及 `agent-host/sessions/*/usage.json` | 提取 `turn_completed` 事件与 `usage.json` 按轮次幂等去重 |
| `dsh` | `$DSH_HOME` 或 `~/.dsh/sessions/**/*.jsonl(.zstd)` | 支持多帧拼接 `.zstd` 增量解析 DeepSeek Harness 用量 |
| `qoder` | `$QODER_CONFIG_DIR` 或 `~/.qoder/projects`、`~/.qoder-cn/projects` | 增量读取 JSONL 会话日志 |
| `gemini` | `$GEMINI_CLI_HOME` 或 `~/.gemini/tmp/*/chats/session-*.json(l)` | 只读扫描主会话与子代理日志 |
| `copilot` | `$COPILOT_HOME` 或 `~/.copilot/session-state/*/events.jsonl` | 增量提取事件流中的用量记录 |

- **Worktree 归属归一化**：根据已注册的 `workspaces` 与 Git worktree 路径映射，将发生在隔离工作树内的日志自动归属到对应的主项目路径，避免一个项目被拆成多条零散路径。
- **合并防重口径**：
  - `scope = "all"`（UI 显示「日志 + ZeroFlow」）：对已启用扫描且 `source = 'log'` 存在记录的运行时，该运行时统计采用 `log` 源（防止 ZeroFlow 调起的 CLI 既被自身记账又被日志扫描造成双倍统计）；未启用日志扫描或本地无日志的运行时自动取 `zeroflow` 源。
  - `scope = "zeroflow"`（UI 显示「仅 ZeroFlow」）：仅统计 `source = 'zeroflow'` 的记录。
- **后台调度**：`zf-workbench` 启动后延迟 5 秒执行首次增量扫描，之后每 5 分钟定时增量扫描；每当 ZeroFlow 内部对话或工作流节点结束时，对对应运行时发起 1.5 秒防抖增量同步，完成后向前端广播 `zeroflow://usage-updated` 事件。

### 5.5 后端 RPC 接口（`zf-workbench` + `apps/desktop/src/api.ts`）

新增 5 个 RPC 方法（同时透传本地 Tauri 与远程 SSH 宿主）：
1. `get_usage_summary(params)`：
   - 入参：`range_preset`（`today | 7d | 30d | 90d | 1y | all | custom`）、`from_ms?`、`to_ms?`、`tz_offset_minutes`、`scope`（`all | zeroflow`）、`runtime_id?`、`model?`、`project_path?`、`kind?`。
   - 返回 `UsageSummaryPayload`：
     - `hero`: 今日总 Token、近 30 天总 Token 与估算费用、近 30 天每日简图数组（30 点）
     - `range`: 实际生效起止毫秒、数据最早记录时间戳 `first_at_ms`、价目表日期 `prices_as_of`
     - `totals`: `input / output / reasoning / cache_read / cache_write / total_tokens / requests / unknown_requests / turns / cost_usd / unpriced_tokens / cache_saved_usd / active_days / span_days`
     - `spark`: 供 4 张 KPI 卡底部微柱使用的时序点列（`tokens / requests / cost_usd`）
     - `series`: 按跨度自适应分桶（`hour | day | week`）的多运行时堆叠序列 + 周期均值 + 峰值摘要
     - `by_runtime_totals`: 各运行时总 Token（用于图例排序与运行时筛选列表）
     - `breakdowns`: `models`、`projects`、`runtimes`、`kinds` 四组完整明细排行
     - `activity_12m`: 过去 52 周每天的日期、Token 与费用（供 12 个月活动热力图）
     - `hourly`: 0–23 时各小时 Token、请求数、费用以及自动计算的高峰连续区间 `[peak_start, peak_end]`
     - `sources_used`: 每个运行时当前采用的数据源（`log | zeroflow`）
2. `get_usage_status()`：返回 `enabled`、当前扫描进度 `scanning`、本地记录起始时间、各运行时日志源状态数组 `UsageLogSourceStatus[]`。
3. `trigger_usage_scan({ runtime_id?, full_rebuild? })`：触发增量扫描或清空游标重建索引。
4. `save_usage_settings({ scan_local_logs, disabled_runtimes, custom_paths })`：持久化用量扫描设置并立即生效。
5. `export_usage_data({ format: "csv" | "json", ...filter })`：生成当前筛选范围的 CSV 或 JSON 报表文本供前端触发下载/保存。

---

## 六、模块四：前端「用量」界面详细设计

### 6.1 模块拆分

在 `apps/desktop/src/components/ops/` 下新增聚焦、高内聚的子组件，避免单文件膨胀：
- `UsageDashboardPane.tsx`：主容器，管理筛选状态、下钻条件、事件订阅（`zeroflow://usage-updated`）与数据加载（同时请求 `get_usage_summary` 与 `get_metrics_summary` 供工作流效率卡使用）。
- `UsageHeroCards.tsx`：顶部双摘要卡（左「用量统计」、右「工作流效率」）。
- `UsageToolbar.tsx`：吸顶筛选栏（时间范围分段 + 自定义日期弹窗 + 运行时筛选 + 数据源下拉 + 导出菜单 + 下钻过滤胶囊）。
- `UsageKpiGrid.tsx`：四联 KPI 卡片（Token / 请求数 / 估算费用 / 来自缓存与四色构成条）。
- `UsageTrendChart.tsx`：周期用量堆叠 SVG 柱状图（含可交互图例、均值虚线、峰值标注、悬浮 Tooltip、底部摘要行）。
- `UsageBreakdownCard.tsx`：四维明细卡（`模型 | 项目 | 运行时 | 类型` 分段 + 空心 Donut SVG + 对齐排行表 + Top 5 折叠/展开全部 + 点击行下钻）。
- `UsageActivityHeatmap.tsx`：近 12 个月 52 周 × 7 天 SVG 活动热力图（周一/周三/周五标注 + 月份刻度 + 5 阶图例 + 悬浮详情）。
- `UsageHourlyChart.tsx`：0–23 时节律分布柱状图 + 活跃高峰区淡色背景带 + 悬浮详情。
- `usageFormat.ts`：统一中文大数格式化（`亿 / 万`）、精确千分位格式化、美元金额格式化、时间区间文案及图表色板映射纯函数。

### 6.2 视觉结构与布局规范

- **页面容器**：复用 `<Sheet>` 居中容器，为「用量」页设置专属宽松最大宽度 `--zf-usage-max-w: 1180px`（在窄屏下自动退化为单列堆叠），页面顶部与区块之间严格遵循 `16px / 20px` 的 `4px` 栅格间距。
- **顶部双摘要卡（2 列等宽 `1fr 1fr`，gap `16px`）**：
  - 左卡「用量统计」：`今日 Token` 26px 等宽粗体（`font-weight: 600`）+ 副行 `近 30 天 XX · 约 $XXX`；右侧 30 天细柱微图，今日柱体以强调色标识。
  - 右卡「工作流效率」：顶部含安静的「全部项目 / 按工作流」快速切换；左侧主指标 `一次通过率`（如 `94.2%`）+ 副行 `N 次执行 · 均耗 Xs · 重试 A / 返工 B`；右侧放置低饱和环形达成率与最慢 3 个节点紧凑摘要，悬浮可查看详情。
- **吸顶筛选条**：随内容滚动轻吸附于纸页顶部，无粗重底框，仅在吸顶激活时呈现 `6%` 极细底发丝线与柔和表面背景；右侧同时显示后台增量扫描微弱状态（「正在同步日志…」）及手动刷新按钮。
- **四联 KPI 卡（4 列等宽 `repeat(4, minmax(0, 1fr))`）**：
  - 统一 `16px` 内边距与 `14px` 圆角（`--zf-radius-lg`），发丝边框 `--zf-border-subtle`；
  - 前三卡（Token / 请求数 / 估算费用）右下角内置简洁低饱和微柱图；第四卡（来自缓存）右上展示语义绿「节省 $X」，中间为 4 色分段水平构成条（读取 / 输入 / 输出 / 推理，附极简色点图例），底部显示 `读取 X · 写入 Y`。
- **核心双栏（`minmax(0, 1.55fr) minmax(320px, 1fr)`）**：
  - 左卡「每小时 / 每日 / 每周用量」：高信息密度堆叠柱状图作为整页唯一大画幅色彩时刻；顶部图例支持单击筛选/高亮某一运行时，自动绘制虚线均值线并在最高柱顶标注数值。
  - 右卡「明细」：支持 `模型 | 项目 | 运行时 | 类型` 切换；环形图中心简洁留白，右侧三行汇总（总 Token / 项数 / 按 API 价格）；下方表格严格左对齐名称、右对齐等宽 Token/费用/占比，点击任意一行可将整个页面下钻到该模型/项目/运行时/类型。
- **底部双栏（`minmax(0, 1.55fr) minmax(320px, 1fr)`）**：
  - 左卡「活动 · 近 12 个月」：52×7 网格方格（圆角 `3px`），采用 5 阶单色调阶梯（`--zf-chart-heat-0..4`），绝不出现彩虹斑点。
  - 右卡「按小时的分布」：24 根圆角顶柱（`0–23` 时），以极淡色带标示最活跃连续窗口，悬浮给出精确时段与占比。

### 6.3 新增 Design Tokens（`tokens.css`）

在 `apps/desktop/src/styles/tokens.css` 的 `[data-mode="light"]` 与 `[data-mode="dark"]` 下分别新增：
- 8 组低饱和高辨识图表系列色：`--zf-chart-series-1` 至 `--zf-chart-series-8` + `--zf-chart-other`
- 4 组缓存构成语义色：`--zf-chart-cache-read`、`--zf-chart-cache-input`、`--zf-chart-cache-output`、`--zf-chart-cache-reasoning`
- 5 阶活动热力图色阶：`--zf-chart-heat-0`（无活动浅槽）至 `--zf-chart-heat-4`（最高活跃）
- 图表网格线与均值标尺色：`--zf-chart-grid`、`--zf-chart-avg-line`、`--zf-chart-peak-band`

---

## 七、错误处理与降级边界

- **外部日志缺失或无权限**：单个日志源扫描失败只记录在该运行时的 `UsageLogSourceStatus.error` 中，不影响其他运行时与 ZeroFlow 自身记录的展示。
- **异常超大或损坏行**：JSONL 逐行容错解析，跳过格式损坏行；单个非流式 JSON 文件超过 32 MiB 安全跳过并记入警告，防止内存峰值。
- **外部 SQLite 被占用**：`opencode.db` / `antigravity` 等 SQLite 文件严格以 `SQLITE_OPEN_READ_ONLY` 打开并配置 `busy_timeout = 1000ms`，读取遇锁则延迟至下一轮增量扫描，绝不阻塞外部工具。
- **空状态**：全新安装尚无任何记录时，保持页面骨架稳定并呈现沉静空状态引导（提示可直接发起会话或在设置中开启本机 CLI 日志扫描）。
- **预览模式（`mockBackend.ts`）**：补齐全部 5 个新 RPC 的真实感 Mock 数据，保证纯浏览器 `http://localhost:1420` 调试与视觉验收全量可验证。

---

## 八、测试与验收计划

1. **Rust 后端单元测试（`cargo test -p zf-usage -p zf-workbench`）**：
   - `usage_db`：幂等去重写入、更新差值同步 `usage_buckets`、15 分钟跨时区日/周/小时投影正确性；
   - `pricing`：模型别名与 effort 后缀归一化、费用与 `unpriced_tokens`、`cache_saved_usd` 计算；
   - `readers`：针对各主要 CLI（Claude Code、Codex 含差值与 `.zst`、OpenCode SQLite、Pi、CodeBuddy、Grok、DSH、Qoder、Antigravity、Gemini、Copilot）构建合成 fixture 测试增量续读游标、截断重置、损坏行跳过；
   - `merge`：`all` 模式按运行时 `log` 优先防双计、`zeroflow` 模式隔离、Worktree 路径归并主项目。
2. **Rust 编译与合规检查**：
   - `cargo check -p zf-usage -p zf-workbench -p zeroflow-desktop`（0 errors, 0 warnings）；
   - 自查无裸 `Command::new`（严格满足 Windows `CREATE_NO_WINDOW` 红线）。
3. **前端静态检查与构建**：
   - `cd apps/desktop && npx tsc --noEmit && npm run build`（0 errors）；
   - 全站检索确认无残留「运行态势」「决策收件箱」「工程度量」旧文案，无硬编码色值，无 `transition: all`，无低于 `11px` 字号。
4. **浏览器实景双模式验收（`http://localhost:1420`）**：
   - 核查侧栏「总览」「收件箱」「运维与度量」及命令面板全部生效；
   - 核查设置弹窗「用量统计」「告警通知」分类显示、搜索过滤、`IM 账号` 一键跳转与 `Esc` 逐层关闭；
   - 核查「运维与度量 → 用量」在亮色/暗色模式与桌面不同宽度下的双摘要卡、吸顶筛选条、四联 KPI、堆叠柱图、环形明细、12 个月热力图与 24 小时分布排版、悬浮交互、下钻过滤、导出功能及控制台零报错。
