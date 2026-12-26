# ZeroFlow 运行时能力契约、四大插件与上下文管道重构设计规格

- **日期**：2026-12-26
- **状态**：待用户审阅（Spec Review）
- **所属阶段**：子项目 1（运行时基础设施与上下文工程底座）
- **目标仓库**：`/Volumes/nick-disk/projects/Zero-win/ZeroFlow`

---

## 1. 背景与要解决的核心问题

通过排查 ZeroFlow 运行期真实表现并对照 `orca`、`codex` 源码与 `t3code` 架构实践，确认当前 ZeroFlow 运行时与上下文子系统存在五类结构性缺陷：

1. **WIT 契约向 Claude Code 私有格式严重倾斜**：
   `contracts/zeroflow.wit` 中 `zeroflow:runtime@1.0.0` 的 `exec-request` 直接携带 `mcp-config-path`、`hooks-config-path`、`skills-dirs` 三个由编排器提前物化好的 Claude 私有文件路径；`runtime-capability` 仅有 6 个粗粒度布尔位，无法表达不同运行时在传输协议、Hook 事件、Skill 挂载方式、恢复态指令下发上的真实差异。
2. **上下文重复注入、膨胀与不可审计**：
   - `crates/zf-orchestrator/src/execenv.rs`（1087 行单体文件）将 Skill 资产同时塞入目录挂载与 `system_prompt` 内联，造成上下文严重膨胀；
   - `SessionStart` Hook 的 matcher 放行首轮 `startup`，导致首轮对话重复注入节点状态与约束；
   - 节点派发时缺少结构化清单，排查“节点 `agent.md` 是否生效、交付件列表是否注入、注入了哪些 Skill 与 Hook”缺乏可观测依据。
3. **四大运行时插件能力不齐且存在维护割裂**：
   - Codex 尚未利用原生 `hooks.json` + 信任哈希与 `skills/extraRoots/set`；
   - OpenCode 与 Cursor 仍停留在薄单轮 CLI 封装，缺少基于 ACP 长连接的热续话、原生 MCP 会话注入与原生 Hook 覆盖；
   - 四个插件各自重复实现二进制探测、进程清理与临时配置管理。
4. **缺少统一的“零污染”隔离底座**：
   多运行时需要同时继承用户本机认证态（OAuth / API Token / 登录会话）又注入 ZeroFlow 会话级 MCP/Hook/Skill，缺少统一的 Overlay 隔离机制，存在误改用户全局配置目录（`~/.claude`、`~/.codex`、`~/.config/opencode`、`~/.cursor`）的长期隐患。
5. **Hook 治理与 `Stop` 拦截缺乏运行时适配与回退开关**：
   `crates/zf-cli/src/hook.rs` 主要按 Claude Code stdin/stdout 方言解析和响应，未按 `ZF_RUNTIME` 完整适配四大运行时；同时当某运行时升级导致原生 `Stop` Hook 异常时，缺少显式配置开关平滑回落到编排器后端 `node_finish_nudged` 兜底。

---

## 2. 范围边界与双子项目拆解

为保证单一规格可清晰落地并可独立验证，整体重构拆分为两个独立子项目，各走完整的 `Spec → Plan → Implementation` 闭环：

### 2.1 子项目 1（本设计规格范围）

聚焦**运行时能力契约 + 共享底座 + 四大插件 + 上下文装配管道**：

- 升级 `contracts/zeroflow.wit` 中 `zeroflow:runtime` 至 **`@2.0.0`**（干净重构，移除旧 Claude 私有路径字段，升级全仓 8 处引用）；
- 新增零业务逻辑的内部共享 crate `crates/zf-runtime-kit/`（`overlay`、`acp`、`materialize`、`proc`）；
- 拆分重构 `crates/zf-orchestrator/src/execenv.rs` 为 `skill_bundle.rs`、`context_assembler.rs`、`exec_spec_builder.rs`，实现**全渐进披露（零内联）**、`SessionStart` 去重与 `context-manifest.json` 审计清单；
- 重构 `plugins/zf-runtime-{claude,codex,opencode,cursor}` 四大运行时插件；
- 扩展 `crates/zf-cli/src/hook.rs` 适配四大运行时 Hook stdin/stdout 契约；
- 同步最小受影响面：`zf-store`（新增 `disable_native_stop_hook` 字段与 SQLite 迁移）、`zf-host`、`zf-orchestrator`（`runner.rs` / `copilot.rs`）、`zf-workbench` 及桌面端设置→运行时页（`RuntimesView.tsx`）。

### 2.2 子项目 2（留待下一轮独立设计，本规格严格不越界）

以下去硬编码工作**不在本规格中修改代码**，仅在此登记基线位置供子项目 2 直接承接：

- 核心引擎/内置资产去除 `superpowers` 硬编码与规则写死：`crates/zf-engine/src/ipc_handler.rs:1710-1776`、`crates/zf-engine/src/rsi.rs:7`、`builtins/agents/worker.md:16`、`builtins/skills/zf-core/SKILL.md:75,145,157`；
- 插件只读/内置判定去除写死 ID：`crates/zf-workbench/src/service.rs:3850,5707,6258`、`crates/zf-workbench/src/state.rs:902`、`crates/zf-market/src/lib.rs:1721`；
- 前端编排工坊占位符与 mock 数据清理：`apps/desktop/src/components/studio/studioModel.ts:192,206`、`apps/desktop/src/views/FlowDetailView.tsx:2776`、`apps/desktop/src/preview/mockBackend.ts`。

---

## 3. 总体架构（方案 A：插件契约驱动 + `zf-runtime-kit` 共享底座）

### 3.1 设计选型与参考取舍

保持 ZeroFlow 现有**「1 个运行时 = 1 个 ZPF 插件」**模型不变，通过抽取 `crates/zf-runtime-kit` 消除四大插件的底层重复代码，由上层 `ExecSpecBuilder` 输出与运行时无关的结构化 `ExecRequest`，各插件再按自身原生协议与配置文件方言独立翻译。

对 `orca` 与 `codex` 源码的借鉴与取舍：

- **借鉴**：
  - Orca 的 `ConfigOverlay` 隔离模式（符号链接用户认证文件 + 私有目录内覆写会话级配置，绝不触碰用户全局目录）；
  - Codex 原生 `hooks.json` + `[hooks.state."<key>"]` 信任哈希预授信机制，以及 `app-server` 的 `skills/extraRoots/set` RPC；
  - OpenCode 与 Cursor 优先走 ACP JSON-RPC 长连接（原生传 `mcpServers` + `session/prompt` 热续话 + `aroundSessionOpen` 即用即删临时规则），旧版 CLI 自动降级单轮 CLI；
  - MCP 同名避让与会话级隔离注入。
- **舍弃**：
  - 不引入类似 Orca 的常驻本地 HTTP Hook Server（ZeroFlow 已具备零依赖的 Rust `zf hook` 子命令 + 受权本地 Unix Socket / Named Pipe IPC，继续由 `zf hook` 统一承载本地安全红线与宿主咨询，OpenCode 仅通过 40 行轻量 JS 插件转发调用 `zf hook`）。

### 3.2 分层架构与 Crate 依赖图

```mermaid
flowchart TD
    UI["桌面端 RuntimesView.tsx / zf-workbench"] --> ORCH["zf-orchestrator"]
    subgraph ORCH_MOD["上下文与执行规范管道"]
        SB["skill_bundle.rs\n双形态 Skill 挂载包"]
        CA["context_assembler.rs\n4 层纯函数装配 (全渐进披露)"]
        EB["exec_spec_builder.rs\n结构化 ExecRequest + context-manifest.json"]
        SB --> EB
        CA --> EB
    end
    ORCH --> ORCH_MOD
    EB -->|"zeroflow:runtime@2.0.0\n(zf-contracts / zf-host)"| PLUGINS

    subgraph PLUGINS["四大运行时 ZPF 插件"]
        P_CLAUDE["zf-runtime-claude\nstream-json + --settings + --mcp-config + --add-dir"]
        P_CODEX["zf-runtime-codex\napp-server + CODEX_HOME Overlay + Trust Hash"]
        P_OC["zf-runtime-opencode\nACP / CLI fallback + OPENCODE_CONFIG_DIR Overlay"]
        P_CUR["zf-runtime-cursor\nACP / CLI fallback + CURSOR_CONFIG_DIR Overlay"]
    end

    PLUGINS --> KIT["crates/zf-runtime-kit (零业务逻辑共享底座)\noverlay | acp | materialize | proc"]
    KIT --> CONTRACTS["crates/zf-contracts"]

    PLUGINS -.->|"Hook 触发调用"| ZFHOOK["crates/zf-cli/src/hook.rs\n按 ZF_RUNTIME 适配 4 运行时方言"]
    ZFHOOK -->|"受权本地 IPC (ZF_SOCKET + ZF_RUN_TOKEN)"| ORCH
```

**依赖红线**：`crates/zf-runtime-kit` 仅允许依赖 `zf-contracts` 与根 `Cargo.toml` 既有的通用基础 crate（`tokio`、`serde`、`serde_json`、`toml`、`ring`、`hex`、`thiserror`、`uuid`、`anyhow`；其中 SHA-256 直接复用 `ring::digest::SHA256` + `hex::encode`，不引入重复哈希 crate），**严禁反向依赖** `zf-engine`、`zf-orchestrator`、`zf-store`、`zf-workbench` 或 `zf-host`。

---

## 4. `zeroflow:runtime@2.0.0` WIT 契约规范

### 4.1 完整 WIT 定义

替换 `contracts/zeroflow.wit` 中的 `package zeroflow:runtime@1.0.0;` 为以下 `2.0.0` 契约（文件内其他 5 个 package `zeroflow:hook/checker/vcs/market/notifier@1.0.0` 保持不变）：

```wit
/// ZeroFlow 核心插件契约集（基于 ZeroPluginFW WIT 规范）。
package zeroflow:runtime@2.0.0;

interface types {
  /// 运行时加载 Skill 的原生投放方式。
  enum skill-delivery-mode {
    /// 支持原生目录/根路径挂载（Claude --add-dir / Codex skills/extraRoots/set / OpenCode >=2.0.14 skills.paths）。
    native-roots,
    /// 不支持原生 Skill 目录，仅在系统提示词注入精简路径索引由模型按需 Read。
    prompt-index-only,
  }

  /// 运行时底层会话传输协议形态。
  enum transport-mode {
    /// 原生流式控制协议（如 Claude Code stream-json）。
    native-stream,
    /// 结构化 JSON-RPC 应用服务器长连接（如 Codex app-server）。
    app-server,
    /// Agent Client Protocol JSON-RPC 长连接（OpenCode / Cursor 新版）。
    acp,
    /// 单轮非交互 CLI 子进程回退模式（OpenCode / Cursor 旧版）。
    one-shot-cli,
  }

  /// 运行时原生支持拦截的 5 类 Hook 能力位。
  record hook-capabilities {
    pre-tool-use: bool,
    post-tool-use: bool,
    session-start: bool,
    pre-compact: bool,
    stop: bool,
  }

  /// 运行时精细化真实能力声明（诚实反映当前本机版本探测结果）。
  record runtime-capability {
    transport: transport-mode,
    supports-resume: bool,
    supports-followup: bool,
    supports-mcp: bool,
    supports-tool-policy: bool,
    supports-reasoning-effort: bool,
    supports-compact: bool,
    skill-delivery: skill-delivery-mode,
    /// 恢复已有会话（resume）时是否仍需在每次启动时重新下发 system-prompt。
    /// true：恢复态也完整下发（如 Claude CLI 每次调用需 --append-system-prompt）；
    /// false：会话状态内已持久化系统指令，恢复态仅下发增量提醒。
    instructions-each-start: bool,
    hooks: hook-capabilities,
  }

  record slash-command-descriptor {
    name: string,
    description: option<string>,
    argument-hint: option<string>,
    kind: string,
    source: option<string>,
  }

  record model-descriptor {
    id: string,
    display-name: string,
    context-window: u32,
    description: option<string>,
    is-default: bool,
    default-reasoning-effort: option<string>,
    supported-reasoning-efforts: list<string>,
  }

  record runtime-info {
    id: string,
    display-name: string,
    cli-version: option<string>,
    binary-path: option<string>,
    online: bool,
    authenticated: bool,
    account-label: option<string>,
    status-message: option<string>,
    capabilities: runtime-capability,
    models: list<model-descriptor>,
    slash-commands: list<slash-command-descriptor>,
  }

  record env-pair {
    key: string,
    value: string,
  }

  record attachment-item {
    name: string,
    mime: string,
    path: string,
    size-bytes: u64,
    is-image: bool,
  }

  /// 平台无关的结构化 MCP 传输方式。
  enum mcp-transport {
    stdio,
    http,
    sse,
  }

  /// 平台无关的结构化 MCP Server 声明（不再传递 Claude 私有 mcp.json 路径）。
  record mcp-server-spec {
    id: string,
    transport: mcp-transport,
    command: option<string>,
    args: list<string>,
    url: option<string>,
    headers: list<env-pair>,
    env: list<env-pair>,
    /// 若为 true，说明这是 ZeroFlow 受控核心服务（如 zeroflow-ui），不得被用户同名 MCP 覆盖。
    priority: bool,
  }

  /// 平台无关的 Hook 事件类型。
  enum hook-event-kind {
    pre-tool-use,
    post-tool-use,
    session-start,
    pre-compact,
    stop,
  }

  /// 平台无关的结构化 Hook 声明（不再传递 Claude 私有 hooks.json 路径）。
  record hook-spec {
    event: hook-event-kind,
    /// 可选正则/字面匹配器（例如 SessionStart 严格使用 "compact|resume|clear"）。
    matcher: option<string>,
    /// 执行命令（不含外壳包裹，由各插件按自身方言序列化）。
    command: string,
    args: list<string>,
    timeout-secs: u32,
  }

  /// 平台无关的 Skill 挂载根声明（同时提供平铺目录与插件目录双形态）。
  record skill-root-spec {
    id: string,
    /// 平铺 Skill 根目录：`<root-dir>/<skill-id>/SKILL.md`（供 Codex / OpenCode 原生挂载）。
    root-dir: string,
    /// 插件目录形态：`<plugin-dir>/.claude/skills/<skill-id>` 与 `<plugin-dir>/skills/<skill-id>`（供 Claude --add-dir，且绝不含 settings.json / CLAUDE.md）。
    plugin-dir: string,
  }

  /// 平台无关的工具安全策略声明。
  record tool-policy-spec {
    allow-shell: bool,
    allow-file-write: bool,
    allowed-tools: list<string>,
    disallowed-tools: list<string>,
    /// 已解析的 `zf` 可执行文件绝对路径（供插件/Hook 桥接器直接调用，零 PATH 猜测）。
    zf-bin-path: string,
  }

  record exec-request {
    cwd: string,
    /// 本次节点执行的隔离暂存目录（用于存放 Overlay、审计清单与插件私有中间文件）。
    stage-dir: string,
    model: string,
    reasoning-effort: option<string>,
    binary-path: option<string>,
    extra-args: list<string>,
    system-prompt: string,
    prompt: string,
    attachments: list<attachment-item>,
    env: list<env-pair>,
    mcp-servers: list<mcp-server-spec>,
    hooks: list<hook-spec>,
    skill-roots: list<skill-root-spec>,
    tool-policy: tool-policy-spec,
    resume-session-id: option<string>,
    timeout-ms: u64,
    semantic-inactivity-ms: u64,
  }

  record token-usage {
    input-tokens: u64,
    output-tokens: u64,
    cache-read-tokens: u64,
  }

  /// 开放变体（ZPF ADR-015）：未来新增遥测事件仅升 minor。
  /// @open
  variant agent-event {
    session-bound(string),
    thinking-delta(string),
    text-delta(string),
    tool-started(tuple<string, string>),
    tool-finished(tuple<string, bool, string>),
    usage(token-usage),
    warning(string),
    /// 当请求中的某项非致命能力无法在当前 CLI 版本原生落地而触发显式降级时发射。
    capability-degraded(string),
    completed(option<string>),
    failed(string),
  }
}

interface adapter {
  use types.{runtime-info, exec-request, agent-event, env-pair, attachment-item, slash-command-descriptor};

  /// @idempotent
  /// @timeout(10s)
  probe: func() -> runtime-info;

  /// @idempotent
  /// @timeout(15s)
  probe-with-config: func(binary-path: option<string>, env: list<env-pair>) -> runtime-info;

  /// @idempotent
  /// @timeout(15s)
  probe-commands: func(cwd: option<string>, binary-path: option<string>, env: list<env-pair>) -> list<slash-command-descriptor>;

  resource agent-session {
    events: func() -> stream<agent-event>;
    send-followup: func(message: string, attachments: list<attachment-item>) -> result<_, string>;
    interrupt: func() -> result<_, string>;
  }

  /// @timeout(none)
  execute: func(req: exec-request) -> result<own<agent-session>, string>;
}
```

### 4.2 全仓契约版本同步清单（8 处）

1. `contracts/zeroflow.wit`：`package zeroflow:runtime@2.0.0;`
2. `crates/zf-host/src/zpf_host.rs`：接口解析与 `zeroflow:runtime/adapter@2.0.0` 绑定；
3. `plugins/zf-runtime-claude/zpf.toml`
4. `plugins/zf-runtime-codex/zpf.toml`
5. `plugins/zf-runtime-opencode/zpf.toml`
6. `plugins/zf-runtime-cursor/zpf.toml`
7. `crates/zf-orchestrator/tests/stub_runtime.rs`（以及所有测试中引用旧 `RuntimeCapability` / `ExecRequest` 的构造点）
8. `apps/desktop/src/preview/mockBackend.ts` 及 `apps/desktop/src/types.ts`

### 4.3 四大运行时真实能力声明矩阵

| 能力字段 | Claude Code | Codex CLI (`app-server`) | OpenCode (ACP / 旧版 CLI) | Cursor (`cursor-agent` ACP / 旧版 CLI) |
| --- | --- | --- | --- | --- |
| `transport` | `native-stream` | `app-server` | `>= 1.0` 探测支持 `acp` 时 `acp`，否则 `one-shot-cli` | 探测支持 `acp` 时 `acp`，否则 `one-shot-cli` |
| `supports-resume` | `true` | `true` | `true`（ACP `session/load` / CLI `--session`） | `true`（ACP `session/load` / CLI `--resume`） |
| `supports-followup` | `true` | `true` | ACP：`true`；旧版 CLI：`false` | ACP：`true`；旧版 CLI：`false` |
| `supports-mcp` | `true` | `true` | `true` | ACP：`true`；旧版 CLI：`false` |
| `supports-tool-policy` | `true` | `true` | `true`（ACP `request_permission` + 插件 `PreToolUse`） | `true`（ACP `request_permission` + `hooks.json`） |
| `supports-reasoning-effort` | `true` | `true` | `false` | `false` |
| `supports-compact` | `true` | `true` | `false` | `false` |
| `skill-delivery` | `native-roots` | `native-roots` | `>= 2.0.14`：`native-roots`；`< 2.0.14`：`prompt-index-only` | `prompt-index-only` |
| `instructions-each-start` | `true` | `false` | `false`（ACP 长会话）/ `true`（旧版 CLI） | `false`（ACP）/ `true`（旧版 CLI） |
| `hooks.pre-tool-use` | `true` | `true` | `true` | `true` |
| `hooks.post-tool-use` | `true` | `true` | `true` | `true` |
| `hooks.session-start` | `true` | `true` | `true` | `true` |
| `hooks.pre-compact` | `true` | `true` | `false` | `false` |
| `hooks.stop` | `true` | `true` | `true` | `true` |

---

## 5. 上下文装配管道与 `execenv.rs` 拆分重构

将当前 1087 行单体文件 `crates/zf-orchestrator/src/execenv.rs` 拆分为 3 个单一职责子模块（位于 `crates/zf-orchestrator/src/execenv/`，由 `mod.rs` 导出清晰公共 API）：

```text
crates/zf-orchestrator/src/execenv/
├── mod.rs                # 公共类型定义、PreparedExecEnv 生命周期与统一入口
├── skill_bundle.rs       # 双形态 Skill 挂载目录构建（零污染、保留可执行权限）
├── context_assembler.rs  # 4 层纯函数系统提示词与首轮提示词装配（全渐进披露、零内联）
└── exec_spec_builder.rs  # 结构化 ExecRequest 装配 + context-manifest.json + dev_trace
```

### 5.1 `skill_bundle.rs`：双形态 Skill 挂载包

输入：节点所需的 `ResolvedSkillEntry` 列表（含 `id`、源目录 `source_dir`、元数据 `description`、附属脚本列表、`mandatory: bool`）与 `stage_dir`。

输出：`SkillRootSpec { id, root_dir, plugin_dir }` 与每个技能的标准化绝对 `skill_md_path`。

在 `<stage_dir>/skills-bundle/` 下构建双形态布局：

```text
<stage_dir>/skills-bundle/
├── flat/                          # -> SkillRootSpec.root_dir
│   ├── zf-core/
│   │   ├── SKILL.md
│   │   └── scripts/...            # 递归拷贝并保留 Unix 0755 可执行位
│   └── <other-skill>/
│       └── SKILL.md
└── plugin/                        # -> SkillRootSpec.plugin_dir
    ├── .claude/
    │   └── skills/
    │       ├── zf-core -> ../../flat/zf-core
    │       └── <other-skill> -> ../../flat/<other-skill>
    └── skills/
        ├── zf-core -> ../flat/zf-core
        └── <other-skill> -> ../flat/<other-skill>
```

**强不变量**：
1. `plugin/` 目录下**严禁**生成任何 `settings.json`、`CLAUDE.md`、`AGENTS.md` 或 `.mcp.json`（避免被 Claude `--add-dir` 或其他运行时隐式加载污染行为）。
2. 复制附属脚本与二进制资源时，POSIX 平台必须显式保留源文件的可执行权限位（`mode & 0o111 != 0`）；若无 `source_dir`（纯内存文本技能），则在 `flat/<skill-id>/SKILL.md` 原子写入文本内容。
3. 符号链接构造在 Windows 无符号链接权限时自动降级为目录拷贝，保证跨平台一致。
4. 节点执行结束 `PreparedExecEnv::drop` 回收 `stage_dir` 时自动清理全部临时 Skill 挂载包。

### 5.2 `context_assembler.rs`：4 层纯函数上下文装配（全渐进披露、零内联）

`assemble_context(input: &ContextAssembleInput) -> AssembledContext` 为纯函数（无磁盘写、无网络调用，支持全矩阵单元测试），严格按以下 4 层固定顺序组装 `system_prompt`：

1. **L1 角色身份层（Agent Persona）**：
   - 解析并注入节点绑定 `agent.md` 的正文（移除 frontmatter）；
   - 记录实际命中的物理路径到 `agent_source_path`（优先级：工作流包内 `agents/<id>.md` > 工作区 `.zeroflow/agents/<id>.md` > 用户共享库 > 内置 `builtins/agents/<id>.md`），若未命中任何文件则显式记录 `fallback_default` 并写入告警，彻底杜绝“`agent.md` 静默失效无人知晓”。
2. **L2 节点契约层（`<zeroflow_node_contract>`）**：
   - 必含：节点标题、节点类型、角色标签、工作流目标、节点目标、验收标准列表、**精确交付件清单**（名称、类型、目标路径、是否必选、是否需人工评审、说明、模板路径）、合法出口列表（`id` / `label` / `kind`）；
   - **按 `capabilities.supports_mcp` 动态切换交互指引**：
     - 当 `supports_mcp == true`：明确指导优先使用 `zeroflow-ui` MCP 3 工具（`ask_user` / `request_review` / `report_progress`）与人交互，交付件登记与节点状态更新继续使用 `zf` CLI；
     - 当 `supports_mcp == false`（如 Cursor 旧版 CLI）：隐藏 MCP 工具说明，显式给出 `zf ask` / `zf review` / `zf artifact register` CLI 等价指令，避免模型徒劳尝试不存在的 MCP 工具。
3. **L3 技能导航层（`<zeroflow_skills>`，全渐进披露、零正文内联）**：
   - **铁律**：无论技能是必遵主技能还是可选辅助技能，**绝不内联任何 `SKILL.md` 正文到 `system_prompt`**；
   - 仅输出紧凑索引表，分为「本节点必遵技能（执行前必须先 Read）」与「可用扩展技能（命中场景时 Read）」两段，每项包含：技能 ID、一句话触发用途（截取 ≤ 120 字）、`SKILL.md` 绝对路径（指向 `skills-bundle/flat/<id>/SKILL.md`）、以及该技能目录下附带的脚本/参考文件相对清单；
   - **硬字节预算**：整个 `<zeroflow_skills>` 区块上限严格控制在 **8192 字节**（8 KB）。超出时按「保留全部必遵技能完整条目 → 截断可选技能说明 → 超量可选技能仅保留 ID 与路径指针」三级裁剪，绝不静默丢弃必遵技能。
4. **L4 动态记忆与返工上下文层（预算 ≤ 1500 字节）**：
   - 依次注入上游节点召回提示（`upstream_recall_hints`）、人工打回/审查返工指令（`rework_context`）、经验证生效的 RSI Playbook 历史经验（`playbook_lessons`），总字节严格截断至 ≤ 1500 字节（返工指令最高优先级，不因 Playbook 被挤出）。

**恢复态（`resume_session_id.is_some()`）差异化下发规则**：
- 当运行时声明 `capabilities.instructions_each_start == true`（如 Claude CLI、旧版单轮 CLI）：恢复态仍下发完整 4 层 `system_prompt`；
- 当运行时声明 `capabilities.instructions_each_start == false`（如 Codex `app-server`、OpenCode/Cursor ACP 长会话）：`system_prompt` 仅下发简短的增量节点状态摘要（`node_id`、未完成必选交付件、新增返工上下文），避免在已持有人格和技能上下文的长会话中二次重复灌入。

### 5.3 `SessionStart` 重复注入根治与 `Stop` Hook 开关治理

1. **`SessionStart` Matcher 收紧**：
   - `ExecSpecBuilder` 生成的 `HookSpec { event: HookEventKind::SessionStart, ... }`，其 `matcher` 固定设为 `Some("compact|resume|clear".to_string())`；
   - 首轮会话启动时（事件 `source == "startup"`）**零触发**，彻底消除与首轮 `system_prompt` 的重复注入；仅在上下文压缩后（`compact`）、断点恢复后（`resume`）或清屏后（`clear`）注入精简的节点状态找回提示。
   - 双重保险：`zf hook session-start` 内部同样检查 payload 中的 `source` 字段，若运行时不支持 matcher 过滤且传入 `source == "startup"`，立即返回空 `{}`（零额外上下文输出）。
2. **`Stop` Hook 可配置裁剪**：
   - `RuntimeConfigRecord` 新增 `disable_native_stop_hook: bool`（默认 `false`）；
   - 当 `disable_native_stop_hook == true` 时，`ExecSpecBuilder` 在生成 `ExecRequest.hooks` 阶段主动移除 `HookEventKind::Stop` 条目，同时在 `context-manifest.json` 中记录 `stop_hook_mode = "backend_nudge_only"`；
   - 编排器 `runner.rs` 原有的后端兜底机制 `node_finish_nudged`（会话自然结束后检测到仍有必选交付件未登记且无挂起审批时自动 `send_followup` 补救）无缝接管，确保关闭原生 Stop 拦截后流程依然闭环。

### 5.4 `exec_spec_builder.rs` 与 `context-manifest.json` 审计清单

每次节点派发，除了组装纯结构化 `ExecRequest` 外，必须原子写入 `<stage_dir>/context-manifest.json` 并在 `dev_trace` 中记录同源 Span。清单结构如下：

```json
{
  "schema_version": 1,
  "flow_id": "flow-xxx",
  "node_key": "design_spec",
  "agent_run_id": "run-xxx",
  "runtime_id": "codex",
  "transport": "app-server",
  "skill_delivery": "native-roots",
  "is_resume": false,
  "agent_id": "architect",
  "agent_source_path": "/path/to/agents/architect.md",
  "system_prompt_bytes": 4820,
  "layers": {
    "l1_agent_bytes": 1420,
    "l2_contract_bytes": 1680,
    "l3_skills_bytes": 1310,
    "l4_dynamic_bytes": 410
  },
  "artifacts_injected": ["docs/design-spec.md"],
  "skills": [
    {
      "id": "zf-core",
      "mandatory": true,
      "inlined": false,
      "skill_md_path": "/tmp/zf-stage-.../skills-bundle/flat/zf-core/SKILL.md"
    }
  ],
  "mcp_servers": ["zeroflow-ui"],
  "hooks": [
    { "event": "pre-tool-use", "matcher": null },
    { "event": "session-start", "matcher": "compact|resume|clear" },
    { "event": "stop", "matcher": null }
  ],
  "stop_hook_mode": "native_and_backend_nudge",
  "degradations": []
}
```

---

## 6. `crates/zf-runtime-kit` 共享底座设计

在 workspace 新增 `crates/zf-runtime-kit`，作为四个运行时插件的公共基础设施层：

```text
crates/zf-runtime-kit/
├── Cargo.toml
└── src/
    ├── lib.rs
    ├── overlay.rs      # 受管配置目录 Overlay + 原子 0600 写入 + RAII 清理
    ├── acp.rs          # 通用 ACP JSON-RPC 2.0 引擎（stdio 帧、权限桥接、热续话）
    ├── materialize.rs  # 四大运行时方言纯函数翻译器 + Codex Trust Hash + OpenCode JS 插件
    └── proc.rs         # 二进制探测、版本解析、SemVer 门限、跨平台进程树回收
```

### 6.1 `overlay.rs`：严格零污染配置目录 Overlay

**核心目标**：让运行时子进程在私有 `<stage_dir>/overlay-<runtime>/` 中工作，自动继承用户认证态与个人偏好，同时把 ZeroFlow 注入的 `hooks.json`、`config.toml`、`plugins/`、`AGENTS.md` 等完全隔离在私有目录内，**用户真实配置目录（`~/.codex`、`~/.config/opencode`、`~/.cursor`、`~/.claude`）0 字节写入、0 文件增删**。

**关键 API**：

```rust
pub struct OverlayOptions {
    /// 用户真实配置源目录（例如 `~/.codex`），不存在时视为空源目录。
    pub source_dir: Option<PathBuf>,
    /// 私有 Overlay 目标目录（位于 `<stage_dir>/overlay-<runtime>`）。
    pub overlay_dir: PathBuf,
    /// 需要排除、由 ZeroFlow 独立生成覆写而不链接回源目录的顶层条目名列表。
    /// 例如 Codex: `["hooks.json", "config.toml"]`；
    /// OpenCode: `["plugins", "AGENTS.md", "opencode.json"]`；
    /// Cursor: `["hooks.json"]`。
    pub exclude_entries: Vec<String>,
    /// Windows 无符号链接权限时，允许安全拷贝的白名单认证/会话文件名（严格 0600）。
    pub windows_copy_allowlist: Vec<String>,
}

pub struct OverlayGuard {
    /// 经 `std::fs::canonicalize` 规范化后的 Overlay 绝对路径（消除 macOS `/var` -> `/private/var` 差异）。
    canonical_root: PathBuf,
}

impl OverlayGuard {
    pub fn prepare(opts: &OverlayOptions) -> Result<Self, OverlayError>;
    pub fn root(&self) -> &Path;
    /// 原子写入（同目录临时文件 + chmod 0600 + rename），防止半写文件与凭据泄漏。
    pub fn write_atomic_0600(&self, rel_path: &str, bytes: &[u8]) -> Result<PathBuf, OverlayError>;
}
```

**安全与清理铁律**：
1. **绝不退化为直接修改用户目录**：若 `OverlayGuard::prepare` 失败（如磁盘满或权限不足），返回明确 `OverlayError` 并中止本次会话启动，严禁绕过 Overlay 写入 `~/.codex` / `~/.config/opencode` / `~/.cursor`。
2. **Drop 绝不跟随符号链接**：`OverlayGuard::drop` 手动遍历 `overlay_dir`，对每个条目通过 `fs::symlink_metadata` 判定：
   - 若为符号链接（symlink / junction），仅 `remove_file`（Windows 目录联结用 `remove_dir`）删除链接本体，**严禁进入目标路径**；
   - 仅递归删除 Overlay 内部自建的真实子目录与文件，最后删除 `overlay_dir` 本身。
3. **Canonical 路径规范化**：创建 `overlay_dir` 后立即执行 `fs::canonicalize`，所有传给子进程的环境变量（`CODEX_HOME`、`OPENCODE_CONFIG_DIR`、`CURSOR_CONFIG_DIR`）以及 Codex Hook Trust Hash 的 key 计算均统一使用该 canonical 路径，彻底消除 macOS `/var` 与 `/private/var` 路径不匹配导致的信任校验失效。

### 6.2 `acp.rs`：轻量通用 ACP JSON-RPC 2.0 引擎

供 `zf-runtime-opencode` 与 `zf-runtime-cursor` 共用，通过标准 stdio 换行分隔 JSON-RPC 2.0 驱动任意兼容 ACP 的运行时 CLI。

**生命周期与核心能力**：

1. **启动与握手**：拉起子进程（纳入独立进程组）→ 发送 `initialize`（声明客户端能力与工具权限回调支持）→ 解析 `agentCapabilities`；
2. **会话建立与 `around_session_open` 钩子**：
   - 支持注册 `around_session_open` 生命周期钩子：在 `session/new` 或 `session/load` 前执行准备（如 Cursor 在工作区写入极短命临时规则文件），无论 RPC 成功或失败，**在 RPC 返回的同一毫秒立即执行清理回调并删除临时文件**，确保工作区零残留；
   - `session/new` / `session/load` 原生传入经过翻译的 `mcpServers` 数组（stdio / http / sse），无需写入项目根目录 `.mcp.json`；
   - 收到会话 ID 后立即发射 `AgentEvent::SessionBound(session_id)`。
3. **流式通知归一化**：
   - 将 ACP `session/update` 通知（`agent_message_chunk`、`agent_thought_chunk`、`tool_call`、`tool_call_update`、`usage`）统一映射为 ZeroFlow `AgentEvent`（`TextDelta`、`ThinkingDelta`、`ToolStarted`、`ToolFinished`、`Usage`）。
4. **工具权限同步桥接（`session/request_permission`）**：
   - 当 ACP Agent 发起 `session/request_permission` 反向请求时，引擎从请求中提取工具名与参数 JSON，直接调用本地 `tool_policy.zf_bin_path` 执行 `zf hook pre-tool`（注入完整 `ZF_*` 环境与 `ZF_RUNTIME`），依据返回的 allow/deny 决策立即回复 ACP 权限响应（`allow_once` / `reject_once` + 阻断原因），实现 ACP 路径下 ZeroFlow 安全红线与审批门控 100% 强制生效。
5. **热续话与中断**：
   - `send_followup` 直接在现有长连接上发送新一轮 `session/prompt`（无需重启进程、零冷启动开销）；
   - `interrupt` 发送 `session/cancel` 通知，超时未收敛再触发进程组回收。

### 6.3 `materialize.rs`：四大方言纯函数翻译器

所有方言翻译均为**纯函数**（输入 `ExecRequest` 子集与目标路径，输出结构化 JSON/TOML/JS 字符串），便于 100% 离线快照单测。

**统一命令行安全拼接（`shell_join_command`）**：
Claude、Codex、Cursor 的 `hooks.json` 均要求 `command` 为单行可执行命令字符串，而 `HookSpec` 使用结构化的 `command: String` + `args: Vec<String>`。`materialize.rs` 提供跨平台安全转义函数 `shell_join_command(command, args)`（POSIX 使用单引号安全转义；Windows 使用 `cmd`/PowerShell 安全的双引号转义），保证当 `zf` 路径或参数包含空格（如 `Application Support` / `Program Files`）或特殊字符时 100% 正确执行。

1. **Claude 方言翻译**：
   - `render_claude_mcp_json(servers: &[McpServerSpec]) -> Value`：生成标准 `{ "mcpServers": { ... } }`，按 transport 输出 `stdio`（`command`/`args`/`env`）或 `http`/`sse`（`type`/`url`/`headers`）；
   - `render_claude_settings_json(hooks: &[HookSpec], tool_policy: &ToolPolicySpec) -> Value`：生成 `{ "hooks": { "PreToolUse": [...], "SessionStart": [...], "PreCompact": [...], "Stop": [...], "PostToolUse": [...] } }`（以及允许/禁止工具声明）。
2. **Codex 方言翻译与 Trust Hash 精确算法**：
   - **MCP 参数渲染**：`render_codex_mcp_cli_overrides(servers: &[McpServerSpec]) -> (Vec<String>, Vec<(String, String)>)`，使用点号路径 `-c mcp_servers.<name>.command=...` / `-c mcp_servers.<name>.args=[...]` / `-c mcp_servers.<name>.url=...`；对 `Authorization: Bearer <token>` 请求头自动提取为会话级临时环境变量（如 `ZF_MCP_TOKEN_<ID>`）并生成 `-c mcp_servers.<name>.bearer_token_env_var="ZF_MCP_TOKEN_<ID>"`，严禁在命令行 `ps` 中暴露明文 Token。
   - **`hooks.json` 渲染**：`render_codex_hooks_json(hooks: &[HookSpec]) -> Value`，严格匹配 `codex-rs/config/src/hook_config.rs` 的 `HooksFile` 结构（`{ "hooks": { "PreToolUse": [...], "PostToolUse": [...], "SessionStart": [...], "PreCompact": [...], "Stop": [...] } }`，每项为 `{ "matcher": ..., "hooks": [{ "type": "command", "command": "...", "timeout": <u64>, "async": false }] }`）。
   - **Codex Trust Hash 精确算法**（严格对拍 `codex-rs/hooks/src/engine/discovery.rs` + `codex-rs/config/src/fingerprint.rs`）：
     1. 对每个 `event_name` 的第 `group_index` 个 `MatcherGroup` 的第 `handler_index` 个 `HookHandlerConfig::Command`，构造归一化对象：
        - `event_name` 使用 Codex 内部 snake_case 标签：`pre_tool_use`、`post_tool_use`、`session_start`、`pre_compact`、`stop`；
        - `timeout` 归一化：`timeout_sec.unwrap_or(600).max(1)`；
        - 序列化目标结构为 `{ "event_name": "<label>", "hooks": [{ "async": false, "command": "<cmd>", "timeout": <u64>, "type": "command" }], "matcher": "<m>" }`（仅当 `matcher` 为 `Some` 且非空时包含 `"matcher"` 键；其余 `None` 可选字段不输出，与 `TomlValue::try_from` 语义完全一致）；
     2. 递归按字典序排序所有 JSON Object 的 key，紧凑无空格序列化为 UTF-8 字节；
     3. 计算 SHA-256 摘要，格式化为 `sha256:<64位小写hex>`；
     4. 构造 state key：`format!("{}:{}:{}:{}", canonical_hooks_json_path.display(), event_label, group_index, handler_index)`（注意：使用规范化后的绝对文件路径，无 `file:` 前缀）；
     5. 合并用户原 `~/.codex/config.toml`（只读加载后在内存中合并，不回写用户文件）并写入 Overlay 的 `config.toml`：
        - 保留用户原配置所有键值；
        - 若原配置无同名 `mcp_servers.<id>` 则保持，对 ZeroFlow `priority == true` 的核心 MCP 强制以会话 `-c` 覆盖，非 priority 第三方 MCP 遵循同名避让原则（若用户已在个人 `config.toml` 中配置同名 MCP 且非 `priority`，保留用户配置并记录日志）；
        - 写入 `[hooks.state."<toml_escaped_key>"]`，设置 `enabled = true` 与 `trusted_hash = "sha256:<hex>"`（其中 `toml_escaped_key` 严格转义 `\` 与 `"`）。
3. **OpenCode 方言翻译**：
   - `render_opencode_config_content(servers, skill_roots, cli_version, system_prompt_file) -> Value`：
     - 兼容版本差异：OpenCode 1.x 使用顶层 `mcp` 字典，OpenCode 2.x 使用 `mcp.servers`（ACP 模式下同时通过 `session/new` 原生传 `mcpServers`）；
     - 系统指令注入：将 `system_prompt` 写入 `<stage_dir>/system-prompt.md` 后，1.x 通过 `OPENCODE_CONFIG_CONTENT` 的 `instructions: ["<stage_dir>/system-prompt.md"]` 指向该文件；2.x 将用户原 `~/.config/opencode/AGENTS.md`（若存在，只读读取）与 ZeroFlow `system_prompt` 合并后写入 Overlay 根目录的 `AGENTS.md`（不修改用户原文件）；
     - 版本 `>= 2.0.14` 时额外写入 `skills: { paths: [root_dir...] }` 实现原生 Skill 挂载；
     - 配置 JSON 通过环境变量 `OPENCODE_CONFIG_CONTENT` 注入，避免落盘暴露。
   - **轻量 Hook 桥接插件** `render_opencode_hook_plugin_js(hooks: &[HookSpec], zf_bin: &str) -> String`：
     - 写入 Overlay `plugins/zeroflow-hook-plugin.js`；
     - 纯 Node/Bun 标准库（仅 `node:child_process`，零外部 npm 依赖），监听 OpenCode 插件事件 `tool.execute.before`、`tool.execute.after`、`session.created` / `session.compacted`、`session.idle`（若 `hooks` 包含 `Stop`）；
     - 使用 `execFileSync(process.env.ZF_BIN, ['hook', '<subcmd>'], { input: JSON.stringify(payload), env: { ...process.env, ZF_RUNTIME: 'opencode' }, timeout: timeoutMs })` 同步调用 Rust `zf hook`；
     - 依据 `zf hook` 返回的标准化决策抛错阻断（`PreToolUse`）、追加系统上下文或触发续话提醒（`Stop`）。
4. **Cursor 方言翻译**：
   - `render_cursor_hooks_json(hooks: &[HookSpec]) -> Value`：严格遵循 Cursor `hooks.json` version 1 格式（`{ "version": 1, "hooks": { "beforeShellExecution": [...], "beforeMCPExecution": [...], "afterFileEdit": [...], "sessionStart": [...], "stop": [...] } }`，每项为 `{ "command": "..." }` 扁平对象）；
   - 通过 `CURSOR_CONFIG_DIR` 指向 Overlay 目录，用户 `~/.cursor/hooks.json` 完全不受影响；
   - **瞬时规则文件与零残留清理**：`render_cursor_temp_rule_mdc(system_prompt: &str) -> String` 生成带 `alwaysApply: true` frontmatter 的 `.mdc` 内容，由 `around_session_open` 在 `session/new` 前写入 `<cwd>/.cursor/rules/zf-session-<short_uuid>.mdc`；无论 `session/new` 成功、失败或超时，均在返回瞬间通过 RAII Guard 删除该文件，且若 `.cursor/rules` / `.cursor` 为本次临时新建且已为空则一并移除，确保工作区 `git status` 零残留；若工作区只读无法创建临时规则文件，则自动降级为将 `system_prompt` 拼入首轮 prompt 前置块并发射 `AgentEvent::CapabilityDegraded("cursor_temp_rule_readonly_fallback")`。

### 6.4 `proc.rs`：进程与二进制探测工具

- `find_binary(explicit: Option<&str>, candidates: &[&str], env: &[(String, String)]) -> Option<PathBuf>`：优先使用用户显式路径，其次按覆盖 `PATH` + 常见本机安装目录（`~/.local/bin`、`/opt/homebrew/bin`、`~/.npm-global/bin`、`~/.bun/bin`、Windows `%APPDATA%\npm`）探测；
- `read_cli_version(bin: &Path, args: &[&str]) -> Option<SemVer>`：带 5s 超时执行版本探测，解析标准 `major.minor.patch`；
- `spawn_isolated_process(...)` 与 `kill_process_tree(child)`：POSIX 下创建独立会话/进程组（`setsid`）并在 Drop/Interrupt 时先 `SIGTERM` 再宽限 1.5s 后 `SIGKILL` 整棵进程组（`-pgid`）；Windows 下通过 `taskkill /PID <pid> /T /F` 彻底回收子进程树，确保 ZeroPluginFW `$release` 零僵尸进程泄漏。

---

## 7. 四大运行时插件实现规格、`zf hook` 适配与系统同步面

### 7.1 四大插件端到端翻译矩阵

| 维度 | `zf-runtime-claude` | `zf-runtime-codex` | `zf-runtime-opencode` | `zf-runtime-cursor` |
| --- | --- | --- | --- | --- |
| **启动命令** | `claude -p --output-format stream-json --input-format stream-json --verbose` | `codex app-server`（JSON-RPC stdio） | 首选 `opencode acp`；旧版回退 `opencode run --format json` | 首选 `cursor-agent --disable-auto-update acp`；旧版回退 `cursor-agent -p --output-format stream-json` |
| **系统指令注入** | `--append-system-prompt <system_prompt>`（超过 32KB 或含特殊字符时自动落 `<stage_dir>/system-prompt.md` 并传 `--append-system-prompt-file`） | `thread/start` 传 `developerInstructions`（`resume` 走 `thread/resume`，仅在增量非空时追加） | 1.x：`OPENCODE_CONFIG_CONTENT` `instructions: ["<stage_dir>/system-prompt.md"]`；2.x：Overlay `AGENTS.md`（合并用户原文件只读内容） | ACP：`around_session_open` 瞬时写入 `<cwd>/.cursor/rules/zf-session-<uid>.mdc`（打开即删）；只读或旧版 CLI：拼入首轮 prompt 前置块 |
| **Skill 挂载** | `--add-dir <skill_root.plugin_dir>`（可重复） | `skills/extraRoots/set` RPC 传 `[skill_root.root_dir...]` | `>= 2.0.14`：`OPENCODE_CONFIG_CONTENT` `skills.paths`；`< 2.0.14`：降级 `PromptIndexOnly` | `PromptIndexOnly`（零目录侵入） |
| **MCP 注入** | `--mcp-config=<stage_dir>/mcp.json --strict-mcp-config`（**必须使用 `=` 单 token** 防止 variadic 参数吞掉后续 prompt） | `-c mcp_servers.<id>.*` 点号覆盖，Bearer Token 经 `bearer_token_env_var` | ACP：`session/new` 传 `mcpServers` + `OPENCODE_CONFIG_CONTENT`；旧版 CLI：`OPENCODE_CONFIG_CONTENT` | ACP：`session/new` 传 `mcpServers`；旧版 CLI：发射 `CapabilityDegraded("mcp_unsupported_in_legacy_cli")` |
| **Hook 注入** | `--settings <stage_dir>/claude-settings.json` | 受管 `CODEX_HOME` Overlay：`hooks.json` + `config.toml` `[hooks.state.*]` 预授信 Trust Hash | 受管 `OPENCODE_CONFIG_DIR` Overlay：`plugins/zeroflow-hook-plugin.js` | 受管 `CURSOR_CONFIG_DIR` Overlay：`hooks.json` (version 1) |
| **工具策略** | `--disallowedTools` + `PreToolUse` Hook | `approvalPolicy` + `sandboxPolicy` + `PreToolUse` Hook | ACP `session/request_permission` + 插件 `tool.execute.before` | ACP `session/request_permission` + `beforeShellExecution` / `beforeMCPExecution` |
| **隔离防污染** | 全部配置位于 `<stage_dir>`，不碰 `~/.claude` | `CODEX_HOME=<canonical_overlay>`，不碰 `~/.codex` | `OPENCODE_CONFIG_DIR=<canonical_overlay>`，不碰 `~/.config/opencode` | `CURSOR_CONFIG_DIR=<canonical_overlay>`，不碰 `~/.cursor` |
| **环境变量标记** | `ZF_RUNTIME=claude` | `ZF_RUNTIME=codex` | `ZF_RUNTIME=opencode` | `ZF_RUNTIME=cursor` |

### 7.2 错误分级与能力降级规范

| 故障类别 | 处理策略 | 具体行为 |
| --- | --- | --- |
| **隔离红线错误（Hard Fail）** | 立即中止启动，返回 `Err(...)` | Overlay 创建失败、符号链接保护检查失败、Codex `config.toml` 序列化失败、二进制未找到或未登录认证。**严禁静默绕过 Overlay 写入用户目录**。 |
| **协议可降级（Graceful Degrade）** | 显式发射 `AgentEvent::CapabilityDegraded(reason)` 并切换回退通道 | OpenCode/Cursor 旧版 CLI 不支持 `acp` → 自动回退 `one-shot-cli` 并声明降级原因；OpenCode `< 2.0.14` 不支持 `skills.paths` → 自动退化为 `prompt-index-only` 并通知上层。 |
| **运行期单次 RPC 失败** | 按重要度区分 | Codex `skills/extraRoots/set` 失败 → 发射 `CapabilityDegraded`（因 `<zeroflow_skills>` 已具备精确绝对路径，模型仍可 `Read`，不阻断执行）；`thread/start` / `session/new` 失败 → 发射 `AgentEvent::Failed` 并清理进程树。 |

### 7.3 `crates/zf-cli/src/hook.rs` 四运行时方言适配

`zf hook <pre-tool|session-start|pre-compact|stop|post-tool>` 新增统一输入归一化层与输出渲染层，依据环境变量 `ZF_RUNTIME`（`claude | codex | opencode | cursor`，缺省按 `claude` 兼容处理）进行适配：

| Hook 事件 | 输入差异归一化（stdin JSON → 内部 `NormalizedHookInput`） | 输出方言渲染（内部 `HookOutcome` → stdout JSON） |
| --- | --- | --- |
| `pre-tool` | 统一提取 `tool_name`（Claude/Codex `tool_name`；OpenCode `tool`；Cursor `command`→映射为 `Bash` 或 `tool_name`）与 `tool_input`（Claude/Codex `tool_input`；OpenCode `args`；Cursor 扁平字段打包）。 | Claude/Codex：`{ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow|deny", "permissionDecisionReason": "..." } }`；<br>Cursor：`{ "permission": "allow|deny", "user_message": "...", "agent_message": "..." }`；<br>OpenCode：`{ "decision": "allow|deny", "reason": "..." }`（由桥接 JS 插件解释）。 |
| `session-start` | 统一提取 `source`（`startup | compact | resume | clear`）；若 `source == "startup"`，**四大运行时一律直接返回 `{}`（零重复注入）**。 | Claude/Codex：`{ "hookSpecificOutput": { "hookEventName": "SessionStart", "additionalContext": "..." } }`；<br>Cursor/OpenCode：`{ "additionalContext": "..." }`。 |
| `pre-compact` | 提取 `trigger` 与当前会话 ID，向宿主请求压缩前节点摘要。 | Claude/Codex：`{ "systemMessage": "..." }`（或 `additionalContext`）。 |
| `stop` | 提取 `stop_hook_active`（防死循环保护，结合 `stage_dir/stop_block_count` 最多阻断 2 次）；经 IPC 查询宿主必选交付件与挂起审批状态。 | Claude/Codex：`{ "decision": "block", "reason": "..." }` 或 `{}`；<br>Cursor：`{ "followup_message": "..." }` 或 `{}`；<br>OpenCode：`{ "decision": "block", "reason": "..." }`（由桥接插件在 `session.idle` 触发续话）。 |
| `post-tool` | 提取工具名、错误标记与输出文本，执行 Prompt Injection 旁路扫描与审计落库。 | 若检出注入风险，按各运行时方言返回非阻断告警 `additionalContext` / `systemMessage`，否则 `{}`。 |

### 7.4 宿主、编排器、存储与桌面端最小同步面

1. **`crates/zf-store`**：
   - `runtime_configs` 表增量迁移新增 `disable_native_stop_hook INTEGER NOT NULL DEFAULT 0`；
   - `RuntimeConfigRecord` 新增 `pub disable_native_stop_hook: bool`（反序列化 `#[serde(default)]` 兼容历史快照）。
2. **`crates/zf-host`**：
   - 将运行时插件宿主代理升级至 `zeroflow:runtime@2.0.0`，完整转发新版 `RuntimeCapability`、`ExecRequest` 与 `AgentEvent::CapabilityDegraded`。
3. **`crates/zf-orchestrator`**：
   - `runner.rs` 与 `copilot.rs` 切换调用新 `execenv::prepare_exec_env`（传入目标运行时已探测的 `RuntimeCapability` 与 `disable_native_stop_hook`）；
   - `runner.rs` 消费 `AgentEvent::CapabilityDegraded(msg)`，追加至 `context-manifest.json` 的 `degradations` 字段并以低噪系统信息写入时间线与 `dev_trace`；
   - 保持 `node_finish_nudged` 后端兜底逻辑完整，并在原生 Stop Hook 被禁用时记录诊断事件。
4. **`crates/zf-workbench` & `apps/desktop/src-tauri`**：
   - `RuntimeCapabilityDto`、`RuntimeConfigInput`、`RuntimeViewDto` 同步新增字段（`transport`、`skill_delivery`、`instructions_each_start`、`hooks` 细粒度对象、`disable_native_stop_hook`）。
5. **桌面端设置 → 运行时页（[RuntimesView.tsx](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/apps/desktop/src/views/RuntimesView.tsx) & [types.ts](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/apps/desktop/src/types.ts)）**：
   - 严守仓库 `AGENTS.md` Modern UI 规范（使用公共 `ui/` 组件与三层 Design Tokens，零硬编码色值、无 Emoji、字号 ≥ 11px）；
   - 在运行时详情面板清晰展示真实能力状态（传输协议模式、Skill 投放模式、MCP、工具策略、5 项 Hook 能力位）；
   - 新增「禁用原生 Stop 拦截（改由编排器后端兜底）」配置开关并持久化保存。

---

## 8. 分层验证与验收标准

所有验证分为三层，必须全部通过方可视为子项目 1 验收完成：

### 8.1 离线单元测试层（CI 必过，零外部 CLI 依赖）

1. **`zf-runtime-kit::overlay`**：
   - 验证普通条目全部通过符号链接暴露、排除条目绝不链接回源目录；
   - 验证 `OverlayGuard::drop` 后源目录中所有文件及子目录**零修改、零删除**；
   - 验证 canonical 路径与 `write_atomic_0600` 文件权限（POSIX `0o600`）；
   - 验证准备失败时严格返回错误，绝不触碰 `source_dir`。
2. **`zf-runtime-kit::materialize`**：
   - **Codex Trust Hash 黄金样本对拍测试**：选取与 `codex-rs/hooks/src/engine/discovery.rs` 实测一致的 `MatcherGroup` 与 `hooks.json` 样本（含 `matcher = None`、`matcher = Some("compact|resume|clear")`、含特殊引号与反斜杠路径），断言计算得到的 `key`、`trusted_hash` 与 TOML 转义键和 Codex 真实逻辑逐字节一致；
   - **4 大方言快照测试**：覆盖 Claude `mcp.json` / `settings.json`、Codex `-c mcp_servers.*`（含 `bearer_token_env_var` 零明文断言）与 `hooks.json`、OpenCode `OPENCODE_CONFIG_CONTENT`（1.x 与 `>= 2.0.14` 双版本分支）及 JS Hook 插件、Cursor `hooks.json` version 1。
3. **`zf-runtime-kit::acp`**：
   - 内置轻量 Mock ACP stdio 进程测试：覆盖 `initialize`、`session/new` 携带 `mcpServers`、`around_session_open` 在成功与错误双路径下均 100% 删除临时文件、`session/request_permission` 经 `zf hook pre-tool` 放行与拒绝、`session/prompt` 热续话、`session/cancel` 中断与进程树清理。
4. **`zf-orchestrator::execenv`**：
   - `skill_bundle`：验证 `flat/` 与 `plugin/` 双形态结构、脚本 `0755` 权限保留、`plugin/` 中绝对不存在 `settings.json` 与 `CLAUDE.md`；
   - `context_assembler`：验证 4 层顺序、**所有技能正文零内联**（断言 `system_prompt` 不包含技能正文特征段落）、`<zeroflow_skills>` 严格 ≤ 8192B、L4 严格 ≤ 1500B、`supports_mcp == false` 时自动切换 CLI 交互指引、`instructions_each_start == false` 时恢复态不重复下发、`agent_source_path` 精确溯源；
   - `exec_spec_builder`：验证 `SessionStart` matcher 固定为 `"compact|resume|clear"`、`disable_native_stop_hook == true` 时精准移除 `Stop` Hook 并写入 `context-manifest.json`。
5. **`zf-cli::hook`**：
   - 覆盖 `ZF_RUNTIME = claude | codex | opencode | cursor` × 5 种事件（`pre-tool` / `session-start` / `pre-compact` / `stop` / `post-tool`），明确断言 `session-start` 收到 `source == "startup"` 时四大运行时一律返回 `{}`。

### 8.2 集成编译与前端构建层

- 升级 `crates/zf-orchestrator/tests/stub_runtime.rs` 至 `zeroflow:runtime@2.0.0`；
- `cargo test --workspace` 全量通过；
- `cargo check -p zf-workbench -p zeroflow-desktop` 0 errors, 0 warnings；
- `cd apps/desktop && npx tsc --noEmit && npm run build` 0 errors；
- 桌面端浏览器实景核查 `http://localhost:1420` 设置→运行时页（亮/暗双主题、能力徽标与 Stop 开关交互、控制台 0 报错）。

### 8.3 本机实机冒烟与零污染验证清单

在本机已安装的运行时 CLI 上逐一运行端到端节点冒烟（视本机已登录的 CLI 覆盖全部可用运行时）：

1. **零污染基线核查**：执行前后分别记录 `~/.claude`、`~/.codex`、`~/.config/opencode`、`~/.cursor` 的目录快照（文件路径、大小、SHA-256），断言**前后完全一致（0 新增、0 修改、0 删除）**；
2. **上下文清单核查**：打开 `<stage_dir>/context-manifest.json`，确认 `agent_source_path` 命中真实 `agent.md`、必选交付件全部注入、全部技能 `inlined == false`、首轮 `SessionStart` 零重复触发；
3. **Hook 闭环核查**：验证 `PreToolUse` 拦截原生 Ask / `.zeroflow` 写操作、`Stop` Hook 在未登记交付件时拦截一次并在开启 `disable_native_stop_hook` 后无缝切换至后端 `node_finish_nudged`。
