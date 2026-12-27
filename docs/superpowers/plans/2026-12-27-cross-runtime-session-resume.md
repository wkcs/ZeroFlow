# ZeroFlow 跨运行时会话恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 ZeroFlow 工作台全链路（总编排会话、工作流任务/子工作流节点、容错 `fallback_chain` 降级、审批/消息唤醒、Studio Copilot 与同运行时原生恢复失败自动降级）落地跨运行时无损会话恢复与双轨渐进披露上下文交接能力。

**Architecture:** 在 `zf-store` 新增 `session_runtime_bindings` 表及绑定持久化原语，保持原有 `orchestrator_session_id` / `resume_session_id` 列为纯原生 ID 向后兼容；在 `zf-orchestrator` 新增 `session_binding.rs`（统一绑定状态机）与 `session_handoff.rs`（共享双轨交接引擎：安全隔离外壳 + 状态头 + 正文/工具独立分预算裁剪 + 私密 `0600` 只读快照文件），通过 `ExecEnvSpec.handoff` 在 `prepare_exec_env` 单一真相点完成快照落盘、Prompt 前置注入与 `context-manifest.json` 审计；最后贯通 `zf-engine`、`zf-orchestrator`、`zf-workbench::copilot` 与桌面端时间线克制切换分割线。

**Tech Stack:** Rust Workspace (`zf-store`, `zf-engine`, `zf-orchestrator`, `zf-workbench`), SQLite WAL (`rusqlite`), Tokio, React 19, TypeScript, Vite, `lucide-react`.

## Global Constraints

- 对话交流、文档与新增/修改的代码注释统一使用**中文**。
- Crate 依赖方向红线：`zf-store` ← `zf-engine` ← `zf-orchestrator` ← `zf-workbench`；`zf-engine` 仅调用 `zf-store` 绑定原语，严禁反向依赖 `zf-orchestrator`。
- 不修改 `contracts/zeroflow.wit`（保持 `zeroflow:runtime@2.0.0`），不做底层 CLI 私有会话文件格式互转。
- 严格遵守 `AGENTS.md`：React Hooks 严禁出现在提前 `return` 之后；桌面端 CSS 严禁硬编码色值与阴影（统一使用 `tokens.css` 变量）、严禁 Emoji 装饰、严禁低于 `11px` 的字号、严禁 `transition: all`。
- 终端搜索统一使用 `git grep`；工作区中既有的未提交改动 `apps/desktop/src/App.tsx` 绝不修改、绝不 `git add`；未经用户明确要求严禁执行 `git push`。

---

## 文件改动全景

| 文件 | 职责归属 | 对应任务 |
| --- | --- | --- |
| `crates/zf-store/src/schema.rs`、`crates/zf-store/src/store.rs`、`crates/zf-store/src/lib.rs` | `session_runtime_bindings` 表结构、无痛自动迁移、数据结构与绑定读写/登记/重置原语 | Task 1 |
| `crates/zf-orchestrator/src/session_binding.rs`、`crates/zf-orchestrator/src/lib.rs` | 统一运行时绑定状态机（`resolve_session_launch` / 老会话懒推导 / `commit_session_turn` / `invalidate_runtime_handle` / 跨运行时选项清洗） | Task 2 |
| `crates/zf-orchestrator/src/session_handoff.rs`、`crates/zf-orchestrator/src/execenv/mod.rs`、`crates/zf-orchestrator/src/execenv/exec_spec_builder.rs` | 共享双轨交接引擎（三通道归一化、四段式 32KiB 分预算裁剪、UTF-8 双向截断、`0600` 快照落盘）与 `ContextManifest.handoff` 集成 | Task 3 |
| `crates/zf-engine/src/engine.rs`、`crates/zf-orchestrator/src/orchestrator.rs` | 总编排全入口、节点改配/派发/容错降级/审批唤醒、同运行时原生 resume 零副作用失败自动降级单次重试、`dev_trace` `session_handoff` Span | Task 4 |
| `crates/zf-orchestrator/tests/cross_runtime_resume_e2e.rs` | 双 Stub 运行时端到端集成测试（切换/无损切回/推进后切回/容错降级/原生失败降级/副作用保护/硬边界） | Task 5 |
| `crates/zf-workbench/src/copilot.rs`、`crates/zf-workbench/src/service.rs` | Studio Copilot `session-binding.json` + `history.jsonl` 持久化、双轨跨运行时续话、原生失败降级与 `runtime_switch` 响应 | Task 6 |
| `apps/desktop/src/types.ts`、`chatTypes.ts`、`timelineLogic.ts`、`MessagesTimeline.tsx`、`layout.css`、`StudioCopilotDrawer.tsx`、`FlowTopologyGraph.tsx`、`mockBackend.ts` | 时间线克制切换分割线（亮/暗双模式）、Copilot 分割线同步、节点改配提示文案与全仓实景验收 | Task 7 |

---

### Task 1: `zf-store` 会话运行时绑定表与持久化原语

**Files:**
- Modify: `crates/zf-store/src/schema.rs`（末尾追加 `session_runtime_bindings` 建表 SQL）
- Modify: `crates/zf-store/src/store.rs`（新增数据结构、`ensure_session_runtime_bindings_table` 迁移、CRUD 与 `stage_session_runtime_switch` / `reset_session_runtime_epoch` 原语及单元测试）
- Modify: `crates/zf-store/src/lib.rs`（重导出新类型）

**Interfaces:**
- Consumes: `rusqlite::Connection`、`chrono::Utc`、`serde`、`serde_json`
- Produces:
  - `pub struct RuntimeHandleEntry { pub vendor_session_id: String, pub synced_transcript_id: i64, pub model_id: Option<String>, pub bound_at: String }`
  - `pub enum HandoffReason { ManualSwitch, NodeConfigChanged, FallbackRetry, NativeResumeFailed, LegacySessionMigrated }`
  - `pub struct PendingRuntimeHandoff { pub from_runtime: String, pub from_model: Option<String>, pub to_runtime: String, pub to_model: Option<String>, pub reason: HandoffReason, pub switched_at: String, pub divider_written: bool }`
  - `pub struct SessionRuntimeBindingRecord { pub flow_id: String, pub scope_key: String, pub active_runtime_id: Option<String>, pub active_model_id: Option<String>, pub context_epoch: u64, pub handles: BTreeMap<String, RuntimeHandleEntry>, pub pending_handoff: Option<PendingRuntimeHandoff>, pub updated_at: String }`
  - `Store::get_session_runtime_binding(&self, flow_id: &str, scope_key: &str) -> Result<Option<SessionRuntimeBindingRecord>, StoreError>`
  - `Store::upsert_session_runtime_binding(&self, rec: &SessionRuntimeBindingRecord) -> Result<(), StoreError>`
  - `Store::delete_session_runtime_binding(&self, flow_id: &str, scope_key: &str) -> Result<(), StoreError>`
  - `Store::stage_session_runtime_switch(&self, flow_id: &str, scope_key: &str, from_runtime: &str, from_model: Option<&str>, to_runtime: &str, to_model: Option<&str>, reason: HandoffReason, clear_all_handles: bool) -> Result<SessionRuntimeBindingRecord, StoreError>`
  - `Store::reset_session_runtime_epoch(&self, flow_id: &str, scope_key: &str) -> Result<SessionRuntimeBindingRecord, StoreError>`

- [ ] **Step 1: 编写失败的 `zf-store` 单元测试（TDD 红灯）**

在 `crates/zf-store/src/store.rs` 的 `#[cfg(test)] mod tests` 末尾追加测试：

```rust
    #[test]
    fn session_runtime_binding_roundtrip_stage_reset_and_legacy_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_binding.db");

        // 模拟老版本数据库（缺少 session_runtime_bindings 表）
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code', created_at TEXT NOT NULL
                );
                CREATE TABLE flows (
                    flow_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, workflow_id TEXT NOT NULL,
                    workflow_name TEXT NOT NULL, workflow_version TEXT NOT NULL, status TEXT NOT NULL,
                    workflow_yaml TEXT NOT NULL, inputs_json TEXT NOT NULL, orchestrator_session_id TEXT,
                    active_node_key TEXT, total_reworks INTEGER NOT NULL DEFAULT 0,
                    total_human_turns INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
                );",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-1".into(),
                name: "demo".into(),
                root_path: dir.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: vec![],
                mcps: vec![],
                hooks: vec![],
                cli_tools: vec![],
                env: BTreeMap::new(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .create_flow(&FlowRecord {
                flow_id: "flow-b1".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "wf".into(),
                workflow_name: "wf".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();

        let mut handles = BTreeMap::new();
        handles.insert(
            "claude-code".into(),
            RuntimeHandleEntry {
                vendor_session_id: "claude-s1".into(),
                synced_transcript_id: 12,
                model_id: Some("claude-sonnet-4-5".into()),
                bound_at: now.clone(),
            },
        );
        let rec = SessionRuntimeBindingRecord {
            flow_id: "flow-b1".into(),
            scope_key: "_orchestrator".into(),
            active_runtime_id: Some("claude-code".into()),
            active_model_id: Some("claude-sonnet-4-5".into()),
            context_epoch: 1,
            handles,
            pending_handoff: None,
            updated_at: now.clone(),
        };
        store.upsert_session_runtime_binding(&rec).unwrap();

        let loaded = store
            .get_session_runtime_binding("flow-b1", "_orchestrator")
            .unwrap()
            .expect("应读取到刚写入的绑定记录");
        assert_eq!(loaded.handles["claude-code"].vendor_session_id, "claude-s1");
        assert_eq!(loaded.handles["claude-code"].synced_transcript_id, 12);

        // 登记切换意图时保留旧运行时句柄（支持切回无损复用）
        let staged = store
            .stage_session_runtime_switch(
                "flow-b1",
                "_orchestrator",
                "claude-code",
                Some("claude-sonnet-4-5"),
                "codex",
                Some("gpt-5.3-codex"),
                HandoffReason::ManualSwitch,
                false,
            )
            .unwrap();
        assert!(staged.handles.contains_key("claude-code"));
        assert_eq!(
            staged.pending_handoff.as_ref().unwrap().to_runtime,
            "codex"
        );

        // 硬边界重置：自增 epoch 并清空全部 handles 与 pending_handoff
        let reset = store
            .reset_session_runtime_epoch("flow-b1", "_orchestrator")
            .unwrap();
        assert_eq!(reset.context_epoch, 2);
        assert!(reset.handles.is_empty());
        assert!(reset.pending_handoff.is_none());
    }
```

- [ ] **Step 2: 运行测试验证失败（红灯确认）**

Run: `cargo test -p zf-store session_runtime_binding_roundtrip_stage_reset_and_legacy_migration`
Expected: FAIL（提示 `RuntimeHandleEntry` / `SessionRuntimeBindingRecord` / `upsert_session_runtime_binding` 未定义）

- [ ] **Step 3: 实现 `schema.rs`、`store.rs`、`lib.rs` 绑定表与方法**

1. 在 `crates/zf-store/src/schema.rs` 的 `INIT_SQL` 末尾新增：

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

2. 在 `crates/zf-store/src/store.rs` 新增 `RuntimeHandleEntry`、`HandoffReason`、`PendingRuntimeHandoff`、`SessionRuntimeBindingRecord`（全部 derive `Debug, Clone, Serialize, Deserialize`），以及 `Store::get_session_runtime_binding`、`Store::upsert_session_runtime_binding`、`Store::delete_session_runtime_binding`、`Store::stage_session_runtime_switch`、`Store::reset_session_runtime_epoch`：
   - `stage_session_runtime_switch`：读取已有记录（若无则以 `context_epoch = 1` 初始化）；若 `clear_all_handles == true` 清空 `handles`；若已有未消费的 `pending_handoff` 则沿用其原始 `from_runtime`/`from_model`（防止连续 A→B→C 丢失原始来源）；设置新的 `pending_handoff`（`divider_written: false`）并持久化返回。
   - `reset_session_runtime_epoch`：读取已有记录，将 `context_epoch` 加 1，清空 `handles` 与 `pending_handoff` 并持久化返回。
3. 在 `crates/zf-store/src/lib.rs` 的 `pub use store::{ ... }` 中重导出上述 4 个类型。

- [ ] **Step 4: 运行测试验证绿灯**

Run: `cargo test -p zf-store`
Expected: PASS（全部 `zf-store` 测试通过，无编译警告）

- [ ] **Step 5: 提交 Task 1**

```bash
git add crates/zf-store/src/schema.rs crates/zf-store/src/store.rs crates/zf-store/src/lib.rs
git commit -m "feat(store): 新增 session_runtime_bindings 表与跨运行时会话绑定持久化原语"
```

---

### Task 2: `zf-orchestrator` 统一运行时绑定状态机（`session_binding.rs`）

**Files:**
- Create: `crates/zf-orchestrator/src/session_binding.rs`
- Modify: `crates/zf-orchestrator/src/lib.rs`（导出 `pub mod session_binding`）

**Interfaces:**
- Consumes: `zf_store::{HandoffReason, PendingRuntimeHandoff, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store, TranscriptItemRecord}`、`zf_contracts::zeroflow_runtime::types::RuntimeCapability`
- Produces:
  - `pub enum SessionLaunchDecision { NativeResume { vendor_session_id: String }, FreshColdStart, CrossRuntimeHandoff { from_runtime: Option<String>, from_model: Option<String>, reason: HandoffReason, should_write_divider: bool } }`
  - `pub struct LegacyHandleHint { pub vendor_session_id: String, pub inferred_runtime_id: Option<String>, pub inferred_model_id: Option<String> }`
  - `pub fn resolve_session_launch(binding: Option<&SessionRuntimeBindingRecord>, legacy_hint: Option<&LegacyHandleHint>, target_runtime: &str, target_model: Option<&str>, latest_prior_transcript_id: i64, default_reason: HandoffReason) -> SessionLaunchDecision`
  - `pub fn apply_commit_session_turn(existing: Option<SessionRuntimeBindingRecord>, flow_id: &str, scope_key: &str, target_runtime: &str, target_model: Option<&str>, vendor_session_id: Option<&str>, turn_end_transcript_id: i64) -> SessionRuntimeBindingRecord`
  - `pub fn apply_invalidate_runtime_handle(binding: &mut SessionRuntimeBindingRecord, runtime_id: &str) -> bool`
  - `pub fn apply_mark_divider_written(existing: Option<SessionRuntimeBindingRecord>, flow_id: &str, scope_key: &str, from_runtime: &str, from_model: Option<&str>, to_runtime: &str, to_model: Option<&str>, reason: HandoffReason) -> SessionRuntimeBindingRecord`
  - `pub fn infer_legacy_handle_for_scope(store: &Store, flow_id: &str, scope_key: &str, channel: &str, legacy_session_id: Option<&str>) -> Option<LegacyHandleHint>`
  - `pub fn sanitize_cross_runtime_options(switched_runtime: bool, explicit_model_override: Option<&str>, target_default_model: Option<&str>, current_model: Option<String>, current_effort: Option<String>, target_caps: &RuntimeCapability) -> (Option<String>, Option<String>)`

- [ ] **Step 1: 编写 `session_binding.rs` 骨架与失败的单元测试（TDD 红灯）**

创建 `crates/zf-orchestrator/src/session_binding.rs`，先用 `todo!()` 占位函数并写入 7 个覆盖 5 条不变量、老会话懒推导与跨运行时选项清洗的单元测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use zf_contracts::zeroflow_runtime::types::{
        HookCapabilities, RuntimeCapability, SkillDeliveryMode, TransportMode,
    };

    fn make_binding(active_rt: &str, handles: Vec<(&str, &str, i64)>) -> SessionRuntimeBindingRecord {
        let mut map = BTreeMap::new();
        for (rt, sid, synced) in handles {
            map.insert(
                rt.to_string(),
                RuntimeHandleEntry {
                    vendor_session_id: sid.to_string(),
                    synced_transcript_id: synced,
                    model_id: None,
                    bound_at: "2026-12-27T00:00:00Z".into(),
                },
            );
        }
        SessionRuntimeBindingRecord {
            flow_id: "f1".into(),
            scope_key: "_orchestrator".into(),
            active_runtime_id: Some(active_rt.into()),
            active_model_id: Some("m-old".into()),
            context_epoch: 1,
            handles: map,
            pending_handoff: None,
            updated_at: "2026-12-27T00:00:00Z".into(),
        }
    }

    #[test]
    fn namespace_isolation_never_reuses_other_runtime_handle() {
        let binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "codex",
            Some("gpt-5.3-codex"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some("claude-code".into()),
                from_model: Some("m-old".into()),
                reason: HandoffReason::ManualSwitch,
                should_write_divider: true,
            }
        );
    }

    #[test]
    fn bounce_back_before_consumption_reuses_original_native_handle() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: false,
        });
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "claude-code",
            Some("m-old"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "cl-1".into()
            }
        );
    }

    #[test]
    fn switching_back_after_progress_triggers_handoff_no_time_travel() {
        let binding = make_binding(
            "codex",
            vec![("claude-code", "cl-1", 30), ("codex", "cx-2", 42)],
        );
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "claude-code",
            Some("claude-sonnet-4-5"),
            42,
            HandoffReason::ManualSwitch,
        );
        assert!(matches!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some(ref fr),
                should_write_divider: true,
                ..
            } if fr == "codex"
        ));
    }

    #[test]
    fn retry_same_target_after_failure_does_not_duplicate_divider() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: true,
        });
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "codex",
            Some("gpt-5.3-codex"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some("claude-code".into()),
                from_model: Some("m-old".into()),
                reason: HandoffReason::ManualSwitch,
                should_write_divider: false,
            }
        );
    }

    #[test]
    fn legacy_hint_reuses_same_runtime_and_handoffs_different_or_unknown_runtime() {
        let same = LegacyHandleHint {
            vendor_session_id: "old-cl".into(),
            inferred_runtime_id: Some("claude-code".into()),
            inferred_model_id: None,
        };
        assert_eq!(
            resolve_session_launch(None, Some(&same), "claude-code", None, 10, HandoffReason::ManualSwitch),
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "old-cl".into()
            }
        );
        assert!(matches!(
            resolve_session_launch(None, Some(&same), "codex", None, 10, HandoffReason::ManualSwitch),
            SessionLaunchDecision::CrossRuntimeHandoff {
                reason: HandoffReason::LegacySessionMigrated,
                ..
            }
        ));
        let unknown = LegacyHandleHint {
            vendor_session_id: "mystery-id".into(),
            inferred_runtime_id: None,
            inferred_model_id: None,
        };
        assert!(matches!(
            resolve_session_launch(None, Some(&unknown), "codex", None, 10, HandoffReason::ManualSwitch),
            SessionLaunchDecision::CrossRuntimeHandoff {
                reason: HandoffReason::LegacySessionMigrated,
                ..
            }
        ));
    }

    #[test]
    fn commit_session_turn_updates_handle_and_clears_pending_handoff() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: true,
        });
        let committed = apply_commit_session_turn(
            Some(binding),
            "f1",
            "_orchestrator",
            "codex",
            Some("gpt-5.3-codex"),
            Some("cx-new"),
            45,
        );
        assert_eq!(committed.active_runtime_id.as_deref(), Some("codex"));
        assert!(committed.pending_handoff.is_none());
        assert_eq!(committed.handles["codex"].vendor_session_id, "cx-new");
        assert_eq!(committed.handles["codex"].synced_transcript_id, 45);
        assert_eq!(committed.handles["claude-code"].synced_transcript_id, 30);
    }

    #[test]
    fn sanitize_options_clears_stale_model_and_unsupported_effort() {
        let caps_no_effort = RuntimeCapability {
            transport: TransportMode::Acp,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: false,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: false,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: false,
            },
        };
        let (model, effort) = sanitize_cross_runtime_options(
            true,
            None,
            Some("opencode-default"),
            Some("claude-sonnet-4-5".into()),
            Some("high".into()),
            &caps_no_effort,
        );
        assert_eq!(model.as_deref(), Some("opencode-default"));
        assert_eq!(effort, None);
    }
}
```

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test -p zf-orchestrator session_binding::tests`
Expected: FAIL（`todo!()` panic）

- [ ] **Step 3: 实现 `session_binding.rs` 全部函数并在 `lib.rs` 导出**

在 `crates/zf-orchestrator/src/session_binding.rs` 实现：
- `resolve_session_launch`：
  1. 先查 `binding.handles.get(target_runtime)`：若 `vendor_session_id` 非空且 `synced_transcript_id >= latest_prior_transcript_id`，返回 `NativeResume`；
  2. 若无 `binding` 但有 `legacy_hint`：若 `inferred_runtime_id == Some(target_runtime)` 且 `vendor_session_id` 非空则返回 `NativeResume`；若 `latest_prior_transcript_id > 0` 则返回 `CrossRuntimeHandoff { from_runtime: inferred_runtime_id, from_model: inferred_model_id, reason: HandoffReason::LegacySessionMigrated, should_write_divider: inferred_runtime_id.as_deref() != Some(target_runtime) }`；
  3. 若 `latest_prior_transcript_id == 0`：返回 `FreshColdStart`；
  4. 否则返回 `CrossRuntimeHandoff`：`from_runtime`/`from_model` 优先取未消费 `pending_handoff`（避免连续切丢来源），其次取 `binding.active_runtime_id`/`active_model_id`；`reason` 优先取 `pending_handoff.reason`（当 `default_reason == ManualSwitch` 时保留 `NodeConfigChanged` 等原因，否则用更具体的 `FallbackRetry`/`NativeResumeFailed`）；`should_write_divider` 为 `!(pending.to_runtime == target_runtime && pending.divider_written)` 且当 `from_runtime.as_deref() != Some(target_runtime) || reason == HandoffReason::NativeResumeFailed`。
- `apply_commit_session_turn`、`apply_invalidate_runtime_handle`、`apply_mark_divider_written`、`infer_legacy_handle_for_scope`、`sanitize_cross_runtime_options`。

- [ ] **Step 4: 运行测试验证绿灯**

Run: `cargo test -p zf-orchestrator session_binding::tests`
Expected: PASS（7/7 通过，0 warnings）

- [ ] **Step 5: 提交 Task 2**

```bash
git add crates/zf-orchestrator/src/session_binding.rs crates/zf-orchestrator/src/lib.rs
git commit -m "feat(orchestrator): 新增统一运行时会话绑定状态机 session_binding"
```

---

### Task 3: 共享双轨交接引擎（`session_handoff.rs`）与 `execenv` 快照装配集成

**Files:**
- Create: `crates/zf-orchestrator/src/session_handoff.rs`
- Modify: `crates/zf-orchestrator/src/lib.rs`（导出 `pub mod session_handoff`）
- Modify: `crates/zf-orchestrator/src/execenv/mod.rs`（`ExecEnvSpec` 新增 `pub handoff: Option<PreparedHandoffPayload>`）
- Modify: `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs`（`ContextManifest` 新增 `pub handoff: Option<ManifestHandoffInfo>`，在 `prepare_exec_env` 中写入 `0o600` `<stage_dir>/handoff-transcript.md` 并前置拼入 `ExecRequest.prompt`）

**Interfaces:**
- Consumes: `zf_store::{HandoffReason, TranscriptItemRecord}`
- Produces:
  - `pub struct HandoffToolEvidence { pub call_id: Option<String>, pub name: String, pub input_preview: String, pub output_preview: Option<String>, pub is_error: bool }`
  - `pub struct HandoffTurn { pub seq: i64, pub role: String, pub text: String, pub attachments: Vec<String>, pub tools: Vec<HandoffToolEvidence>, pub runtime_id: Option<String> }`
  - `pub struct ManifestHandoffInfo { pub mode: String, pub from_runtime: Option<String>, pub reason: String, pub inline_bytes: usize, pub tool_evidence_count: usize, pub truncated: bool, pub snapshot_path: Option<String> }`
  - `pub struct PreparedHandoffPayload { pub inline_template: String, pub snapshot_markdown: Option<String>, pub manifest_info: ManifestHandoffInfo }`
  - `pub const HANDOFF_SNAPSHOT_PATH_PLACEHOLDER: &str = "{{ZF_HANDOFF_SNAPSHOT_PATH}}";`
  - `pub fn normalize_orchestrator_transcript(items: &[TranscriptItemRecord]) -> (Vec<HandoffTurn>, i64)`
  - `pub fn normalize_subagent_transcript(items: &[TranscriptItemRecord]) -> (Vec<HandoffTurn>, i64)`
  - `pub fn is_runtime_switch_item(item: &TranscriptItemRecord) -> bool`
  - `pub fn is_session_boundary_item(item: &TranscriptItemRecord) -> bool`
  - `pub fn build_handoff_payload(input: &BuildHandoffInput<'_>) -> Option<PreparedHandoffPayload>`
  - `pub fn materialize_handoff_in_stage_dir(payload: &PreparedHandoffPayload, stage_dir: &Path) -> std::io::Result<(String, ManifestHandoffInfo)>`
  - `pub fn excerpt_head_tail_utf8(input: &str, max_bytes: usize) -> (String, bool)`

- [ ] **Step 1: 编写失败的 `session_handoff` 与 `execenv` 单元测试（TDD 红灯）**

在 `crates/zf-orchestrator/src/session_handoff.rs` 写入核心单元测试，覆盖：
1. `excerpt_head_tail_utf8` 对超长中文多字节字符截断绝不 panic 且严格 `<= max_bytes`；
2. `normalize_orchestrator_transcript` 正确跳过 `/clear` 边界之前条目、`runtime_switch` 分割线、`thinking`，保留正文、附件与 `work_entries`/`tool_calls`；
3. `normalize_subagent_transcript` 正确把 `tool_call` 与 `tool_result` 按 `call_id` 配对归并；
4. `build_handoff_payload` 在超预算长对话中强制保留首条原始需求 + 最新用户消息 + 最新助手回复 + 近期工具证据、按时间正序输出、总字节严格受控、`truncated == true` 且产出完整 `snapshot_markdown`；
5. 短对话 `truncated == false` 时 `snapshot_markdown` 为 `None`，`materialize_handoff_in_stage_dir` 不写磁盘文件；
6. `truncated == true` 时 `materialize_handoff_in_stage_dir` 原子写入 `<stage_dir>/handoff-transcript.md`（Unix `mode & 0o777 == 0o600`）并替换占位符为规范化绝对路径。

在 `crates/zf-orchestrator/src/execenv/mod.rs` 的测试模块追加 `exec_spec_builder_materializes_handoff_snapshot_and_records_manifest`，验证 `prepare_exec_env` 将交接块前置注入 `request.prompt`、在 `<stage_dir>/handoff-transcript.md` 写入 `0600` 快照、在 `context-manifest.json` 写出 `handoff` 对象，且 `drop(prep)` 后自动清理快照文件。

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test -p zf-orchestrator session_handoff`
Expected: FAIL（模块或函数未实现）

- [ ] **Step 3: 实现 `session_handoff.rs` 并接入 `execenv`**

实现要点：
- 预算常量：`HANDOFF_TOTAL_MAX_BYTES = 32 * 1024`，`STATE_HEADER_MAX_BYTES = 3 * 1024`，`TOOL_EVIDENCE_MAX_BYTES = 8 * 1024`，`SINGLE_MSG_MAX_BYTES = 8 * 1024`，`TOOL_INPUT_MAX_BYTES = 1024`，`TOOL_OUTPUT_MAX_BYTES = 2048`，`SNAPSHOT_TOOL_OUTPUT_MAX_BYTES = 64 * 1024`，`SNAPSHOT_TOTAL_MAX_BYTES = 4 * 1024 * 1024`。
- `build_handoff_payload`：
  1. 渲染安全隔离 Preamble + Closer；
  2. 渲染并按 `STATE_HEADER_MAX_BYTES` 截断结构化状态头；
  3. 逆序收集工具证据至 `TOOL_EVIDENCE_MAX_BYTES`；
  4. 计算正文剩余预算（总预算 - 外壳 - 状态头 - 工具证据 - 路径指引预留），优先级 0 锁定首条 `human` + 最新 `human` + 最新 `assistant`，优先级 1 逆序填入中间轮次；
  5. 将入选的正文与工具证据按 `(turn_index, block_order)` 排序还原时间正序；
  6. 若发生任意裁剪（漏选轮次、正文截断、工具截断），设置 `truncated = true`，生成完整可读 Markdown 快照并在内联模板末尾附带 `HANDOFF_SNAPSHOT_PATH_PLACEHOLDER` 只读路径指引。
- `materialize_handoff_in_stage_dir`：
  - 若 `payload.snapshot_markdown` 为 `Some(md)`，在 `stage_dir` 内写入临时文件 `handoff-transcript.md.tmp.<uid>`，Unix 下立即 `set_permissions(0o600)`，再原子 `rename` 到 `stage_dir.join("handoff-transcript.md")`，调用 `fs::canonicalize` 获取真实绝对路径并替换 `HANDOFF_SNAPSHOT_PATH_PLACEHOLDER`。
- 在 `crates/zf-orchestrator/src/execenv/mod.rs` 为 `ExecEnvSpec` 增加 `pub handoff: Option<PreparedHandoffPayload>`（所有已有构造点补 `handoff: None`），在 `exec_spec_builder.rs` 的 `prepare_exec_env` 中调用 `materialize_handoff_in_stage_dir` 并将最终交接块前置拼入 `request.prompt`、记录到 `ContextManifest.handoff`。

- [ ] **Step 4: 运行测试验证绿灯**

Run: `cargo test -p zf-orchestrator`
Expected: PASS（含全部既有 `execenv` 与新 `session_handoff` 单测，0 warnings）

- [ ] **Step 5: 提交 Task 3**

```bash
git add crates/zf-orchestrator/src/session_handoff.rs crates/zf-orchestrator/src/lib.rs crates/zf-orchestrator/src/execenv/mod.rs crates/zf-orchestrator/src/execenv/exec_spec_builder.rs crates/zf-orchestrator/src/orchestrator.rs
git commit -m "feat(orchestrator): 新增双轨交接引擎 session_handoff 并集成 execenv 快照落盘与审计"
```

---

### Task 4: 全链路接入（总编排 + 工作流节点 + 容错降级 + 审批/消息唤醒 + 原生恢复失败自动降级）

**Files:**
- Modify: `crates/zf-engine/src/engine.rs`（`update_node_agent` 与 `update_node_overrides` 改为通过 `self.store.stage_session_runtime_switch` 登记 `pending_handoff`；改 `agent_id` 时 `clear_all_handles = true`，仅改 `runtime_id`/`model_id` 时保留原句柄）
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`：
  - `ExecutionTarget` 新增 `handoff: Option<PreparedHandoffPayload>` 与 `scope_key: &'a str`（或由 `channel`/`node_key` 推导）；
  - `ensure_root_orchestrator_session`：检测到 `runtime_changed` 时不再透传旧 `vendor_session_id`；
  - `clear_orchestrator_session` 与 `revert_orchestrator_turn`：调用 `store.reset_session_runtime_epoch(flow_id, "_orchestrator")`；
  - 新增内部辅助 `prepare_scope_launch(...)`、`append_runtime_switch_divider(...)`、`build_orchestrator_state_header(...)`、`build_node_state_header(...)`、`commit_scope_turn(...)`；
  - 接入总编排 3 处入口：`chat_with_orchestrator_with_attachments`（含跨运行时选项清洗与 `/compact` 不误消费保护）、审批裁决唤醒（`L4139`）、子节点消息唤醒（`L5927`）；
  - 接入节点全入口：Loop `escalation_after` 调用 `reset_session_runtime_epoch`；重试循环内每次调用 `prepare_scope_launch`（`fallback_chain` 降级切换运行时传入 `HandoffReason::FallbackRetry` 与 `last_error`）；成功后调用 `commit_scope_turn`；
  - 在 `run_runtime_target` 内实现**同运行时原生 Resume 失败零副作用自动降级单次重试**（发射 `CapabilityDegraded("native_resume_failed_fallback_to_handoff")` + 记录 `dev_trace` `session_handoff` Span + 写降级分割线 + 重新调用一次 `run_runtime_target_once`）。

**Interfaces:**
- Consumes: Task 1 (`Store::*_session_runtime_*`), Task 2 (`session_binding::*`), Task 3 (`session_handoff::*`, `ExecEnvSpec.handoff`)
- Produces: 全链路无串用句柄、跨运行时双轨交接、幂等分割线落盘与原生失败单次降级能力

- [ ] **Step 1: 编写 `zf-engine` 节点改配绑定测试（TDD 红灯）**

在 `crates/zf-engine/src/engine.rs` 的测试模块增加单元测试 `update_node_overrides_stages_runtime_switch_and_preserves_old_handle`，验证：
- 仅修改 `runtime_id`（`claude-code → codex`）时，`session_runtime_bindings` 保留 `claude-code` 原句柄且写入 `pending_handoff(NodeConfigChanged)`；
- 修改 `agent_id` 时清空 `handles` 并写入 `pending_handoff(NodeConfigChanged)`。

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test -p zf-engine update_node_overrides_stages_runtime_switch_and_preserves_old_handle`
Expected: FAIL（`session_runtime_bindings` 中无记录）

- [ ] **Step 3: 更新 `crates/zf-engine/src/engine.rs` 节点改配逻辑**

在 `update_node_agent`（`L754-L765`）与 `update_node_overrides`（`L1041-L1052`）中：
- 记录修改前的 `(prev_agent, prev_runtime, prev_model, prev_session_id)`；
- 若 `prev_agent != cleaned_agent`：
  - 若节点已有历史或旧 `resume_session_id`，调用 `self.store.stage_session_runtime_switch(flow_id, node_key, prev_rt, prev_model, next_rt, next_model, HandoffReason::NodeConfigChanged, true)`；
  - 置 `node.resume_session_id = None`。
- 否则若 `prev_runtime != cleaned_runtime`：
  - 先确保旧句柄已登记在 `handles[prev_rt]`（若老会话尚未建绑定行且 `prev_session_id` 非空，一并迁入），再调用 `self.store.stage_session_runtime_switch(..., false)` 保留旧句柄；
  - 将 `node.resume_session_id` 同步为目标运行时已有有效句柄或 `None`（绝不留下旧运行时 ID）。

- [ ] **Step 4: 更新 `crates/zf-orchestrator/src/orchestrator.rs` 全链路与原生失败降级**

1. **提取 `run_runtime_target_once` 并由 `run_runtime_target` 包装单次降级**：
   - `run_runtime_target_once` 返回带副作用标记的结果（或错误体 `AttemptError { err: OrchestratorError, had_side_effects: bool, cancelled: bool }`）；
   - 当 `target.resume_session_id.is_some()` 且失败且 `!cancelled && !had_side_effects`：
     - 作废当前 `target.eff.runtime` 的原生句柄（同步清 `flows.orchestrator_session_id` / `node_instances.resume_session_id` / `agent_sessions.vendor_session_id`）；
     - 若本轮是 `/compact`，直接返回清晰错误提示不降级；
     - 否则记录 `dev_trace` Span（`span_kind = "session_handoff"`, `name = "native_resume_fallback"`），发射低噪状态增量，写入 `runtime_switch` 降级分割线（`reason = "native_resume_failed"`），用 `session_handoff` 重建双轨交接包，设置 `target.resume_session_id = None`、`target.handoff = rebuilt_handoff`，并再次调用 `run_runtime_target_once`（仅 1 次）。
   - 同时当 `target.handoff.is_some()` 时，写入 `dev_trace` `session_handoff` Span 记录交接模式、来源运行时、内联字节数、工具证据数与是否落盘快照。
2. **总编排三处入口统一调用 `prepare_scope_launch` + `commit_scope_turn`**：
   - `chat_with_orchestrator_with_attachments`：
     - 先查当前 `binding` 以判断是否切了运行时，并应用 `sanitize_cross_runtime_options`；
     - 先取 `latest_prior_transcript_id` 再追加 `human_rec`（注意：若需写 `runtime_switch` 分割线，在追加 `human_rec` **之前**写入并调用 `apply_mark_divider_written`，保证时间线顺序为「分割线 → 用户消息 → 助手回复」且重试严格幂等）；
     - 成功后以 `assistant_rec.id` 调用 `commit_scope_turn`。
   - 审批裁决唤醒（`L4139`）与子节点消息唤醒（`L5927`）：
     - 统一改用 `prepare_scope_launch`（不再手写裸 `latest_flow.orchestrator_session_id` 和 6 条 600 字截断）并在成功后调用 `commit_scope_turn`。
   - `clear_orchestrator_session` 与 `revert_orchestrator_turn` 均调用 `store.reset_session_runtime_epoch(flow_id, "_orchestrator")`。
3. **节点执行与容错 `fallback_chain` 统一调用 `prepare_scope_launch` + `commit_scope_turn`**：
   - `rework_count >= escalation_after` 调用 `store.reset_session_runtime_epoch(flow_id, &node_key)`；
   - 循环内每次执行调用 `prepare_scope_launch`（`fallback_used` 且刚发生跨运行时降级时传 `HandoffReason::FallbackRetry` 并把 `last_err` 写入状态头）；
   - 执行完成且落盘 `subagent` 轨迹后，取最新该节点轨迹 ID 调用 `commit_scope_turn`。

- [ ] **Step 5: 运行 `zf-engine` 与 `zf-orchestrator` 全量测试**

Run: `cargo test -p zf-engine -p zf-orchestrator`
Expected: PASS（全部既有测试与新增测试全绿，0 warnings）

- [ ] **Step 6: 提交 Task 4**

```bash
git add crates/zf-engine/src/engine.rs crates/zf-orchestrator/src/orchestrator.rs
git commit -m "feat(orchestrator): 打通总编排/节点/容错降级/审批唤醒跨运行时恢复与原生失败降级"
```

---

### Task 5: 双 Stub 运行时端到端集成测试（`cross_runtime_resume_e2e.rs`）

**Files:**
- Create: `crates/zf-orchestrator/tests/cross_runtime_resume_e2e.rs`

**Interfaces:**
- Consumes: `zf_orchestrator::OrchestratorService`、`zf_engine::WorkflowEngine`、`zf_host::ZeroFlowZpfHost`、`zf_contracts::zeroflow_runtime::adapter::*`
- Produces: 离线确定性 E2E 测试套件，完整验证跨运行时恢复全部关键路径与边界条件

- [ ] **Step 1: 编写双 Stub 运行时测试夹具与 6 个核心端到端用例**

创建 `crates/zf-orchestrator/tests/cross_runtime_resume_e2e.rs`，内置可观测的记录型多运行时测试插件（同时注册 `stub-a` 与 `stub-b`，每次 `execute` 记录收到的 `ExecRequest`：`runtime_id`、`resume_session_id`、`prompt`、`system_prompt`、`stage_dir/handoff-transcript.md` 是否存在，且支持按规则模拟“原生 resume 报错”、“带工具副作用后中途失败”、“首轮失败触发 fallback”）：

1. `orchestrator_cross_runtime_switch_handoff_and_no_time_travel_return`：
   - 第 1 轮在 `stub-a` 执行并绑定 `stub-a-sess-1`；
   - 第 2 轮切到 `stub-b`：断言 `stub-b` 收到的 `resume_session_id` 为 **`None`**（绝不串用 `stub-a-sess-1`）、`prompt` 包含交接块与第 1 轮对话内容、时间线写入 1 条 `runtime_switch` 分割线且排在用户消息之前；
   - 第 3 轮切回 `stub-a`：因 `stub-b` 已推进游标，断言 `stub-a` 收到的 `resume_session_id` 为 **`None`**（不发生时间倒流）且 `prompt` 携带 `stub-b` 的第 2 轮进展。
2. `orchestrator_bounce_back_after_failed_switch_reuses_native_handle`：
   - 第 1 轮在 `stub-a` 成功并绑定 `stub-a-sess-1`；
   - 第 2 轮切 `stub-b` 模拟启动失败：断言 `pending_handoff` 仍保留；
   - 第 3 轮切回 `stub-a`：断言 `stub-a` 直接复用 `resume_session_id = Some("stub-a-sess-1")`（无损切回）。
3. `node_fallback_chain_switches_runtime_with_prior_tool_evidence`：
   - 配置工作流 `fallback_chain: ["stub-b"]`、`max_auto_retries: 1`；
   - `stub-a` 执行节点先跑 1 次工具调用再报流错误；
   - 断言降级到 `stub-b` 重试时 `resume_session_id == None` 且 `prompt` 包含上一轮工具调用证据与失败原因，最终节点成功。
4. `native_resume_failure_zero_side_effect_auto_falls_back_to_handoff`：
   - 第 1 轮在 `stub-a` 建立 `stub-a-sess-1`；
   - 第 2 轮让 `stub-a` 在收到 `resume_session_id = Some("stub-a-sess-1")` 时立即失败（零工具调用零文本输出）；
   - 断言 `run_runtime_target` 自动作废旧句柄并用 `resume_session_id = None` + 历史交接包静默重试 1 次并成功绑定新会话 `stub-a-sess-2`。
5. `native_resume_failure_after_tool_side_effect_does_not_auto_replay`：
   - 第 2 轮在 `stub-a` 携带 `resume_session_id` 执行 1 次工具调用后才失败；
   - 断言**不**自动重跑（`stub-a` 总调用次数仅为 2，防止重复副作用）。
6. `clear_session_enforces_hard_boundary_across_runtimes`：
   - `stub-a` 跑 1 轮（含敏感标记词 `BEFORE_CLEAR_TOKEN`）→ `/clear` → 切 `stub-b` 发消息；
   - 断言 `stub-b` 收到的 `prompt` 不包含 `BEFORE_CLEAR_TOKEN` 且 `resume_session_id == None`。

- [ ] **Step 2: 运行 E2E 测试并确认全绿**

Run: `cargo test -p zf-orchestrator --test cross_runtime_resume_e2e`
Expected: PASS（6/6 全部通过）

- [ ] **Step 3: 提交 Task 5**

```bash
git add crates/zf-orchestrator/tests/cross_runtime_resume_e2e.rs
git commit -m "test(orchestrator): 补齐跨运行时会话恢复与原生失败降级端到端集成测试"
```

---

### Task 6: 编排工坊 Studio Copilot 跨运行时持久化与恢复（`zf-workbench::copilot`）

**Files:**
- Modify: `crates/zf-workbench/src/copilot.rs`（新增 `StudioCopilotRuntimeSwitchInfo`、`StudioCopilotHistoryEntry`、`<session_dir>/session-binding.json` 与 `history.jsonl` 持久化、复用 `zf_orchestrator::session_binding` + `session_handoff`、同运行时原生 resume 失败单次降级、`reset` 清理、以及单元测试）
- Modify: `crates/zf-workbench/src/service.rs`（`svc_studio_copilot_reset` 清理磁盘 `session-binding.json`、`history.jsonl` 与 `.zf-stage/handoff-transcript.md`）

**Interfaces:**
- Consumes: `zf_store::{HandoffReason, SessionRuntimeBindingRecord}`、`zf_orchestrator::session_binding::*`、`zf_orchestrator::session_handoff::*`
- Produces:
  - `pub struct StudioCopilotRuntimeSwitchInfo { pub from_runtime: String, pub from_model: Option<String>, pub to_runtime: String, pub to_model: Option<String>, pub reason: String, pub carried_context: bool }`
  - `StudioCopilotChatResponse.runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>`
  - `pub fn reset_studio_copilot_session_files(data_dir: &Path, session_id: &str)`

- [ ] **Step 1: 编写失败的 `copilot` 跨运行时恢复单元测试（TDD 红灯）**

在 `crates/zf-workbench/src/copilot.rs` 的 `#[cfg(test)] mod tests` 末尾追加 2 个测试：
1. `studio_copilot_binding_and_history_jsonl_cross_runtime_handoff_roundtrip`：写入 2 轮 `history.jsonl` 与 `claude-code` 绑定后，切换目标为 `codex`，验证 `prepare_copilot_launch_context` 返回 `resume_session_id == None`、双轨交接块包含历史讨论与当前 YAML 概况，且返回 `Some(StudioCopilotRuntimeSwitchInfo { from_runtime: "claude-code", to_runtime: "codex", .. })`；未消费切回 `claude-code` 时直接返回原 `vendor_session_id`；
2. `studio_copilot_reset_cleans_binding_history_and_snapshot`：调用 `reset_studio_copilot_session_files` 后确认 `session-binding.json`、`history.jsonl` 与 `.zf-stage/handoff-transcript.md` 全部清除。

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test -p zf-workbench studio_copilot_binding_and_history_jsonl_cross_runtime_handoff_roundtrip`
Expected: FAIL（未定义相关类型与函数）

- [ ] **Step 3: 实现 `copilot.rs` 与 `service.rs` 改动**

1. 在 `StudioCopilotChatResponse` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub runtime_switch: Option<StudioCopilotRuntimeSwitchInfo>`；
2. 实现 `<session_dir>/session-binding.json`（POSIX `0o600` 原子写入）与 `<session_dir>/history.jsonl` 读写辅助；
3. 实现 `prepare_copilot_launch_context`：加载绑定与历史 → 调用 `resolve_session_launch` → 若命中 `CrossRuntimeHandoff` 则调用 `build_handoff_payload` + `materialize_handoff_in_stage_dir`（写入 `<session_dir>/.zf-stage/handoff-transcript.md`）并生成 `StudioCopilotRuntimeSwitchInfo`；
4. 在 `run_studio_copilot_chat` 中：
   - 若携带 `resume_session_id` 且执行失败且零工具调用零输出且未取消，作废失效句柄并用交接上下文重试 1 次（仍失败再降级确定性引擎）；
   - 轮次完成后追加 `history.jsonl` 并调用 `apply_commit_session_turn` 落盘 `session-binding.json`；
5. 在 `svc_studio_copilot_reset`（`crates/zf-workbench/src/service.rs:6519`）调用 `crate::copilot::reset_studio_copilot_session_files(&self.data_dir, session_id)`。

- [ ] **Step 4: 运行 `zf-workbench` 测试与 `zeroflow-desktop` 编译校验**

Run: `cargo test -p zf-workbench && cargo check -p zeroflow-desktop`
Expected: PASS（0 errors, 0 warnings）

- [ ] **Step 5: 提交 Task 6**

```bash
git add crates/zf-workbench/src/copilot.rs crates/zf-workbench/src/service.rs
git commit -m "feat(workbench): Studio Copilot 接入持久化绑定与跨运行时双轨会话恢复"
```

---

### Task 7: 桌面端时间线切换分割线 UI、文案更新与全仓实景验收

**Files:**
- Modify: `apps/desktop/src/types.ts`（`StudioCopilotChatResponse` 新增 `runtime_switch?: RuntimeSwitchMeta | null`，导出 `RuntimeSwitchMeta`）
- Modify: `apps/desktop/src/components/chat/chatTypes.ts`（`ChatTurn` 与 `parseTranscriptItem` 解析 `meta.runtime_switch`，绝不误标为 `session_boundary`）
- Modify: `apps/desktop/src/components/chat/timelineLogic.ts`（`TimelineTurn` 透传 `runtime_switch`）
- Modify: `apps/desktop/src/components/chat/MessagesTimeline.tsx`（渲染 `.zf-tl-runtime-switch-divider`，复用 `RuntimeBrandIcon` 与 `lucide-react` `ArrowRight`，按切换原因展示中文悬浮提示）
- Modify: `apps/desktop/src/styles/layout.css`（新增 `.zf-tl-runtime-switch-divider` 样式，严格遵循 `--zf-*` 令牌、≥ `11px` 字号、`4px` 栅格、零硬编码色值、零发光）
- Modify: `apps/desktop/src/components/studio/StudioCopilotDrawer.tsx`（收到 `res.runtime_switch` 时在本轮人类消息之前插入分割线消息项）
- Modify: `apps/desktop/src/components/flow/FlowTopologyGraph.tsx`（更新 `L1895` 节点改配提示文案）
- Modify: `apps/desktop/src/preview/mockBackend.ts`（补充一条 `runtime_switch` 样例记录便于 `http://localhost:1420` 预览验收）

**Interfaces:**
- Consumes: 后端 `transcript_items.metadata_json.runtime_switch` 与 `StudioCopilotChatResponse.runtime_switch`
- Produces:
  - `export interface RuntimeSwitchMeta { from_runtime: string; from_model?: string | null; to_runtime: string; to_model?: string | null; reason: string; carried_context?: boolean; }`

- [ ] **Step 1: 扩展前端类型与时间线解析**

1. 在 `apps/desktop/src/types.ts` 导出 `RuntimeSwitchMeta` 并加到 `StudioCopilotChatResponse`；
2. 在 `apps/desktop/src/components/chat/chatTypes.ts` 解析 `meta.runtime_switch`（注意保持 `session_boundary: Boolean(meta.session_boundary)`，绝不因 `runtime_switch` 截断会话边界）；
3. 在 `apps/desktop/src/components/chat/timelineLogic.ts` 透传 `runtime_switch` 字段。

- [ ] **Step 2: 实现克制的 `.zf-tl-runtime-switch-divider` 渲染与样式**

1. 在 `apps/desktop/src/components/chat/MessagesTimeline.tsx`（`if (t.session_boundary)` 之后）增加 `if (t.runtime_switch)` 分支：
   - 依据 `reason` 映射中文悬浮提示：`manual_switch` →「手动切换运行时」、`node_config_changed` →「节点配置变更」、`fallback_retry` →「容错链路自动降级」、`native_resume_failed` →「原生会话已失效，自动降级重建」、`legacy_session_migrated` →「历史会话安全迁移」；
   - 同运行时原生降级显示 `[RuntimeBrandIcon] 运行时 · 原会话已失效，已自动携带历史上下文重建`；
   - 跨运行时切换显示 `[RuntimeBrandIcon] 旧运行时 · 模型` `<ArrowRight size={11} strokeWidth={1.5} />` `[RuntimeBrandIcon] 新运行时 · 模型` + `已携带历史上下文`。
2. 在 `apps/desktop/src/styles/layout.css` 紧邻 `.zf-tl-session-divider` 新增 `.zf-tl-runtime-switch-divider` 样式，全部使用 `var(--zf-border-subtle)`、`var(--zf-bg-elevated)`、`var(--zf-text-secondary)`、`var(--zf-text-muted)`、`var(--zf-text-2xs)`（`11px`），无硬编码色值与发光。
3. 更新 `StudioCopilotDrawer.tsx`（在 `setMessages` 中若 `res.runtime_switch` 存在则将该分割线插入到刚追加的 `human` 消息之前）与 `FlowTopologyGraph.tsx` 提示文案，并在 `mockBackend.ts` 编排轨迹中增加一条跨运行时切换样例以便预览验收。

- [ ] **Step 3: 执行全仓静态检查、测试与构建**

Run:
```bash
cargo test -p zf-store -p zf-engine -p zf-orchestrator -p zf-workbench && cargo check -p zeroflow-desktop && (cd apps/desktop && npx tsc --noEmit && npm run build)
```
Expected: 全部 0 errors、0 warnings，所有测试 PASS。

- [ ] **Step 4: 启动预览服务器并用浏览器实景核查（`http://localhost:1420`）**

按 `AGENTS.md` 第八节验收清单：
1. 在桌面端预览模式核查暗色与亮色双模式下 `.zf-tl-runtime-switch-divider` 对比度、图标对齐、文字截断与悬浮提示；
2. 核查控制台零未捕获 JS / React 错误；
3. 核查未引入低于 `11px` 的字号、硬编码色值或 `transition: all`。

- [ ] **Step 5: 提交 Task 7（严禁暂存无关的 `App.tsx`）**

```bash
git status -s
git add apps/desktop/src/types.ts apps/desktop/src/components/chat/chatTypes.ts apps/desktop/src/components/chat/timelineLogic.ts apps/desktop/src/components/chat/MessagesTimeline.tsx apps/desktop/src/styles/layout.css apps/desktop/src/components/studio/StudioCopilotDrawer.tsx apps/desktop/src/components/flow/FlowTopologyGraph.tsx apps/desktop/src/preview/mockBackend.ts
git commit -m "feat(desktop): 新增跨运行时切换时间线分割线与 Studio Copilot 同步展示"
```
