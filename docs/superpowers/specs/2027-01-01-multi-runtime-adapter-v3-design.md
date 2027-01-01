# ZeroFlow 多运行时适配架构 v3 与一期核心能力设计规格

- **日期**：2027-01-01
- **状态**：待审阅（Spec Review）
- **范围**：顶层统一运行时底座契约（`zeroflow:runtime@3.0.0`、`zeroflow:hook@2.0.0`）与**一期核心落地**（热会话进程池 + 运行时原生权限模式与三路合一实时审批网关 + 一等公民 Subagent 体系与 `zf-hook-builtin` 根治 + 多面一致性与沉静桌面端 UI），并为二期（思考等级与 `/` 命令全量升级）及三期（高阶对话 UX）预焊无破坏性扩展口。
- **核心设计约束**：严守 `AGENTS.md` 核心理念（Core 领域无关、确定性归引擎、边界靠物理锁、宿主金库唯一真相、零端口单例常驻 `zf daemon`、内部 API 一次迁完删旧不留长期双轨垫片、单文件 2,500 行棘轮、沉静克制 UI 规范）。

---

## 一、背景、竞品洞察与目标边界

### 1.1 现状核心断点（源码实证）
结合对本仓库与四款多运行时 Agent 工具（Orca、Alma、T3Code、Kettu）的横向架构剖析，当前 ZeroFlow 在多运行时适配与 Flow 对话体验上存在四个阻塞级（P0）断点：

1. **单回合冷启动陷阱**：`contracts/zeroflow.wit`（`zeroflow:runtime@2.0.0`）采用单回合 `execute(req)` 模型，全部 9 个仓内运行时插件在每轮 `Completed` 后主动关闭 stdin 并 `kill_process_tree`。多轮对话每发一句都要冷启 CLI、重建 Overlay、重启 MCP Server 并重新 `resume`/`session/load`；`plugins/zf-runtime-opencode` 甚至在每次执行前同步重跑 `--version` 与 `acp --help`。
2. **权限契约空白与危险硬编码**：`ExecRequest` 仅有 `allow_shell` / `allow_file_write` 两个布尔位，前端无任何权限模式选择器；各插件存在危险或割裂的硬编码（`agy` 默认裸传 `--dangerously-skip-permissions`、`codebuddy` 裸传 `bypassPermissions` 且盲放 `control_request`、`qoder` 裸传 `--yolo`、`grok-build` 裸传 `--always-approve`、`claude-code` 锁死 `acceptEdits` 与 `--permission-prompts none`、`codex` 锁死 `approvalPolicy="never"` 且对 `requestApproval` 机械返回 `"decline"`）。
3. **双向实时审批通道断裂**：`AgentSession` 缺少 `PermissionRequested` / `UserInputRequested` 事件与 `respond_permission` / `respond_user_input` 方法；`crates/zf-runtime-kit/src/acp.rs` 收到 `session/request_permission` 只静默跑 Hook 绝不拉起用户卡片；`crates/zf-orchestrator/src/ipc_handler.rs` 收到 `HookDecision::RequireApproval` 时降级返回 `deny` 而不是阻塞拉起 `ApprovalHub`。
4. **原生 Subagent 误封 Bug 与全链路失明**：`plugins/zf-hook-builtin/src/lib.rs` 硬编码 `disallow_native_subagent: true`、`readonly_zeroflow: true`、`protect_secrets: true`，直接击穿普通对话（PlainChat）与自定义工作流的放行策略；同时 `AgentEvent`、9 个插件事件解析器、`zf-store` 表结构与前端时间线均无 `parent_call_id` / `subagent_id` 嵌套模型。

### 1.2 已拍板的架构原则与三期路线
1. **三期推进、底座先行**：
   - **本期（顶层底座 + 一期）**：WIT v3 契约 + 热会话进程池 + 运行时原生权限模式与三路合一实时审批网关 + 一等公民 Subagent 体系（含 `zf-hook-builtin` 根治）+ 全栈多面一致性与契约测试套。
   - **二期**：思考等级强化（10 级谱系、按规范 `modelId` 记忆、跨运行时对齐、模型族变体折叠、Speed/Fast 档）+ 全量 9 插件 `/` 命令升级（ACP `available_commands_update`、静止态扫描、MCP Prompts、PlainChat/Workflow 作用域隔离、真实登录态与 `context_window` 探测）。
   - **三期**：超一流对话 UX（Context Window 实时占用环与有效自动压缩线、Idle/Prepared Compaction、零污染独立 Git Index 的 Turn 级 Checkpoint 与原子回滚、会话累计 Git Diff 审查、持久化可编排 Queue + 提拔 Steer、PlainChat 原生 Fork、`/btw` 旁路支线问答、超长思考分块渐进渲染）。
2. **覆盖范围**：现有 9 个仓内运行时插件（`claude-code`、`codex`、`pi`、`opencode`、`codebuddy`、`agy`、`qoder`、`dsh`、`grok-build`）一次性全量迁移至 `zeroflow:runtime@3.0.0` 并删除 v2 旧路径，不留双轨垫片；同时为后续通用 ACP Registry / Gemini CLI / Cursor / Kiro 插件预留零内核改动扩展位。
3. **原生权限直出原则**：权限选择器直接展示每个运行时原厂支持的真实权限模式与原生名称，不发明人造统一名称强行覆盖；内部仅维护不可见安全秩 `rank: 1..4` 用于跨运行时切换与父→子代理权限“只窄不宽”约束。
4. **权限双层护航原则**：原生能力优先；对无原生权限分级的运行时（如 Pi 或部分 ACP CLI），若挂载了 `PreToolUse` Hook 或支持 ACP `session/request_permission`，由 ZeroFlow 统一网关真实拦截并拉起审批（明确标示守护来源），绝不伪造无真实能力支撑的档位（例如无自动审校器时不暴露 `auto`）。
5. **原生 Subagent 双模式分治原则**：PlainChat 默认放开原生 Subagent 与完整嵌套追踪；Workflow 节点默认关闭（由 `security_floor.disallow_native_subagent` 控制防脱离 DAG），允许工作流/节点显式放开，放开后子代理强制继承父节点物理锁 Hook、Overlay 与权限秩上限。
6. **必须守护的 ZeroFlow 护城河**：Rust 确定性工作流引擎与 Wave 并发、物理锁 Harness 与零污染 Overlay、`$ZF_HOME/vaults/` 宿主唯一真相金库、四分支跨 Runtime 热交接状态机、远端 SSH/WSL 一等公民多机联合、零端口单例常驻 `zf daemon`、ZPF v2 插件边界。

---

## 二、第 1 节：顶层 WIT v3 契约与热会话进程池

### 2.1 `zeroflow:runtime@3.0.0` 契约定义
将 `contracts/zeroflow.wit` 中的 `zeroflow:runtime` 升级为 `@3.0.0`，将“能力声明、泛化选项、原生权限模式、双向交互与嵌套 Subagent 事件”一次性固化为强类型契约，所有 Runtime 方言与怪癖锁死在对应 `plugins/zf-runtime-*` 内，内核与前端 100% 能力驱动。

#### 核心类型设计
```wit
package zeroflow:runtime@3.0.0;

interface types {
  enum transport-mode {
    native-stream,
    app-server,
    acp,
    one-shot-cli,
  }

  enum skill-delivery-mode {
    native-roots,
    prompt-index-only,
  }

  /// 权限策略在底层的真实强制来源。
  enum permission-enforcement {
    /// 运行时自身原生强制（如 Claude permissionMode、Codex approval/sandboxPolicy）。
    native,
    /// 由 ZeroFlow `zf hook pre-tool` 物理锁实时拦截并挂起审批强制。
    hook-enforced,
    /// 由 ZeroFlow 在 ACP `session/request_permission` 回调层真实拦截强制。
    acp-callback,
    /// 原生策略与 ZeroFlow 物理锁/回调双层协同强制。
    hybrid,
  }

  /// 运行中插入引导消息的能力形态。
  enum steering-mode {
    none,
    queue-only,
    inject-live,
    between-steps,
  }

  record hook-capabilities {
    pre-tool-use: bool,
    post-tool-use: bool,
    session-start: bool,
    pre-compact: bool,
  }

  /// 运行时原生权限模式描述符：100% 保留原厂 ID 与名称，绝不改名捏造。
  record permission-mode-descriptor {
    /// 运行时原生模式 ID（如 Claude: "default"|"acceptEdits"|"plan"|"auto"|"bypassPermissions"）。
    id: string,
    /// 运行时原生展示名称（如 "Default"、"Accept Edits"、"Plan"、"Bypass Permissions"）。
    label: string,
    description: option<string>,
    /// 仅供内部跨运行时切换、父→子代理继承与工作流上限做“只窄不宽”比较的安全秩：
    /// 1=询问/只读/Plan，2=自动接受编辑，3=智能自动审校，4=全放行。
    rank: u8,
    /// 该模式本身是否即代表 Plan 模式（例如 Claude/Agy 的 "plan"）。
    is-plan: bool,
    /// 底层真实强制方式。
    enforcement: permission-enforcement,
    /// 运行中切到此模式是否要求重启底层会话进程。
    requires-restart: bool,
  }

  enum option-kind {
    select,
    boolean,
  }

  enum option-role {
    reasoning,
    speed,
    mode,
    other,
  }

  record option-conflict {
    option-id: string,
    value: string,
  }

  record option-choice {
    value: string,
    label: string,
    description: option<string>,
    conflicts-with: list<option-conflict>,
  }

  /// 泛化动态选项描述符（承载思考等级、速度档、模型族选项及后续二期扩展）。
  record option-descriptor {
    id: string,
    label: string,
    kind: option-kind,
    role: option-role,
    choices: list<option-choice>,
    current-value: option<string>,
    idle-only: bool,
  }

  /// 精细化真实能力声明（宿主注册期强校验“只窄不宽”，禁止虚标）。
  record runtime-capability {
    transport: transport-mode,
    supports-resume: bool,
    supports-fork: bool,
    supports-followup: bool,
    steering: steering-mode,
    supports-mcp: bool,
    supports-tool-policy: bool,
    supports-reasoning-effort: bool,
    supports-compact: bool,
    supports-compact-instructions: bool,
    supports-context-usage: bool,
    /// 是否支持与权限模式正交的独立 Plan 模式开关（如 Codex collaboration_mode=plan）。
    supports-orthogonal-plan: bool,
    supports-native-subagents: bool,
    supports-stop-subagent: bool,
    supports-live-option-update: bool,
    supports-live-permission-callback: bool,
    supports-user-input-callback: bool,
    skill-delivery: skill-delivery-mode,
    instructions-each-start: bool,
    hooks: hook-capabilities,
  }

  record model-descriptor {
    id: string,
    display-name: string,
    context-window: u32,
    description: option<string>,
    is-default: bool,
    default-reasoning-effort: option<string>,
    supported-reasoning-efforts: list<string>,
    options: list<option-descriptor>,
  }

  /// 以下既有结构原样继承自 v2（字段不变）：`env-pair`、`attachment-item`、`mcp-transport`、
  /// `mcp-server-spec`、`hook-event-kind`、`hook-spec`、`skill-root-spec`、`tool-policy-spec`、
  /// `slash-command-descriptor`、`token-usage`。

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
    permission-modes: list<permission-mode-descriptor>,
    default-permission-mode: option<string>,
    models: list<model-descriptor>,
    slash-commands: list<slash-command-descriptor>,
  }

  enum interaction-mode {
    default,
    plan,
  }

  record option-value {
    id: string,
    value: string,
  }

  /// 打开长驻会话规格（一经建立可承接任意多轮 start-turn）。
  record session-open-spec {
    cwd: string,
    stage-dir: string,
    model: string,
    reasoning-effort: option<string>,
    /// 选中传给该运行时的原生权限模式 ID（空值则使用该运行时默认安全模式）。
    permission-mode: option<string>,
    interaction-mode: interaction-mode,
    extra-options: list<option-value>,
    binary-path: option<string>,
    extra-args: list<string>,
    system-prompt: string,
    env: list<env-pair>,
    mcp-servers: list<mcp-server-spec>,
    hooks: list<hook-spec>,
    skill-roots: list<skill-root-spec>,
    tool-policy: tool-policy-spec,
    resume-session-id: option<string>,
  }

  /// 单轮执行请求。
  record turn-request {
    prompt: string,
    attachments: list<attachment-item>,
    /// 允许支持单轮生效的运行时（如 Codex）在轮次级覆写模型/思考/权限/Plan。
    model-override: option<string>,
    reasoning-effort-override: option<string>,
    permission-mode-override: option<string>,
    interaction-mode-override: option<interaction-mode>,
    /// 若本轮需附加增量系统提醒（如恢复态），随本轮送达。
    system-note: option<string>,
  }

  record option-patch {
    model: option<string>,
    reasoning-effort: option<string>,
    permission-mode: option<string>,
    interaction-mode: option<interaction-mode>,
    extra-options: list<option-value>,
  }

  enum option-update-outcome {
    /// 已在当前存活进程中即时生效。
    applied-live,
    /// 将在下一轮 start-turn 时生效，无需重启进程。
    apply-on-next-turn,
    /// 底层 CLI 限制必须重启会话进程才能生效（调用方在本轮结束后平滑重建）。
    requires-restart,
  }

  /// 运行时发起的实时权限审批请求。
  record permission-request-event {
    request-id: string,
    turn-id: string,
    subagent-id: option<string>,
    tool-name: string,
    tool-kind: string,
    title: string,
    arguments-json: string,
    target-paths: list<string>,
    command: option<string>,
    /// 若属于 Plan 退出审批，携带计划 Markdown 正文。
    plan-markdown: option<string>,
    /// 运行时原生上报的候选动作标识（仅用于回传映射，客户端不直接透传永久落盘选项）。
    native-options-json: string,
  }

  enum permission-reply-decision {
    allow-once,
    allow-session,
    deny,
    cancel,
  }

  record permission-reply {
    decision: permission-reply-decision,
    /// 拒绝时携带给模型的纠偏反馈或 Plan 修订建议。
    feedback: option<string>,
    /// 允许且需附带参数改写时使用（如结构化参数补全）。
    updated-input-json: option<string>,
  }

  record user-input-request-event {
    request-id: string,
    turn-id: string,
    subagent-id: option<string>,
    /// 统一结构化问题列表 JSON（兼容 AskUserQuestion 与 MCP Elicitation）。
    payload-json: string,
  }

  enum subagent-status {
    running,
    waiting,
    parked,
    completed,
    failed,
    stopped,
  }

  record subagent-started-event {
    subagent-id: string,
    turn-id: string,
    parent-subagent-id: option<string>,
    parent-call-id: option<string>,
    title: string,
    description: option<string>,
    role-label: option<string>,
    model-id: option<string>,
    reasoning-effort: option<string>,
    /// 若此事件修正了先前乱序到达的临时 ID，填入该 provisional_id 供宿主原地合并。
    replaces-provisional-id: option<string>,
  }

  record subagent-updated-event {
    subagent-id: string,
    turn-id: string,
    status: subagent-status,
    title: option<string>,
    current-action: option<string>,
    model-id: option<string>,
    reasoning-effort: option<string>,
    input-tokens: option<u64>,
    output-tokens: option<u64>,
    tool-calls-count: option<u32>,
  }

  record subagent-finished-event {
    subagent-id: string,
    turn-id: string,
    status: subagent-status,
    summary: option<string>,
    error: option<string>,
    input-tokens: option<u64>,
    output-tokens: option<u64>,
    tool-calls-count: option<u32>,
  }

  record context-usage-snapshot {
    used-tokens: u64,
    context-window: u64,
    auto-compact-window: option<u64>,
    cache-read-tokens: u64,
    cache-write-tokens: u64,
    /// 可选分项明细 JSON（system/tools/mcp/messages 等，供三期 Context 环使用）。
    breakdown-json: option<string>,
  }

  record tool-started-event {
    turn-id: string,
    subagent-id: option<string>,
    call-id: string,
    spec-json: string,
  }

  record tool-finished-event {
    turn-id: string,
    subagent-id: option<string>,
    call-id: string,
    is-error: bool,
    output: string,
  }

  record text-chunk-event {
    turn-id: string,
    subagent-id: option<string>,
    delta: string,
  }

  record turn-terminal-event {
    turn-id: string,
    summary: option<string>,
    error: option<string>,
    interrupted: bool,
  }

  record session-health {
    alive: bool,
    busy: bool,
    /// 进程树是否持有活跃后台子进程或监听端口（如 Dev Server），true 时禁止空闲回收。
    has-active-background-work: bool,
    pending-permission-count: u32,
  }

  /// 开放变体：未来新增遥测事件仅升 minor。
  /// @open
  variant agent-event {
    session-bound(string),
    turn-started(string),
    thinking-delta(text-chunk-event),
    text-delta(text-chunk-event),
    tool-started(tool-started-event),
    tool-finished(tool-finished-event),
    permission-requested(permission-request-event),
    permission-withdrawn(string),
    user-input-requested(user-input-request-event),
    subagent-started(subagent-started-event),
    subagent-updated(subagent-updated-event),
    subagent-finished(subagent-finished-event),
    usage(token-usage),
    context-usage(context-usage-snapshot),
    options-updated(list<option-descriptor>),
    permission-modes-updated(list<permission-mode-descriptor>),
    commands-updated(list<slash-command-descriptor>),
    warning(string),
    capability-degraded(string),
    turn-completed(turn-terminal-event),
    turn-failed(turn-terminal-event),
    session-ended(option<string>),
  }
}

interface adapter {
  use types.{
    runtime-info, session-open-spec, turn-request, option-patch, option-update-outcome,
    permission-reply, session-health, agent-event, env-pair, attachment-item,
    slash-command-descriptor,
  };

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
    /// @timeout(none)
    events: func() -> stream<agent-event>;
    /// @timeout(30s)
    start-turn: func(turn: turn-request) -> result<string, string>;
    /// @timeout(15s)
    steer-turn: func(turn-id: string, message: string, attachments: list<attachment-item>) -> result<_, string>;
    /// @timeout(15s)
    interrupt-turn: func(turn-id: string, force: bool) -> result<_, string>;
    /// @timeout(15s)
    respond-permission: func(request-id: string, reply: permission-reply) -> result<_, string>;
    /// @timeout(15s)
    respond-user-input: func(request-id: string, answers-json: string) -> result<_, string>;
    /// @timeout(15s)
    update-options: func(patch: option-patch) -> result<option-update-outcome, string>;
    /// @timeout(none)
    compact: func(instructions: option<string>) -> result<_, string>;
    /// @timeout(15s)
    stop-subagent: func(subagent-id: string) -> result<_, string>;
    /// @timeout(5s)
    health-check: func() -> session-health;
    /// @timeout(10s)
    close: func() -> result<_, string>;
  }

  /// @timeout(30s)
  open-session: func(spec: session-open-spec) -> result<own<agent-session>, string>;
}
```

### 2.2 热会话进程池（`WarmSessionPool`）架构
新建 `crates/zf-orchestrator/src/session_pool.rs`，运行于单例无头常驻的 `zf daemon` 内（本地与远端 SSH/WSL 同样享受热池与跨 UI 重启保活）：

1. **池键与隔离指纹**：
   - 键：`(flow_id: String, channel_scope: String, runtime_id: String)`；
   - 值：`PooledSessionEntry { session, stage_fingerprint, active_turn_id, pending_restart, last_active_at, bound_vendor_session_id }`；
   - `stage_fingerprint` 由 `cwd`、`binary_path`、`mcp_servers`、`hooks`、`skill_roots`、`tool_policy` 与关键环境配置哈希计算。只要核心隔离配置未变，多轮对话 100% 复用同一存活进程与 Overlay。
2. **轮次生命周期与无冷启切换**：
   - 回合收到 `TurnCompleted` 后，**绝不关闭 stdin 或 `kill_process_tree`**，会话状态从 `Busy` 转 `Idle` 留在池中；用户发出下一条消息直接 `start_turn()`。
   - **Codex 进程级共享复用**：`plugins/zf-runtime-codex` 内部按 `(binary_path, codex_home_overlay_hash)` 维护 `SharedAppServer` + 按 `thread_id` 路由的分发器，多条 Codex 会话共享同一个 `codex app-server` 进程，通过租约引用计数管理启停。
   - **`OneShotCli` 兼容透明**：仅支持单轮 CLI 的回退模式（如旧版 OpenCode CLI）在插件内部实现 `open_session`（持配置与 `resume_session_id`）并在每次 `start_turn` 拉起短命进程，对上层池完全透明。
3. **动态选项更新与延迟平滑重启**：
   - 切换权限模式、Plan 模式、模型或思考等级时，若会话存活则先调 `update_options(patch)`：
     - `AppliedLive` / `ApplyOnNextTurn`：立即更新持久化状态，零重启；
     - `RequiresRestart`：若当前空闲则立刻 `close()` 并在下一轮按 `resume_session_id` 重建；若正在运行则置 `pending_restart = true` 并在状态栏温和提示“本轮结束后生效”，待本轮 `TurnCompleted` 后自动重启重建。
4. **空闲回收与防误杀守卫（Idle Reaper）**：
   - 后台每 60 秒巡检空闲会话；默认空闲 TTL = **10 分钟**，最大常驻空闲池上限 = **6**（LRU 淘汰最早空闲者）。
   - 回收任何会话前**必须**调用 `health_check()`：若 `busy == true`、`pending_permission_count > 0` 或 `has_active_background_work == true`（子进程树持有监听端口或活跃后台命令），**跳过回收绝不误杀**。
   - 桌面端 UI 刷新/关闭不会影响 `zf daemon` 内运行中的 `WarmSessionPool`，重开 UI 后自动通过事件订阅重新接管活跃流。

---

## 三、第 2 节：运行时原生权限模式与三路合一实时审批网关

### 3.1 原生权限直出与内部安全秩
- **UI 与持久层直出原生值**：`flows.permission_mode` 与前端选择器保存并展示当前 Runtime 原生上报的 `PermissionModeDescriptor.id` 与 `label`，**不做二次重命名**。
- **内部安全秩 `rank: 1..4`**：仅用于三个确定性引擎规则：
  1. **跨运行时切换（`session_binding.rs`）**：源 Runtime 模式 `rank = R` 切至目标 Runtime 时，若目标存在同名模式且 `rank <= R` 则保留；否则选取目标 `permission_modes` 中 `rank <= R` 且最高的一项；若源模式为 `is_plan = true` 或无法识别，fail-closed 收敛到目标 `rank = 1`（或带 `is_plan = true` 的模式）。
  2. **父→子代理权限继承**：原生子代理与工作流子节点所能拥有的最大权限秩不得超过父会话当前秩（只窄不宽）。
  3. **工作流节点权限天花板**：Workflow 节点按 `SecurityFloor` 计算最大允许秩，超出上限的模式在工作流节点设置中置灰不可选。

### 3.2 全部 9 个仓内 Runtime 权限与 Plan 真实适配矩阵

| Runtime 插件 | 原生暴露模式与来源 | 守护来源 | 底层真实落地（清除全部危险硬编码） | Plan 模式适配 |
| :--- | :--- | :--- | :--- | :--- |
| `claude-code` | 从本机 CLI `control_request initialize` + 设置探测动态列出：`default` (`Default`, r1) / `acceptEdits` (`Accept Edits`, r2) / `plan` (`Plan`, r1, `is_plan=true`) / `auto` (`Auto`, r3) / `bypassPermissions` (`Bypass Permissions`, r4) | `native` | **删除 `--permission-prompts none`**，通过双向 `stream-json` `control_request`/`control_response` 接管实时审批；uid=0 非沙箱或组织策略禁用时自动过滤 `bypassPermissions`/`auto`；运行期热切使用阶梯式尝试，防止策略拒绝引起状态失配 | 原生内置在模式列表（`plan`），无需重复第二枚开关 |
| `codex` | 列出 Codex 原生策略模式：`read-only` (`Read Only`, r1) / `workspace-write` (`Workspace Write`, r2) / `auto-review` (`Auto Review`, r3) / `full-access` (`Full Access`, r4)，受本机/MDM `configRequirements` 裁剪 | `native` | `read-only` → `on-request + readOnly + user`；`workspace-write` → `on-request + workspaceWrite + user`；`auto-review` → `on-request + workspaceWrite + auto_review`；`full-access` → **细粒度 `{ mcp_elicitations: true, request_permissions: false, rules: false, sandbox_approval: false, skill_approval: false }` + `dangerFullAccess`（禁止用 `"never"` 吞掉 MCP 授权）**；**彻底删除机械返回 `"decline"` 的代码，真实转发 `requestApproval` 至 `PermissionGateway`** | `supports_orthogonal_plan = true`，独立 Plan 开关经 `turn/start` 下发 `collaborationMode: "plan"` |
| `codebuddy` | 读取 CLI 支持的原生 `--permission-mode` 列表（默认 `default` / `acceptEdits` / `plan` / `bypassPermissions`） | `hybrid` | **立即清除硬编码 `--permission-mode bypassPermissions` 与盲放 `control_request`**；按选中模式传参，所有 `control_request` 经 `PermissionGateway` 裁决 | PlainChat 取消硬禁 `EnterPlanMode`/`ExitPlanMode` |
| `opencode` | 直出 ACP `modes.availableModes` / `configOptions[category="mode"]`（缺失时暴露 `ask` / `accept-edits` / `full-access` 由网关实施） | `hybrid` | `acp.rs` 将 `session/request_permission` 与 `set_config_option` 双向桥接至 `PermissionGateway` | 随 ACP 能力探测真实开启 |
| `pi` | Pi 原生无内置权限模式；默认保留原生无菜单，或启用 ZeroFlow 托管守护时展示 `default` (r1) / `accept-edits` (r2) / `full-access` (r4) | `hook-enforced` | 由 `zf-hook-ext.mjs` + `zf hook pre-tool` 真实拦截，对文件写路径执行 `realpath` 规范化防符号链接逃逸与 `.git` 篡改；诚实不虚标 `auto`/`plan` | `false`（诚实隐藏） |
| `agy` / `qoder` / `dsh` / `grok-build` | 直接透传 ACP 握手/会话返回的原生 `modes` / `configOptions[category="mode"]`（如 `agy` 的 `default` / `accept-edits` / `plan` / `auto` / `dangerously-skip-permissions`）；无原生列表时仅暴露网关真实可强制的 `ask` / `accept-edits` / `full-access` | `acp-callback` / `hybrid` | **彻底删除默认裸传 `--dangerously-skip-permissions` / `--yolo` / `--always-approve`**，仅在用户显式选中对应 r4 原生模式时传递（需启动参数的如 `agy` 标 `requires_restart = true`）；其余全经 `acp.rs` `session/request_permission` + `zf hook pre-tool` 真实拦截 | 按 ACP 探测结果决定（若模式列表已有 `plan` 则不重复独立开关） |

### 3.3 三路合一 `PermissionGateway` 与四条安全铁律
新建 `crates/zf-orchestrator/src/permission_gateway.rs`，将所有来源的权限请求汇流到单一状态机与现有 `ApprovalHub`：

```text
1) Runtime 原生回调: AgentEvent::PermissionRequested ──┐
2) 物理锁 Hook 阻塞: IpcCommand::HookPreTool           ├──▶ PermissionGateway ──▶ ApprovalHub ──▶ InlineApprovalDock
   (HookDecision::RequireApproval 不再降级为 deny!)     │       ├── 高危命令红线检测 (is_destructive_command)
3) 模型主动申报:     zeroflow-ui MCP zf_permission     ┘       ├── 会话授权表查表 (session_permission_grants)
                                                                ├── 并发兄弟待审卡自动批放行
                                                                └── CAS 原子裁决 → 回传 Runtime / Hook / MCP
```

#### 详细决策管线（按严格顺序执行）
1. **工作流物理锁绝对优先（铁律 4）**：在 Workflow 节点内，`.zeroflow/` 只读保护、只读角色禁写、越出工作区写保护等硬拒绝规则在进入权限放行前即直接 `Deny`，即使用户选择 `rank = 4` 模式也绝不可穿透。
2. **高危命令与越界写红线（铁律 2）**：
   - 新增共享确定性检测模块 `crates/zf-contracts/src/command_safety.rs`：`is_destructive_command(cmd)` 覆盖 `rm -rf`/`-r`/`-f`、`find ... -delete`、`git reset --hard` / `clean -f` / `push --force|-f` / `branch -D`、`sudo`、`su`、`mkfs`、`dd of=`、`shred`、`chmod -R 777`、`chown -R`、以及解包 `sh -c`/`zsh -lc`/`bash -c`/`powershell -Command` 嵌套内层命令；路径写检查执行符号链接规范化（含尚未创建末段路径的父目录 `canonicalize`），防符号链接逃逸与 `.git/` 篡改。
   - 凡命中高危红线或越界写：**跳过所有 `rank <= 3` 的自动放行（自动编辑、智能审校）与 `session_permission_grants` 的 `:all` 泛化放行**，强制弹出审批卡，且隐藏“本会话允许同类”按钮（仅允许单次精确放行或拒绝）；仅在 PlainChat 且用户显式切换至 `rank = 4` 全放行原生模式（如 Claude `Bypass Permissions` / Codex `Full Access`）时遵循该全放行语义（Workflow 节点内仍受铁律 4 物理锁绝对约束）。
3. **会话级授权查表与自动放行**：
   - 查 `session_permission_grants(flow_id, grant_key)`：普通非破坏性工具命中 `(tool_kind)` 或 `exact_command` 授权，或处于对应 `rank` 放行范围（如 `accept-edits` 放行工作区内文件编辑）则直接放行。
   - 无人值守/无头任务（如后台自动化无交互前端）命中需要人工审批时，按配置快速 `Deny` 并说明原因，绝不永久挂死。
4. **挂起人工裁决 + CAS 原子提交 + 并发批放行（铁律 3）**：
   - 写入 `approvals` 表并向桌面端/远端推送 `PermissionRequestOpened`（若来自 Subagent，携带 `subagent_id` 与子代理标题）。
   - 人类裁决（`allow_once` / `allow_session` / `deny` + 可选 `feedback`）在 SQLite 事务内执行 `UPDATE approvals SET status = ... WHERE approval_id = ? AND status = 'pending'` 的 CAS 校验，杜绝多端/双击重复回写。
   - 若用户选 `allow_session`（且非高危命令）：写入 `session_permission_grants`，并立即扫描同一 `flow_id` 下所有挂起的兄弟待审卡片，命中新规则的一并自动放行。
   - 拒绝时将 `feedback` 拼入回传协议的拒绝原因（Claude `PermissionResult::deny(message)`、Codex `decline` 附注、ACP/Hook 返回明确纠偏信息），引导模型立刻修正方案而非反复重试同一错误操作。
5. **零污染防外溢回传（铁律 1）**：
   - 无论用户选 `allow_once` 还是 `allow_session`，**回传给 ACP Agent 始终选择 `allow_once` 类别 optionId**（无 `allow_once` 才退选 session 级，绝不回传会写入 `~/.codex/rules` 或全局配置的 `allow_always`）；**回传给 Claude Code 时强制将任何建议规则的 `destination` 改写为 `"session"`**，确保外部 CLI 绝不悄悄写脏用户全局配置目录。
6. **Hook 阻塞通道超时与优先级**：
   - 凡 Runtime 原生支持实时权限回调（Claude `control_request`、Codex `requestApproval`、ACP `session/request_permission`），交互式审批一律优先走原生回调通道（不受外部 CLI Hook 超时限制）；
   - 仅对无原生回调通道、依赖 `PreToolUse` Hook 强制审批的场景（如 Pi `zf-hook-ext.mjs`），`zf hook pre-tool` 向 `zf daemon` 发起的 `IpcCommand::HookPreTool` 移除客户端短超时硬截断（对齐 ADR-006 审批无限阻塞原则，支持连接断开检测与会话中断唤醒），并在该场景将 `hook-spec.timeout-secs` 调高至长审批窗口。

---

## 四、第 3 节：一等公民 Subagent 体系与 `zf-hook-builtin` 根治

### 4.1 根治 `zf-hook-builtin` 硬编码误封 Bug
1. **升级 `zeroflow:hook@2.0.0`**：
   ```wit
   package zeroflow:hook@2.0.0;

   interface types {
     enum session-kind {
       plain-chat,
       workflow-node,
     }

     record hook-context {
       flow-id: string,
       node-id: string,
       step-id: option<string>,
       agent-id: string,
       runtime-id: string,
       workspace-root: string,
       session-kind: session-kind,
       allow-native-subagent: bool,
       readonly-zeroflow: bool,
       protect-secrets: bool,
       allow-shell: bool,
       forbidden-write-paths: list<string>,
     }

     // `tool-invocation`、`hook-decision` 与 `interface interceptor` 与 v1 保持一致。
   }
   ```
2. **宿主按双模式计算并透传有效策略**：
   - `crates/zf-orchestrator/src/ipc_handler.rs` 根据 `claims`（PlainChat 还是 Workflow Node，以及当前工作流的 `security_floor` 与节点 `ResolvedCapabilityProfile`）精确填充 `HookContext`：
     - **PlainChat**：`session_kind = PlainChat`，`allow_native_subagent = true`，`readonly_zeroflow = false`，`protect_secrets = false`，`allow_shell = true`。
     - **Workflow Node**：`session_kind = WorkflowNode`，`allow_native_subagent = !workflow.security_floor.disallow_native_subagent`（默认 `false`，工作流或节点显式置 `false` 时放行），`readonly_zeroflow = true`，`protect_secrets = true`，并传入完整 `forbidden_write_paths`。
   - `plugins/zf-hook-builtin/src/lib.rs` 彻底删除硬编码的 `disallow_native_subagent: true` / `readonly_zeroflow: true` / `protect_secrets: true`，严格依据 `hctx` 构造 `PreToolRuleOptions`。
   - 将 `exec_spec_builder.rs` 中的 `["Agent", "Task", "spawn_agent"]` 与 `crates/zf-contracts/src/hook_rules.rs` 中的 6 项 `NATIVE_SUBAGENT_TOOLS` 收敛为 `zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS` 单一常量真相源。

### 4.2 9 个 Runtime 插件原生 Subagent 事件解析
- **`claude-code`**：
  - 在 `parse_claude_message_events` 中提取 `parent_tool_use_id` 构建嵌套父子链（防环深度上限 8 层）；
  - 实现**乱序帧原地纠偏**：若某条工具/文本帧携 `parent_tool_use_id` 先于对应 `Agent`/`Task` 启动帧到达，先发射带临时 ID 的 `SubagentStarted`，待规范 `subagent_id` 到达时通过 `replaces_provisional_id` 通知宿主原子合并；
  - `stop_subagent(id)` 经 Claude 控制协议或追踪任务 ID 中止单个子代理而不打断主轮次。
- **`codex`**：
  - 监听 `collabAgentToolCall` 与非主 `thread_id` 事件流，建立 `parent_thread_id -> child_thread_id` 归属与重复唤醒计数，将子线程所有工具/思考/回答带 `subagent_id` 发出；`stop_subagent` 对子线程发 `turn/interrupt`。
- **ACP 家族（`opencode`、`agy`、`qoder`、`dsh`、`grok-build`、`codebuddy`）**：
  - `crates/zf-runtime-kit/src/acp.rs` 原生解析 ACP v1/v2 `subagent_update` 与 `_meta` 父工具引用，统一发射 `SubagentStarted` / `SubagentUpdated` / `SubagentFinished`；支持 `parked` 停泊态（如常驻协作 Worker 进入等待态时不阻塞父轮次完成）；
  - 对仅暴露轻量调用帧的方言（如 `agy`），封装在对应插件内部做只读子状态观测补齐，绝不侵入 `zf-orchestrator`。
- **`pi`**：在 `plugins/zf-runtime-pi` 内部解析 `pi-subagents` 结构化事件，内核零特判。
- **孤儿与崩溃收口**：父轮次 `TurnCompleted` / `TurnFailed` / `SessionEnded` 或用户中断时，编排层自动检查该轮次下非终态（非 `parked`）的 `subagent_runs`，确定性收口为 `stopped` 或 `failed`。

### 4.3 SQLite 持久化模型与向前兼容增量迁移
遵循 `AGENTS.md` SQLite 向前兼容红线，所有表结构变更同步加入 `crates/zf-store/src/schema.rs` 与 `crates/zf-store/src/store.rs` 幂等增量迁移入口：

1. **新增 `subagent_runs` 表**（原生 Subagent 元数据与聚合指标，不污染工作流 `agent_sessions` 表）：
   ```sql
   CREATE TABLE IF NOT EXISTS subagent_runs (
       subagent_id TEXT PRIMARY KEY,
       flow_id TEXT NOT NULL,
       parent_turn_id TEXT NOT NULL,
       parent_subagent_id TEXT,
       parent_call_id TEXT,
       runtime_id TEXT NOT NULL,
       model_id TEXT,
       reasoning_effort TEXT,
       title TEXT NOT NULL,
       description TEXT,
       role_label TEXT,
       status TEXT NOT NULL,
       current_action TEXT,
       summary TEXT,
       error TEXT,
       input_tokens INTEGER NOT NULL DEFAULT 0,
       output_tokens INTEGER NOT NULL DEFAULT 0,
       tool_calls_count INTEGER NOT NULL DEFAULT 0,
       started_at TEXT NOT NULL,
       updated_at TEXT NOT NULL,
       finished_at TEXT,
       FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
   );
   CREATE INDEX IF NOT EXISTS idx_subagent_runs_flow ON subagent_runs(flow_id, started_at);
   CREATE INDEX IF NOT EXISTS idx_subagent_runs_turn ON subagent_runs(flow_id, parent_turn_id);
   ```
2. **子代理明细流复写 `transcript_items`**：
   - 子代理内部产生的思考、工具调用、中间消息落盘到现有 `transcript_items`，使用独立 `channel = "subagent:<subagent_id>"`；主对话仅在 `channel = "orchestrator"` 对应的 `work_entries` 中记录轻量引用（`subagent_id`）。
   - 优势：主对话加载维持 O(1) 轻量，点开子代理抽屉时按 `idx_transcript_flow(flow_id, channel, id)` 索引瞬时拉取完整子流。
3. **新增 `session_permission_grants` 表**（零污染会话授权记忆）：
   ```sql
   CREATE TABLE IF NOT EXISTS session_permission_grants (
       id INTEGER PRIMARY KEY AUTOINCREMENT,
       flow_id TEXT NOT NULL,
       grant_key TEXT NOT NULL,
       tool_name TEXT NOT NULL,
       scope TEXT NOT NULL,
       created_at TEXT NOT NULL,
       UNIQUE(flow_id, grant_key),
       FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
   );
   ```
4. **存量 `flows` 表幂等增量列迁移**：
   - `ALTER TABLE flows ADD COLUMN permission_mode TEXT;`
   - `ALTER TABLE flows ADD COLUMN interaction_mode TEXT NOT NULL DEFAULT 'default';`
   - `ALTER TABLE flows ADD COLUMN reasoning_effort TEXT;`

### 4.4 子代理与主对话协同体验
- **子代理待审批上浮主对话**：带 `subagent_id` 的 `PermissionRequested` / `UserInputRequested` 同步更新对应 `subagent_runs.status = 'waiting'`，并直接在父对话 `InlineApprovalDock` 弹出审批卡，卡片顶部标注来源子代理标题并提供“查看子流”按钮，点击即可打开详情抽屉查看上下文后再裁决。
- **Steer 前台保护**：当主轮次正在等待一个前台原生 Subagent，而用户在主对话发送 Steer 插话时，对支持非阻塞 Steer 的运行时（Claude/Codex/Pi）不杀掉活跃子代理，将其标记为后台继续运行，待其完成后将结果回注主会话。

---

## 五、第 4 节：多面一致性、状态流与沉静克制桌面端 UI

### 5.1 全栈 6 面一致性同步矩阵（Hit Every Surface）
所有新增命令、结构体与流式事件必须同步覆盖以下 6 层，确保本地与远端 SSH/WSL 行为 100% 一致：

| 接触面 | 精确改动路径 | 同步内容 |
| :--- | :--- | :--- |
| **1. Rust Service** | `crates/zf-workbench/src/{service,protocol,server}.rs` | 新增 `svc_update_flow_runtime_options`、`svc_respond_runtime_permission`、`svc_list_subagent_runs`、`svc_get_subagent_transcript`、`svc_stop_subagent`；扩展 `svc_interrupt_orchestrator(force)` 与 `RuntimeInfo`（含 `permission_modes`、`default_permission_mode`、`options`）；扩展事件流携带 `subagent_id`、`SubagentLifecycle`、`PermissionRequestOpened/Resolved`、`RuntimeOptionsChanged` |
| **2. Tauri Commands** | `apps/desktop/src-tauri/src/commands.rs` | 注册上述全部 Tauri IPC 命令并转发至本地或远端宿主 |
| **3. 远端 SSH/WSL RPC** | `apps/desktop/src-tauri/src/remote/`、`crates/zf-remote/` | 同名 `host_rpc` 方法与 `zeroflow://host-event` 透传，确保远端主机实时审批、原生权限列表与 Subagent 子流体验与本机零差异 |
| **4. 前端 API & 类型** | `apps/desktop/src/api.ts`、`apps/desktop/src/types.ts` | 经 `api.forHost(hostId)` 统一暴露强类型接口与事件类型 |
| **5. 双语字典** | `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts` | 补齐权限/审批反馈/子代理状态/强制终止等短文案（严守零感叹号、零 Emoji、零解释废话；Runtime 原生权限名直接原样渲染不做硬翻译） |
| **6. 浏览器高仿真预览** | `apps/desktop/src/preview/mockBackend.ts` | 模拟 Claude（5 项原生权限）、Codex（原生权限 + 独立 Plan 开关）、ACP（`ZeroFlow` 守护标注）切换，模拟普通审批、高危命令拦截（禁用本会话允许）、拒绝带反馈，以及 3 并发原生 Subagent 嵌套流与详情抽屉 |

### 5.2 前端状态同步与性能防线（`flowSessionStore.ts`）
- **复合键多机隔离**：主会话沿用 `${hostId}::${flowId}`；新增独立子代理流分片 `subagentStreams: Map<string, LiveSubagentStream>`，键为 `${hostId}::${flowId}::${subagentId}`。
- **零级联重绘**：单个 Subagent 的 `ThinkingDelta` / `TextDelta` / `ToolStarted` 仅更新自身分片与主时间线内对应折叠行的摘要计数，**绝不触发父对话消息列表重渲染**；计时器封装为独立叶子组件 `SubagentElapsed`（使用 `.zf-tabular`）。
- **状态对账铁律**：禁止任何提前 `return` 后调用 Hooks；会话选项初始化自 `flows.{permission_mode, interaction_mode, reasoning_effort}`；活跃流进行中绝不被历史快照覆盖；打开子代理抽屉时先展示内存实时流再与 `getSubagentTranscript` 合并去重。

### 5.3 沉静克制的桌面端 UI 规范（严守 `docs/design/design-system.md`）
- **Composer 原生权限与 Plan 选择器**：
  - 紧邻现有模型/思考选择器放置轻量触发按钮，浮层走 Portal + `modalStack`（禁止原生 `<select>`），原样展示当前 Runtime 上报的 `permissionModes` 列表与原厂名称；若 `enforcement === "hook-enforced"` 或 `"acp-callback"`，仅在选项尾部以极淡小字标注 `ZeroFlow`，不加副标题与长解释。
  - 在 `apps/desktop/src/platform/shortcuts.ts` 注册 `Shift+Tab` 快捷轮切当前 Runtime 支持的权限模式。
  - 仅当 `capabilities.supports_orthogonal_plan === true`（如 Codex）时展示独立的安静 `Plan` 开关；若 `Plan` 已包含在 `permissionModes` 内（如 Claude），不重复放置第二枚开关。
  - 当运行中切换 `requires_restart === true` 的模式时，仅在输入栏上方显示单行安静状态“本轮结束后生效”，不弹模态打断弹窗。
- **统一 `InlineApprovalDock` 升级**：
  - 统一承接普通工具审批、高危命令审批、Plan 退出审阅与子代理上浮审批。
  - 高危命令卡片使用克制语义警示色并自动隐藏“本会话允许”按钮；子代理上浮卡片行首显示来源子代理标题与“查看”入口。
  - 底部提供单行可选反馈输入框（接入 `apps/desktop/src/utils/ime.ts` 的 `useImeCompositionGuard` 防中文输入法回车误发），输入纠偏意见时“拒绝”按钮即时变为“发送反馈”。
- **内联 Subagent 行与窗格详情抽屉（`SubagentDetailDrawer`）**：
  - 主时间线：单个 Subagent 呈紧凑单行（状态点 + 标题 + 模型/耗时 `.zf-tabular` + 当前步骤）；同轮并发 ≥2 个默认折叠为单行汇总（如 `3 个子代理 · 2 运行中 · 42s`），展开后可单点停止任一运行中子代理。
  - 详情抽屉：点击任一子代理行通过 Portal + `modalStack` 在当前聊天窗格内滑出覆盖（主对话保持挂载不重载），顶部可切换同轮并发子代理，主体渲染该子代理的思考/工具/Diff/回答，底部直连该子代理的待审批卡片。

---

## 六、第 5 节：错误处理、契约测试套与二三期无缝扩展位

### 6.1 错误处理、边界韧性与存量隐患清理
1. **双段式停止（Graceful → Force Stop）**：
   - 首次停止调用 `interrupt_turn(turn_id, force=false)`（10 秒优雅宽限）；超时未收敛则标记 `unresponsive`，前端停止按钮就地切换为“强制终止”，点击调用 `interrupt_turn(turn_id, force=true)` 强杀进程树、释放热池句柄并确定性收口全部挂起审批与 Subagent。
2. **进程意外退出与断流自愈**：
   - 底层进程崩溃发射 `SessionEnded(unexpected)` 时，宿主原子撤回该进程上所有未决 `live` 审批（杜绝幽灵审批卡）、将非终态非 `parked` 子代理收口为 `failed`、从热池摘除死句柄，下一轮借 `session_binding.rs` 四分支状态机自动恢复。
3. **被动探测与存量缺陷清理**：
   - 所有 `probe_with_config` / `probe_commands` 后台探测禁用用户 MCP/Hooks 与交互式登录（遵守被动探测纪律）；
   - 清理 `plugins/zf-runtime-opencode` 每次执行重复跑 `--version` / `acp --help` 的冷启冗余探针（改为二进制指纹缓存）；
   - 修复 `plugins/zf-runtime-codex/src/lib.rs` 中重复粘贴的 `inject_req_id` 代码块；
   - 全链路维持 `zf_vault::proc::hidden_command` / `zf_runtime_kit::proc::configure_isolated_command`（Windows `CREATE_NO_WINDOW`）与 `kill_process_tree`。

### 6.2 统一 Adapter 契约测试套与分层验证门禁
遵循 `docs/engineering/testing-and-verification.md` 与 `.agents/skills/testing-discipline/SKILL.md`（事件驱动同步、零 `sleep`、零外网、零真实 `$ZF_HOME` 污染）：

1. **共享 Adapter 契约测试套（`crates/zf-runtime-kit/src/contract_test.rs`）**：为全部 9 个插件提供可复用契约验收函数，使用隔离 Mock CLI / Fake Transport 强制验证 5 项核心不变量：
   - 热会话连续 2 轮复用（第 2 轮不重新 spawn、不重建 Overlay）；
   - 原生权限模式透传与 `update_options` 策略返回（`applied-live` / `apply-on-next-turn` / `requires-restart`）；
   - 双向实时 `PermissionRequested` → `respond_permission`（放行 / 拒绝带反馈 / 中断取消）；
   - 嵌套 Subagent 生命周期（父子关联、乱序帧 `replaces_provisional_id` 原地合并、崩溃孤儿收口、`stop_subagent`）；
   - 双段式中断与 `close` / `on_release` 零孤儿进程残留。
2. **核心引擎与状态机定向回归测试（先红后绿）**：
   - `zf-hook-builtin` 双模式分治测试（PlainChat 默认放行原生 Subagent；Workflow 默认禁止且显式 `disallow_native_subagent: false` 可放行；`.zeroflow/` 只读与只读角色禁写永不穿透）；
   - `PermissionGateway` 测试（高危命令红线在 `auto`/`allow_session` 下强制弹窗、零污染始终回传 `allow_once`、并发兄弟待审卡批放行、CAS 并发防双发、跨运行时权限秩只窄不宽）；
   - `zf-store` 存量旧库升级幂等迁移测试（`subagent_runs`、`session_permission_grants`、`flows` 新增列）；
   - `apps/desktop/tests/` 前端 `flowSessionStore` 测试（`${hostId}::${flowId}::${subagentId}` 隔离、快照不覆盖活跃流、子代理重连合并）。
3. **收口验证门禁**：
   - `node scripts/guardrails.mjs`（全仓静态护栏 0 违规）
   - `cargo check -p zf-workbench -p zeroflow-desktop`
   - `cargo test -p zf-contracts -p zf-runtime-kit -p zf-store -p zf-orchestrator -p zf-workbench`
   - `cargo test -p zeroflow-desktop --test desktop_backend_e2e`
   - `cd apps/desktop && npx tsc --noEmit && bun test && npm run build`
   - 浏览器高仿真预览（`npm run dev`）完成亮暗 × 中英四象限实景核查（`.agents/skills/verify-desktop-ui/SKILL.md`）。

### 6.3 二期与三期无缝扩展口（已焊入本期 WIT v3）
- **二期（思考等级强化 + 全量 `/` 命令升级）**：复用本期已就位的 `OptionDescriptor` 与 `CommandsUpdated` 契约，增量实现：10 级有序 Effort 谱系与按规范 `modelId` 持久化记忆、跨 Runtime 吸附、模型族变体折叠、Speed/Fast 档；补齐全部 9 插件命令探测（含 `acp.rs` 解析 `available_commands_update` + 静止态本地扫描 + MCP Prompts）、PlainChat/Workflow 命令作用域隔离、禁止 Steer `/` 命令、Runtime 同名命令让权，以及 7 插件真实认证与 `context_window` 探测。
- **三期（超一流 Agent 对话 UX）**：复用本期已就位的 `ContextUsage`、`compact(instructions)` 与长驻 `WarmSessionPool`，增量实现：输入栏诚实 Context 占用环与有效自动压缩线、Idle Compact / Prepared Compaction、独立 Git Index 零污染 Turn 级 Checkpoint 与原子回滚、会话累计 Git Diff 审查面板、持久化可编辑重排 Queue + 提拔 Steer、PlainChat 原生 Fork、`/btw` 旁路支线问答与超长思考分块渐进渲染。
