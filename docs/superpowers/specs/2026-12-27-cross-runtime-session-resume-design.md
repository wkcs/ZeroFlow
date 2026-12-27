# ZeroFlow 跨运行时会话恢复（Cross-Runtime Session Resume）设计规格

- **日期**：2026-12-27
- **状态**：待用户审阅（Spec Review）
- **目标仓库**：`/Volumes/nick-disk/projects/Zero-win/ZeroFlow`
- **参考实现**：`/Volumes/nick-disk/code/ai/orca`（Provider Switch / Budgeted Handoff / Snapshot Continuation）与 T3Code 架构实践（Provider-Agnostic Canonical Thread + Provider Session Binding）

---

## 1. 背景与当前系统诊断

ZeroFlow 当前已具备四大运行时 ZPF 插件（`claude-code`、`codex`、`opencode`、`cursor`）以及同运行时基于 `resume_session_id` 的会话恢复能力，但在「跨运行时切换与恢复会话」场景下存在四类结构性断点：

1. **总编排会话跨运行时串用原生句柄**：
   - `flows.orchestrator_session_id` 仅存裸字符串，未记录归属 `runtime_id`；
   - `crates/zf-orchestrator/src/orchestrator.rs` 的 `ensure_root_orchestrator_session` 在检测到 `runtime_changed` 时仅更新 `runtime_id`/`model_id`，未校验或隔离原有 `vendor_session_id`；
   - `chat_with_orchestrator_with_attachments`、审批裁决唤醒及子节点消息唤醒均直接复用旧 `orchestrator_session_id`，导致从 Claude Code 切换至 Codex（或 OpenCode/Cursor）时把旧运行时的 session ID 传给新运行时而直接报错，且因 `existing_session_id.is_some()` 跳过历史上下文注入。
2. **工作流节点切换运行时或容错降级时丢失会话上下文**：
   - `crates/zf-engine/src/engine.rs` 的 `update_node_agent` 与 `update_node_overrides` 修改节点配置后直接置 `node.resume_session_id = None`；
   - `crates/zf-orchestrator/src/orchestrator.rs` 的容错自愈 `fallback_chain` 降级到备用运行时重试时直接清空 `cur_resume_session_id`，新运行时无法获知上一轮已执行的工具调用、修改过的文件与失败现场。
3. **编排工坊 Studio Copilot 切换运行时丢失多轮上下文**：
   - `crates/zf-workbench/src/copilot.rs` 在检测到 `s.runtime_id != cfg.runtime_id` 时将 `prev_resume_id` 置为 `None`，冷启动后丢失此前多轮编排讨论上下文。
4. **同运行时原生恢复失效时缺少平滑降级**：
   - 当本机 CLI 原生会话文件被清理、过期或因版本升级导致 `--resume` / `thread/resume` / `session/load` 失败时，当前直接将整个轮次判为失败，未能自动作废失效句柄并降级为规范化历史交接续跑。

---

## 2. 目标范围与非目标

### 2.1 本次覆盖范围（工作台全链路）

1. **总编排会话（`_orchestrator`）**：主对话框切换运行时续话、审批裁决唤醒、子节点上报唤醒、`/clear` 与消息退回边界清理。
2. **工作流节点会话（`task` / `workflow` 子编排节点）**：节点改配运行时/模型/Agent、容错 `fallback_chain` 降级切换运行时、节点中断恢复与定向续话（`resume_node_supervised` / `send_message_to_node_supervised`）。
3. **编排工坊 Studio Copilot**：切换运行时后延续多轮编排上下文，并持久化会话绑定与历史以支持进程重启后恢复。
4. **同运行时原生恢复失败自动降级**：任意链路在携带 `resume_session_id` 启动/恢复失败且零副作用时，自动作废失效句柄并降级走双轨交接上下文静默重试 1 次。
5. **前端 UI 与可观测性**：时间线展示克制的跨运行时切换分割线、`context-manifest.json` 与 `dev_trace` 记录完整交接审计信息。

### 2.2 明确非目标（YAGNI 边界）

- **不做底层 CLI 私有会话文件格式互转**（不逆向改写 `~/.claude/*.jsonl`、`~/.codex/*.jsonl`、`opencode.db`、Cursor SQLite；Orca 与 T3Code 均已验证该路线极其脆弱）。
- **不做外部 CLI 历史会话扫描导入**（暂不引入类似 Orca AI Vault 的本机外部历史会话导入面板）。
- **不破坏现有 WIT 契约**：`contracts/zeroflow.wit` 保持 `zeroflow:runtime@2.0.0` 不变，四大运行时插件无需改动接口签名。

---

## 3. 总体架构（方案 A：统一运行时绑定状态机 + 共享双轨交接引擎）

### 3.1 参考借鉴与取舍

- **借鉴 Orca**：
  - 按运行时命名空间隔离原生句柄，未消费前切回原运行时无损复用原生会话；
  - `Consume-on-Accept` 消费语义（仅新运行时成功接受轮次后消账 `pending_handoff`，启动失败不丢上下文）；
  - 分预算精选上下文（安全隔离声明 + 结构化状态头 + 首条需求/最新对话优先 + 正文与配对工具证据独立预算）+ 超限落盘私密 `0600` 只读快照文件供按需 `Read`；
  - 聊天时间线静默切换分割线（`NativeChatHarnessSwitchedRow` 风格）。
- **借鉴 T3Code**：
  - 以 ZeroFlow 自身的 `transcript_items`（以及 Copilot `history.jsonl`）作为运行时无关的权威规范化对话日志（Canonical Transcript）；
  - 会话通过显式 `SessionRuntimeBinding` 映射底层各运行时的原生会话句柄与同步游标；
  - 跨运行时自动清洗不兼容的模型与思考等级参数。
- **结合 ZeroFlow 特性增强**：
  - 状态头直接融合 ZeroFlow 既有的 `build_resume_bundle`（已完成节点、检查点、人工裁决、推荐动作）与节点交付件/返工契约；
  - 跨运行时因 `resume_session_id = None`（`is_resume = false`），天然复用 `context_assembler.rs` 完整 L1–L4 系统提示词注入（Agent 人格 + 节点契约 + 渐进披露技能导航 + 动态记忆），无需额外特殊分支。

### 3.2 分层架构图

```mermaid
flowchart TD
    UI["桌面端 UI (FlowDetailView / MessagesTimeline / StudioCopilotDrawer)"] --> WB["zf-workbench"]
    WB --> ORCH["zf-orchestrator"]
    WB --> COPILOT["zf-workbench::copilot"]

    subgraph CORE["跨运行时恢复核心层 (zf-orchestrator)"]
        SB["session_binding.rs\n统一运行时绑定状态机\nresolve / stage / commit / invalidate / reset"]
        SH["session_handoff.rs\n共享双轨交接引擎\n归一化 + 状态头 + 分预算裁剪 + 0600快照"]
        EB["execenv/exec_spec_builder.rs\nContextManifest.handoff + L1-L4装配"]
    end

    ORCH --> SB
    ORCH --> SH
    ORCH --> EB
    COPILOT --> SB
    COPILOT --> SH
    SB --> STORE["zf-store\nsession_runtime_bindings + 绑定持久化原语"]
    ORCH --> ENG["zf-engine\nupdate_node_* / build_resume_bundle"]
    ENG --> STORE
    ORCH --> HOST["zf-host (zeroflow:runtime@2.0.0)\nClaude / Codex / OpenCode / Cursor"]
```

**Crate 依赖方向不变量**：数据结构（`SessionRuntimeBindingRecord`、`RuntimeHandleEntry`、`PendingRuntimeHandoff`、`HandoffReason`）及 SQLite 读写/登记原语放在 `crates/zf-store`；状态机决策与双轨交接引擎（`session_binding.rs`、`session_handoff.rs`）放在 `crates/zf-orchestrator`；`zf-engine` 仅依赖 `zf-store` 登记切换意图，绝不反向依赖 `zf-orchestrator`；`zf-workbench::copilot` 复用 `zf-store` 类型与 `zf-orchestrator` 公开 API。

---

## 4. 数据模型与运行时绑定状态机

### 4.1 SQLite 持久化表结构（`crates/zf-store`）

在 `crates/zf-store/src/schema.rs` 的 `INIT_SQL` 与 `Store::open` 增量迁移中新增 `session_runtime_bindings` 表：

```sql
CREATE TABLE IF NOT EXISTS session_runtime_bindings (
    flow_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    active_runtime_id TEXT,
    active_model_id TEXT,
    context_epoch INTEGER NOT NULL DEFAULT 1,
    handles_json TEXT NOT NULL DEFAULT '{}',
    pending_handoff_json TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, scope_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);
```

- **`scope_key` 约定**：
  - 顶层总编排会话固定为 `"_orchestrator"`；
  - 普通任务节点与子工作流节点为其 `node_key`（与 `node_instances.node_key` 一致）。
- **向后兼容**：
  - `flows.orchestrator_session_id`、`node_instances.resume_session_id`、`agent_sessions.vendor_session_id` 继续保持**纯原生 vendor session ID**，每次成功绑定或作废句柄时同步刷新，兼容全部现有 CLI、前端展示与既有测试。

### 4.2 Rust 核心类型（`crates/zf-store` & `crates/zf-orchestrator/src/session_binding.rs`）

```rust
/// 单个运行时命名空间下持有的原生会话句柄。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeHandleEntry {
    pub vendor_session_id: String,
    /// 该原生会话已包含的最新有效历史游标（transcript_items.id，Copilot 为 history 序号）。
    pub synced_transcript_id: i64,
    #[serde(default)]
    pub model_id: Option<String>,
    pub bound_at: String,
}

/// 触发跨运行时交接的原因枚举。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffReason {
    ManualSwitch,
    NodeConfigChanged,
    FallbackRetry,
    NativeResumeFailed,
    LegacySessionMigrated,
}

/// 待消费的跨运行时交接意图（Consume-on-Accept：仅目标运行时成功完成轮次后清除）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingRuntimeHandoff {
    pub from_runtime: String,
    #[serde(default)]
    pub from_model: Option<String>,
    pub to_runtime: String,
    #[serde(default)]
    pub to_model: Option<String>,
    pub reason: HandoffReason,
    pub switched_at: String,
    /// 幂等标记：该次切换是否已在时间线写入分割线，避免失败重试时重复插入。
    #[serde(default)]
    pub divider_written: bool,
}

/// 会话级运行时绑定持久化记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRuntimeBindingRecord {
    pub flow_id: String,
    pub scope_key: String,
    pub active_runtime_id: Option<String>,
    pub active_model_id: Option<String>,
    pub context_epoch: u64,
    pub handles: BTreeMap<String, RuntimeHandleEntry>,
    pub pending_handoff: Option<PendingRuntimeHandoff>,
    pub updated_at: String,
}

/// 启动一轮执行前由状态机给出的确定性决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLaunchDecision {
    /// 目标运行时持有最新且未过期的原生句柄，直接走原生 resume。
    NativeResume {
        vendor_session_id: String,
    },
    /// 无先前有效对话历史，直接冷启动新原生会话（无需交接上下文）。
    FreshColdStart,
    /// 必须冷启动新原生会话并注入双轨历史交接包。
    CrossRuntimeHandoff {
        from_runtime: Option<String>,
        from_model: Option<String>,
        reason: HandoffReason,
        /// 是否需要向时间线补写一条跨运行时切换分割线（已写过或同运行时仅降级则按策略控制）。
        should_write_divider: bool,
    },
}
```

### 4.3 五条状态机不变量与判定算法

在发起每一轮运行时调用前，先计算出当前 `session_boundary`（`/clear`）之后、**不含本轮刚追加的用户消息与系统分割线**的先前有效历史最大 ID `latest_prior_transcript_id`（若无有效历史则为 `0`），再调用纯函数 `resolve_session_launch(binding, target_runtime, target_model, latest_prior_transcript_id, default_reason)`：

1. **命名空间严格隔离**：
   - 仅查找 `binding.handles.get(target_runtime)`；绝不读取其他运行时的 `vendor_session_id`。
2. **未消费切回无损复用（Bounce-Back）**：
   - 当 `handles.get(target_runtime)` 存在且 `handle.synced_transcript_id >= latest_prior_transcript_id` 时：
     - 即使此前曾登记过 `pending_handoff`（例如 Claude 跑了 3 轮游标 `30` → 切 Codex 未成功跑出新轮次 → 又切回 Claude），因 `30 >= 30`，直接返回 `NativeResume { vendor_session_id }`，并清除未消费的 `pending_handoff`，不触发交接、不写多余分割线。
3. **推进后再切回防「时间倒流」**：
   - 若 `handles.get(target_runtime)` 存在但 `handle.synced_transcript_id < latest_prior_transcript_id`（例如 Claude 停在游标 `30` → Codex 成功推进到游标 `42` → 再切回 Claude）：
     - 判定 Claude 原生会话已落后于规范化历史，不可复用；返回 `CrossRuntimeHandoff`（`from_runtime = binding.active_runtime_id`），为 Claude 创建全新原生会话并注入含 Codex 进展的双轨交接包。
4. **Consume-on-Accept（成功交付才消账）**：
   - `commit_session_turn` 仅在本轮执行成功（获得正常完成响应、或产生有效产出且非恢复失败）后执行：
     - 更新 `active_runtime_id = Some(target_runtime)`、`active_model_id = target_model`；
     - 写入 `handles[target_runtime] = RuntimeHandleEntry { vendor_session_id, synced_transcript_id: turn_end_transcript_id, ... }`（若运行时未返回新 `session_id` 但原 `NativeResume` 有效，则保留原 `vendor_session_id` 并前推 `synced_transcript_id`）；
     - 清除 `pending_handoff = None`；
     - 同步回写 `flows.orchestrator_session_id` 或 `node_instances.resume_session_id`（以及 `agent_sessions.vendor_session_id`）。
   - 若本轮启动或执行失败，不调用 `commit_session_turn`（仅当写入了分割线时持久化 `pending_handoff.divider_written = true`），从而保证重试或改换第三运行时时历史交接意图依然完好。
5. **硬边界隔离**：
   - `/clear`（`clear_orchestrator_session`）、消息退回（`revert_orchestrator_turn`）、Loop 升级清脑（`rework_count >= escalation_after`）、以及 Studio Copilot `reset` 时，调用 `reset_session_epoch`：自增 `context_epoch`、清空 `handles`、清空 `pending_handoff` 并清空对应旧列 `session_id`，确保边界前的历史绝不会跨边界泄露。

### 4.4 存量老会话懒迁移规则

当 `session_runtime_bindings` 中尚未存在 `(flow_id, scope_key)` 记录、但旧字段（`flow.orchestrator_session_id` 或 `node.resume_session_id`）非空时，执行只读懒推导：
1. 优先读取该作用域最新一条 `agent_sessions` 记录的 `runtime_id`（且其 `vendor_session_id` 与旧字段匹配或非空）；
2. 其次查找该作用域最新一条 `role = "assistant"` 且 `runtime_id` 非空的 `transcript_items`；
3. 若推导出的归属运行时 `inferred_rt == target_runtime`，则视为有效 `RuntimeHandleEntry` 尝试 `NativeResume`（若该句柄实际已过期，将由第 5.4 节自动降级兜底）；
4. 若 `inferred_rt != target_runtime` 或无法确定归属运行时，则**绝不复用裸旧 ID**，直接返回 `CrossRuntimeHandoff { reason: HandoffReason::LegacySessionMigrated, ... }` 安全重建。

---

## 5. 共享双轨交接引擎（`session_handoff.rs`）与原生恢复降级

在 `crates/zf-orchestrator/src/session_handoff.rs` 实现与存储解耦的纯函数交接引擎及私密快照落盘工具，供总编排、工作流节点与 Studio Copilot 统一调用。

### 5.1 统一历史条目模型与通道归一化

定义内部归一化类型 `HandoffTurn` 与 `HandoffToolEvidence`：
- **总编排通道（`channel == "orchestrator"`）**：
  - 按最新 `session_boundary == true` 之后截取记录；
  - 过滤掉 `metadata.runtime_switch` 分割线、`session_boundary` 行以及空正文系统噪声；
  - 从 `human` 提取用户正文与附件清单（文件名与路径）；从 `assistant` 提取正文与 `metadata.tool_calls` / `metadata.work_entries` 中的工具调用与输出（显式跳过 `thinking`）；从 `tool` / `approval_result` 提取人类审批裁决摘要。
- **节点通道（`channel == "subagent"`，`node_key == Some(key)`）**：
  - 同样按最新 `session_boundary` 之后截取；
  - 将 `role == "tool_call"`（`"<cid>: <spec>"`）与 `role == "tool_result"`（`"<cid> (err=<bool>): <out>"`）按 `call_id` 归并配对为 `HandoffToolEvidence`；保留 `human`、`assistant` 与关键错误/返工 `system` 记录，跳过 `thinking`。
- **Studio Copilot（`<session_dir>/history.jsonl`）**：
  - 每轮完成时以 JSONL 追加记录（`user_message`、`assistant_reply`、`tool_calls`、`runtime_id`、`model_id`、`created_at`），跨运行时切换时直接映射为同样的 `Vec<HandoffTurn>`。

### 5.2 四段式交接块与分预算裁剪算法

总内联预算默认 **`32 KiB`（`32_768` 字节）**，全部预算计算按 UTF-8 字节计数、截断严格落在 `char` 边界，绝不截断多字节中文字符：

| 区段 | 字节预算 | 内容与裁剪策略 |
| --- | --- | --- |
| **1. 安全隔离外壳** | 预留 ≤ 1 KiB | 开头声明历史来源运行时与只读参考属性（防工具输出中的 Prompt Injection 被当成指令执行，明确磁盘文件为准）；结尾声明交接结束、请响应下方当前消息。 |
| **2. 结构化状态头** | ≤ 3 KiB | 总编排：融合 `build_resume_bundle`（已完成禁止重跑节点、最新检查点、近期人工裁决、待审批项、推荐下一步）；节点：节点目标、已登记交付件版本、返工次数、上次失败/容错降级原因；Copilot：当前草稿 YAML 节点/边概况。 |
| **3. 配对工具证据** | ≤ 8 KiB（独立预算） | 从最新往回选取 `tool_call + tool_result` 配对（单条入参 ≤ 1 KiB、输出 ≤ 2 KiB，超长双向截断），避免冗长正文挤占最近代码编辑与测试命令证据。 |
| **4. 精选对话正文** | ≤ 20 KiB（未用完状态头/工具预算可顺延） | **优先级 0**：强制保留「首条用户原始需求 + 最新用户消息 + 最新助手回复」；**优先级 1**：从最新往回依次填入中间轮次；单条超限（> 8 KiB 或超剩余预算）使用 `excerpt_head_tail_utf8` 做 `head + "\n…[已省略 N 字节]…\n" + tail` 双向截断。最终将所有入选的正文与工具证据**按原始时间正序还原输出**。 |

### 5.3 双轨渐进披露快照文件与 `prepare_exec_env` 装配集成

为避免 `<stage_dir>` 生命周期与交接块路径拼装错位，交接引擎采用**两阶段纯计算 + 统一落盘**模式：
1. 调用方构造 `PreparedHandoffPayload`（包含：① 预算裁剪后的内联正文模板、② 当 `truncated == true` 时生成的完整可读 Markdown 快照文本（跳过 thinking、单条工具输出封顶 64 KiB、总快照封顶 4 MiB）、③ 审计元数据 `ManifestHandoffInfo`）；
2. 将 `Option<PreparedHandoffPayload>` 传入 `ExecEnvSpec`（Studio Copilot 直接传入其 `<session_dir>/.zf-stage`）：
   - 当 `truncated == true` 时，`prepare_exec_env` 在创建 `stage_dir` 后立即原子写入 `<stage_dir>/handoff-transcript.md`（同目录临时文件 + POSIX `0o600` + `rename`），获取规范化绝对路径后填入内联交接块末尾只读指引：
     > 完整历史快照已保存至：`<canonical_snapshot_path>`（只读）。若需查阅上述省略的早期上下文或完整工具输出，可按需 `Read` 该文件，请勿修改或删除。
   - 若 `truncated == false`，则**不创建快照文件**，零多余磁盘 I/O；
   - `prepare_exec_env` 将最终交接块前置拼入 `ExecRequest.prompt`，并将 `ManifestHandoffInfo` 原子写入 `<stage_dir>/context-manifest.json`；
   - 工作流编排/节点的快照随 `PreparedExecEnv::drop` 回收 `stage_dir` 自动清理，**绝不写入用户项目工作区**；Studio Copilot 覆写 `<session_dir>/.zf-stage/handoff-transcript.md` 并在 `studio_copilot_reset` 时删除。

### 5.4 同运行时原生 Resume 失败自动降级

在 `crates/zf-orchestrator/src/orchestrator.rs::run_runtime_target`（及 `crates/zf-workbench/src/copilot.rs::run_studio_copilot_chat`）中对携带 `resume_session_id` 的调用执行统一守护：

1. **严格零副作用触发条件**（全部满足才触发降级）：
   - 本轮请求携带了 `Some(resume_session_id)`；
   - 调用失败（`adapter.execute` 返回错误、`events` 建流失败、或事件流返回 `AgentEvent::Failed` / 流中断且 `!saw_completed`）；
   - 非用户主动取消（`!cancelled`）；
   - 失败前**零副作用**：`recorded_tools.is_empty()` 且未产生有效助手正文输出（`text_collected.trim().is_empty()`）。
2. **单次降级流程**（最多重试 1 次，防止死循环）：
   - 调用 `invalidate_runtime_handle` 移除该运行时的失效原生句柄，并清空旧 `session_id` 字段；
   - 通过 `on_delta` 发送低噪状态提示（`"原会话句柄已失效，正在自动切换为完整历史交接续跑…"`），发射/落盘 `CapabilityDegraded("native_resume_failed_fallback_to_handoff")` 并记录 `dev_trace` Span；
   - 若本轮为原生 `/compact` 命令，则直接返回清晰提示「原会话已失效，已清理旧句柄，请继续发送普通消息开启新会话」而不做无意义降级；
   - 否则调用 `session_handoff` 基于当前作用域历史构建双轨交接包，将 `resume_session_id` 设为 `None`（此时 `context_assembler` 自动下发完整 L1–L4 系统提示词），重新执行 1 次。

---

## 6. 全链路接入点设计

### 6.1 总编排会话（`crates/zf-orchestrator/src/orchestrator.rs`）

1. **人类对话入口 `chat_with_orchestrator_with_attachments`**：
   - 在追加 `human_rec` 前读取当前 `session_boundary` 之后的历史与 `latest_prior_transcript_id`；
   - 校验跨运行时选项清洗（未显式指定目标模型且切换了运行时时，回落目标运行时默认模型；不支持 `reasoning_effort` 时置空）；
   - 调用 `resolve_session_launch`：
     - 命中 `NativeResume(sid)`：透传 `resume_session_id = Some(sid)`，不注入重复历史块；
     - 命中 `CrossRuntimeHandoff`：若是普通对话（非原生 `/` 命令），按幂等规则在 `human_rec` 之前写入一条 `runtime_switch` 分割线记录，同时构造 `PreparedHandoffPayload` 交给 `run_runtime_target` → `prepare_exec_env` 统一落盘快照并前置拼入 `ExecRequest.prompt`（替代原先粗糙的 6 条 600 字硬截断）；
     - 若是 `/compact` 且非 `NativeResume`，保持返回「尚未建立原生历史上下文，无需压缩」且**不消费** `pending_handoff`；
   - 轮次成功完成后调用 `commit_session_turn`（携带本轮生成的 `assistant_rec.id` 作为最新 `synced_transcript_id`）。
2. **审批裁决唤醒（`L4139`）与子节点消息唤醒（`L5927`）**：
   - 统一通过 `resolve_session_launch` 解析 `resume_session_id` 与交接块，彻底消除唤醒时串用跨运行时 `orchestrator_session_id` 的隐患；成功后调用 `commit_session_turn`。
3. **硬边界清理**：
   - `clear_orchestrator_session` 与 `revert_orchestrator_turn` 均调用 `reset_session_epoch(flow_id, "_orchestrator")`。

### 6.2 工作流节点会话（`crates/zf-engine` + `crates/zf-orchestrator`）

1. **节点配置修改（`crates/zf-engine/src/engine.rs`）**：
   - `update_node_agent` 与 `update_node_overrides` 修改 `runtime_id` / `model_id` / `agent_id` 时：
     - 若实际切换了有效 `runtime_id`（`agent_id` 未变）且节点已有历史，不再直接丢失旧句柄，而是直接调用 `self.store.stage_session_runtime_switch(...)` 写入 `pending_handoff`（`reason = NodeConfigChanged`），同时保留原运行时句柄于 `handles_json`（用户改回原运行时可无损复用）；
     - 若修改了 `agent_id`（角色人格彻底变化），则清空 `handles` 中所有旧原生句柄（避免延续旧人设）并登记 `pending_handoff`（`reason = NodeConfigChanged`），确保新 Agent 通过双轨交接继承节点既有交付进度而不沿用旧角色上下文。
2. **节点派发、返工与容错降级（`crates/zf-orchestrator/src/orchestrator.rs`）**：
   - 进入重试循环前：若 `node_rec.rework_count >= escalation_after`，调用 `reset_session_epoch(flow_id, &node_key)` 显式打破思维定势；
   - 每次 `attempt_idx` 执行前调用 `resolve_session_launch`（首次默认 `ManualSwitch`/`NodeConfigChanged`；进入 `fallback_chain` 降级到备用运行时重试时传入 `HandoffReason::FallbackRetry` 并附带上一轮失败原因 `last_error` 写入状态头）；
   - 当命中 `CrossRuntimeHandoff` 时，写入幂等 `runtime_switch` 节点轨迹条目并将双轨交接块注入本轮 `prompt`；执行成功且落盘 `subagent` 轨迹后，调用 `commit_session_turn`。
3. **节点恢复与定向续话（`resume_node_supervised` / `send_message_to_node_supervised`）**：
   - 在线节点优先 `send_followup` 实时 steer；离线恢复统一经 `run_dispatched_node_supervised` 走上述统一绑定状态机。

### 6.3 编排工坊 Studio Copilot（`crates/zf-workbench/src/copilot.rs`）

1. 在内置会话目录 `<session_dir>/` 持久化：
   - `session-binding.json`（直接复用 `SessionRuntimeBindingRecord` 结构体，原子 `0600` 写入）；
   - `history.jsonl`（每轮追加结构化用户消息、助手回复、工具调用摘录、运行时与模型信息）。
2. `run_studio_copilot_chat`：
   - 从内存缓存或磁盘 `session-binding.json` 加载绑定状态，读取 `history.jsonl` 与最新游标；
   - 调用同一套 `resolve_session_launch` + `session_handoff`（状态头含当前草稿 YAML 节点/边摘要）；
   - 携带 `resume_session_id` 执行失败且零副作用时，执行同款单次原生失败自动降级；
   - 成功后追加 `history.jsonl` 并调用 `commit_session_turn` 落盘 `session-binding.json`；
   - `StudioCopilotChatResponse` 新增可选字段 `runtime_switch: Option<RuntimeSwitchInfo>`，供 `StudioCopilotDrawer.tsx` 在时间线插入克制的切换分割线。
3. `svc_studio_copilot_reset`：
   - 清空内存态并删除 `session-binding.json`、`history.jsonl` 与 `.zf-stage/handoff-transcript.md`。

---

## 7. 前端 UI 呈现与可观测性

严格遵循 [AGENTS.md](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/AGENTS.md) 中的 Modern UI 规范（零硬编码色值、零 Emoji、零发光、仅使用 `--zf-*` 语义令牌与 `lucide-react` 线性图标）：

1. **时间线静默切换分割线（`MessagesTimeline.tsx` / `chatTypes.ts` / `timelineLogic.ts` / `layout.css`）**：
   - `transcript_items.metadata_json` 中出现 `runtime_switch` 对象时：
     ```json
     {
       "runtime_switch": {
         "from_runtime": "claude-code",
         "from_model": "claude-sonnet-4-5",
         "to_runtime": "codex",
         "to_model": "gpt-5.3-codex",
         "reason": "manual_switch",
         "carried_context": true
       }
     }
     ```
   - `chatTypes.ts` 解析为 `runtime_switch?: RuntimeSwitchMeta`（**不**置 `session_boundary = true`）；
   - `MessagesTimeline.tsx` 渲染居中发丝线分割行（复用 `.zf-tl-session-divider` 骨架扩展 `.zf-tl-runtime-switch-divider`）：
     - 跨运行时切换（`from_runtime !== to_runtime`）：`[RuntimeBrandIcon] 旧运行时 · 模型` `<ArrowRight size={11} strokeWidth={1.5} />` `[RuntimeBrandIcon] 新运行时 · 模型 · 已携带历史上下文`；
     - 同运行时原生恢复降级（`reason === "native_resume_failed"`）：`[RuntimeBrandIcon] 运行时 · 原会话已失效，已自动携带历史上下文重建`；
     - 均附带 `title` 悬浮说明切换原因（手动切换 / 节点改配 / 容错降级 / 原生恢复降级）。
   - `StudioCopilotDrawer.tsx` 收到 `res.runtime_switch` 时同步在该轮用户消息前插入对应的分割线项，保证编排助手与主会话体验一致。
2. **节点配置提示更新（`FlowTopologyGraph.tsx`）**：
   - 将原先「切换 Agent 后，下次派发该节点将自动清理旧会话并以新 Agent 启动」更新为准确描述：「切换运行时或 Agent 后，下次派发或恢复该节点将自动携带既有历史上下文无缝接续」。
3. **上下文审计与追踪（`ContextManifest` + `dev_trace`）**：
   - `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs` 中的 `ContextManifest` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub handoff: Option<ManifestHandoffInfo>`，记录 `mode`（`native_resume` / `cross_runtime_handoff` / `native_resume_fallback`）、`from_runtime`、`reason`、`inline_bytes`、`tool_evidence_count`、`truncated`、`snapshot_path`；
   - 每次发生跨运行时交接或原生恢复降级时，写入一条 `span_kind = "session_handoff"` 的 `dev_trace_spans` 记录。

---

## 8. 边界条件与错误处理

| 场景 | 预期行为 |
| --- | --- |
| 用户在输入框连续切 `Claude → Codex → OpenCode` 后才发第一条消息 | 仅在真正发消息时结算一次 `Claude → OpenCode` 交接，只写一条分割线，不产生中间垃圾记录。 |
| `Claude` 跑 3 轮 → 切 `Codex` 启动失败（未认证/断网）→ 再次用 `Codex` 重试或切 `OpenCode` | `pending_handoff` 未消费，保留完整历史交接；重试同一目标不重复写分割线，切第三运行时无缝携带完整历史。 |
| `Claude` 跑 3 轮 → 切 `Codex` 未发消息（或启动失败）→ 切回 `Claude` | `handles["claude-code"].synced_transcript_id == latest_prior_transcript_id`，无损命中 `NativeResume`，不触发交接。 |
| `Claude` 跑 3 轮 → 切 `Codex` 成功跑 2 轮 → 切回 `Claude` | `handles["claude-code"].synced_transcript_id < latest_prior_transcript_id`，判定旧句柄落后，为 `Claude` 启动新原生会话并注入含 `Codex` 2 轮进展的交接包。 |
| 同运行时原生 `--resume` / `thread/resume` / `session/load` 报错且零工具调用零输出 | 自动作废失效句柄，记录 `CapabilityDegraded`，使用双轨交接包静默重试 1 次。 |
| 同运行时原生会话已执行 2 次工具调用后中途网络断开 | 因已产生副作用（`!recorded_tools.is_empty()`），**不**在 `run_runtime_target` 内盲目整轮重跑（防止重复写文件/重复调接口），正常向上抛出交由外层重试/用户决定。 |
| 历史包含超长中文日志或二进制输出 | 按 UTF-8 字符边界双向截断并自动写入 `0600` 私密快照文件，不 panic、不破坏多字节字符。 |
| `/clear` 或消息退回或 Loop 达 `escalation_after` | 调用 `reset_session_epoch` 清空全部运行时句柄与 `pending_handoff`，硬边界之前的历史绝不带入。 |

---

## 9. 测试与验收矩阵

1. **`zf-store` 单元测试**：
   - 旧版无 `session_runtime_bindings` 表的数据库启动自动迁移；
   - `get` / `upsert` / `delete` 往返读写与删除 `flow` 级联清理。
2. **`zf-orchestrator` 纯函数与状态机单元测试**：
   - 状态机 5 条不变量全覆盖（命名空间隔离、未消费切回无损复用、推进后切回防时间倒流、失败保留 `pending_handoff`、硬边界重置）；
   - 老会话懒推导（同运行时复用、异运行时安全交接、未知归属安全交接）；
   - 双轨交接引擎（首条需求/最新用户/最新助手必留、正文与配对工具证据独立预算、UTF-8 中文双向截断、`truncated == false` 不写快照、`truncated == true` 写 `0600` 快照且按时间正序输出）。
3. **`zf-orchestrator` Stub Runtime 端到端测试**：
   - 总编排 `claude-code → codex → claude-code` 全流程验证（首次切不传旧 ID 且注入交接包、写幂等分割线；再切回因游标落后不复用旧 ID 并注入最新交接包）；
   - 节点修改运行时恢复、以及 `fallback_chain` 容错降级切换运行时携带首轮工具调用与失败原因；
   - 同运行时原生 resume 失败零副作用自动降级重试 1 次成功；已有工具调用后报错不触发重复重跑；
   - 审批裁决唤醒与子节点消息唤醒跨运行时不串用旧句柄。
4. **`zf-workbench` Copilot 测试**：
   - Studio Copilot 多轮对话落盘 `history.jsonl` + `session-binding.json`，切换运行时后新请求携带双轨交接块与 `runtime_switch` 响应，`reset` 彻底清理。
5. **全仓构建与桌面实景验收**：
   - `cargo test -p zf-store -p zf-engine -p zf-orchestrator -p zf-workbench` 全部通过；
   - `cargo check -p zeroflow-desktop` 0 errors / 0 warnings；
   - `cd apps/desktop && npx tsc --noEmit && npm run build` 0 errors；
   - `http://localhost:1420` 核查暗色与亮色模式下 `.zf-tl-runtime-switch-divider` 对比度、对齐与无控制台错误。
