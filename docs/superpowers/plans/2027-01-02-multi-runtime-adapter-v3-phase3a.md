# ZeroFlow 多运行时适配 v3（Phase 3A）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在「严格使用各运行时自身原生能力、绝不 ZeroFlow 自建伪造」红线下，一次冻结前瞻兼容 3B 的 WIT `zeroflow:runtime@3.2.0` 契约，打通 6 个维持既有传输的运行时原生协议（Context Usage、Compaction、3 级 Rewind、Session Fork、Native Follow-up/Queue、`/btw` 支线问答、Native Turn Diff）及 6 面 RPC 与沉静克制桌面 UI（含超长思考有界渐进渲染）。

**Architecture:** 先以 Task 1 原子升级 WIT `3.2.0` 契约、宿主校验与 9 插件 ABI 胶水保证全仓始终可编译；Task 2–4 并行/依次补齐 `zf-runtime-kit` 共享 ACP 层与 6 个核心插件真实协议；Task 5–7 打通 SQLite 向前兼容存储、`zf-orchestrator` 实时事件流与 7 项编排原生操作、以及 6 面（Service / Local & Remote RPC / Tauri / API & Types / Mock / i18n）对齐；Task 8–10 落地能力驱动的桌面端交互组件与超长思考渐进渲染；Task 11 执行全插件 `cdylib` 构建与全仓收口门禁。

**Tech Stack:** Rust Workspace（`zf-contracts`、`zf-runtime-kit`、`zf-host`、`zf-store`、`zf-orchestrator`、`zf-workbench`、`plugins/zf-runtime-*`）+ ZeroPluginFW v2（WIT `zeroflow:runtime@3.2.0`）+ Tauri v2 + React 19 + TypeScript + Vite + Bun Test。

## Global Constraints

- **设计规范唯一真相源**：`docs/superpowers/specs/2027-01-02-multi-runtime-adapter-v3-phase3a-design.md`。
- **全中文规范**：新增代码注释、提交信息、文档说明与中文词典统一使用中文；UI 文案严禁出现感叹号（`!` / `！`）与装饰 Emoji。
- **严禁伪造能力**：不自建 Shadow Git 文件回滚、不自建 LLM 压缩摘要、不自跑全仓 `git diff` 伪造 Turn Diff；不支持回退的运行时（`rewind == "none"`）彻底隐藏回退按钮与历史编辑重发入口，且后端强校验直接拒绝。
- **保护生产数据与运行中实例**：严禁传入 `--sync-home` 覆盖真实 `$ZF_HOME`；严禁 `pkill`/`killall` 误杀外部 ZeroFlow 实例；严禁 `git push`。
- **跨平台与 Windows 防黑框**：新增同步子进程统一用 `zf_vault::proc::hidden_command`，新增异步子进程统一用 `zf_runtime_kit::proc::configure_isolated_command`（严禁裸 `std::process::Command::new` / 裸 `tokio::process::Command::new`）。
- **单文件棘轮（2,500 行）**：不得在已逼近棘轮的旧大文件（`acp_v3.rs`、`orchestrator.rs`、`service.rs`、`commands.rs`、`store.rs`、`types.ts`、`mockBackend.ts`、`ChatComposer.tsx`、`MessagesTimeline.tsx`、`flowSessionStore.ts`、`FlowDetailView.tsx`）中堆砌大段代码，新逻辑必须落在下方规划的独立模块文件中。
- **UI 护栏**：零 `#hex`、零 `transition: all`、零 `<11px`、零原生 `<select>`、数字统一 `.zf-tabular`、图标统一 `lucide-react`（`13–16px`、`strokeWidth={1.5}`）、浮层统一 Portal + `modalStack`、Enter 提交输入框统一接入 `useImeCompositionGuard`。
- **文档与测试纪律**：文档禁出现个人本机绝对路径；测试严禁固定 `sleep` 与墙钟耗时断言；`zf-workbench` 跑调试测试遇到栈深问题统一附加 `RUST_MIN_STACK=8388608`。

---

## 文件结构总览

- **契约与共享层**：
  - 修改 `contracts/zeroflow.wit`、`crates/zf-host/src/runtime_v3_validation.rs`、`crates/zf-runtime-kit/src/{lib.rs,acp_v3.rs,contract_test.rs}`
  - 新建 `crates/zf-runtime-kit/src/diff_parser.rs`、`crates/zf-runtime-kit/src/acp_v3_native.rs`
- **插件层（9 个运行时）**：
  - 全部 9 插件升级 `zpf.toml` 为 `zeroflow.runtime/adapter@3.2.0`
  - 深度升级 6 插件：`zf-runtime-claude`（新建 `src/session_v3/native_ops.rs`）、`zf-runtime-codex`（新建 `src/native_ops.rs`）、`zf-runtime-pi`（新建 `src/native_ops.rs`）、`zf-runtime-agy`、`zf-runtime-grok-build`、`zf-runtime-qoder`
  - 3B 待迁 3 插件最小无损适配：`zf-runtime-opencode`（免费继承 `acp_v3` `usage_update` & `session/fork`）、`zf-runtime-codebuddy`、`zf-runtime-dsh`
- **存储、编排与 6 面 RPC**：
  - 修改 `crates/zf-store/src/{schema.rs,store.rs,runtime_v3_store.rs}`
  - 修改 `crates/zf-orchestrator/src/{lib.rs,execenv/mod.rs,runtime_v3_bridge.rs,orchestrator.rs}`，新建 `crates/zf-orchestrator/src/orchestrator_native_ops.rs` 与 `crates/zf-orchestrator/src/orchestrator_native_ops_tests.rs`
  - 修改 `crates/zf-workbench/src/{service_runtime_v3.rs,protocol_runtime_v3.rs}`，新建 `crates/zf-workbench/src/service_runtime_v3_ops.rs`
  - 修改 `apps/desktop/src-tauri/src/{commands_runtime_v3.rs,lib.rs}`
- **桌面端前端**：
  - 新建 `apps/desktop/src/types/runtimeV3.ts`、`apps/desktop/src/preview/mockRuntimeV3.ts`
  - 新建 `apps/desktop/src/components/chat/{flowQueuePersistence.ts,flowRuntimeV3State.ts,ContextUsageControl.tsx,RewindConfirmModal.tsx,SideQuestionPopover.tsx,TurnDiffSheet.tsx,ComposerQueueTray.tsx}`、`apps/desktop/src/utils/thinkingRender.ts`、`apps/desktop/src/styles/runtime-v3-controls.css`
  - 修改 `apps/desktop/src/{types.ts,api.ts,i18n/messages/zh-Hans.ts,i18n/messages/en.ts}`、`apps/desktop/src/preview/{mockBackend.ts,mockRuntimeV3Fixtures.ts}`、`apps/desktop/src/components/browser/browserTypes.ts`、`apps/desktop/src/components/chat/{flowSessionStore.ts,liveTurnDelta.ts,composerSlashSearch.ts,useFlowModelAndSlash.ts,ChatComposer.tsx,MessagesTimeline.tsx,SubagentDetailDrawer.tsx}`、`apps/desktop/src/views/{PlainChatView.tsx,FlowDetailView.tsx}`、`apps/desktop/src/styles/layout.css`

---

### Task 1: 升级 WIT `zeroflow:runtime@3.2.0` 契约、宿主校验、Diff 解析器与全仓 9 插件 ABI 对齐

**Files:**
- Modify: `contracts/zeroflow.wit`
- Create: `crates/zf-runtime-kit/src/diff_parser.rs`
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Modify: `crates/zf-runtime-kit/src/contract_test.rs`
- Modify: `crates/zf-runtime-kit/src/acp_v3.rs`
- Modify: `crates/zf-host/src/runtime_v3_validation.rs`
- Modify: `crates/zf-orchestrator/src/execenv/mod.rs`
- Modify: `crates/zf-orchestrator/src/watchdog.rs`
- Modify: `crates/zf-orchestrator/src/session_binding.rs`
- Modify: `crates/zf-orchestrator/src/orchestrator_runtime_v3_tests.rs`
- Modify: `crates/zf-orchestrator/tests/stub_runtime.rs`
- Modify: `crates/zf-orchestrator/tests/cross_runtime_resume_e2e.rs`
- Modify: `crates/zf-workbench/src/service_runtime_v3.rs`
- Modify: `crates/zf-workbench/src/protocol_runtime_v3.rs`
- Modify: `plugins/zf-runtime-{claude,codex,pi,agy,grok-build,qoder,opencode,codebuddy,dsh}/zpf.toml`
- Modify: `plugins/zf-runtime-{claude,codex,pi,agy,grok-build,qoder,opencode,codebuddy,dsh}/src/`（仅增补 3.2.0 字段默认值与 7 个默认返回 `Err` 的新方法签名，保证全仓编译通过）

**Interfaces:**
- Consumes: `contracts/zeroflow.wit`（3.1.0 现有结构）与 `zpf-bindgen`（`crates/zf-contracts/build.rs` 自动生成绑定）。
- Produces:
  - `zf_contracts::zeroflow_runtime::types::{TransportMode::LoopbackHttp, RewindSupport, SideQuestionMode, RewindAction, QueueDeliveryMode, CompactionPhase, CheckpointRef, ForkRequest, ForkResult, RewindRequest, RewindResult, SideQuestionTurn, SideQuestionRequest, SideQuestionResult, FileDiffEntry, TurnDiffEvent, CompactionStatusEvent}`
  - `RuntimeCapability` 新增 7 字段：`rewind`, `supports_staged_rewind`, `side_question`, `supports_turn_diff`, `supports_auto_compaction_toggle`, `supports_native_followup_queue`, `supports_queue_mode`
  - `AgentEvent` 新增 3 变体：`CheckpointRecorded(CheckpointRef)`, `TurnDiff(TurnDiffEvent)`, `CompactionStatus(CompactionStatusEvent)`
  - `AgentSessionResource` 新增 7 方法：`fork`, `rewind`, `enqueue_followup`, `configure_queue`, `set_auto_compaction`, `ask_side_question`, `get_session_diff`
  - `zf_runtime_kit::diff_parser::parse_unified_diff(raw: &str) -> Vec<FileDiffEntry>`
  - `EXPECTED_RUNTIME_ADAPTER_INTERFACE = "zeroflow.runtime/adapter@3.2.0"`

- [ ] **Step 1: 编写失败单测（契约不变量 + `diff_parser` 统一 diff 解析 + 宿主 3.2.0 接口版本检查）**

在 `crates/zf-runtime-kit/src/diff_parser.rs` 顶部先写测试模块（含新建/修改/删除/重命名 4 种文件块），在 `crates/zf-runtime-kit/src/contract_test.rs` 追加 4 条 3.2.0 能力位不变量断言，并在 `crates/zf-host/src/runtime_v3_validation.rs` 更新测试期望为 `zeroflow.runtime/adapter@3.2.0`：

```rust
// crates/zf-runtime-kit/src/diff_parser.rs（测试骨架）
#[cfg(test)]
mod tests {
    use super::parse_unified_diff;

    #[test]
    fn parses_added_modified_deleted_and_renamed_files() {
        let raw = "\
diff --git a/src/new.rs b/src/new.rs
new file mode 100644
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1,2 @@
+pub fn ok() {}
+pub fn hi() {}
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,2 @@
-let x = 1;
+let x = 2;
 let y = 3;
diff --git a/src/old.rs b/src/moved.rs
similarity index 100%
rename from src/old.rs
rename to src/moved.rs
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, "added");
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[1].status, "modified");
        assert_eq!((files[1].additions, files[1].deletions), (1, 1));
        assert_eq!(files[2].status, "renamed");
        assert_eq!(files[2].old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(files[2].path, "src/moved.rs");
    }
}
```

- [ ] **Step 2: 更新 `contracts/zeroflow.wit` 至 `package zeroflow:runtime@3.2.0;`**

按设计规范第 1.1 节精确添加：`transport-mode.loopback-http`、`rewind-support`、`side-question-mode`、`rewind-action`、`queue-delivery-mode`、`compaction-phase`、`checkpoint-ref`、`fork-request`/`fork-result`、`rewind-request`/`rewind-result`、`side-question-turn`/`side-question-request`/`side-question-result`、`file-diff-entry`/`turn-diff-event`、`compaction-status-event`、`runtime-capability` 7 个新字段、`agent-event` 3 个新变体、`agent-session` 7 个新方法，并更新 `interface adapter { use types.{ ... }; }` 导入清单。

- [ ] **Step 3: 运行 `cargo check -p zf-contracts -p zf-runtime-kit` 验证新类型生成并观察下游编译报错（RED）**

Run: `cargo check -p zf-contracts && cargo test -p zf-runtime-kit diff_parser`
Expected: `zf-contracts` 编译通过并生成 3.2.0 绑定；`diff_parser` 在未实现前失败。

- [ ] **Step 4: 实现 `diff_parser.rs`、`contract_test.rs` 3.2.0 护栏、`runtime_v3_validation.rs` 校验与全仓 ABI 最小对齐**

1. 在 `crates/zf-runtime-kit/src/diff_parser.rs` 完整实现 `parse_unified_diff(raw: &str) -> Vec<FileDiffEntry>`（按 `diff --git` 分块，识别 `new file mode` / `--- /dev/null` → `"added"`、`deleted file mode` / `+++ /dev/null` → `"deleted"`、`rename from`/`rename to` → `"renamed"`，统计 `+`/`-` 行且跳过 `+++`/`---` 头）。
2. 在 `crates/zf-runtime-kit/src/contract_test.rs` 增加 3.2.0 能力位一致性校验（`supports_staged_rewind => rewind != None`、`side_question == EphemeralFork => supports_fork`、`supports_queue_mode => supports_native_followup_queue || steering != None`）以及默认不支持方法返回 `Err` 校验。
3. 在 `crates/zf-host/src/runtime_v3_validation.rs` 将 `EXPECTED_RUNTIME_ADAPTER_INTERFACE` 升至 `"zeroflow.runtime/adapter@3.2.0"` 并校验同样 3 条能力位不变量。
4. 在 `crates/zf-orchestrator/src/execenv/mod.rs`、`crates/zf-workbench/src/{service_runtime_v3.rs,protocol_runtime_v3.rs}` 透传新增 7 个能力字段（snake_case/kebab-case 兼容解析）。
5. 为 `AcpWarmSession`、全部 9 个插件（`zpf.toml` 升 `@3.2.0` + `src/` 新增字段默认 `None`/`false` + 7 个新方法返回 `Err("... 当前不支持 ...")`）与所有测试桩补齐 3.2.0 签名。

- [ ] **Step 5: 验证全工作空间编译与核心契约单测通过（GREEN）**

Run: `cargo check --workspace && cargo test -p zf-contracts -p zf-host -p zf-runtime-kit`
Expected: 全工作空间 0 编译错误，上述 3 个 crate 单测全绿。

- [ ] **Step 6: 提交 Task 1**

```bash
git add contracts/zeroflow.wit crates/ plugins/
git commit -m "feat(contracts): 升级 WIT 契约至 zeroflow:runtime@3.2.0 并对齐全仓 ABI 与 Diff 解析器"
```

---

### Task 2: `zf-runtime-kit` ACP v3 共享层原生补齐与 4 个 ACP 插件升级（Agy / Grok / Qoder / OpenCode）

**Files:**
- Create: `crates/zf-runtime-kit/src/acp_v3_native.rs`
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Modify: `crates/zf-runtime-kit/src/acp_v3.rs`
- Modify: `crates/zf-runtime-kit/src/acp_v3_tests.rs`
- Modify: `plugins/zf-runtime-agy/src/lib.rs`
- Modify: `plugins/zf-runtime-grok-build/src/lib.rs`
- Modify: `plugins/zf-runtime-qoder/src/lib.rs`
- Modify: `plugins/zf-runtime-opencode/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 WIT 3.2.0 全部类型与 `AcpWarmConfig` / `AcpWarmSession`。
- Produces:
  - `zf_runtime_kit::acp_v3_native::{AcpDialectHooks, extract_acp_usage_update, compute_message_fingerprint, build_agy_fork_meta, extract_grok_tool_diff}`
  - `AcpWarmConfig.dialect: AcpDialectHooks`（带 `Default` 实现，零破坏既有构造）
  - 4 个 ACP 插件完整实装 3A 原生能力：`agy`、`grok-build`、`qoder`、`opencode`（3A ACP 免费继承 `usage_update` & `session/fork`）。

- [ ] **Step 1: 在 `acp_v3_tests.rs` 编写 6 个失败单测覆盖所有共享 ACP 原生协议**

编写覆盖以下场景的 fake stdio ACP 进程单测：
1. `acp_v3_parses_standard_usage_update_and_category_meta`：ACP 发 `sessionUpdate: "usage_update"`（含 `used`/`size` 与 `_meta['codebuddy.ai/usageByCategory']` 及 `_meta.totalTokens`）→ 收到 `AgentEvent::ContextUsage`。
2. `acp_v3_ignores_stale_usage_update_during_compaction_when_enabled`：`ignore_usage_during_compaction = true` 时压缩期间跳过旧 `usage_update`，压缩完成后恢复。
3. `acp_v3_prompt_steers_sends_concurrent_session_prompt`：`prompt_steers = true` 时调用 `steer_turn` 直接发送 `session/prompt` 而非 `_session/steering`。
4. `acp_v3_compact_via_slash_emits_compaction_status`：`compact_via_slash = true` 时发 `/compact [inst]` 并依次发射 `CompactionStatus(Started)` 与 `CompactionStatus(Completed)`。
5. `acp_v3_fork_and_agy_fork_point_rewind_reject_revert_files`：测试默认 `session/fork`、Grok `x.ai/session/fork`、Agy 携带 `_meta.jetbrains.air.fork { version: 1, messageId, messageFingerprint, messageOccurrence }` 的 `rewind(apply, revert_files=false)` 返回 `new_session_id`，且传 `revert_files=true` 必返回 `Err`。
6. `acp_v3_extract_grok_tool_diff_emits_turn_diff_and_caches_snapshot`：Grok 工具载荷含 `oldText: null`（新建）与修改项 → 发射 `AgentEvent::TurnDiff` 且 `get_session_diff()` 返回缓存快照。

- [ ] **Step 2: 运行新增测试确认失败（RED）**

Run: `cargo test -p zf-runtime-kit acp_v3_parses_standard_usage_update`
Expected: FAIL（`acp_v3_native` 尚未实现，标准 `usage_update` 未解析）。

- [ ] **Step 3: 创建 `crates/zf-runtime-kit/src/acp_v3_native.rs` 并接入 `acp_v3.rs`**

```rust
// crates/zf-runtime-kit/src/acp_v3_native.rs 核心契约
pub type ToolDiffExtractor = fn(&serde_json::Value) -> Vec<zf_contracts::zeroflow_runtime::types::FileDiffEntry>;

#[derive(Clone)]
pub struct AcpDialectHooks {
    pub ignore_usage_during_compaction: bool,
    pub prompt_steers: bool,
    pub compact_via_slash: bool,
    pub compact_supports_instructions: bool,
    pub fork_rpc_method: Option<&'static str>,
    pub rewind_via_agy_fork_meta: bool,
    pub extract_tool_diff: Option<ToolDiffExtractor>,
    pub model_context_window_hint: Option<u64>,
}
```

在 `acp_v3_native.rs` 中实现：
- `extract_acp_usage_update(update, meta, fallback_window)`：解析 `"usage_update"`（`used`/`size`/`_meta['codebuddy.ai/usageByCategory']`/`_meta.totalTokens`）以及 `x.ai/models/update` 的 `contextWindow` / `totalContextTokens`。
- `compute_message_fingerprint(text: &str) -> String`（稳定 SHA-256/BLAKE3 截断指纹）与每会话同指纹 `occurrence` 计数，供 `start_turn` 发射 `CheckpointRecorded`。
- `build_agy_fork_meta(cp: &CheckpointRef) -> serde_json::Value`（`{"jetbrains.air.fork": {"version": 1, "messageId": ..., "messageFingerprint": ..., "messageOccurrence": ...}}`）。
- `extract_grok_tool_diff(payload: &serde_json::Value) -> Vec<FileDiffEntry>`（处理 `oldText: null` → `"added"` 并生成规范 unified diff 与行统计）。
- 在 `acp_v3.rs` 中极简调用上述辅助函数实现 `fork`、`rewind`（`rewind_via_agy_fork_meta` 路线，拒绝 `revert_files=true`）、`compact`、`steer_turn`（`prompt_steers` 优先）与 `get_session_diff()`（并维护 `latest_turn_diff: Mutex<Option<TurnDiffEvent>>`）；遇到 `is_method_not_found_error` 时发射 `AgentEvent::CapabilityDegraded` 后返回错误。

- [ ] **Step 4: 更新 4 个 ACP 插件配置与真实能力声明**

- `plugins/zf-runtime-agy/src/lib.rs`：`supports_context_usage=true`、`supports_compact=true`（动态命令表无 `compact` 时降级）、`supports_compact_instructions=true`、`rewind=HistoryOnly`、`supports_fork=true`、`side_question=EphemeralFork`、`steering=InjectLive`；配置 `AcpDialectHooks { ignore_usage_during_compaction: true, prompt_steers: true, compact_via_slash: true, compact_supports_instructions: true, fork_rpc_method: Some("session/fork"), rewind_via_agy_fork_meta: true, .. }`。
- `plugins/zf-runtime-grok-build/src/lib.rs`：`supports_context_usage=true`、`supports_compact=true`、`supports_compact_instructions=false`、`rewind=None`、`supports_fork=true`、`side_question=EphemeralFork`、`supports_turn_diff=true`；配置 `fork_rpc_method: Some("x.ai/session/fork")`、`compact_via_slash: true`、`extract_tool_diff: Some(extract_grok_tool_diff)`。
- `plugins/zf-runtime-qoder/src/lib.rs`：`supports_context_usage=true`、`supports_fork=true`、`side_question=EphemeralFork`、`rewind=None`、`supports_compact` 按探测斜杠命令列表是否包含 `compact` 动态判定；配置 `fork_rpc_method: Some("session/fork")`。
- `plugins/zf-runtime-opencode/src/lib.rs`（3A ACP 免费继承）：仅当 `supports_acp == true` 时置 `supports_context_usage=true`、`supports_fork=true`、`side_question=EphemeralFork`（配置 `fork_rpc_method: Some("session/fork")`）；`rewind=None`、`supports_turn_diff=false`、`supports_compact=false` 留待 3B HTTP v2。

- [ ] **Step 5: 运行测试与护栏确认全绿（GREEN）**

Run: `cargo test -p zf-runtime-kit -p zf-runtime-agy -p zf-runtime-grok-build -p zf-runtime-qoder -p zf-runtime-opencode && node scripts/guardrails.mjs --changed`
Expected: 全部单测通过，护栏 7/7 通过（`acp_v3.rs` 严控在 2,500 行以内）。

- [ ] **Step 6: 提交 Task 2**

```bash
git add crates/zf-runtime-kit/ plugins/zf-runtime-agy/ plugins/zf-runtime-grok-build/ plugins/zf-runtime-qoder/ plugins/zf-runtime-opencode/
git commit -m "feat(acp-v3): 补齐标准 usage_update 与方言原生钩子并升级 Agy/Grok/Qoder/OpenCode"
```

---

### Task 3: `zf-runtime-claude` 原生能力升级（文件检查点回滚、原生 `/btw`、原生 Fork、`compact_boundary` 与 `auto_compact_window`）

**Files:**
- Create: `plugins/zf-runtime-claude/src/session_v3/native_ops.rs`
- Modify: `plugins/zf-runtime-claude/src/lib.rs`
- Modify: `plugins/zf-runtime-claude/src/session_v3/mod.rs`
- Modify: `plugins/zf-runtime-claude/src/session_v3/protocol.rs`

**Interfaces:**
- Consumes: Task 1 WIT 3.2.0 与 `zf_runtime_kit::proc::configure_isolated_command`。
- Produces: `ClaudeWarmSession` 真实实现 `rewind(HistoryAndFiles)`、`fork`、`ask_side_question(Native)`、`CompactionStatus`、`CheckpointRecorded` 与 `auto_compact_window` / `breakdown_json` 提取。

- [ ] **Step 1: 在 `native_ops.rs` 与 `protocol.rs` 编写失败单测**

覆盖 5 个核心协议点：
1. `parses_init_auto_compact_window_and_compaction_boundary_events`：解析 `system/init` 中的 `autoCompactThreshold`（或 `auto_compact_window`）、`system` `status: "compacting"` → `CompactionStatus(Started)`、`subtype: "compact_boundary"` → `CompactionStatus(Completed)`。
2. `captures_user_message_uuid_as_file_checkpoint`：收到带 `uuid` 的 `user` 帧（启用 `enableFileCheckpointing`）→ 发射 `CheckpointRecorded { checkpoint_id: uuid, user_message_id: Some(uuid), includes_files: true }`。
3. `rewind_files_control_request_and_history_only_fork_fallback`：mock Claude stdio 进程验证 `revert_files=true` 发送 `control_request { subtype: "rewind_files", user_message_id }` 且返回 `files_reverted=true`；验证 `revert_files=false` 走 `--fork-session --resume <id> --resume-session-at <uuid>` 返回 `new_session_id` 且 `files_reverted=false`。
4. `fork_spawns_isolated_claude_fork_session_and_extracts_new_id`：mock CLI 脚本验证 `--fork-session --resume <id>`（可选 `--resume-session-at <uuid>`）解析返回新 `session_id`。
5. `ask_side_question_sends_native_control_request_without_polluting_turn`：验证在活动进程发送 `control_request { subtype: "side_question", question, history }` 并返回 `SideQuestionResult { answer, model_id }`。

- [ ] **Step 2: 运行单测验证失败（RED）**

Run: `cargo test -p zf-runtime-claude native_ops`
Expected: FAIL。

- [ ] **Step 3: 实现 `native_ops.rs` 并接入 `session_v3/{mod.rs,protocol.rs}` 与 `lib.rs`**

1. `plugins/zf-runtime-claude/src/lib.rs`：声明 `rewind = RewindSupport::HistoryAndFiles`、`supports_fork = true`、`side_question = SideQuestionMode::Native`、`supports_turn_diff = false`、`supports_staged_rewind = false`、`supports_native_followup_queue = false`、`supports_queue_mode = false`、`supports_auto_compaction_toggle = false`。
2. `plugins/zf-runtime-claude/src/session_v3/protocol.rs`：
   - 会话初始化 `control_request`（`subtype: "initialize"`）附带 `enableFileCheckpointing: true`（或在 CLI 启动参数启用），并解析 `system/init` 里的真实 `auto_compact_window` 缓存到共享状态，在发射 `ContextUsage` 时透出。
   - 解析 `user` 帧的 `uuid` 发射 `CheckpointRecorded { checkpoint_id, turn_id, user_message_id: Some(uuid), fingerprint: None, occurrence: None, includes_files: true }`。
   - 解析 `system` 帧 `status == "compacting"` 与 `subtype == "compact_boundary"` 发射 `CompactionStatus`。
3. `plugins/zf-runtime-claude/src/session_v3/native_ops.rs`：
   - `send_control_request(subtype, payload)` 复用现有 `pending_controls` 机制发 `rewind_files`、`side_question`、`get_context_usage`。
   - `run_claude_cli_fork(...)` 与冷态 `--rewind-files` 辅助子进程统一通过 `zf_runtime_kit::proc::configure_isolated_command` 启动（严禁裸 `Command::new`）。

- [ ] **Step 4: 验证单测与护栏全绿（GREEN）**

Run: `cargo test -p zf-runtime-claude && node scripts/guardrails.mjs --changed`
Expected: 全单测 PASS，护栏 7/7 通过（含 `rust-windows-no-window`）。

- [ ] **Step 5: 提交 Task 3**

```bash
git add plugins/zf-runtime-claude/
git commit -m "feat(claude): 接入原生文件检查点回滚、side_question 支线问答、fork 与压缩状态事件"
```

---

### Task 4: `zf-runtime-codex` 与 `zf-runtime-pi` 原生能力升级

**Files:**
- Create: `plugins/zf-runtime-codex/src/native_ops.rs`
- Modify: `plugins/zf-runtime-codex/src/lib.rs`
- Modify: `plugins/zf-runtime-codex/src/session_v3.rs`
- Create: `plugins/zf-runtime-pi/src/native_ops.rs`
- Modify: `plugins/zf-runtime-pi/src/lib.rs`
- Modify: `plugins/zf-runtime-pi/src/session_v3.rs`

**Interfaces:**
- Consumes: Task 1 WIT 3.2.0 与 `zf_runtime_kit::diff_parser::parse_unified_diff`。
- Produces:
  - `CodexWarmSession` 实装 `rewind(HistoryOnly)`（`thread/revert`，强拒 `revert_files=true`）、`fork`（`thread/fork` 含 `beforeTurnId`/`ephemeral`/`model`）、`TurnDiff`（`turn/diff/updated` + `get_session_diff()`）、`CompactionStatus`（`thread/compacted`）与 `CheckpointRecorded`（`turn/started` `turnId`）。
  - `PiWarmSession` 实装 `get_session_stats` 精准上下文刷新、`set_auto_compaction`、`CompactionStatus`（`auto_compaction_start/end`）、`rewind(HistoryOnly)`（`navigate_tree`，强拒 `revert_files=true`）、`fork`（RPC `fork`）、`enqueue_followup`（`follow_up`）与 `configure_queue`（`set_steering_mode` / `set_follow_up_mode` / `clear_queue`）。

- [ ] **Step 1: 为 Codex 与 Pi 分别编写失败单测**

1. Codex（mock `app-server` stdio JSON-RPC）：
   - `codex_emits_turn_diff_and_caches_for_get_session_diff`：通知 `turn/diff/updated { threadId, turnId, diff }` → 发射 `AgentEvent::TurnDiff` 且 `get_session_diff()` 返回同结构。
   - `codex_rewind_calls_thread_revert_and_rejects_revert_files`：传 `revert_files=true` 必返 `Err`；传 `revert_files=false` 发 `thread/revert { threadId, beforeTurnId }` 并等待 `thread/reverted`。
   - `codex_fork_passes_before_turn_id_and_ephemeral`：调用 `fork(ForkRequest { at_checkpoint, ephemeral: true, model_override })` 验证 RPC 参数并拿到新 `threadId`。
   - `codex_compact_emits_started_and_completed_on_thread_compacted`。
2. Pi（mock `--mode rpc` stdio JSONL）：
   - `pi_refreshes_context_usage_via_get_session_stats_after_turn_end`：`turn_end` 后自动发 `{ type: "get_session_stats" }`，发出精确 `ContextUsageSnapshot`。
   - `pi_supports_auto_compaction_toggle_and_compaction_status`：`set_auto_compaction(false)` 发 `{ type: "set_auto_compaction", enabled: false }`；解析 `auto_compaction_start/end`。
   - `pi_followup_and_configure_queue_send_native_rpc`：验证 `follow_up`、`set_steering_mode`、`set_follow_up_mode`、`clear_queue`。
   - `pi_rewind_navigate_tree_rejects_revert_files_and_fork_sends_entry_id`。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `cargo test -p zf-runtime-codex native_ops && cargo test -p zf-runtime-pi native_ops`
Expected: FAIL。

- [ ] **Step 3: 实现 `zf-runtime-codex/src/native_ops.rs` 与 `zf-runtime-pi/src/native_ops.rs` 并接入 `lib.rs` / `session_v3.rs`**

1. Codex `lib.rs`：`rewind=HistoryOnly`、`supports_fork=true`、`side_question=EphemeralFork`、`supports_turn_diff=true`、`supports_compact=true`、`supports_compact_instructions=false`。
2. Codex `session_v3.rs` + `native_ops.rs`：监听 `turn/started` 发射 `CheckpointRecorded { checkpoint_id: turn_id, turn_id, includes_files: false }`；监听 `turn/diff/updated` 调 `parse_unified_diff` 发射 `AgentEvent::TurnDiff` 并缓存 `latest_turn_diff`；监听 `thread/compacted` 发射 `CompactionStatus(Completed)`；实现 `fork` 与 `rewind`（`revert_files=true` 返回 `Err`）。
3. Pi `lib.rs`：`rewind=HistoryOnly`、`supports_fork=true`、`side_question=EphemeralFork`、`supports_native_followup_queue=true`、`supports_queue_mode=true`、`supports_auto_compaction_toggle=true`、`supports_turn_diff=false`。
4. Pi `session_v3.rs` + `native_ops.rs`：`turn_end` 与 `compact` 后调 `get_session_stats` 发射 `ContextUsage`；记录 `entryId` 发射 `CheckpointRecorded`；实现 `set_auto_compaction`、`enqueue_followup`、`configure_queue`、`fork` 与 `rewind`（`navigate_tree`，强拒 `revert_files=true`）。

- [ ] **Step 4: 验证单测与护栏全绿（GREEN）**

Run: `cargo test -p zf-runtime-codex -p zf-runtime-pi && node scripts/guardrails.mjs --changed`
Expected: 全单测 PASS，护栏 7/7 通过。

- [ ] **Step 5: 提交 Task 4**

```bash
git add plugins/zf-runtime-codex/ plugins/zf-runtime-pi/
git commit -m "feat(codex,pi): 接入原生回滚、分叉、Turn Diff、自动压缩开关与队列模式控制"
```

---

### Task 5: `zf-store` SQLite 向前兼容迁移（`RuntimeHandleEntry` 扩展、`native_checkpoint`、`turn_diffs` 表）

**Files:**
- Modify: `crates/zf-store/src/schema.rs`
- Modify: `crates/zf-store/src/store.rs`
- Modify: `crates/zf-store/src/runtime_v3_store.rs`

**Interfaces:**
- Consumes: Task 1 类型概念（`zf-store` 保持不依赖 `zpf_sdk`，存自身可序列化记录类型）。
- Produces:
  - `zf_store::{StoredContextUsage, StagedRewindState, StoredNativeCheckpoint, TurnDiffRecord}`
  - `RuntimeHandleEntry` 新增 `#[serde(default)]` 字段：`context_usage`, `auto_compaction_enabled`, `queue_steering_mode`, `queue_followup_mode`, `staged_rewind`
  - `Store` 新增幂等表 `turn_diffs` 及方法：`upsert_turn_diff`, `list_turn_diffs`, `delete_turn_diffs_for_flow`, `delete_turn_diffs_by_turn_ids`, `set_transcript_native_checkpoint`, `get_transcript_native_checkpoint`, `list_transcript_checkpoint_map`, `update_runtime_handle_v3_state`。

- [ ] **Step 1: 在 `crates/zf-store/src/runtime_v3_store.rs` 测试模块编写失败单测**

编写 4 个精准测试：
1. `legacy_session_runtime_binding_json_deserializes_with_default_v3_fields`：加载不含新字段的旧版 `RuntimeHandleEntry` JSON，反序列化必须成功且新字段为 `None`。
2. `idempotent_migration_creates_turn_diffs_table_on_legacy_db`：打开不含 `turn_diffs` 表的旧版 SQLite 文件，调用 `Store::open` 两次均成功并可读写 `turn_diffs`。
3. `turn_diffs_upsert_list_and_cleanup_on_flow_delete`：验证按 `(flow_id, scope_key, turn_id)` 幂等覆盖、按时间升序查询及删除清理。
4. `transcript_native_checkpoint_roundtrip_preserves_other_metadata`：向已有 `metadata_json` 的 transcript 写入 `native_checkpoint`，不得覆盖既有 `attachments`/`prompt_trace` 字段，且 `list_transcript_checkpoint_map` 准确返回 `{ transcript_id -> checkpoint }`。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `cargo test -p zf-store legacy_session_runtime_binding_json`
Expected: FAIL（新增字段与方法尚未定义）。

- [ ] **Step 3: 实现幂等表结构与 `runtime_v3_store.rs` 存储方法**

1. `crates/zf-store/src/schema.rs`：在 `SCHEMA_SQL` 增补 `CREATE TABLE IF NOT EXISTS turn_diffs (...)` 与 `CREATE INDEX IF NOT EXISTS idx_turn_diffs_flow_scope`。
2. `crates/zf-store/src/store.rs`：
   - 在 `RuntimeHandleEntry` 添加 5 个 `#[serde(default, skip_serializing_if = "Option::is_none")]` 字段；
   - 在增量迁移入口（`migrate_schema`）幂等执行 `turn_diffs` 建表与索引，确保存量老库升级零报错；
   - 在删除 Flow / 清理会话处联动清理 `turn_diffs`。
3. `crates/zf-store/src/runtime_v3_store.rs`：定义 `StoredContextUsage`、`StagedRewindState`、`StoredNativeCheckpoint`、`TurnDiffRecord` 并实现全部读写与清理方法（并在 `crates/zf-store/src/lib.rs` re-export）。

- [ ] **Step 4: 运行全量 `zf-store` 测试与护栏（GREEN）**

Run: `cargo test -p zf-store && node scripts/guardrails.mjs --changed`
Expected: 全量单测 PASS，护栏 7/7 通过（`store.rs` 不突破棘轮）。

- [ ] **Step 5: 提交 Task 5**

```bash
git add crates/zf-store/
git commit -m "feat(store): 扩展会话绑定 v3 状态与 native_checkpoint 并新增 turn_diffs 幂等迁移表"
```

---

### Task 6: `zf-orchestrator` 全链路事件消费与 7 项原生编排操作

**Files:**
- Modify: `crates/zf-orchestrator/src/runtime_v3_bridge.rs`
- Create: `crates/zf-orchestrator/src/orchestrator_native_ops.rs`
- Create: `crates/zf-orchestrator/src/orchestrator_native_ops_tests.rs`
- Modify: `crates/zf-orchestrator/src/lib.rs`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`（仅删旧 `/compact` 原始 prompt 透传兜底并将 `revert_orchestrator_turn` 薄转发到新实现，净行数减少或持平）
- Modify: `crates/zf-orchestrator/src/orchestrator_runtime_v3.rs`（仅对接桥接层收集的事件落盘）

**Interfaces:**
- Consumes: Task 1 WIT 3.2.0、Task 5 `zf_store` 新增接口、`WarmSessionPool`、`session_binding.rs`。
- Produces: `OrchestratorService` 公开方法（均定义于 `orchestrator_native_ops.rs`）：
  - `get_flow_runtime_v3_state(&self, flow_id: &str) -> Result<FlowRuntimeV3State>`
  - `compact_orchestrator_session(&self, flow_id: &str, instructions: Option<String>) -> Result<()>`
  - `set_orchestrator_auto_compaction(&self, flow_id: &str, enabled: bool) -> Result<()>`
  - `rewind_orchestrator_turn_v3(&self, flow_id: &str, target_transcript_id: i64, revert_files: bool, action: RewindAction) -> Result<RewindOrchestratorOutcome>`
  - `fork_orchestrator_turn_v3(&self, flow_id: &str, target_transcript_id: i64, new_title: Option<String>) -> Result<ForkOrchestratorOutcome>`
  - `ask_side_question(&self, flow_id: &str, question: String, history: Vec<SideQuestionTurn>) -> Result<SideQuestionOutcome>`
  - `enqueue_native_followup(&self, flow_id: &str, message: String, attachments: Vec<AttachmentItem>) -> Result<()>`
  - `configure_native_queue(&self, flow_id: &str, steering_mode: Option<QueueDeliveryMode>, followup_mode: Option<QueueDeliveryMode>, clear: bool) -> Result<()>`
  - `get_session_turn_diffs(&self, flow_id: &str) -> Result<Vec<TurnDiffRecord>>`

- [ ] **Step 1: 在 `orchestrator_native_ops_tests.rs` 编写 8 个核心不变量失败单测**

使用可编程 stub runtime 验证：
1. `bridge_forwards_context_usage_turn_diff_compaction_and_persists_checkpoint`：`AgentEvent::ContextUsage` / `TurnDiff` / `CompactionStatus` / `CheckpointRecorded` 不再丢弃，发出对应 `AgentStreamDelta` 并落盘 `RuntimeHandleEntry.context_usage`、`turn_diffs` 与 `transcript.metadata_json.native_checkpoint`。
2. `compact_session_invokes_native_compact_and_validates_instructions_cap`：调用真实 `session.compact(inst)`；当 `supports_compact_instructions=false` 且传入指令时拒绝；当 `supports_compact=false` 时拒绝。
3. `rewind_rejects_when_capability_is_none`：`rewind == None` 时 `rewind_orchestrator_turn_v3`（与旧 `revert_orchestrator_turn`）直接返回 `Err`，且 SQLite transcript 原封不动（**零假回退**）。
4. `rewind_history_only_rejects_revert_files_and_updates_binding_on_success`：`rewind == HistoryOnly` 传 `revert_files=true` 必返 `Err`；传 `revert_files=false` 调用原生 `rewind`、裁剪 `id >= target` transcript 与 `turn_diffs`，若返回 `new_session_id` 则原地刷新 binding。
5. `rewind_history_and_files_supports_apply_and_staged_flow`：验证 `apply`、`stage`（仅写 `staged_rewind` 不删 transcript）、`unrevert`（清 `staged_rewind`）、`commit`（裁剪 transcript）。
6. `fork_orchestrator_turn_binds_new_native_session_id_and_rejects_unsupported`：`supports_fork=true` 时调原生 `fork`、复制记录与附件、把新 `session_id` 写入新 Flow 的 `session_runtime_binding`；`supports_fork=false` 时直接报错拒绝。
7. `ask_side_question_native_and_ephemeral_fork_never_pollute_main_transcript`：验证 `Native` 路由（主轮次运行中也可调用）与 `EphemeralFork` 路由（验证只读无工具 `ToolPolicySpec`、必定调用临时会话 `close()`、主 Flow `transcript_items` 与 `session_runtime_binding` 条数零变化）。
8. `native_followup_queue_and_auto_compaction_validate_caps_and_persist`：验证 `enqueue_native_followup`、`configure_native_queue`、`set_orchestrator_auto_compaction`。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `cargo test -p zf-orchestrator orchestrator_native_ops`
Expected: FAIL（模块尚未存在）。

- [ ] **Step 3: 接线 `runtime_v3_bridge.rs` 并实现 `orchestrator_native_ops.rs`**

1. `runtime_v3_bridge.rs`：扩展 `CommonEventOutcome` 携带 `latest_context_usage`、`checkpoints`、`turn_diffs`，并实时发出 `AgentStreamDelta { role: "context_usage" | "turn_diff" | "compaction_status", content: json }`。
2. `orchestrator_native_ops.rs`：
   - 提取 `ensure_active_or_warm_orchestrator_session(flow_id)` 供冷态刷新后自动用已有 `vendor_session_id` 暖启（无绑定句柄时报错）。
   - 完整实现上述 9 个公开方法，严格按设计规范第 3.2 节与第 5 节执行能力校验、并发安全与资源回收（`EphemeralFork` 路线在退出路径确保 `ephemeral_session.close().await`）。
3. `orchestrator.rs`：移除 `/compact` 作为普通文本发送的旧路径（保留前置错误提示指向原生 `compact_orchestrator_session`），将既有 `revert_orchestrator_turn` 委托至 `rewind_orchestrator_turn_v3(..., false, RewindAction::Apply)` 保持严格一致。

- [ ] **Step 4: 运行 `zf-orchestrator` 全量单测与护栏（GREEN）**

Run: `cargo test -p zf-orchestrator && node scripts/guardrails.mjs --changed`
Expected: 全量单测 PASS（含既有 `orchestrator_runtime_v3_tests` 与 `cross_runtime_resume_e2e`），护栏 7/7 通过。

- [ ] **Step 5: 提交 Task 6**

```bash
git add crates/zf-orchestrator/
git commit -m "feat(orchestrator): 打通 ContextUsage/TurnDiff/Compaction 事件流与 7 项原生编排操作"
```

---

### Task 7: 6 面一致性打通（`zf-workbench` / 远端 RPC / Tauri Commands / API & Types / Mock / i18n）

**Files:**
- Create: `crates/zf-workbench/src/service_runtime_v3_ops.rs`
- Modify: `crates/zf-workbench/src/lib.rs`
- Modify: `crates/zf-workbench/src/service_runtime_v3.rs`
- Modify: `crates/zf-workbench/src/service.rs`（`svc_fork_orchestrator_turn` 薄委托至 `OrchestratorService::fork_orchestrator_turn_v3`）
- Modify: `crates/zf-workbench/src/protocol_runtime_v3.rs`
- Modify: `apps/desktop/src-tauri/src/commands_runtime_v3.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`
- Modify: `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs`
- Create: `apps/desktop/src/types/runtimeV3.ts`
- Modify: `apps/desktop/src/types.ts`（仅增 1 行 re-export + 能力字段透传）
- Modify: `apps/desktop/src/api.ts`
- Create: `apps/desktop/src/preview/mockRuntimeV3.ts`
- Modify: `apps/desktop/src/preview/mockRuntimeV3Fixtures.ts`
- Modify: `apps/desktop/src/preview/mockBackend.ts`（仅薄委托路由）
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts`
- Modify: `apps/desktop/src/i18n/messages/en.ts`

**Interfaces:**
- Consumes: Task 6 `OrchestratorService` 新增方法与 DTO。
- Produces:
  - 远端与本机统一 RPC 方法名（snake_case）：
    - `get_flow_runtime_v3_state`
    - `compact_orchestrator_session`
    - `set_orchestrator_auto_compaction`
    - `rewind_orchestrator_turn_v3`
    - `ask_side_question`
    - `enqueue_native_followup`
    - `configure_native_queue`
    - `get_session_turn_diffs`
    - `fork_orchestrator_turn`（已有方法升级返回原生分叉结果，兼容 PlainChat）
  - 同名 Tauri Commands + `HostApi` 方法（camelCase）：`getFlowRuntimeV3State`, `compactOrchestratorSession`, `setOrchestratorAutoCompaction`, `rewindOrchestratorTurnV3`, `askSideQuestion`, `enqueueNativeFollowup`, `configureNativeQueue`, `getSessionTurnDiffs`, `forkOrchestratorTurn`。
  - `apps/desktop/src/types/runtimeV3.ts` 完整导出：`RewindSupport`, `SideQuestionMode`, `RewindAction`, `QueueDeliveryMode`, `CompactionPhase`, `ContextUsageSnapshot`, `CompactionStatusEvent`, `FileDiffEntry`, `TurnDiffRecord`, `StagedRewindState`, `FlowRuntimeV3State`, `RewindOrchestratorOutcome`, `SideQuestionTurn`, `SideQuestionOutcome`。

- [ ] **Step 1: 在 `protocol_runtime_v3.rs` 与 `desktop_backend_e2e.rs` 编写失败测试**

1. `protocol_runtime_v3.rs` 单测验证所有 8 个新 RPC 方法的请求反序列化、能力 DTO 7 个新字段序列化（含 SSH/WSS 远端路由表全量注册断言）。
2. `desktop_backend_e2e.rs` 追加端到端测试，覆盖 `get_flow_runtime_v3_state`、`get_session_turn_diffs`、`rewind_orchestrator_turn_v3`（验证 `rewind=none` 时被 RPC 层诚实拒绝）。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `RUST_MIN_STACK=8388608 cargo test -p zf-workbench protocol_runtime_v3`
Expected: FAIL（新 RPC 路由未注册）。

- [ ] **Step 3: 实现 `service_runtime_v3_ops.rs`、`protocol_runtime_v3.rs` 与 Tauri Commands**

1. `service_runtime_v3_ops.rs`：封装 8 个新 `svc_*` 方法并在 `service.rs` 的 `svc_fork_orchestrator_turn` 委托至编排层 `fork_orchestrator_turn_v3`（同步兼容 Workflow 与 PlainChat）。
2. `service_runtime_v3.rs`：把 7 个新能力位映射进前端 `RuntimeCapabilitiesDto`。
3. `protocol_runtime_v3.rs`：在 dispatch 入口注册全部 8 个新 RPC 方法。
4. `apps/desktop/src-tauri/src/commands_runtime_v3.rs` & `lib.rs`：注册 8 个新 `#[tauri::command]`（统一透传本机 `WorkbenchService` 或远端 `RemoteHostRpc`）。

- [ ] **Step 4: 实现前端强类型 DTO、`HostApi`、高仿真 Mock 与中英双语字典**

1. `apps/desktop/src/types/runtimeV3.ts`：定义全部 Phase 3A DTO 并在 `types.ts` 中 `export * from "./types/runtimeV3"` + 补齐 `RuntimeCapabilities` 7 个可选字段。
2. `apps/desktop/src/api.ts`：在 `HostApi` 与 `tauriHostApi` / `remoteHostApi` 实现 8 个新方法。
3. `apps/desktop/src/preview/mockRuntimeV3Fixtures.ts` & `mockRuntimeV3.ts`：
   - 6 类运行时仿真矩阵：Claude（`history-and-files` + `native /btw` + `auto_compact_window` + `breakdown_json`）、Codex（`history-only` + `TurnDiff` + `ephemeral-fork /btw`）、Pi（`history-only` + `auto_compaction_toggle` + `native_followup_queue` + `queue_mode`）、Agy（`history-only` + `promptSteers`）、Grok（`TurnDiff` + `rewind=none`）、DSH（`rewind=none` + `supports_fork=false` + `side_question=none` + `supports_turn_diff=false`）。
   - `mockRuntimeV3.ts` 模拟压缩进度事件、原生分叉新会话、3 级回退（`none` 报错）、`/btw` 支线问答、原生 Diff 查询与队列模式切换；`mockBackend.ts` 仅加薄委托调用。
4. `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts`：新增命名空间 `runtimeV3` 词条，严格遵守短文案无句号、零感叹号、零 Emoji、加载态用 `…`。

- [ ] **Step 5: 验证后端 E2E、前端类型检查与静态护栏全绿（GREEN）**

Run: `RUST_MIN_STACK=8388608 cargo test -p zf-workbench && cargo test -p zeroflow-desktop --test desktop_backend_e2e && cd apps/desktop && npx tsc --noEmit && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: 全部测试 PASS，`tsc --noEmit` 0 errors，护栏 7/7 通过（含 `i18n-key-parity` 与 `i18n-anti-slop`）。

- [ ] **Step 6: 提交 Task 7**

```bash
git add crates/zf-workbench/ apps/desktop/src-tauri/ apps/desktop/src/types.ts apps/desktop/src/types/ apps/desktop/src/api.ts apps/desktop/src/preview/ apps/desktop/src/i18n/
git commit -m "feat(rpc,desktop): 完成三期 A 6 面 RPC、Tauri 命令、Mock 仿真与双语字典对齐"
```

---

### Task 8: 前端状态底座升级（`flowSessionStore` 实时状态对账 + 队列持久化与显式 Hold + 能力门控斜杠命令）

**Files:**
- Create: `apps/desktop/src/components/chat/flowQueuePersistence.ts`
- Create: `apps/desktop/src/components/chat/flowRuntimeV3State.ts`
- Modify: `apps/desktop/src/components/chat/flowSessionStore.ts`
- Modify: `apps/desktop/src/components/chat/liveTurnDelta.ts`
- Modify: `apps/desktop/src/components/chat/composerSlashSearch.ts`
- Modify: `apps/desktop/src/components/chat/useFlowModelAndSlash.ts`
- Modify: `apps/desktop/tests/flowSessionStore.test.ts`
- Modify: `apps/desktop/tests/composerSlashSearch.test.ts`

**Interfaces:**
- Consumes: Task 7 `apps/desktop/src/types/runtimeV3.ts` 与 `HostApi`。
- Produces:
  - `FlowSessionSnapshot` 新增字段：`contextUsage`, `compactionStatus`, `turnDiffs`, `stagedRewind`, `autoCompactionEnabled`, `queueSteeringMode`, `queueFollowupMode`, `checkpointByTranscriptId`, `queueHeld: boolean`
  - Store actions：`storeHydrateRuntimeV3State`, `storeApplyRuntimeV3Delta`, `storeSetQueueHeld`, `storeReorderQueuedMessage`, `storeUpdateQueuedMessage`, `storeClearQueuedMessages`
  - `flowQueuePersistence.ts`：`loadPersistedQueue(sessionKey)`, `savePersistedQueue(sessionKey, items)`（每会话上限 20 条、单条上限 16KB、异常 JSON 静默回退空数组）
  - `composerSlashSearch.ts` 能力门控：`/compact` 需 `supports_compact`、`/btw` 需 `side_question !== "none" && hasNativeSession`、`/diff` 需 `supports_turn_diff || hasTurnDiffs`（Workflow 与 PlainChat 一致）。

- [ ] **Step 1: 在 `flowSessionStore.test.ts` 与 `composerSlashSearch.test.ts` 编写失败单测**

覆盖：
1. `flowSessionStore` 接收 `role === "context_usage" | "turn_diff" | "compaction_status"` 流式增量后立即更新状态，且不会被时间戳更旧的 `storeHydrateRuntimeV3State` 快照回滚覆盖。
2. 队列持久化往返（写入 → 重新初始化 store → 恢复未发草稿；损坏 JSON 安全回退空数组）、上移/下移重排、行内更新内容、`queueHeld` 在中断后置 `true` 且切换会话仍保留。
3. `composerSlashSearch`：DSH（全不支持）隐藏 `/compact`、`/btw`、`/diff`；Claude 展示 `/compact` 与 `/btw`（有原生会话时）并隐藏 `/diff`；Codex 同时展示 `/compact`、`/btw` 与 `/diff`（在 PlainChat 与 Workflow 均生效）。

- [ ] **Step 2: 运行前端单测验证失败（RED）**

Run: `cd apps/desktop && bun test tests/flowSessionStore.test.ts tests/composerSlashSearch.test.ts`
Expected: FAIL。

- [ ] **Step 3: 实现 `flowQueuePersistence.ts`、`flowRuntimeV3State.ts` 并接入 `flowSessionStore.ts` / `liveTurnDelta.ts` / `composerSlashSearch.ts` / `useFlowModelAndSlash.ts`**

1. `flowQueuePersistence.ts`：使用前缀 `zf.chat.queue.v1::${sessionKey}` 读写 `localStorage`（仅存 `id`, `text`, `attachments` 元数据，限制最大 20 条与总序列化体积上限）。
2. `flowRuntimeV3State.ts`：实现 `mergeRuntimeV3Snapshot(current, incoming)`（时间戳/版本号单调前进，防旧快照覆盖活跃流）与 `parseRuntimeV3StreamDelta(delta)`。
3. `flowSessionStore.ts`：将队列增删改重排自动同步 `savePersistedQueue`，初始化时懒加载 `loadPersistedQueue`，新增 `queueHeld` 字段与 actions。
4. `useFlowModelAndSlash.ts`：拦截 `/compact [inst]` 调用 `hostApi.compactOrchestratorSession`，拦截 `/btw <q>` 打开支线问答浮层并自动提交问题，拦截 `/diff` 打开原生 Diff 视图（Workflow 与 PlainChat 通用）。

- [ ] **Step 4: 验证前端单测与类型检查全绿（GREEN）**

Run: `cd apps/desktop && bun test tests/flowSessionStore.test.ts tests/composerSlashSearch.test.ts && npx tsc --noEmit && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: 全测 PASS，`tsc --noEmit` 0 errors，护栏 7/7 通过。

- [ ] **Step 5: 提交 Task 8**

```bash
git add apps/desktop/src/components/chat/ apps/desktop/tests/
git commit -m "feat(desktop-store): 升级流式原生状态对账、队列持久化、显式 Hold 与能力门控斜杠命令"
```

---

### Task 9: 桌面端原生上下文环/压缩浮层、3 级回退确认（`rewind=none` 彻底取消回退）与全量 Fork、`/btw` 支线问答浮层

**Files:**
- Create: `apps/desktop/src/styles/runtime-v3-controls.css`
- Create: `apps/desktop/src/components/chat/ContextUsageControl.tsx`
- Create: `apps/desktop/src/components/chat/RewindConfirmModal.tsx`
- Create: `apps/desktop/src/components/chat/SideQuestionPopover.tsx`
- Modify: `apps/desktop/src/main.tsx`（或主样式入口引入 `runtime-v3-controls.css`）
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`
- Modify: `apps/desktop/src/components/chat/MessagesTimeline.tsx`
- Modify: `apps/desktop/src/views/PlainChatView.tsx`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`

**Interfaces:**
- Consumes: Task 7 `HostApi` & i18n、Task 8 `flowSessionStore` 状态、现有 `modalStack` 与 `useImeCompositionGuard`。
- Produces:
  - `<ContextUsageControl />`（`16px` 环形 SVG + Portal 浮层 + 原生压缩/可选指令/Pi 自动压缩开关）
  - `<RewindConfirmModal />`（仅处理 `history-and-files` 与 `history-only`；`rewind === "none"` 时时间线彻底不渲染回退按钮与历史编辑重发入口）
  - `<SideQuestionPopover />`（Portal 独立支线浮层，主轮次执行中可并发提问，诚实标注路线「原生支线」vs「临时分叉 · 只读」，关闭即弃，零写主会话）
  - `PlainChatView` 与 `FlowDetailView` 统一接入原生 `onForkTurn`（仅 `supports_fork` 显示）与 3 级 `onUndoTurn`（`rewind === "none"` 传 `undefined` 彻底取消按钮，并同步取消 `onEditHumanTurn`）。

- [ ] **Step 1: 编写 UI 能力门控辅助单测（RED）**

在 `apps/desktop/tests/runtimeV3UiHelpers.test.ts` 追加测试验证导出函数：
- `resolveTimelineActionAvailability(capabilities, hasNativeSession)`：
  - `rewind === "none"` → `{ canRewind: false, canEditHumanTurn: false }`
  - `rewind === "history-only"` → `{ canRewind: true, canRevertFiles: false, canEditHumanTurn: true }`
  - `rewind === "history-and-files"` → `{ canRewind: true, canRevertFiles: true, canEditHumanTurn: true }`
  - `supports_fork === false` → `{ canFork: false }`
  - `side_question === "none"` 或 `!hasNativeSession` → `{ canAskSideQuestion: false }`
  - `supports_context_usage === false` → `{ showContextRing: false }`
- `formatContextRingLevel(usedTokens, contextWindow, autoCompactWindow)`：返回 `"normal" | "warn" | "danger"` 与格式化百分比。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `cd apps/desktop && bun test tests/runtimeV3UiHelpers.test.ts`
Expected: FAIL（新增门控函数未导出）。

- [ ] **Step 3: 实现 3 个新组件与 `runtime-v3-controls.css` 并接入视图**

1. `runtime-v3-controls.css`：全部使用 `tokens.css` 变量（零 `#hex`、零 `transition: all`、最小字号 `>= 11px`、`.zf-tabular`、`overscroll-behavior: contain`、`:focus-visible`、`prefers-reduced-motion`）。
2. `ContextUsageControl.tsx`：导出 `formatContextRingLevel`，渲染紧凑 `16px` 进度环与 Portal 浮层（接入 `modalStack`、`useImeCompositionGuard`）；仅当 `supports_context_usage && contextUsage` 时渲染。
3. `RewindConfirmModal.tsx`：Portal 确认框（≤ 2 句）；`history-and-files` 展示「回退历史并恢复文件」/「仅回退对话历史」；`history-only` 明示「仅回退会话历史，工作区文件保持不变」；若有 `stagedRewind` 则导出 `<StagedRewindBanner />` 显示单行「已暂存回退 · 恢复文件 / 确认提交」。
4. `SideQuestionPopover.tsx`：Portal 独立浮层（`Esc` 关闭、支持多轮追问、无图片附件、主轮次运行中可提交）；诚实显示路线徽标。
5. `PlainChatView.tsx` & `FlowDetailView.tsx` & `MessagesTimeline.tsx` & `ChatComposer.tsx`：
   - 导出并接入 `resolveTimelineActionAvailability`：当 `rewind === "none"` 时，**向 `MessagesTimeline` 传 `onUndoTurn={undefined}` 与 `onEditHumanTurn={undefined}`**，彻底取消回退按钮与历史编辑重发；
   - `PlainChatView.tsx` 补齐 `onForkTurn`（调用 `hostApi.forkOrchestratorTurn` 并导航到新分叉会话），两侧均受 `supports_fork` 门控；
   - 严格遵守 React Hooks 纯度（所有 Hook 在任何提前 `return` 之前）。

- [ ] **Step 4: 运行前端单测、类型检查、构建与静态护栏（GREEN）**

Run: `cd apps/desktop && bun test && npx tsc --noEmit && npm run build && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: `bun test` 全绿、`tsc` 0 errors、`vite build` 成功、护栏 7/7 通过。

- [ ] **Step 5: 提交 Task 9**

```bash
git add apps/desktop/src/ apps/desktop/tests/
git commit -m "feat(desktop-ui): 落地原生上下文环/压缩、3 级回退与全量 Fork、及 /btw 支线问答浮层"
```

---

### Task 10: 原生 Turn Diff 查看器、增强队列托盘（Hold/重排/编辑/Pi 队列模式）与超长思考有界渐进渲染

**Files:**
- Create: `apps/desktop/src/components/chat/TurnDiffSheet.tsx`
- Create: `apps/desktop/src/components/chat/ComposerQueueTray.tsx`
- Create: `apps/desktop/src/utils/thinkingRender.ts`
- Create: `apps/desktop/tests/thinkingRender.test.ts`
- Modify: `apps/desktop/src/components/browser/browserTypes.ts`（`ContentBrowserTabKind` 增加 `"diff"`）
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`（原内联队列托盘抽离替换至 `ComposerQueueTray`，净减主文件行数）
- Modify: `apps/desktop/src/components/chat/MessagesTimeline.tsx`（`ThinkingTimelineRow` 接入有界滚动与 `thinkingRender`）
- Modify: `apps/desktop/src/components/chat/SubagentDetailDrawer.tsx`（子代理思考块接入有界滚动与 `thinkingRender`）
- Modify: `apps/desktop/src/views/PlainChatView.tsx`（接入 `TurnDiffSheet` 与 store `queueHeld`，彻底删除局部 `interruptedByUserRef`）
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`（接入 `"diff"` Tab 与 store `queueHeld`，删除局部 `interruptedByUserRef`）
- Modify: `apps/desktop/src/styles/layout.css`（`.zf-tl-thinking-expanded` 补 `max-height: 360px; overflow-y: auto; overscroll-behavior: contain`）
- Modify: `apps/desktop/src/styles/runtime-v3-controls.css`

**Interfaces:**
- Consumes: Task 7 `TurnDiffRecord` / `HostApi`、Task 8 `flowSessionStore` 队列持久化与 `queueHeld`。
- Produces:
  - `<TurnDiffSheet />`（按轮次切换 + 文件列表 + `.zf-tabular` 增删统计 + 统一 diff 高亮，仅 `supports_turn_diff || turnDiffs.length > 0` 可见）
  - `<ComposerQueueTray />`（显式 Hold 提示条「队列已暂停 · 继续发送 / 清空」、上移/下移重排、行内直接编辑、按 `steering !== "none"` 提拔 Steer、Pi `supports_queue_mode` 自定义菜单切换 `逐条`/`全部合并` 与清空运行时队列、支持 `supports_native_followup_queue` 时优先直通原生 follow-up）
  - `apps/desktop/src/utils/thinkingRender.ts`：`STREAM_THINKING_PLAIN_THRESHOLD = 8000`、`STREAM_THINKING_THROTTLE_MS = 120`、`selectThinkingRenderMode(content, isStreaming, expandedFull)`、`sliceStreamingTail(content, maxChars)`。

- [ ] **Step 1: 创建 `apps/desktop/tests/thinkingRender.test.ts` 编写失败单测（RED）**

测试：
1. 流式且 `content.length <= 8000` → 返回 `"markdown"` 模式；流式且 `content.length > 8000` → 返回 `"plain-tail"` 模式且只截取尾部有界段落（不把超长全文交给 Markdown 解析器）。
2. 非流式且 `content.length > 20000` 且未点击展开完整 → 返回 `"markdown-truncated"` + `hasMore: true`；点击展开完整后返回 `"markdown-full"`。
3. 节流辅助器在高频流式输入下合并多次更新并保证末帧必达（零 `sleep` 墙钟依赖，使用注入时钟函数）。

- [ ] **Step 2: 运行测试验证失败（RED）**

Run: `cd apps/desktop && bun test tests/thinkingRender.test.ts`
Expected: FAIL（`thinkingRender.ts` 尚未创建）。

- [ ] **Step 3: 实现 `thinkingRender.ts`、`TurnDiffSheet.tsx`、`ComposerQueueTray.tsx` 并接入时间线与双视图**

1. `thinkingRender.ts`：实现纯函数 `selectThinkingRenderMode`、`sliceStreamingTail` 与基于注入时间戳的可测节流 Hook `useThrottledValue`。
2. `MessagesTimeline.tsx` & `SubagentDetailDrawer.tsx` & `layout.css`：
   - `.zf-tl-thinking-expanded` 默认设 `max-height: 360px; overflow-y: auto; overscroll-behavior: contain`（点击「展开完整」切 `.is-unbounded` 移除高度上限）；
   - 流式态追踪 `isNearBottom`，仅贴底时跟随滚动，用户手动上滚立刻停止抢焦点；
   - 流式态走 `useThrottledValue(content, 120)` 与 `selectThinkingRenderMode`，消除每 delta 全量 Markdown 重解析。
3. `TurnDiffSheet.tsx`：按轮次展示原生 `TurnDiffRecord[]`，使用 `tokens.css` 既有 diff 色 Token，接入 Workflow `ContentBrowserTabKind`（`"diff"`）与 PlainChat 右侧滑出面板。
4. `ComposerQueueTray.tsx`：从 `ChatComposer.tsx` 抽离原队列托盘并升级——支持 `queueHeld` 暂停条（「继续发送」清除 `queueHeld` 并放行队列、「清空」清队列）、上移/下移重排、行内原地编辑保存（`useImeCompositionGuard`）、提拔 Steer（`steering !== "none"`）、Pi 队列模式自定义浮层菜单（严禁原生 `<select>`）与原生 `enqueueNativeFollowup` 直通。
5. `PlainChatView.tsx` & `FlowDetailView.tsx`：彻底移除组件局部 `interruptedByUserRef`，全部改用 store 级 `queueHeld`（点击中断时 `storeSetQueueHeld(sessionKey, true)`，用户发送新消息或点继续发送时置 `false`）。

- [ ] **Step 4: 运行全量前端单测、构建与护栏（GREEN）**

Run: `cd apps/desktop && bun test && npx tsc --noEmit && npm run build && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: 全部测试 PASS，`tsc` 0 errors，`vite build` 成功，护栏 7/7 通过（含 `ui-no-native-select` 与 `css-design-tokens`）。

- [ ] **Step 5: 提交 Task 10**

```bash
git add apps/desktop/src/ apps/desktop/tests/
git commit -m "feat(desktop-ui): 落地原生 Turn Diff、增强队列托盘 Hold/重排与超长思考有界节流渲染"
```

---

### Task 11: 全插件动态产物构建、Feature Map 更新与全仓收口门禁验证

**Files:**
- Modify: `docs/design/desktop-feature-map.md`（若存在则同步三期 A 新增桌面端可见入口；先核查实际路径再编辑）

**Interfaces:**
- Consumes: Tasks 1–10 全部代码改动。
- Produces: 最新 `target/zf-plugins/` 全部 `3.2.0` 动态插件产物、更新后的 Feature Map、以及全仓绿灯实测证据。

- [ ] **Step 1: 核查磁盘剩余空间并编译全部动态插件（严禁 `--sync-home`）**

Run: `df -h / && node scripts/build-plugins.mjs`
Expected: 空间充足，全部 `zpf_export` `cdylib` 插件以 `zeroflow.runtime/adapter@3.2.0` 编译成功写入 `target/zf-plugins/`（绝不触碰真实 `$ZF_HOME`）。

- [ ] **Step 2: 同步桌面端 Feature Map（如仓库含 Feature Map 文档）**

检查 `docs/` 下 Feature Map 文件位置并补录三期 A 新增的 6 项能力驱动桌面入口（上下文环/压缩浮层、3 级回退与 `rewind=none` 隐藏策略、PlainChat 原生 Fork、`/btw` 支线浮层、原生 Turn Diff 面板、队列 Hold/重排托盘、长思考有界展开）。

- [ ] **Step 3: 跑完所有受影响 Rust Crate、E2E、脚本、前端与全仓静态护栏**

Run:
```bash
node scripts/guardrails.mjs && \
node --test scripts/guardrails.test.mjs scripts/version.test.mjs && \
node scripts/version.mjs check && \
cargo test -p zf-contracts -p zf-host -p zf-runtime-kit -p zf-store -p zf-orchestrator && \
cargo test -p zf-runtime-claude -p zf-runtime-codex -p zf-runtime-pi -p zf-runtime-agy -p zf-runtime-grok-build -p zf-runtime-qoder -p zf-runtime-opencode -p zf-runtime-codebuddy -p zf-runtime-dsh && \
RUST_MIN_STACK=8388608 cargo test -p zf-workbench && \
cargo test -p zeroflow-desktop --test desktop_backend_e2e && \
cd apps/desktop && bun test && npx tsc --noEmit && npm run build
```
Expected: 全部 0 errors、0 failures、护栏 7/7 通过 0 violations。

- [ ] **Step 4: 若更新了 Feature Map，提交收尾文档变更**

```bash
git status --short
# 若有 docs 改动则提交：
git add docs/
git commit -m "docs(ui): 同步多运行时适配 v3 三期 A 桌面端 Feature Map"
```

---

## Plan Self-Review 核查清单（已对照规范逐项过检）

1. **规范覆盖度**：
   - WIT `zeroflow:runtime@3.2.0`（`loopback-http`、7 个新能力位、3 个新事件、7 个新方法）+ `diff_parser` + `contract_test` → **Task 1**
   - `acp_v3` `usage_update` 修复 + `AcpDialectHooks` + Agy / Grok / Qoder / OpenCode（3A ACP 免费继承）→ **Task 2**
   - Claude 原生 `enableFileCheckpointing` / `rewind_files` / `side_question` / `--fork-session` / `compact_boundary` / `auto_compact_window` → **Task 3**
   - Codex `thread/revert` / `thread/fork` / `turn/diff/updated` / `thread/compacted` + Pi `get_session_stats` / `set_auto_compaction` / `navigate_tree` / `fork` / `follow_up` / `configure_queue` → **Task 4**
   - SQLite 向后兼容迁移（`RuntimeHandleEntry` + `native_checkpoint` + `turn_diffs`）→ **Task 5**
   - `zf-orchestrator` 事件消费（消除 `ContextUsage` 丢弃）+ 7 项原生编排操作（含 `rewind=none` 强拒与 `ephemeral-fork /btw` 零污染）→ **Task 6**
   - 6 面一致性对齐（Service / Local & Remote RPC / Tauri / API & Types / Mock / i18n）→ **Task 7**
   - 前端 Store 实时状态对账 + 队列持久化 + 显式 `queueHeld` + 能力门控斜杠命令 → **Task 8**
   - 上下文环/压缩浮层 + 3 级回退确认（`rewind=none` 彻底取消回退按钮与历史编辑重发）+ 全量 Fork + `/btw` 支线浮层 → **Task 9**
   - 原生 Turn Diff 查看器 + 增强队列托盘 + 超长思考有界滚动与流式节流 → **Task 10**
   - 全插件动态构建 + Feature Map + 全仓收口门禁 → **Task 11**
2. **占位符扫描**：零 TBD/TODO，每个 Task 均含精确文件路径、Interfaces（Consumes/Produces）、RED→GREEN TDD 步骤与权威校验命令。
3. **类型一致性核查**：`supports_native_followup_queue`（不覆盖既有 `supports_followup`）、`rewind`（`RewindSupport`: `none`/`history-only`/`history-and-files`）、`side_question`（`SideQuestionMode`: `none`/`native`/`ephemeral-fork`）、8 个新 RPC 名与前端 `HostApi` camelCase 名在 Task 1–10 全部严格一致。
