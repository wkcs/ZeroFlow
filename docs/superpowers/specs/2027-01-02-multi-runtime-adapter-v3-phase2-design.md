# ZeroFlow 多运行时适配 v3（二期）：思考等级强化、全量 `/` 命令升级与真实探测设计规格

> **文档状态**：已确认设计，待用户终审后进入实施计划阶段（`writing-plans`）
> **基线版本**：`ZeroFlow v0.6.0`（一期已合入 `main`：WIT `runtime@3.0.0`、`WarmSessionPool`、原生权限模式与三方实时 `PermissionGateway`、一等公民 `Subagent`）
> **遵循原则**：以 `AGENTS.md` 六条设计理念与 `docs/design/design-system.md` 为最高约束——确定性归引擎、语义归模型、边界靠物理锁、能力皆可插拔、零端口面、界面外壳彻底安静。

---

## 一、背景、现状断点与已拍板边界

### 1.1 `v0.6.0` 源码实证断点
在 `v0.6.0` 完成一期底座后，全仓针对思考等级、模型目录、`/` 命令与运行时元数据探测仍存在 4 类实质断点：

1. **契约与状态流断点**：
   - `contracts/zeroflow.wit` 中 `RuntimeInfo.authenticated: bool` 无法区分「已确认未登录」与「CLI 不支持离线检测的未知态」；
   - `OptionPatch.reasoning-effort: option<string>` 无法区分「不修改」与「显式重置回默认」；
   - `TurnRequest` 缺少 `extra-options-override`，会话级 Speed/Fast 或 ACP `configOptions` 无法随回合原子生效；
   - `SlashCommandDescriptor` 缺少 `aliases` 与 `insert-only`；
   - `AgentEvent::OptionsUpdated` 与 `AgentEvent::CommandsUpdated` 在 `zf-orchestrator` 仅被热池缓冲，尚未转发至 `zf-workbench` 与桌面端前端。
2. **思考等级、选项与模型目录断点**：
   - `zf-contracts` 缺少 10 级有序思考谱系与确定性同族变体折叠；
   - `zf-store` 缺少按规范 `modelId` 持久化记忆思考等级的表，也缺少 `flows.extra_options_json` 持久化；
   - `sanitize_cross_runtime_options` 对思考等级只做二元清零或盲目透传，不按目标模型 `supported_reasoning_efforts` 做最近档吸附；
   - 前端切换模型或思考等级时仅改内存态，未立即落库与热切；模型列表平铺未折叠 `[1m]` / `-thinking-*` / `-fast` 同族变体；前端零渲染 `ModelDescriptor.options`。
3. **`/` 命令与探测断点**：
   - `codebuddy`、`agy`、`qoder`、`dsh`、`grok-build` 5 个插件的 `probe_commands` 均返回空列表；`codebuddy` 甚至在 `probe_with_config` 丢弃了 ACP 返回的 `slash_commands`；
   - 共享 `probe_acp_catalog` 在已有模型与权限模式时跳过 `session/new`，且硬编码 `temp_dir()` 作为工作目录，无法在静止态获取项目级 `available_commands_update`；
   - `PlainChatView` 暴露了 5 个工作流命令且后端未拦截，导致裸文本泄漏给 LLM；`PlainChat` 缺少 `/compact` 无原生会话友好拦截；
   - 排队托盘「立即插入（Steer）」按钮与后端 `send_orchestrator_followup_with_attachments` 均未拦截 `/` 命令；
   - 前端执行路由优先命中 `pluginCommands`，导致第三方插件可抢占 Runtime 原生 `/compact`、`/review`；
   - 除 `claude`、`codex` 外，其余 7 个插件 `authenticated` 均以 `online` 占位；多个插件 `context_window` 为 `0`，且 `ChatComposer` 未展示 `context_window`。
4. **一期遗留 3 项小技术债**：
   - `plugins/zf-runtime-pi/src/materialize.rs` 的 `runZfHook` 使用同步 `execFileSync`，长审批等待期间阻塞 Pi Node 事件循环；
   - `plugins/zf-runtime-claude/src/session_v3.rs` 已达 2,402 行，距 2,500 行棘轮仅余 98 行；
   - `crates/zf-orchestrator/src/ipc_handler.rs` 与 `orchestrator.rs` 各自手拼 `WorkflowPhysicalLock`，在 `readonly_role`、`effective_shell_mode`、`allow_shell`、`stage_dir`、`zf_bin` 上存在 5 处偏差。

### 1.2 已拍板的二期核心决策
1. **交付范围**：二期整体一次规划交付（思考等级/泛化选项/模型族 + 全量 9 插件 `/` 命令与 MCP Prompts + 诚实认证与上下文探测 + 清零一期 3 项小债）。
2. **契约路线（方案 A）**：将 WIT 增量推进至 `zeroflow:runtime@3.1.0`，一次性同步全部 9 个仓内插件并补齐强类型边界，杜绝字符串哨兵；10 级思考谱系、最近档吸附与同族变体折叠统一收口在 `zf-contracts` + 前端共享纯模块。
3. **模型变体折叠**：同运行时下存在同主干多条变体（`[1m]` / `-thinking-*` / `-fast`）时自动折叠为单一干净主模型，在右侧属性栏用独立控件（思考等级 / 上下文窗口 / Speed）选择并还原映射为真实 `model_id`；带日期快照保留次级子项可点选。
4. **命令同名优先级**：`作用域内 ZeroFlow 内置控制指令 > Runtime 原生命令（含项目/用户自定义） > 技能与 MCP Prompts > 扩展插件命令`，菜单与执行路由口径完全统一。
5. **严格零副作用被动探测**：静止态仅读本地配置文件/凭据文件、只读 `auth` 子命令及禁用户 Hooks + `mcpServers: []` 的短超时探测；MCP Prompts 在会话建立后经 `CommandsUpdated` 实时上报并按 `(workspace_id, runtime_id)` 缓存，绝不在打开页面时冷启外部 MCP Server 进程。

---

## 二、第 1 节：`zeroflow:runtime@3.1.0` 契约增量、10 级思考谱系、持久化记忆与模型族折叠

### 2.1 `zeroflow:runtime@3.1.0` 增量契约（`contracts/zeroflow.wit`）

将 `package zeroflow:runtime@3.0.0` 推进至 `3.1.0`（同步更新全部 9 个 `plugins/zf-runtime-*/zpf.toml` 为 `"zeroflow.runtime" = "^3.1"` 与 `zeroflow.runtime/adapter@3.1.0`，并同步 `crates/zf-host` 契约版本常量），具体类型增量如下：

```wit
enum auth-state {
  authenticated,
  unauthenticated,
  unknown,
}

record auth-status {
  state: auth-state,
  account-label: option<string>,
  auth-method: option<string>,
  login-hint: option<string>,
}
```

- **`runtime-info`**：用 `auth: auth-status` 替换扁平 `authenticated: bool` 与 `account-label: option<string>`（`zf-workbench` 对外 DTO 保留兼容只读派生布尔 `authenticated: auth.state == Authenticated`，并新增 `auth_state: "authenticated" | "unauthenticated" | "unknown"`、`auth_method`、`login_hint`）。
- **`option-patch`**：新增 `clear-reasoning-effort: bool`（当为 `true` 时显式清空会话思考等级回默认，优先级高于 `reasoning-effort: option<string>`）。
- **`turn-request`**：新增 `extra-options-override: list<option-value>`（每轮可原子携带 Speed/Fast、ACP `configOptions` 覆写，避免先发 `update_options` 再发 `start_turn` 的竞态）。
- **`slash-command-descriptor`**：新增 `aliases: list<string>` 与 `insert-only: bool`。
- **强校验扩充（`crates/zf-host/src/runtime_v3_validation.rs`）**：
  - 校验 `models` 中 `id` 非空且无重复；
  - 校验每个模型的 `default_reasoning_effort` 若为 `Some(v)`，必须非空且按大小写不敏感匹配存在于 `supported_reasoning_efforts` 中（若 `supported_reasoning_efforts` 为空则必须为 `None`）；
  - 校验 `model.options` 中 `id` 唯一、每个 `Select` 至少 1 个 choice、`current_value`（若存在）在合法集合内、且 `conflicts_with` 指向已声明的同模型 `option_id` 与有效 `value`；
  - 校验 `slash_commands` 中规范化名称非空、`aliases` 去重。

### 2.2 10 级有序思考谱系与跨模型/跨运行时吸附（`crates/zf-contracts/src/reasoning.rs`）

定义独立纯模块 `crates/zf-contracts/src/reasoning.rs`（零外部 IO 依赖），建立内部有序秩 `0..=9`：

| 秩（Rank） | 规范英文标签 | 识别别名（大小写不敏感，忽略 `-`/`_` 差异） |
| --- | --- | --- |
| `0` | `Off` | `off`, `none`, `disabled`, `0` |
| `1` | `Minimal` | `minimal`, `min` |
| `2` | `Low` | `low` |
| `3` | `Low-Medium` | `low-medium`, `medium-low` |
| `4` | `Medium` | `medium`, `med`, `normal`, `standard`, `balanced` |
| `5` | `Medium-High` | `medium-high`, `high-medium` |
| `6` | `High` | `high` |
| `7` | `XHigh` | `xhigh`, `very-high`, `extra-high`, `veryhigh`, `extrahigh` |
| `8` | `Max` | `max`, `maximum` |
| `9` | `Ultra` | `ultra`, `ultrathink` |

提供 4 个确定性核心原语：
1. `effort_rank(raw: &str) -> Option<u8>`：将任意运行时档位名映射到 `0..=9`（`"default"` / `"auto"` 返回 `None` 表示未锁定特定档）。
2. `sort_efforts_by_rank(efforts: &[String]) -> Vec<String>`：按秩升序、未知项保原顺序置后，保留运行时原始字符串。
3. `snap_reasoning_effort(desired: Option<&str>, supported: &[String], default_effort: Option<&str>) -> Option<String>`：
   - `supported` 为空 → 返回 `None`；
   - `desired` 为空或 `"default"` / `"auto"` → 返回 `None`（沿用默认）；
   - 优先大小写不敏感精确匹配或同秩别名匹配 → 返回 `supported` 中的**目标运行时原始字符串**；
   - 否则计算 `|rank(cand) - rank(desired)|` 最小候选；**平局偏向更低秩**（例如源为 `xhigh(7)` 而目标支持 `[low(2), medium(4), high(6), max(8)]` 时，吸附到 `high(6)` 而非 `max(8)`，避免意外拉高延迟与费用）；
   - 若 `desired` 无法解析出秩且未精确命中 → 回退 `default_effort`（若在 `supported` 内）或 `None`。
4. **接入 `sanitize_cross_runtime_options`（`crates/zf-orchestrator/src/session_binding.rs`）**：
   - 传入目标运行时与目标模型的 `supported_reasoning_efforts`、`default_reasoning_effort`；
   - 跨运行时或跨模型切换时，先查 `model_option_preferences`（若目标具体模型已有用户记忆且值仍在当前 `supported` 内则恢复记忆），无记忆时再走 `snap_reasoning_effort` 吸附对齐。

### 2.3 SQLite 持久化与增量迁移（`crates/zf-store`）

遵循 `AGENTS.md` SQLite 向前兼容迁移红线，同时维护 `schema.rs` 建表与 `store.rs` 幂等迁移：

1. **新增表 `model_option_preferences`**：
   ```sql
   CREATE TABLE IF NOT EXISTS model_option_preferences (
       runtime_id         TEXT NOT NULL,
       canonical_model_id TEXT NOT NULL,
       reasoning_effort   TEXT,
       extra_options_json TEXT NOT NULL DEFAULT '{}',
       updated_at         TEXT NOT NULL,
       PRIMARY KEY (runtime_id, canonical_model_id)
   );
   ```
   - 键规范化函数 `canonical_model_memory_key(raw_model_id: &str) -> Option<String>`：去首尾空白、去变体后缀（`[1m]`/`-1m`/`-thinking-*`/`-fast` 等）与前缀噪声，转小写；若结果为 `""`、`"default"`、`"auto"`、`"latest"` 等浮动别名，返回 `None` 拒绝写入记忆表，防止别名漂移污染偏好。
2. **增量迁移 `flows` 表**：
   - 在 `store.rs` 增量迁移入口幂等执行 `ALTER TABLE flows ADD COLUMN extra_options_json TEXT NOT NULL DEFAULT '{}'`；
   - 扩充 `FlowRecord` 新增 `extra_options: BTreeMap<String, String>`（缺列或空 JSON 默认为 `{}`）；
   - `update_flow_runtime_options` 支持原子更新 `permission_mode`、`interaction_mode`、`reasoning_effort`、`extra_options`，并在提供有效 `runtime_id + model_id` 时顺带 upsert `model_option_preferences`。
3. **打通全链路 `extra_options` 透传**：
   - `orchestrator.rs`（普通对话与工作流节点）、`exec_spec_builder.rs`、`copilot.rs`、`handoff_briefing.rs` 不再硬编码 `extra_options: Vec::new()`，而是从 `flow.extra_options`（过滤为目标模型声明支持的 `OptionDescriptor` 合法值，剔除冲突项）注入 `SessionOpenSpec.extra_options` 与 `TurnRequest.extra_options_override`。

### 2.4 确定性模型族变体折叠引擎（`crates/zf-contracts/src/model_catalog.rs`）

定义纯函数 `fold_runtime_models(models: &[ModelDescriptor]) -> Vec<FoldedModelGroup>`，由 Rust 核心产出并镜像为前端轻量纯模块供预览复用（逻辑与测试向量完全一致）：

- **三类正交变体后缀识别**（解析每个原始 `model.id` 产出 `(base_id, context_variant, effort_variant, speed_variant, snapshot_date)`）：
  1. **上下文变体轴**：匹配尾部 `[1m]`、`[200k]`、`-1m`、`:1m`；
  2. **思考后缀轴**：匹配尾部 `-thinking-(off|minimal|low|medium|high|xhigh|max|ultra)`、`-(low|medium|high|xhigh|max)-thinking` 或 `:(off|minimal|low|medium|high|xhigh|max|ultra)`（仅当后缀属于已知思考谱系时触发）；
  3. **速度后缀轴**：匹配尾部 `-fast`、`:fast`；
  4. **日期快照识别**：匹配尾部 `-20\d{6}` 或 `@20\d{6}`（如 `claude-sonnet-4-20250514`），不与主模型混为一谈，而是归入主模型的 `snapshots: Vec<ModelDescriptor>` 折叠子项（前提是同 `base_family` 存在非日期主模型，否则作为独立模型展示）。
- **严格折叠守卫（防误折叠）**：
  - 仅当同一运行时下同一 `base_id` 存在 **≥ 2 条**真实变体记录时才执行折叠；孤立单条变体（例如某运行时只有 `claude-sonnet-4-6[1m]` 没有标准版）原样展示，绝不隐藏或改写其名称。
- **真实 `model_id` 双向映射表**：
  - 每个折叠后的主模型携带 `variant_matrix: Vec<ModelVariantTarget { model_id, context_tier, effort, speed }>`：
    - 当存在多个 `context_tier` 时，自动生成合成选项 `OptionDescriptor { id: "__zf_context_tier", label: "Context", kind: Select, role: Other, choices: [...] }`；
    - 当存在多个 `speed` 变体且模型尚未声明原生 `role: Speed` 选项时，自动生成 `OptionDescriptor { id: "__zf_speed", label: "Speed", kind: Boolean, role: Speed, ... }`；
    - 当存在思考变体后缀时，将对应思考档并入主模型 `supported_reasoning_efforts`；
  - 选中任意 `(base_id, effort, context_tier, speed)` 组合时，经 `resolve_folded_model_selection(...)` 精准还原出对应真实 `model_id` 与需要剥离的合成 `__zf_*` 键（合成 `__zf_*` 键绝不透传给底层插件 `extra_options`！），仅透传原生插件声明的 `extra_options`。

---

## 三、第 2 节：9 个运行时插件真实探测与共享底座升级

### 3.1 共享探测能力下沉（`crates/zf-runtime-kit`）

1. **共享二进制指纹探测缓存（`crates/zf-runtime-kit/src/probe_cache.rs`）**：
   - 将 `plugins/zf-runtime-opencode` 现有的基于 `(binary_path, file_size, mtime_nanos, schema_version, extra_key)` 的原子磁盘缓存泛化抽至 `zf-runtime-kit`，供所有 ACP 插件与命令探测复用（默认位于宿主传入的缓存目录或 `temp_dir/zeroflow-probe-cache-v2/`，文件指纹变化自动失效，绝不污染用户 `$ZF_HOME` 生产库）。
2. **增强共享 ACP 能力提取（`crates/zf-runtime-kit/src/acp.rs` & `acp_modes.rs`）**：
   - `extract_context_window` 统一支持 `contextWindow` / `context_window` / `maxContextTokens` / `max_context_tokens` / `_meta.totalContextTokens` / `_meta.contextWindow`；
   - 在 `probe_acp_catalog` 中，将 `configOptions` 中除 `model` / `mode` / `thought_level|effort|reasoning` 之外的真实选项（含 `category == "speed"` 及其他 `select`/`boolean` 项）转换挂载到 `ModelDescriptor.options`，不再硬编码 `Vec::new()`；
   - 保持 6s 探测预算 + `kill_process_tree` 兜底 + 禁用用户 MCP/Hooks 环境变量。
3. **打通 `AgentEvent::OptionsUpdated` 实时流**：
   - `crates/zf-orchestrator/src/orchestrator.rs` 在事件泵中显式匹配 `AgentEvent::OptionsUpdated(options)`，通过回调通知 `zf-workbench` 经本地/远端事件总线广播 `zeroflow://runtime-options-updated`（扩展载荷携带 `options?: OptionDescriptor[]`），前端 `flowSessionStore` 实时刷新当前会话动态选项。

### 3.2 全部 9 个运行时插件逐项真实适配矩阵

| 插件 | 思考等级与 `options`（Speed/Fast） | 诚实三态认证（`AuthStatus`） | `context_window` |
| --- | --- | --- | --- |
| **Claude Code** (`zf-runtime-claude`) | 保留 `initialize` 真实 `supportedEffortLevels`；实现 `clear_reasoning_effort`（`apply_flag_settings { effortLevel: null }`，旧版返回 `RequiresRestart`）；若 `initialize` 真实返回 `fastMode` / `availableOptions` 含快速档，则暴露 `OptionDescriptor(id="fast_mode", role=Speed, kind=Boolean)` 并支持 `apply_flag_settings` 热切与启动设置注入 | 保持 `claude auth status` + `initialize` 账号信息 + `ANTHROPIC_API_KEY`/`ANTHROPIC_AUTH_TOKEN`：明确登出报 `Unauthenticated`（`login_hint: "claude login"`），超时/无法解析报 `Unknown` | 优先读取 `initialize` 模型对象 `contextWindow`/`maxContextTokens`，回退 `[1m]→1_000_000 / 200_000` + 运行期 `context_usage` 校正 |
| **Codex** (`zf-runtime-codex`) | 保持 `model/list` 真实 `supportedReasoningEfforts` + `clear_reasoning_effort`；若 `model/list` 或 `account/read` 表明支持 `serviceTier`/`fast`，暴露 `OptionDescriptor(id="service_tier", role=Speed, kind=Select, choices=["default","fast"])`，在 `turn/start` 透传 `serviceTier` 且 `update_options` 返回 `ApplyOnNextTurn` | 保持 `account/read` + `OPENAI_API_KEY` → `Authenticated / Unauthenticated`（`login_hint: "codex login"`），进程不可达时报 `Unknown` | 优先读取 `model/list` `contextWindow`/`context_window` → `$CODEX_HOME/models_cache.json` → 精确已知 GPT-5/o3/o4 族兜底（未知填 `0`） |
| **CodeBuddy** (`zf-runtime-codebuddy`) | **删除 `supports_reasoning_effort \|\| true` 虚标**，改为按实际探测模型决定；`session_v3` 实现 `clear_reasoning_effort` 与 `extra_options` 透传 | 只读检查本地 CodeBuddy 凭据文件与官方环境变量（如 `CODEBUDDY_API_KEY`），无法离线判定时如实报 `Unknown`（`login_hint: "codebuddy login"`） | 复用增强后的共享 ACP `extract_context_window` |
| **Pi** (`zf-runtime-pi`) | 保持 RPC `thinkingLevelMap` + `set_thinking_level` 热切；实现 `clear_reasoning_effort`（重置为模型默认或返回 `RequiresRestart`） | 被动 RPC `get_available_models` 非空或 `~/.pi/agent/auth.json` / Provider API Key 有效判 `Authenticated`；`auth.json` 空且无 Key 且可用模型为空判 `Unauthenticated`（`login_hint: "pi login"`）；其余判 `Unknown` | 保持真实 RPC `contextWindow` 读取 |
| **OpenCode** (`zf-runtime-opencode`) | 保持逐模型 ACP 探测，同时通过增强共享 ACP 提取 `speed` 等 `configOptions` 写入 `ModelDescriptor.options`；`OneShotCli` 与 `AcpWarmSession` 均支持 `clear_reasoning_effort` 与 `extra_options` | 只读检查 `$XDG_DATA_HOME/opencode/auth.json` / `$OPENCODE_CONFIG_DIR/auth.json` 与 Provider API Key 环境变量；有有效凭据判 `Authenticated`（带 provider 标签），空文件且无 Key 判 `Unauthenticated`（`login_hint: "opencode auth login"`），其余判 `Unknown` | 优先 ACP 模型元数据，其次尝试读取 OpenCode 本地缓存/模型 JSON，未知填 `0` |
| **Agy** (`zf-runtime-agy`) | **删除 `agy models` 硬编码 5 档思考等级**；优先走 ACP `configOptions` 获取真实思考档与 `options`；降级文本解析时由第 1 节折叠引擎从真实变体后缀推导 | 只读检查本地 Agy 凭据路径与环境变量，无法离线确认时如实报 `Unknown` | 复用增强后的共享 ACP `extract_context_window` |
| **Qoder / DSH / Grok Build** | 统一复用增强共享 ACP 探测，将真实 `configOptions` 映射为 `ModelDescriptor.options`；支持 `clear_reasoning_effort` 与 `extra_options_override` | 检查各自已知只读凭据路径与环境变量（如 `XAI_API_KEY`、`~/.grok/`、`QODER_API_KEY` 等），无法离线确认时诚实报 `Unknown` | 复用增强后的共享 ACP `extract_context_window` |

### 3.3 宿主认证状态派生规则（`crates/zf-workbench/src/service.rs`）
- `online == false` → `status = "offline"`
- `auth.state == Unauthenticated` → `status = "need_login"`
- `auth.state == Authenticated` → `status = "ready"`
- `auth.state == Unknown` → `status = "ready"` 且 `auth_state = "unknown"`（不阻断用户发起对话，由 UI 以克制的「待验证」提示标识，并在首次运行失败或 `login_hint` 悬停时给出登录命令引导）。

---

## 四、第 3 节：全量 9 插件 `/` 命令升级、MCP Prompts、作用域隔离与双端 Steer 门控

### 4.1 共享 ACP 静止态探测修复与本地 Markdown 命令扫描（`crates/zf-runtime-kit`）

1. **修复 `probe_acp_catalog` 两个根因（`crates/zf-runtime-kit/src/acp.rs`）**：
   - 签名新增 `cwd: Option<&Path>`，传给 `session/new`（无 `cwd` 时才回退 `temp_dir()`）；
   - `session/new` 请求显式传 `mcpServers: []` 且子进程环境禁用用户 Hooks（严格零副作用被动探测）；
   - 调整 `acp_probe_rpc` 进入 `session/new` 的条件：只要 `models.is_empty() || permission_modes.is_empty() || collect_commands`（当 `probe_commands` 调用或初次探测需要命令目录时）即创建临时只读会话、收集 `available_commands_update` 并立即 `session/delete` 清理；
   - 提供共享 `probe_acp_commands(binary, args, cwd, env, budget)`（复用 `probe_cache`，按 `(binary_fingerprint, cwd)` 缓存 60s）。
2. **共享本地 Markdown 命令与 Prompt 扫描器（`crates/zf-runtime-kit/src/command_scan.rs`）**：
   - 函数 `scan_markdown_commands(roots: &[CommandScanRoot]) -> Vec<SlashCommandDescriptor>`；
   - 递归扫描指定项目目录与用户目录（深度上限 4，跳过符号链接循环、隐藏构建目录与 `> 256KB` 文件），支持子目录命名空间 `dir/cmd.md -> dir:cmd`；
   - 解析 YAML frontmatter 的 `description`、`argument-hint`、`aliases`（字符串或数组）、`disable-model-invocation`；
   - 自动检测正文或 `argument-hint` 中的 `{{...}}`、`$ARGUMENTS`、`$1` 槽位占位符，自动置 `insert_only = true`；
   - 同名合并策略：项目级覆盖用户级，且不丢失描述与别名。
3. **MCP Prompt 统一分类归属**：
   - 对流内与探测返回的命令，当 `source` 包含 `mcp` 或命令名形如 `mcp__<server>__<prompt>` / `mcp:<server>:<prompt>` 时，标准化 `kind = "mcp_prompt"`，其余原生指令 `kind = "command"`、技能 `kind = "skill"`。

### 4.2 全部 9 插件命令探测与流内 `CommandsUpdated` 矩阵

| 插件 | `probe_commands(cwd, ...)` 静止态实现 | 流内 `CommandsUpdated` |
| --- | --- | --- |
| **Claude Code** | `probe_control_init(cwd)` + `scan_markdown_commands([<cwd>/.claude/commands, ~/.claude/commands])` 去重合并 | 已有（`session_v3` 从 `initialize.commands` 发射），补充 `mcp_prompt` 归类 |
| **Codex** | `default_codex_slash_commands` + `skills/list(cwd)` + `scan_markdown_commands([<cwd>/.codex/prompts, $CODEX_HOME/prompts])` | **补齐**：会话初始化/刷新时将最新命令、技能与活会话 MCP Prompts 发射 `CommandsUpdated` |
| **CodeBuddy** | **修复丢弃 `cat.slash_commands` Bug**；接入 `probe_acp_commands(cwd)` + `scan_markdown_commands([<cwd>/.codebuddy/commands, ~/.codebuddy/commands])` | **补齐**：`session_v3` 解析初始化响应 `commands` 发射 `CommandsUpdated` |
| **Pi** | `probe_pi_rpc_catalog(cwd)`（`get_commands`）+ `scan_markdown_commands([<cwd>/.pi/prompts, ~/.pi/agent/prompts])` | **补齐**：`session_v3` 会话建立后发 `get_commands` 并经 `CommandsUpdated` 推送（含活会话扩展与 MCP Prompts） |
| **OpenCode** | `scan_opencode_commands(cwd)` 合并 `probe_acp_commands(cwd)`（补齐 ACP 侧命令） | 已有（`AcpWarmSession` 自动解析 `available_commands_update`） |
| **Agy / Qoder / DSH / Grok Build** | **全部告别空实现**：统一接入 `probe_acp_commands(cwd)` + 对应项目/用户命令目录扫描（若有） | 已有（`AcpWarmSession` 自动解析 `available_commands_update`），补充 `mcp_prompt` 归类 |

### 4.3 `CommandsUpdated` 后端实时缓存与事件广播
- 在 `crates/zf-orchestrator/src/orchestrator.rs` 事件泵中显式拦截 `AgentEvent::CommandsUpdated(cmds)`；
- 通过回调更新 `zf-workbench` 内存中的 `(workspace_id, runtime_id)` 命令缓存（若某次会话回报了 `mcp_prompt` 与动态命令，则与静止态扫描结果合并保存，避免下次打开同工作区时空白，同时不触发第三方 MCP 冷启）；
- 经本地 Tauri 与远端 SSH/WSL 事件桥广播 `zeroflow://commands-updated` `{ host_id, flow_id, workspace_id, runtime_id, commands }`；
- 前端 `flowSessionStore` 按 `${hostId}::${workspaceId}::${runtimeId}` 缓存并实时更新 `ChatComposer` 的 `/` 菜单。

### 4.4 作用域隔离、同名让权与双端 Steer 门控

1. **PlainChat vs Workflow 严格作用域隔离**：
   - 定义共享判定函数 `crates/zf-contracts/src/slash_policy.rs`（前后端一致）：
     - `PlainChat` 合法内置控制指令集合：`["clear", "model"]`；
     - `Workflow` 合法内置控制指令集合：`["clear", "model", "status", "dispatch", "recover", "rework", "diff"]`；
     - 工作流专属命令集合：`["status", "dispatch", "recover", "rework", "diff"]`。
   - **后端强拦截（`crates/zf-orchestrator/src/orchestrator.rs` PlainChat 入口）**：
     - 收到工作流专属命令时：对于 `/dispatch`、`/recover`、`/rework` 一律返回受控错误（提示仅工作流会话可用）；对于 `/status`、`/diff`，若当前运行时未声明同名原生命令则同样返回受控错误（**绝不作为裸文本透传给 LLM**），仅当当前运行时真实声明了同名原生命令时才按原生命令透传；
     - 补齐 `is_provider_slash_command` 与 `is_compact_slash_command` 判定：PlainChat 下无原生可续接会话时输入 `/compact` 返回友好提示，有原生会话时直透执行原生压缩。
   - **前端过滤（`composerSlashSearch.ts`）**：按 `flowKind: "plain" | "workflow"` 过滤 `BUILTIN_ITEMS`，PlainChat 菜单不再出现 `/status`、`/dispatch`、`/recover`、`/rework`、`/diff`。
2. **统一同名优先级裁决（菜单与执行双端严格一致）**：
   - 优先级从高到低：
     1. 作用域内 ZeroFlow 内置控制指令（`builtin`）
     2. Runtime 原生命令与项目/用户自定义 `.md` 命令（`provider`）
     3. 技能（`skill`）与 MCP Prompts（`mcp_prompt`）
     4. 扩展插件命令（`plugin`）
   - **菜单去重（`composerSlashSearch.ts`）**：按上述顺序逐层登记 `seenNames`，低优先级同名项自动让权不重复出现。
   - **执行路由修正（`PlainChatView.tsx` & `FlowDetailView.tsx`）**：
     - 先处理作用域内 `builtin`（`/clear`、`/model`、工作流内 `/diff` 等）；
     - 其次核对当前 `providerCommands`（含 `provider` / `mcp_prompt` / `skill`）——若命中，直接透传后端给 Runtime 执行，**严禁被同名 `pluginCommands` 截胡**；
     - 仅当未命中内置与 Runtime 命令时，才匹配并执行 `pluginCommands`。
3. **双端禁止 Steer `/` 命令**：
   - **后端硬防线**：`send_orchestrator_followup_with_attachments`（`crates/zf-orchestrator/src/orchestrator.rs`）与 `spawn_deliver_agent_message` 在调用 `steer_turn` 前检测首条非空文本是否以 `/` 开头（`is_slash_command_input`）；若是则立即返回受控错误「斜杠命令不支持插入正在执行的回合，请排队或等待当前回合结束」。
   - **前端全口径门控**：除输入框直接 Steer 转为入队外，排队托盘中的「立即插入」按钮（`ChatComposer.tsx`）与 `handlePromoteQueuedToSteer`（`PlainChatView.tsx` / `FlowDetailView.tsx`）同步检测 `/` 命令：排队项为 `/` 命令时禁用「立即插入」按钮并悬停说明，从根源封死绕过入口。

---

## 五、第 4 节：沉静克制桌面端 UI、6 面一致性与一期 3 项小债清零

### 5.1 沉静克制桌面端 UI 改造（严守 `docs/design/design-system.md`）

为防止 `ChatComposer.tsx`（当前 2,319 行）逼近 2,500 行棘轮上限，新增 UI 必须按职责拆为独立子模块：
- **`apps/desktop/src/utils/modelCatalogFold.ts`**：镜像 `zf-contracts::model_catalog` 与 `reasoning` 的纯函数（10 级秩排序、同族变体折叠、真实 `model_id` 还原、规范 `modelId` 键生成、`context_window` 格式化）。
- **`apps/desktop/src/components/chat/ModelOptionPopover.tsx`**：从 `ChatComposer.tsx` 拆出独立的三栏模型与选项浮层组件（Portal + `modalStack`）：
  - **左栏（运行时列表）**：保持现有品牌 Logo，右侧状态点区分三态认证（`ready` / `need_login` / `unverified`），悬停显示 `account_label` 与 `login_hint`；
  - **中栏（折叠后模型列表）**：干净展示主模型名，右侧用克制 `.zf-tabular` 文本展示 `context_window`（如 `200K` / `1M`，`0` 则完全不渲染）；若存在显式日期快照则展示紧凑可展开子行；
  - **右栏（能力驱动属性面板）**：
    - 思考等级按 10 级秩升序展示（`Default` + 原生英文档位），切模型时自动回显该模型持久化偏好或吸附结果，并立即调用 `updateFlowRuntimeOptions` 落盘与热切；
    - 动态渲染 `options`（上下文 `[1m]` 变体、Speed/Fast `boolean`/`select` 控件、ACP `configOptions`），冲突选项自动提示互斥并联动调整，`idle_only` 在运行中呈只读态；若模型无任何动态选项则零占位渲染。
- **`/` 命令菜单增强（`composerSlashSearch.ts` + `ChatComposer.tsx`）**：
  - 5 组展示：`builtin`（作用域过滤）、`provider`、`mcp_prompt`、`skill`、`plugin`，支持 `aliases` 模糊检索；
  - 启用 `insertOnly` 与 `{{slot}}` 自动反选：选中带槽位命令时仅写入输入框，自动 `setSelectionRange` 选中首个 `{{slot}}` 或 `$ARGUMENTS` 供用户直接键入覆写；
  - 排队项若为 `/` 命令，禁用「立即插入」按钮。
- **反 AI 味与文案预算**：零解释副标题、零感叹号/Emoji、零硬编码 `#hex` 与 `transition: all`、新按钮字重仅 `400/500/600`、全部图标使用 `lucide-react` `13–16px` `strokeWidth={1.5}`。

### 5.2 6 面一致性同步矩阵（Hit Every Surface）

| 切面 | 必改与对齐内容 |
| --- | --- |
| **Rust Core & Store** | `contracts/zeroflow.wit`（`3.1.0`）、`zf-contracts`（`reasoning.rs` / `model_catalog.rs` / `slash_policy.rs`）、`zf-store`（`model_option_preferences` 表 + `flows.extra_options_json` 迁移）、`zf-host`（`3.1.0` 校验）、`zf-runtime-kit`（`probe_cache` / `command_scan` / ACP 增强）、`zf-orchestrator`（跨模型吸附、`extra_options` 透传、`CommandsUpdated`/`OptionsUpdated` 转发、PlainChat 拦截、后端禁 Steer `/`） |
| **Service & Tauri IPC** | `crates/zf-workbench/src/{protocol,service,service_runtime_v3,protocol_runtime_v3}.rs`：新增 `auth_state`/`auth_method`/`login_hint`、`extra_options`、`clear_reasoning_effort`、模型偏好查询/写入、`zeroflow://commands-updated` 与 `options` 推送；同步 `apps/desktop/src-tauri/src/{commands,lib}.rs` |
| **远端 SSH/WSL RPC** | `crates/zf-remote` 与 `apps/desktop/src-tauri/src/remote/`：对齐新字段编解码与 `zeroflow://commands-updated` 事件转发，确保远端窗口零字段丢失 |
| **前端 API & Store** | `apps/desktop/src/{types,runtimeV3Types,api,hostApi}.ts`、`apps/desktop/src/components/chat/flowSessionStore.ts`（按 `${hostId}::${workspaceId}::${runtimeId}` 缓存 `commands-updated`，更新 `extraOptions` 与动态 `options`）、`App.tsx` 订阅新事件 |
| **浏览器高仿真预览** | `apps/desktop/src/preview/{mockBackend,mockRuntimeV3Fixtures}.ts`：补齐 Claude `[1m]` + `fast_mode`、Codex `service_tier`、OpenCode `unverified` 认证态、`mcp_prompt` 与实时 `commands-updated`、模型偏好记忆、PlainChat 作用域拒绝与排队 `/` 禁 Steer |
| **双语字典与 Feature Map** | `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts`（严格对齐零多余/缺失键）、`.agents/skills/verify-desktop-ui/references/features/` 同步更新验收点 |

### 5.3 一期 3 项小技术债同步清零

1. **Pi Hook 异步化（`plugins/zf-runtime-pi/src/materialize.rs`）**：
   - 将 `execFileSync` 替换为 `execFile` + `Promise` 封装的 `async function runZfHook(...)`（设置 `maxBuffer: 4 * 1024 * 1024`，保留 `killed || code === 'ETIMEDOUT' || signal` 严格 Fail-Closed 与非零退出 stdout 决策解析）；
   - `tool_call`、`tool_result`、`session_start`、`session_before_compact` 4 处已是 `async` 回调，统一加上 `await`；补充异步并发不阻塞事件循环与超时 Fail-Closed 回归测试。
2. **Claude `session_v3.rs` 模块拆分（`plugins/zf-runtime-claude/src/session_v3/`）**：
   - 将原 2,402 行单文件自然拆分为：
     - `session_v3/core.rs`：核心状态、PendingControlRpc、权限阶梯/模型/思考等级/Fast 热切与优雅关闭；
     - `session_v3/protocol.rs`：`extract_context_usage`、入站 `control_request`、stdout JSON 流式状态机与 `mcp_prompt` 归类；
     - `session_v3/mod.rs`：`ClaudeWarmSession`、`AgentSessionResource` trait 实现、`prepare_passive_probe_stage` 与单测辅助；
   - 每文件控制在 600–1,000 行，彻底远离 2,500 行护栏红线。
3. **统一 `WorkflowPhysicalLock` 构造器（`crates/zf-orchestrator/src/`）**：
   - 抽取共享纯构造器 `build_workflow_physical_lock(caps, tools_policy, stage_dir, zf_bin)`，统一执行 `readonly_role = WriteScope::None || !tools_policy.allow_file_write`、`effective_shell_mode` 收窄为 `ZfOnly`、`allow_shell` 推导以及 `stage_dir` / `zf_bin` 填充；
   - 让 `ipc_handler.rs` 与 `orchestrator.rs` 共同调用该函数，彻底消除两处手拼的 5 处口径偏差，并补单元测试覆盖 `node_cap` 高于 `tools_policy` 时的严格收窄不变量。

---

## 六、错误处理与分层测试验证计划

### 6.1 关键边界与错误降级策略
- **合成选项防泄漏**：前端与后端在透传 `extra_options` 给插件前，均剔除 `__zf_*` 前缀合成键；若收到未知或冲突选项，自动按 `OptionDescriptor.conflicts_with` 清理被冲突方或忽略无效项，绝不崩溃。
- **探测超时与损坏缓存自愈**：任何插件探测超时（6s 预算）均通过 `kill_process_tree` 清理子进程并返回降级结果（`AuthState::Unknown`、已有静态命令），`probe_cache` JSON 损坏时自动忽略并重建。
- **老库升级无缝兼容**：存量 SQLite 数据库缺 `model_option_preferences` 表或 `flows.extra_options_json` 列时由幂等迁移自动补齐；损坏 JSON 按 `{}` 回退。
- **旧版插件兼容提醒**：`zf-host` 检测到未重新编译的 `@3.0.0` 动态库时给出清晰的版本升级诊断日志（提示运行 `node scripts/build-plugins.mjs`）。

### 6.2 分层测试与收口门禁（TDD 先红后绿）
1. **核心与契约单测**：
   - `zf-contracts`：10 级谱系排序、向下偏向吸附、规范 `modelId` 过滤浮动别名、同族 `[1m]`/`-thinking-*`/`-fast`/快照折叠与真实 `model_id` 双向还原、作用域与同名优先级判定；
   - `zf-store`：`model_option_preferences` 读写与 `flows.extra_options_json` 从旧 schema 升级的幂等迁移单测；
   - `zf-host`：`runtime@3.1.0` 能力/选项/冲突/命令校验单测 + 真实 `cdylib` 热加载 E2E；
   - `zf-runtime-kit`：ACP `cwd` 被动 `session/new` 命令探测、`configOptions` 映射、`command_scan` 前置元数据与 `{{slot}}` 识别、`probe_cache` 指纹失效测试；
   - `zf-orchestrator`：跨模型记忆恢复与最近档吸附、PlainChat 拒绝工作流命令、双端禁 Steer `/`、`CommandsUpdated`/`OptionsUpdated` 转发、统一 `WorkflowPhysicalLock` 收窄回归测试；
   - 全部 9 插件：逐插件回归（含 Pi 异步 `execFile` 非阻塞与超时 Fail-Closed、Claude 拆模块后全量单测、Codex `serviceTier`、CodeBuddy/Agy 去虚标与去硬编码、5 插件非空 `probe_commands`）。
2. **全栈与前端门禁**：
   - `cargo check --workspace`、`node scripts/build-plugins.mjs`、20 个核心与插件 crate 回归、`desktop_backend_e2e`；
   - `cd apps/desktop && npx tsc --noEmit && bun test && npm run build`；
   - `node scripts/guardrails.mjs`（7/7 零违规，并顺带收紧缩减文件的棘轮基线）与 `node --test scripts/guardrails.test.mjs scripts/version.test.mjs`；
   - 浏览器高仿真预览（`http://localhost:1420`）亮暗 × 中英四象限实景核查模型折叠、`[1m]`/Speed 选项、思考等级记忆与吸附、5 组 `/` 命令、PlainChat 作用域隔离与排队 `/` 禁 Steer。
