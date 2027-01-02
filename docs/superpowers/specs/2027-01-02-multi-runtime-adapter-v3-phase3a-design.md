# ZeroFlow 多运行时适配 v3（Phase 3A）：全链路原生会话能力、契约冻结与超一流对话体验设计规范

- **文档状态**：待审阅确认（Design Spec）
- **目标版本**：`v0.8.0`（Phase 3A，承接 `v0.6.0` Phase 1 与 `v0.7.0` Phase 2；后续 Phase 3B 专注 OpenCode / CodeBuddy / DSH 三项传输协议升级，零改 WIT ABI）
- **前置规范**：
  - `docs/superpowers/specs/2027-01-01-multi-runtime-adapter-v3-design.md`（Phase 1）
  - `docs/superpowers/specs/2027-01-02-multi-runtime-adapter-v3-phase2-design.md`（Phase 2）

---

## 0. 背景、核心红线与已拍板决策

### 0.1 核心定位与不可妥协红线

Phase 1（`v0.6.0`）与 Phase 2（`v0.7.0`）已建立起 `zeroflow:runtime@3.1.0`、`WarmSessionPool`、原厂原生权限模式与三通道实时审批网关、原生子代理、10 档有序思考等级与偏好持久化、9 插件斜杠命令与 MCP Prompts、以及诚实三态认证与窗口探测。

Phase 3 聚焦「运行时自身原生会话能力与超一流对话体验」，覆盖 7 项核心能力：**原生上下文占用（Context Usage）、原生会话压缩（Compaction）、原生回滚与检查点（Rewind / File Checkpoint）、原生会话分叉（Session Fork）、原生插话与队列（Steer / Follow-up Queue）、原生 `/btw` 支线问答、原生轮次/会话 Diff，以及纯前端超长思考有界渐进渲染**。

本阶段坚守三条最高优先级工程红线：

1. **严格使用 Runtime 自身能力，绝不 ZeroFlow 自建伪造**：
   - 不自建 Shadow Git 伪造文件回滚；
   - 不自建 LLM 摘要器伪造会话压缩；
   - 不自跑全仓 `git diff` 伪造运行时原生 Turn/Session Diff；
   - 不支持某项能力的运行时，后端强校验直接拒绝、前端诚实隐藏对应按钮/入口，绝不给误导性假控件。
2. **保护 ZeroFlow 独有护城河**：
   - `zf daemon` 保持零端口常驻；确定性工作流引擎（含 DAG 节点级 `fork_flow_from_node`）、宿主金库（`$ZF_HOME/vaults/`）、物理锁 Hook、远端 SSH/WSL/WSS 6 面一致与 ZPF v2 动态插件机制零妥协。
3. **一次冻结契约，3A / 3B 清晰解耦**：
   - **Phase 3A（本规范范围）**：一次性冻结前瞻兼容 3B 的 `zeroflow:runtime@3.2.0` 强类型 WIT 契约，补全 `zf-runtime-kit` 共享 ACP 协议遗漏，打通 `zf-store` / `zf-orchestrator` / `zf-workbench` / 远端 RPC / Tauri Commands / 桌面端完整 UI 与高仿真预览，并完整升级 **6 个维持既有传输协议的插件**（`claude-code`、`codex`、`pi`、`agy`、`qoder`、`grok-build`）。
   - **Phase 3B（后续独立里程碑，零改 WIT ABI 与核心 UI）**：专注完成 3 项底层传输升级——OpenCode 升级至插件私有本地环回 HTTP v2（`127.0.0.1:0` + stdio ACP 回退）、CodeBuddy 升级至 stdio `--acp`、DSH 升级至 stdio `--profile sdk`——并对本机真实 CLI 做逐项冒烟验证。3A 不为即将废弃的旧传输编写一次性代码。

### 0.2 已拍板的四项关键决策

| 决策项 | 最终拍板结论 |
| --- | --- |
| 1. `/btw` 支线问答边界 | **严格原生优先 + 原生 Fork 扩展**：Claude Code 走原生 `side_question` 控制请求；Codex（`ephemeral thread/fork`）及其他具备原生 `fork` 能力的运行时在编排层复用原生临时分叉执行只读无工具单轮问答并在完成后回收；二者皆不支持的运行时（如 DSH）诚实隐藏 `/btw`。 |
| 2. 插件传输升级与分期节奏 | **允许 3B 升级三项传输并拆分为 3A + 3B**：3A 冻结 WIT `3.2.0`（含 `loopback-http` 传输枚举与 3B 两阶段回滚/分项用量/原生 Diff/Follow-up 队列原语）+ 全核心与 UI + 6 插件；3B 零改 ABI 升级 OpenCode（`127.0.0.1:0` 本地环回 HTTP v2）、CodeBuddy（stdio `--acp`）、DSH（stdio `--profile sdk`）。 |
| 3. 架构方案 | **方案 A（强类型 WIT `3.2.0` 契约 + 能力驱动全链路直通）**：边界一次校验、内部传强类型、`contract_test` 编译期与单测双护栏，拒绝弱类型 JSON 扩展逃生舱。 |
| 4. 不支持回退时的交互边界 | **不支持回退即彻底取消回退按钮**：当活跃运行时 `capabilities.rewind == "none"` 时，前端完全隐藏消息回退按钮（`Undo2`）与依赖回退的历史消息「编辑重发」入口，后端 `rewind_orchestrator_turn_v3` 同步强校验拒绝，绝不降级为仅删本地记录的假回退。 |

---

## 1. WIT `zeroflow:runtime@3.2.0` 强类型契约与 `zf-runtime-kit` 共享层

### 1.1 `contracts/zeroflow.wit` 升级设计

将 `package zeroflow:runtime@3.1.0;` 升级至 **`package zeroflow:runtime@3.2.0;`**；`package zeroflow:hook@2.0.0` 保持不变。

#### 新增枚举与结构体（`interface types`）

```wit
/// 运行时底层会话传输协议形态（3.2.0 新增 loopback-http）。
enum transport-mode {
  native-stream,
  app-server,
  acp,
  one-shot-cli,
  /// 插件进程私有的本地环回 HTTP/SSE 传输（仅允许绑定 127.0.0.1:0，严禁监听外部网卡；zf daemon 本体仍零端口）。
  loopback-http,
}

/// 运行时原生回滚能力分级（严禁虚标文件回滚）。
enum rewind-support {
  /// 底层不支持原生会话回滚（UI 彻底隐藏回退按钮）。
  none,
  /// 仅支持原生对话历史回滚，不恢复磁盘文件（如 Codex thread/revert、Pi navigate_tree、Agy fork-point）。
  history-only,
  /// 原生同时支持会话历史与工作区文件回滚（如 Claude rewind_files、3B OpenCode revert/stage、3B CodeBuddy session/rewind）。
  history-and-files,
}

/// 原生 /btw 支线问答路由模式。
enum side-question-mode {
  /// 不支持（UI 隐藏 /btw）。
  none,
  /// 底层具备独立原生支线问答协议（如 Claude side_question）。
  native,
  /// 复用底层原生 fork 发起临时只读无工具会话（如 Codex ephemeral thread/fork 及其他支持 fork 的运行时）。
  ephemeral-fork,
}

/// 原生两阶段/一步回滚动作。
enum rewind-action {
  /// 一步执行回滚。
  apply,
  /// 两阶段回滚：暂存回滚（预留给 3B OpenCode POST /revert/stage）。
  stage,
  /// 两阶段回滚：取消暂存并恢复文件（预留给 3B OpenCode DELETE /revert）。
  unrevert,
  /// 两阶段回滚：正式提交已暂存回滚（预留给 3B OpenCode POST /revert/commit）。
  commit,
}

/// 运行时原生队列投放策略（对齐 Pi set_steering_mode / set_follow_up_mode）。
enum queue-delivery-mode {
  one-at-a-time,
  all,
}

/// 压缩生命周期阶段。
enum compaction-phase {
  started,
  delta,
  completed,
  failed,
}

/// 各运行时真实原生回滚/分叉锚点。
record checkpoint-ref {
  /// 锚点主键（Claude user-message-id / Codex turnId / Pi entryId / Agy messageId / 3B OpenCode messageID）。
  checkpoint-id: string,
  /// 所属轮次 ID。
  turn-id: string,
  /// 可选厂商用户消息 ID（Claude rewind_files / resume-session-at 所需）。
  user-message-id: option<string>,
  /// 可选消息指纹（Agy _meta.jetbrains.air.fork 所需）。
  fingerprint: option<string>,
  /// 可选同指纹出现序号（Agy _meta.jetbrains.air.fork 所需）。
  occurrence: option<u32>,
  /// 该锚点是否关联原生文件快照。
  includes-files: bool,
}

record fork-request {
  /// 可选指定分叉锚点；为空则从当前会话最新状态分叉。
  at-checkpoint: option<checkpoint-ref>,
  /// 是否为只读临时分叉（供 /btw 支线问答使用，如 Codex ephemeral: true）。
  ephemeral: bool,
  /// 可选分叉后覆写模型 ID。
  model-override: option<string>,
}

record fork-result {
  /// 新分叉出的厂商原生会话 ID。
  session-id: string,
  /// 本次分叉是否为临时会话。
  ephemeral: bool,
}

record rewind-request {
  action: rewind-action,
  /// apply / stage 时必填；unrevert / commit 时为空。
  checkpoint: option<checkpoint-ref>,
  /// 是否同时回滚磁盘文件；仅 rewind == history-and-files 时允许为 true，否则插件必须返回 Err。
  revert-files: bool,
}

record rewind-result {
  /// 若回滚产生了新厂商会话 ID（如基于 fork-point 的回退），在此返回供宿主更新 binding。
  new-session-id: option<string>,
  /// 本次是否真实回滚了磁盘文件。
  files-reverted: bool,
  /// 当前是否处于两阶段已暂存状态。
  staged: bool,
  /// 若运行时上报了受影响文件列表，在此透传。
  reverted-files: list<string>,
  summary: option<string>,
}

record side-question-turn {
  role: string,
  content: string,
}

record side-question-request {
  question: string,
  history: list<side-question-turn>,
}

record side-question-result {
  answer: string,
  model-id: option<string>,
}

record file-diff-entry {
  path: string,
  old-path: option<string>,
  /// "added" | "modified" | "deleted" | "renamed"
  status: string,
  unified-diff: string,
  additions: u32,
  deletions: u32,
}

record turn-diff-event {
  turn-id: string,
  unified-diff: option<string>,
  files: list<file-diff-entry>,
  /// true 表示累计会话级 diff，false 表示单轮增量 diff。
  is-cumulative: bool,
}

record compaction-status-event {
  phase: compaction-phase,
  summary: option<string>,
  error: option<string>,
  pre-tokens: option<u64>,
  post-tokens: option<u64>,
}
```

#### `runtime-capability` 新增 7 个能力位

在既有 `runtime-capability`（保留全部 3.1.0 字段，`supports-followup` 保持既有「长会话多轮续聊」语义不变，避免破坏存量契约）上新增：

```wit
rewind: rewind-support,
supports-staged-rewind: bool,
side-question: side-question-mode,
supports-turn-diff: bool,
supports-auto-compaction-toggle: bool,
supports-native-followup-queue: bool,
supports-queue-mode: bool,
```

#### `agent-event` 新增 3 个变体

```wit
checkpoint-recorded(checkpoint-ref),
turn-diff(turn-diff-event),
compaction-status(compaction-status-event),
```

#### `agent-session` 新增 7 个方法

```wit
/// @timeout(30s)
fork: func(req: fork-request) -> result<fork-result, string>;
/// @timeout(30s)
rewind: func(req: rewind-request) -> result<rewind-result, string>;
/// @timeout(15s)
enqueue-followup: func(message: string, attachments: list<attachment-item>) -> result<_, string>;
/// @timeout(15s)
configure-queue: func(steering-mode: option<queue-delivery-mode>, followup-mode: option<queue-delivery-mode>, clear: bool) -> result<_, string>;
/// @timeout(15s)
set-auto-compaction: func(enabled: bool) -> result<_, string>;
/// @timeout(60s)
ask-side-question: func(req: side-question-request) -> result<side-question-result, string>;
/// @timeout(15s)
get-session-diff: func() -> result<option<turn-diff-event>, string>;
```

### 1.2 `zf-runtime-kit` 共享层补齐与契约护栏

1. **修复 `crates/zf-runtime-kit/src/acp_v3.rs` 标准事件漏接**：
   - 解析标准 ACP `sessionUpdate: "usage_update"`：读取 `used`、`size`、`cost`、`_meta['codebuddy.ai/usageByCategory']`（序列化进 `breakdown_json`）以及 `_meta.totalTokens`（配合缓存模型 `contextWindow` 计算上下文占用），立即发射 `AgentEvent::ContextUsage`。
   - 保留现有 `"usage"` 与 `"context_usage"` 解析，不破坏兼容性。
2. **新增 `AcpDialectHooks`（模块化子文件 `crates/zf-runtime-kit/src/acp_v3_native.rs`，严禁继续撑大 `acp_v3.rs`）**：
   - `ignore_usage_during_compaction: bool`：压缩进行期间忽略过期的 `usage_update`（Agy 专用）。
   - `prompt_steers: bool`：运行中收到 `steer_turn` 时直接向活动会话发送并发 `session/prompt`（Agy 专用，避免误走不存在的 `_session/steering`）。
   - `compact_via_slash: bool` & `compact_supports_instructions: bool`：通过原生 `/compact [instructions]` 在 `session/prompt` 通道触发压缩，并发射 `CompactionStatus(started)` / `CompactionStatus(completed|failed)`。
   - `fork_rpc_method: &'static str`：默认 `"session/fork"`，允许 Grok 覆写为 `"x.ai/session/fork"`；支持可选附加 `_meta.jetbrains.air.fork`（Agy 按消息点回退/分叉）。
   - `extract_tool_diff: Option<fn(&serde_json::Value) -> Vec<FileDiffEntry>>`：允许 Grok 从原生工具载荷提取 `FileDiffEntry`（含 `oldText: null` 判定为 `"added"`），聚合为轮次 `AgentEvent::TurnDiff` 并缓存供 `get_session_diff()` 返回。
   - ACP `session/prompt` / 用户消息发送完成后按运行时规则自动记录 `AgentEvent::CheckpointRecorded`。
3. **新增统一 Diff 解析工具（`crates/zf-runtime-kit/src/diff_parser.rs`）**：
   - 将 Codex `turn/diff/updated` 等标准 unified diff 字符串解析为 `Vec<FileDiffEntry>`（含 `path` / `old_path` / `status` / `additions` / `deletions`），供多个插件复用并单测覆盖。
4. **`crates/zf-runtime-kit/src/contract_test.rs` 强校验规则**：
   - `supports_staged_rewind => rewind != RewindSupport::None`
   - `side_question == SideQuestionMode::EphemeralFork => supports_fork`
   - `supports_queue_mode => supports_native_followup_queue || steering != SteeringMode::None`
   - `supports_compact_instructions => supports_compact`（已有）
   - 能力为 `None`/`false` 时，调用对应方法必须返回非空 `Err`，不得静默成功；`rewind == HistoryOnly` 时传 `revert_files: true` 必须返回 `Err`。

---

## 2. 9 个运行时插件原生适配矩阵与 3A / 3B 边界

### 2.1 Phase 3A 完整原生升级（6 个维持原传输的插件）

为守住 2,500 行单文件棘轮，大型插件（`claude`、`codex`、`pi`）的 3.2.0 新增原生逻辑分别拆至独立子模块（如 `rewind_fork.rs`、`side_question.rs`、`native_ops.rs`）。

#### 1) `zf-runtime-claude`（`stream-json`，NativeStream）
- **能力声明**：`supports_context_usage=true`、`supports_compact=true`、`supports_compact_instructions=true`、`rewind=history-and-files`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=native`、`steering=inject-live`、`supports_native_followup_queue=false`、`supports_queue_mode=false`、`supports_turn_diff=false`、`supports_auto_compaction_toggle=false`。
- **协议实现**：
  - **Context Usage**：除现有 `result.modelUsage` 外，从 `system/init` 解析原生 `auto_compact_window`（仅使用 CLI 真实上报值，不编造默认比例）；按需发送控制请求 `get_context_usage { detail: "summary" }` 补充 `breakdown_json`。
  - **Compaction**：维持已有 `/compact [instructions]`；解析 `system` 帧中的 `status == "compacting"` 与 `subtype == "compact_boundary"` 发射 `CompactionStatus(started|completed|failed)`。
  - **Rewind（`history-and-files`）**：会话启动与初始化开启 `enableFileCheckpointing`；每轮捕获 `user` 帧真实 `uuid` 发射 `CheckpointRecorded { checkpoint_id: uuid, user_message_id: Some(uuid), includes_files: true }`。收到 `rewind(apply)` 时：
    - 若 `revert_files == true`：热态向存活进程发控制请求 `rewind_files { user_message_id }`，冷态用 `configure_isolated_command` 执行 `claude --rewind-files <uuid> --resume <session-id>`；随后以 `--resume-session-at <uuid>` 返回或切换至目标历史点。
    - 若 `revert_files == false`：仅走 `--fork-session --resume <session-id> --resume-session-at <uuid>` 截断历史，返回 `new_session_id` 且 `files_reverted=false`。
  - **Fork**：经 `configure_isolated_command` 调用 `claude --fork-session --resume <session-id>`（若带 `at_checkpoint` 附加 `--resume-session-at <uuid>`，配合非交互探测输出解析新 `session_id`），返回 `ForkResult`。
  - **`/btw`（`native`）**：通过存活 `stream-json` 会话发控制请求 `{ type: "control_request", request: { subtype: "side_question", question, history } }`（工具禁用、不写入主会话 transcript、不传图片），返回 `SideQuestionResult`。

#### 2) `zf-runtime-codex`（`app-server`，AppServer）
- **能力声明**：`supports_context_usage=true`、`supports_compact=true`、`supports_compact_instructions=false`、`rewind=history-only`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=ephemeral-fork`、`steering=inject-live`、`supports_native_followup_queue=false`、`supports_queue_mode=false`、`supports_turn_diff=true`、`supports_auto_compaction_toggle=false`。
- **协议实现**：
  - **Context Usage & Compaction**：保留 `thread/tokenUsage/updated` 与 `thread/compact/start { threadId }`；在发起压缩时发射 `CompactionStatus(started)`，监听原生 `thread/compacted` 发射 `CompactionStatus(completed)`。
  - **Rewind（`history-only`）**：每轮 `turn/started` 发射 `CheckpointRecorded { checkpoint_id: turn_id, turn_id, includes_files: false }`。收到 `rewind(apply)` 时：若 `revert_files == true` 立即返回 `Err("Codex 原生 thread/revert 仅支持回退会话历史，不支持回滚磁盘文件")`；若 `revert_files == false` 发送 `thread/revert { threadId, beforeTurnId }` 并等待 `thread/reverted`，返回 `files_reverted=false`。
  - **Fork**：发送 `thread/fork { threadId, beforeTurnId?, model?, cwd?, ephemeral }` 返回 `ForkResult { session_id: new_thread_id, ephemeral }`。
  - **Turn Diff**：监听原生通知 `turn/diff/updated { threadId, turnId, diff }`，经 `diff_parser` 转为 `TurnDiffEvent { turn_id, unified_diff, files, is_cumulative: false }` 发射事件并缓存至会话内存，供 `get_session_diff()` 查询。

#### 3) `zf-runtime-pi`（`--mode rpc`，NativeStream）
- **能力声明**：`supports_context_usage=true`、`supports_compact=true`、`supports_compact_instructions=true`、`rewind=history-only`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=ephemeral-fork`、`steering=inject-live`、`supports_native_followup_queue=true`、`supports_queue_mode=true`、`supports_turn_diff=false`、`supports_auto_compaction_toggle=true`。
- **协议实现**：
  - **Context Usage**：在每次 `turn_end` 与压缩完成后主动调用原生 RPC `{ type: "get_session_stats" }`，精确填充 `ContextUsageSnapshot { used_tokens, context_window }`。
  - **Compaction & Auto-Compaction**：保留 `{ type: "compact", customInstructions? }`，监听 `auto_compaction_start` / `auto_compaction_end` 与手动压缩起止发射 `CompactionStatus`；实现 `set_auto_compaction(enabled)` → `{ type: "set_auto_compaction", enabled }`。
  - **Rewind（`history-only`）**：每轮从 `turn_end` / `get_entries` 捕获真实 `entryId` 发射 `CheckpointRecorded { checkpoint_id: entry_id, includes_files: false }`；`rewind(apply)` 拒绝 `revert_files == true`，正常调用 `{ type: "navigate_tree", targetId: entry_id }`。
  - **Fork**：调用 `{ type: "fork", entryId? }` 返回新会话 ID/路径。
  - **Native Follow-up & Queue Mode**：保留 `steer_turn` → `{ type: "steer" }`；实现 `enqueue_followup` → `{ type: "follow_up", message }`；实现 `configure_queue` → `{ type: "set_steering_mode", mode }`、`{ type: "set_follow_up_mode", mode }` 与 `{ type: "clear_queue" }`。

#### 4) `zf-runtime-agy`（`agy acp`，Acp）
- **能力声明**：`supports_context_usage=true`、`supports_compact` 与 `supports_compact_instructions` 按探测命令表中是否包含 `compact` 动态判定（默认支持）、`rewind=history-only`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=ephemeral-fork`、`steering=inject-live`、`supports_native_followup_queue=false`、`supports_queue_mode=false`、`supports_turn_diff=false`、`supports_auto_compaction_toggle=false`。
- **协议实现**（全面复用 `acp_v3` + `AcpDialectHooks`）：
  - 开启 `ignore_usage_during_compaction = true`、`prompt_steers = true`、`compact_via_slash = true`、`compact_supports_instructions = true`。
  - 每轮记录用户消息文本的确定性指纹与同指纹出现序号（`occurrence`），发射 `CheckpointRecorded { checkpoint_id, fingerprint, occurrence, includes_files: false }`。
  - `fork` 走 ACP `session/fork`；按点分叉/回退在 `_meta` 附带 `jetbrains.air.fork: { version: 1, messageId, messageFingerprint, messageOccurrence }`。
  - `rewind(apply)` 拒绝 `revert_files == true`；复用带 `_meta.jetbrains.air.fork` 的 `session/fork` 返回 `new_session_id`；若上游因该会话含子代理拒绝回退，原样返回上游错误，不伪造。

#### 5) `zf-runtime-grok-build`（`grok agent stdio`，Acp）
- **能力声明**：`supports_context_usage=true`、`supports_compact=true`、`supports_compact_instructions=false`、`rewind=none`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=ephemeral-fork`、`supports_turn_diff=true`、`supports_native_followup_queue=false`、`supports_queue_mode=false`、`supports_auto_compaction_toggle=false`。
- **协议实现**（复用 `acp_v3` + `AcpDialectHooks`）：
  - 解析标准 `usage_update` + `session/update._meta.totalTokens` + `x.ai/models/update`（`contextWindow` / `totalContextTokens`）。
  - 覆写 `fork_rpc_method = "x.ai/session/fork"`；启用 `compact_via_slash = true`（无 instructions 参数）。
  - 挂载 `extract_tool_diff` 提取 Grok 原生工具 diff（`oldText == null` 映射为 `status: "added"`），聚合发射 `AgentEvent::TurnDiff` 并缓存供 `get_session_diff()` 查询。
  - `rewind` 诚实保持 `none`（前端取消回退按钮）。

#### 6) `zf-runtime-qoder`（`qodercli --acp`，Acp）
- **能力声明**：`supports_context_usage=true`、`supports_compact` 按探测命令列表是否含 `compact` 动态判定（`supports_compact_instructions=false`）、`rewind=none`、`supports_staged_rewind=false`、`supports_fork=true`、`side_question=ephemeral-fork`、`steering=none`、`supports_native_followup_queue=false`、`supports_queue_mode=false`、`supports_turn_diff=false`、`supports_auto_compaction_toggle=false`。
- **协议实现**：复用 `acp_v3` 的标准 `usage_update` 与 `session/fork`；若旧版 `qodercli` 对 `session/fork` 返回 JSON-RPC Method Not Found，发射 `AgentEvent::CapabilityDegraded` 并返回清晰错误信息。

### 2.2 Phase 3B 待升传输插件在 3A 的零冗余兼容（3 个插件）

| 插件 | 3A 处理策略（零写废弃旧传输代码） | 3B 目标（零改 WIT ABI 与核心 UI） |
| --- | --- | --- |
| **`zf-runtime-opencode`** | 维持 `acp` 传输对齐 `3.2.0` ABI；通过共享 `acp_v3` 修复**免费继承** `supports_context_usage=true`（`usage_update`）与 `supports_fork=true`（`session/fork` + `side_question=ephemeral-fork`）；`rewind=none`、`supports_turn_diff=false`、`supports_native_followup_queue=false`、`supports_compact=false`。 | 升级至 `loopback-http`（仅 `127.0.0.1:0` + 进程树干净清理 + 失败回退 `acp`），解锁 `POST /api/session/{id}/revert/{stage,commit}` + `DELETE /revert`（`rewind=history-and-files` + `supports_staged_rewind=true`）、`GET /diff`（`supports_turn_diff=true`）、`/inbox`（`supports_native_followup_queue=true`）、`POST /compact` 与 `GET /context`。 |
| **`zf-runtime-codebuddy`** | 维持现有 `stream-json` 传输并仅对齐 `3.2.0` 签名（新增 7 能力位均为 `none/false`，新方法返回不支持）。 | 迁移至 stdio `--acp` 复用 `acp_v3`，解锁 `usageByCategory` 5 维明细、`session/compact`、`session/rewind`（`history-and-files`）、`session/fork`、`session/steer` 与 `session/enqueue_followup`（`supports_native_followup_queue=true`）。 |
| **`zf-runtime-dsh`** | 维持现有 `acp` 传输并仅对齐 `3.2.0` 签名（新增能力位保持 `none/false`）。 | 迁移至 stdio `--profile sdk`，解锁 `request/context` + `usage`、裸 `/compact` + `compaction/{start,end}` 与 `FileChangeMeta.diffs`（`supports_turn_diff=true`）；`fork`/`rewind`/`side_question` 诚实维持不支持。 |

---

## 3. SQLite 持久化、编排层原生调度与 6 面 RPC 对齐

为严格保护单文件棘轮（`orchestrator.rs` / `service.rs` / `commands.rs` / `store.rs` / `mockBackend.ts` / `types.ts`），所有新增实现均落入独立模块文件，主入口仅加薄路由转发。

### 3.1 SQLite 向前兼容迁移（`crates/zf-store/src/store_runtime_v3.rs` + `store.rs` 幂等入口）

1. **`RuntimeHandleEntry` 向后兼容扩展（位于 `session_runtime_binding` JSON 内，所有新字段 `#[serde(default)]`）**：
   - `context_usage: Option<StoredContextUsage>`（`used_tokens` / `context_window` / `auto_compact_window` / `cache_read_tokens` / `cache_write_tokens` / `breakdown_json` / `updated_at`）。
   - `auto_compaction_enabled: Option<bool>`。
   - `queue_steering_mode: Option<String>`、`queue_followup_mode: Option<String>`。
   - `staged_rewind: Option<StagedRewindState>`（`target_transcript_id`、`checkpoint_id`、`revert_files`、`staged_at`，供 3B OpenCode 两阶段回滚持久化恢复）。
2. **`transcript_items.metadata_json.native_checkpoint`**：
   - 随每轮主会话记录直接写入结构化 `native_checkpoint`（含 `runtime_id` 与完整 `CheckpointRef`），无需修改 `transcript_items` 表结构；回退删除 transcript 记录时锚点自动一致清理。
3. **新增只读快照表 `turn_diffs`（幂等 `CREATE TABLE IF NOT EXISTS`）**：
   ```sql
   CREATE TABLE IF NOT EXISTS turn_diffs (
     flow_id TEXT NOT NULL,
     scope_key TEXT NOT NULL,
     turn_id TEXT NOT NULL,
     runtime_id TEXT NOT NULL,
     unified_diff TEXT,
     files_json TEXT NOT NULL,
     is_cumulative INTEGER NOT NULL DEFAULT 0,
     updated_at TEXT NOT NULL,
     PRIMARY KEY (flow_id, scope_key, turn_id)
   );
   ```
   - 配套索引 `idx_turn_diffs_flow_scope (flow_id, scope_key, updated_at)`；清空会话、删除 Flow 或回退历史时同步清理失效行。

### 3.2 事件流直通与编排层原生操作（`crates/zf-orchestrator/src/orchestrator_native_ops.rs` + `runtime_v3_bridge.rs`）

#### 实时事件消费（消除 `ContextUsage` 丢弃缺陷）
在 `runtime_v3_bridge.rs` 补全处理以下 4 类 `AgentEvent`：
- `AgentEvent::ContextUsage(snap)`：立即发出 `AgentStreamDelta { role: "context_usage", content: json(snap) }`，并在本轮结束后写入 `RuntimeHandleEntry.context_usage`（同步更新 `last_input_tokens` 兼容既有跨运行时交接判断）。
- `AgentEvent::CheckpointRecorded(cp)`：缓存在本轮上下文中，立即回写到触发本轮的 `human` transcript 记录（及必要时 `assistant` 记录）的 `metadata_json.native_checkpoint`。
- `AgentEvent::TurnDiff(diff)`：立即发出 `AgentStreamDelta { role: "turn_diff", content: json(diff) }`，并持久化写入 `turn_diffs` 表。
- `AgentEvent::CompactionStatus(st)`：立即发出 `AgentStreamDelta { role: "compaction_status", content: json(st) }`。

#### 7 项原生编排操作（同时服务 Workflow 编排对话与 PlainChat）
1. **`compact_session(flow_id, instructions)`**：
   - 解析当前活跃运行时能力，强制校验 `supports_compact`（若 `instructions.is_some()` 强制校验 `supports_compact_instructions`）。
   - 优先复用热池存活会话调用 `session.compact(instructions)`；若无热会话但 `session_runtime_binding` 存在原生 `vendor_session_id`，先通过既有 binding 暖启再调 `compact`；若尚无原生会话则明确报错。
   - **彻底移除**把 `/compact` 当普通文本 prompt 发送的旧兜底路径。
2. **`set_auto_compaction(flow_id, enabled)`**：
   - 校验 `supports_auto_compaction_toggle`，向热会话（或暖启会话）调用 `session.set_auto_compaction(enabled)` 并持久化到 `RuntimeHandleEntry.auto_compaction_enabled`。
3. **`rewind_orchestrator_turn_v3(flow_id, target_transcript_id, revert_files, action)`**：
   - 强制校验活跃运行时 `capabilities.rewind`：
     - **`RewindSupport::None`：直接返回错误拒绝执行，严禁降级为仅删本地记录的假回退**。
     - **`RewindSupport::HistoryOnly`**：若 `revert_files == true` 直接拒绝；若 `action != Apply` 直接拒绝；读取目标消息的 `native_checkpoint`（若无锚点报错提示“该历史轮次缺少原生回滚锚点”），中止当前运行轮次后调 `session.rewind(...)`，成功后裁剪 `id >= target_transcript_id` 的 SQLite transcript 与关联 `turn_diffs`，若返回 `new_session_id` 则原地更新 `RuntimeHandleEntry.vendor_session_id` 与 `synced_transcript_id`。
     - **`RewindSupport::HistoryAndFiles`**：允许 `revert_files: true | false` 与（在 `supports_staged_rewind == true` 时的）`stage / unrevert / commit`；`stage` 仅持久化 `staged_rewind` 不急于销毁本地记录，`unrevert` 清除 `staged_rewind`，`apply`/`commit` 完成 transcript 裁剪与句柄更新。
   - 既有 `revert_orchestrator_turn` 兼容入口统一委托至此强校验实现，杜绝绕过能力校验的后门。
4. **`fork_orchestrator_turn(flow_id, target_transcript_id, new_title?)`**：
   - 下沉至编排层并同时对 **Workflow 编排对话与 PlainChat** 开放。
   - 强制校验活跃运行时 `capabilities.supports_fork == true` 且目标会话拥有原生 `vendor_session_id`（`supports_fork == false` 直接拒绝，不伪造本地拷贝假分叉；工作流 DAG 节点级 `fork_flow_from_node` 独立保留）。
   - 调用 `session.fork(ForkRequest { at_checkpoint, ephemeral: false, model_override: None })` 获取新原生 `session_id` → 创建新 Flow，拷贝 `id <= target_transcript_id` 的 transcript 与附件 → **写入新 Flow 的 `session_runtime_binding`（绑定新 `vendor_session_id` 与更新后的 `synced_transcript_id`）**，新分支开局即原生续聊。
5. **`ask_side_question(flow_id, question, history)`（原生 `/btw`，零污染主会话）**：
   - 检查活跃运行时 `capabilities.side_question`：
     - **`Native`（Claude）**：直接在活跃会话（含运行中轮次，无需等待主轮次结束）调用 `session.ask_side_question(req)`，直接返回答案，**零写入主会话 DB**。
     - **`EphemeralFork`（Codex / Pi / Agy / Grok / Qoder / 3A OpenCode）**：调用 `session.fork(ForkRequest { at_checkpoint: None, ephemeral: true, model_override: None })` 获取临时 `ephemeral_session_id` → 使用严格只读无工具 `ToolPolicySpec { allow_shell: false, allow_file_write: false, allowed_tools: [], disallowed_tools: ["*"] }` + 只读支线系统指令打开短会话执行单轮问答 → 收集纯文本答案后**在 `finally` 语义下必定 `close()` 临时会话**，绝不写入主会话 `transcript_items`、`session_runtime_binding` 或 `turn_diffs`。
     - **`None`**：直接报错拒绝。
6. **`enqueue_native_followup` / `configure_native_queue`**：
   - 校验 `supports_native_followup_queue` / `supports_queue_mode` 后直调对应 WIT 方法，并持久化 `queue_steering_mode` / `queue_followup_mode`。
7. **`get_session_turn_diffs(flow_id)`**：
   - 若热会话存在且 `supports_turn_diff == true`，合并热会话 `get_session_diff()` 与 SQLite `turn_diffs` 快照按轮次升序返回；不支持且无历史快照时返回空数组。

### 3.3 6 面一致性完整对齐清单

| 层面 | 文件落点 | 对齐能力与 DTO |
| --- | --- | --- |
| Rust Service | `crates/zf-workbench/src/service_runtime_v3.rs` | `get_flow_runtime_v3_state`（含 `context_usage`、`staged_rewind`、`auto_compaction_enabled`、`queue_modes`、`checkpoint_ids_by_transcript`）、`compact_orchestrator_session`、`set_auto_compaction`、`rewind_orchestrator_turn_v3`、`fork_orchestrator_turn`（升级支持 PlainChat + 原生 Fork）、`ask_side_question`、`enqueue_native_followup`、`configure_native_queue`、`get_session_turn_diffs` |
| 本地/远端 RPC | `crates/zf-workbench/src/protocol_runtime_v3.rs` | 全量注册上述 RPC 方法（与 SSH / WSL / WSS 远端共享通道，天然跨端一致） |
| Tauri Commands | `apps/desktop/src-tauri/src/commands_runtime_v3.rs` + `lib.rs` | 注册全部对应 `#[tauri::command]` |
| 前端 API & Types | `apps/desktop/src/api.ts` + 新建 `apps/desktop/src/types/runtimeV3.ts`（`types.ts` 仅 re-export） | `RuntimeV3Capabilities` 补齐 7 能力位；`HostApi` 增补对应调用与强类型 DTO |
| 高仿真 Mock | 新建 `apps/desktop/src/preview/mockRuntimeV3.ts`（`mockBackend.ts` 薄委托） | 完整仿真 6 类运行时矩阵：Claude（`history-and-files` + `native /btw` + `auto_compact_window`）、Codex（`history-only` + `TurnDiff` + `ephemeral-fork /btw`）、Pi（`auto-compact` + `follow_up` + `queue-mode`）、Agy（`promptSteers` + `history-only`）、Grok（`TurnDiff` + `rewind=none`）、DSH（全诚实隐藏） |
| 双语字典 | `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts` | 键名 100% 同步，遵守零感叹号、零 Emoji、精炼无话痨规范 |

---

## 4. 桌面端沉静克制 UI、超长思考渐进渲染与棘轮守卫

所有 UI 改动严格遵守 `docs/design/design-system.md` 与静态护栏：零 `#hex`、零 `transition: all`、零 `<11px`、零原生 `<select>`、零感叹号与 Emoji、数字 `.zf-tabular`、`lucide-react` `13–16px` `strokeWidth={1.5}`、浮层统一 Portal + `modalStack`、Enter 输入接入 `useImeCompositionGuard`、保留 `prefers-reduced-motion` / `:focus-visible` / `overscroll-behavior: contain`。

### 4.1 能力驱动 UI 门控总表（严禁展示无效假按钮）

| UI 入口 | 显示条件（严格绑定真实能力位） | 不支持时的行为 |
| --- | --- | --- |
| 上下文进度环 | `supports_context_usage && contextUsage != null` | 完全隐藏，不渲染假数字 |
| 压缩按钮 & `/compact` | `supports_compact`（指令输入框额外需 `supports_compact_instructions`） | 隐藏压缩区与 `/compact` 项 |
| 自动压缩开关 | `supports_auto_compaction_toggle` | 隐藏开关行 |
| 消息回退按钮（`Undo2`）& 历史编辑重发 | `rewind !== "none"`（且该轮含锚点或可回滚） | **彻底取消回退按钮与历史编辑重发入口** |
| 消息分叉按钮（`GitFork`） | `supports_fork`（Workflow & PlainChat 一致） | 彻底隐藏分叉按钮 |
| `/btw` 斜杠项与图标入口 | `side_question !== "none"` 且存在活跃原生会话 | 彻底隐藏 |
| 会话级原生 Diff 入口 & `/diff` | `supports_turn_diff || turnDiffs.length > 0` | 彻底隐藏会话 Diff 入口（保留单工具卡 `EditToolDiffPanel`） |
| 提拔 Steer 按钮 | `steering !== "none"` 且非斜杠命令 | 隐藏提拔按钮 |
| 原生队列模式切换与清空 | `supports_queue_mode` | 隐藏模式菜单（保留基础未发草稿托盘） |

### 4.2 六项核心组件拆分（守住既有大文件棘轮）

1. **`apps/desktop/src/components/chat/ContextUsageControl.tsx`**：
   - `ChatComposer` 工具栏右侧极简 `16px` 环形 SVG + 紧凑百分比（中性灰蓝 / 接近压缩线暖琥珀 / ≥95% 警示红，零渐变零发光）。
   - 点击展开 Portal 浮层（`modalStack`）：展示 `已用 / 总窗口`、`cache_read` / `cache_write`、底层真实 `auto_compact_window` 刻度与可选 `breakdown_json` 分项条；原生压缩区含可选单行指令框（占位符 4–6 字）+ 实时 `CompactionStatus` 状态行 + 可选 Pi 自动压缩开关。
   - `/compact [说明]` 拦截改走 `compactOrchestratorSession` RPC。

2. **`apps/desktop/src/components/chat/RewindConfirmModal.tsx`**：
   - Portal 确认框（≤ 2 句，零冗余装饰）：
     - `history-and-files`：明确提供「回退历史并恢复文件」与「仅回退对话历史」两个选项；若 `supports_staged_rewind` 置位且处于暂存态，在输入框上方展示单行淡色条「已暂存回退 · 恢复文件 / 确认提交」。
     - `history-only`：明确告知「仅回退会话历史，工作区文件保持不变」，不提供文件勾选框。
   - 同时为 `PlainChatView.tsx` 补齐 `onForkTurn`（与 `FlowDetailView.tsx` 共用原生 Fork 逻辑），分叉后自动切换至新分支。

3. **`apps/desktop/src/components/chat/SideQuestionPopover.tsx`**：
   - Portal 独立支线浮层（`modalStack`、`Esc` 关闭、`useImeCompositionGuard`）；主轮次流式执行期间可并发提问，支持浮层内多轮追问。
   - 顶部以单行静默标签诚实标注路线（「原生支线」vs「临时分叉 · 只读」）；不提供图片附件，关闭即释放，绝不写入主会话时间线。

4. **`apps/desktop/src/components/chat/TurnDiffSheet.tsx`**：
   - Workflow 下接入 `ContentBrowserTabKind`（新增 `"diff"` 标签），PlainChat 下以克制右侧抽屉/浮层展示；`/diff` 在两个视图下按能力一致生效。
   - 含轮次选择器、文件列表与 `.zf-tabular` 增删行统计，使用 `tokens.css` 既有 diff 语义色变量。

5. **`apps/desktop/src/components/chat/ComposerQueueTray.tsx` + `apps/desktop/src/store/flowSessionStore.ts`**：
   - 未发草稿队列按 `${hostId}::${flowId}` 持久化到 `localStorage`（限制最大条数与单条体积、JSON 异常安全回退），切会话/重启不丢失。
   - 将原组件局部 `interruptedByUserRef` 提升为 `flowSessionStore` 中的 **`queueHeld: boolean`**（彻底修复 `PlainChatView` 与 `FlowDetailView` 状态不一致及切换会话丢失问题）。
   - 停止后若队列非空，托盘顶部展示单行柔和状态条「队列已暂停 · 继续发送 / 清空」，用户显式点继续或追加新发送前绝不自动放行。
   - 托盘支持上移/下移重排、行内直接编辑保存、提拔 Steer；当 `supports_native_followup_queue == true` 时队列提交优先直通 `enqueue_native_followup`；当 `supports_queue_mode == true` 时提供自定义菜单切换 `逐条` / `全部合并` 与清空运行时队列。

6. **超长思考有界滚动与流式节流（新建 `apps/desktop/src/utils/thinkingRender.ts` + 更新 `MessagesTimeline.tsx` & `SubagentDetailDrawer.tsx` & `layout.css`）**：
   - `.zf-tl-thinking-expanded` 与子代理思考容器设 `max-height: 360px; overflow-y: auto; overscroll-behavior: contain`，附「展开完整 / 收起」切换；流式态仅在贴底时自动跟随，用户手动上滚立即停止抢滚动条。
   - `thinkingRender.ts` 提供 ~120ms 节流与 8,000 字符阈值降级：流式超过阈值时仅渲染尾部纯分段文本并保持 O(1) 渲染成本，思考结束后再一次性切换为完整 Markdown（超长内容支持按段展开）。

---

## 5. 错误处理与边界条件

1. **冷会话触发原生操作**：用户刷新重启桌面端后直接点「压缩」、「分叉」、「回退」或 `/btw` 时，若热池无存活进程但 `session_runtime_binding` 存在有效原生 `vendor_session_id`，编排层自动以既有配置暖启恢复该会话后再执行对应原生操作；若尚未产生任何原生会话，返回明确错误提示，前端不静默吞错。
2. **上游拒绝场景诚实透出**：
   - Agy 对含子代理的会话拒绝 `_meta.jetbrains.air.fork` 回退 → 原样透出上游拒绝原因；
   - 旧版 `qodercli` 不支持 `session/fork` → 发射 `CapabilityDegraded` 并在结果中清晰说明；
   - Codex / Pi / Agy 收到 `revert_files=true` → 插件层与编排层双重拒绝。
3. **`/btw` 临时分叉资源零泄漏**：`ephemeral-fork` 路线无论成功、超时还是用户取消，都必须确保临时 `AgentSession` 在退出路径执行 `close()`，且绝不触发主会话的 `FlowUpdated` 或写入主会话 `transcript_items`。
4. **流式状态与快照对账防覆盖**：`flowSessionStore` 中实时收到的 `contextUsage` / `compactionStatus` / `turnDiffs` 在后端快照拉取时按时间戳或轮次号合并，禁止用旧快照覆盖正在进行的实时流状态。

---

## 6. 分层 TDD 验收与质量门禁

1. **Rust 契约、协议与内核单测（RED → GREEN）**：
   - `zf-runtime-kit`：`acp_v3` `usage_update`（含 `usageByCategory` 与 `_meta.totalTokens`）、`prompt_steers`、`ignore_usage_during_compaction`、`fork_rpc_method`、`extract_tool_diff`、`diff_parser` 统一 diff 解析、`contract_test` 3.2.0 全部能力位不变量。
   - 6 插件协议测试：`claude`（`enableFileCheckpointing` / `rewind_files` / `side_question` / `--fork-session` / `compact_boundary`）、`codex`（`thread/revert` 拒绝 `revert_files=true` / `thread/fork` / `turn/diff/updated` / `thread/compacted`）、`pi`（`get_session_stats` / `set_auto_compaction` / `navigate_tree` / `fork` / `follow_up` / `configure_queue`）、`agy`（`promptSteers` / `jetbrains.air.fork` / 压缩期忽略旧 usage）、`grok`（`x.ai/session/fork` / 工具 diff `oldText: null`）、`qoder`（`usage_update` / `session/fork` 降级）。
   - `zf-store`：存量旧版 SQLite（无新字段、无 `turn_diffs` 表）幂等升级兼容测试 + `turn_diffs` 与 `native_checkpoint` 读写清理测试。
   - `zf-orchestrator`：`ContextUsage` 全链路透传、原生 `compact`、3 级 `rewind`（验证 `none` 直接拒绝、`history-only` 拒绝 `revert_files=true`）、原生 `fork` 绑定新 `vendor_session_id`、`ephemeral-fork /btw` 零污染主会话与临时会话回收验证。
   - `zf-workbench` & `zeroflow-desktop`：`desktop_backend_e2e` 覆盖新 RPC 端到端闭环（调试栈深需要时附 `RUST_MIN_STACK=8388608`）。
2. **全插件产物与前端质量门禁**：
   - `node scripts/build-plugins.mjs`（**严禁 `--sync-home`**）编译全部动态插件并验证加载无 ABI 错配。
   - `cd apps/desktop && bun test`（新增 `flowSessionStore` 队列持久化/Hold 态/实时状态对账、`composerSlashSearch` 能力门控、`thinkingRender` 节流与阈值测试）+ `npx tsc --noEmit && npm run build`（0 errors）。
   - `node scripts/guardrails.mjs`（全仓 0 violations，特别核查无个人路径、无 `#hex`、无原生 `<select>`、无 `!`/Emoji、Windows 零裸 `Command::new`、单文件棘轮 0 突破）。
3. **收尾验收**：
   - 更新桌面端 Feature Map，按 `change-preflight` 与 `verify-desktop-ui` 做全量收口自检并如实汇报所有命令实测证据与环境限制（若本机 Chrome Remote Debugging 未开启则明确说明，绝不虚报）。
