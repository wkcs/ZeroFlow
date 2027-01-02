//! 多运行时适配 v3（Phase 3A）存储层单元测试：向后兼容迁移、句柄扩展状态、原生检查点与 `turn_diffs`。

use std::collections::BTreeMap;

use rusqlite::params;

use crate::runtime_v3_store::{
    RuntimeHandleV3Patch, StagedRewindState, StoredContextUsage, StoredNativeCheckpoint,
    TurnDiffRecord,
};
use crate::store::{
    HandoffReason, NewTranscriptItem, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store,
    StoreError,
};

#[test]
fn legacy_session_runtime_binding_json_deserializes_with_default_v3_fields() {
    // 1. 直接反序列化不含 Phase 3A 新字段的旧版 RuntimeHandleEntry JSON
    let legacy_json = r#"{
        "vendor_session_id": "claude-legacy-01",
        "synced_transcript_id": 42,
        "model_id": "claude-sonnet-4-6",
        "bound_at": "2027-01-01T00:00:00Z",
        "last_input_tokens": 12000,
        "account_fingerprint": "acct-fp-1",
        "agent_id": "orch-1"
    }"#;
    let entry: RuntimeHandleEntry =
        serde_json::from_str(legacy_json).expect("旧版 RuntimeHandleEntry JSON 应无损反序列化");
    assert_eq!(entry.vendor_session_id, "claude-legacy-01");
    assert_eq!(entry.synced_transcript_id, 42);
    assert_eq!(entry.context_usage, None);
    assert_eq!(entry.auto_compaction_enabled, None);
    assert_eq!(entry.queue_steering_mode, None);
    assert_eq!(entry.queue_followup_mode, None);
    assert_eq!(entry.staged_rewind, None);

    // 所有新字段为 None 时，重新序列化不应写入冗余 null 键
    let reserialized = serde_json::to_value(&entry).unwrap();
    let obj = reserialized.as_object().unwrap();
    assert!(!obj.contains_key("context_usage"));
    assert!(!obj.contains_key("auto_compaction_enabled"));
    assert!(!obj.contains_key("queue_steering_mode"));
    assert!(!obj.contains_key("queue_followup_mode"));
    assert!(!obj.contains_key("staged_rewind"));

    // 2. 通过 SQLite 中预埋的旧版 handles_json 经 Store 读取，验证端到端向前兼容
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f-legacy-handle");
    {
        let conn = store.conn.lock().unwrap();
        let handles_map_json = format!(r#"{{"claude-code":{legacy_json}}}"#);
        conn.execute(
            "INSERT INTO session_runtime_bindings (
                flow_id, scope_key, active_runtime_id, active_model_id,
                context_epoch, handles_json, pending_handoff_json, updated_at
             ) VALUES ('f-legacy-handle', '_orchestrator', 'claude-code', 'claude-sonnet-4-6', 1, ?1, NULL, '2027-01-01T00:00:00Z')",
            params![handles_map_json],
        )
        .unwrap();
    }

    let binding = store
        .get_session_runtime_binding("f-legacy-handle", "_orchestrator")
        .unwrap()
        .expect("应成功读取旧版会话绑定");
    let loaded = binding.handles.get("claude-code").unwrap();
    assert_eq!(loaded.context_usage, None);
    assert_eq!(loaded.auto_compaction_enabled, None);
    assert_eq!(loaded.queue_steering_mode, None);
    assert_eq!(loaded.queue_followup_mode, None);
    assert_eq!(loaded.staged_rewind, None);

    // 3. 验证 update_runtime_handle_v3_state 局部补丁更新与显式清空语义
    let usage = StoredContextUsage {
        used_tokens: 68_500,
        context_window: 200_000,
        auto_compact_window: Some(160_000),
        cache_read_tokens: 32_000,
        cache_write_tokens: 4_500,
        breakdown_json: Some(r#"{"system":4000,"messages":64500}"#.into()),
        updated_at: "2027-01-01T00:05:00Z".into(),
    };
    let staged = StagedRewindState {
        target_transcript_id: 35,
        checkpoint_id: "msg-uuid-35".into(),
        revert_files: true,
        staged_at: "2027-01-01T00:06:00Z".into(),
    };
    let updated = store
        .update_runtime_handle_v3_state(
            "f-legacy-handle",
            "_orchestrator",
            "claude-code",
            &RuntimeHandleV3Patch {
                context_usage: Some(Some(usage.clone())),
                auto_compaction_enabled: Some(Some(true)),
                queue_steering_mode: Some(Some("one_at_a_time".into())),
                queue_followup_mode: Some(Some("all".into())),
                staged_rewind: Some(Some(staged.clone())),
            },
        )
        .unwrap()
        .expect("已存在句柄应返回更新后的记录");
    assert_eq!(updated.context_usage.as_ref(), Some(&usage));
    assert_eq!(updated.last_input_tokens, Some(68_500));
    assert_eq!(updated.auto_compaction_enabled, Some(true));
    assert_eq!(updated.queue_steering_mode.as_deref(), Some("one_at_a_time"));
    assert_eq!(updated.queue_followup_mode.as_deref(), Some("all"));
    assert_eq!(updated.staged_rewind.as_ref(), Some(&staged));

    // 仅清空 staged_rewind，其余字段保持不变
    let after_clear = store
        .update_runtime_handle_v3_state(
            "f-legacy-handle",
            "_orchestrator",
            "claude-code",
            &RuntimeHandleV3Patch {
                staged_rewind: Some(None),
                ..Default::default()
            },
        )
        .unwrap()
        .expect("局部清空应返回更新后的记录");
    assert_eq!(after_clear.staged_rewind, None);
    assert_eq!(after_clear.context_usage.as_ref(), Some(&usage));
    assert_eq!(after_clear.auto_compaction_enabled, Some(true));
    assert_eq!(
        after_clear.queue_steering_mode.as_deref(),
        Some("one_at_a_time")
    );
    assert_eq!(after_clear.queue_followup_mode.as_deref(), Some("all"));

    // 不存在的 runtime_id 或 flow_id 返回 Ok(None) 且不报错
    assert_eq!(
        store
            .update_runtime_handle_v3_state(
                "f-legacy-handle",
                "_orchestrator",
                "codex",
                &RuntimeHandleV3Patch {
                    auto_compaction_enabled: Some(Some(false)),
                    ..Default::default()
                },
            )
            .unwrap(),
        None
    );
}

#[test]
fn idempotent_migration_creates_turn_diffs_table_on_legacy_db() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_pre_p3a.db");

    // 构造不含 turn_diffs 表与新版 flows 列的存量老库
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE workspaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL UNIQUE,
                default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                max_concurrency INTEGER NOT NULL DEFAULT 3,
                created_at TEXT NOT NULL
            );
            CREATE TABLE flows (
                flow_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL,
                workflow_id TEXT NOT NULL,
                workflow_name TEXT NOT NULL,
                workflow_version TEXT NOT NULL,
                status TEXT NOT NULL,
                workflow_yaml TEXT NOT NULL,
                inputs_json TEXT NOT NULL,
                orchestrator_session_id TEXT,
                active_node_key TEXT,
                total_reworks INTEGER NOT NULL DEFAULT 0,
                total_human_turns INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            INSERT INTO workspaces VALUES ('ws1', 'w', '/tmp/w', 'claude-code', 3, '2027-01-01T00:00:00Z');
            INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
            VALUES ('f-old', 'ws1', 'zeroflow:plain-chat', 'chat', '1', 'running', '', '{}', '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z');",
        )
        .unwrap();
    }

    // 连续打开两次确认幂等建表与索引不报错
    let first = Store::open(&db_path).unwrap();
    drop(first);
    let store = Store::open(&db_path).unwrap();

    // 校验表与索引均已就绪
    {
        let conn = store.conn.lock().unwrap();
        let idx_exists: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'idx_turn_diffs_flow_scope'",
                [],
                |row| row.get(0),
            )
            .ok();
        assert_eq!(idx_exists.as_deref(), Some("idx_turn_diffs_flow_scope"));
    }

    let diff = TurnDiffRecord {
        flow_id: "f-old".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-1".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff --git a/a.rs b/a.rs\n+fn hi() {}\n".into()),
        files_json: r#"[{"path":"a.rs","status":"modified","additions":1,"deletions":0}]"#.into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:01:00Z".into(),
    };
    store.upsert_turn_diff(&diff).unwrap();
    let list = store.list_turn_diffs("f-old", Some("_orchestrator")).unwrap();
    assert_eq!(list, vec![diff]);
}

#[test]
fn turn_diffs_upsert_list_and_cleanup_on_flow_delete() {
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f1");
    store.seed_flow_for_test("ws1", "f2");
    store.seed_flow_for_test("ws2", "f3");

    // 乱序写入多条 diff（混合 Z 与 +00:00 时区格式），验证升序查询与幂等覆盖
    let t2 = TurnDiffRecord {
        flow_id: "f1".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-2".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff-2-v1".into()),
        files_json: r#"[{"path":"b.rs","status":"added","additions":5,"deletions":0}]"#.into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:02+00:00".into(),
    };
    let t1 = TurnDiffRecord {
        flow_id: "f1".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-1".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff-1".into()),
        files_json: r#"[{"path":"a.rs","status":"modified","additions":2,"deletions":1}]"#.into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:01Z".into(),
    };
    let t3 = TurnDiffRecord {
        flow_id: "f1".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-3".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff-3".into()),
        files_json: "[]".into(),
        is_cumulative: true,
        updated_at: "2027-01-01T00:00:03Z".into(),
    };
    let other_scope = TurnDiffRecord {
        flow_id: "f1".into(),
        scope_key: "node:build".into(),
        turn_id: "turn-1".into(),
        runtime_id: "grok-build".into(),
        unified_diff: None,
        files_json: r#"[{"path":"c.rs","status":"added","additions":1,"deletions":0}]"#.into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:01Z".into(),
    };
    let f2_diff = TurnDiffRecord {
        flow_id: "f2".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-1".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("f2-diff".into()),
        files_json: "[]".into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:01Z".into(),
    };
    let f3_diff = TurnDiffRecord {
        flow_id: "f3".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-1".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("f3-diff".into()),
        files_json: "[]".into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:01Z".into(),
    };

    store.upsert_turn_diff(&t2).unwrap();
    store.upsert_turn_diff(&t1).unwrap();
    store.upsert_turn_diff(&t3).unwrap();
    store.upsert_turn_diff(&other_scope).unwrap();
    store.upsert_turn_diff(&f2_diff).unwrap();
    store.upsert_turn_diff(&f3_diff).unwrap();

    // 同主键 (flow_id, scope_key, turn_id) 幂等覆盖
    let t2_updated = TurnDiffRecord {
        unified_diff: Some("diff-2-v2".into()),
        ..t2.clone()
    };
    store.upsert_turn_diff(&t2_updated).unwrap();

    // 非法 JSON files_json 必须被拒绝
    let bad_diff = TurnDiffRecord {
        files_json: "{not-an-array}".into(),
        ..t1.clone()
    };
    assert!(matches!(
        store.upsert_turn_diff(&bad_diff),
        Err(StoreError::Serde(_))
    ));

    // 按时间升序查询并验证覆盖结果
    let orch_diffs = store.list_turn_diffs("f1", Some("_orchestrator")).unwrap();
    let ids: Vec<&str> = orch_diffs.iter().map(|d| d.turn_id.as_str()).collect();
    assert_eq!(ids, vec!["turn-1", "turn-2", "turn-3"]);
    assert_eq!(orch_diffs[1].unified_diff.as_deref(), Some("diff-2-v2"));
    assert!(orch_diffs[2].is_cumulative);

    // 传入 None 查全 flow 下所有 scope
    assert_eq!(store.list_turn_diffs("f1", None).unwrap().len(), 4);

    // 回退清理 1：空列表与空白项返回 0；按 turn_ids 精准删除 turn-3（含重复项去重），保留 turn-1/turn-2 及其他 scope
    assert_eq!(
        store
            .delete_turn_diffs_by_turn_ids("f1", "_orchestrator", &["   ".into()])
            .unwrap(),
        0
    );
    let deleted = store
        .delete_turn_diffs_by_turn_ids("f1", "_orchestrator", &["turn-3".into(), "turn-3".into()])
        .unwrap();
    assert_eq!(deleted, 1);
    let ids_after_by_id: Vec<String> = store
        .list_turn_diffs("f1", Some("_orchestrator"))
        .unwrap()
        .into_iter()
        .map(|d| d.turn_id)
        .collect();
    assert_eq!(ids_after_by_id, vec!["turn-1", "turn-2"]);

    // 回退清理 2：按时间戳清理 >= 2027-01-01T00:00:02Z（应命中 +00:00 写法的 turn-2 并保留 turn-1）
    let deleted_since = store
        .delete_turn_diffs_since_timestamp("f1", "_orchestrator", "2027-01-01T00:00:02Z")
        .unwrap();
    assert_eq!(deleted_since, 1);
    let remaining: Vec<String> = store
        .list_turn_diffs("f1", Some("_orchestrator"))
        .unwrap()
        .into_iter()
        .map(|d| d.turn_id)
        .collect();
    assert_eq!(remaining, vec!["turn-1"]);

    // 会话清空（reset_session_runtime_epoch）应仅清理当前 scope，不伤及 node:build
    store
        .reset_session_runtime_epoch("f1", "_orchestrator")
        .unwrap();
    assert!(store
        .list_turn_diffs("f1", Some("_orchestrator"))
        .unwrap()
        .is_empty());
    assert_eq!(
        store.list_turn_diffs("f1", Some("node:build")).unwrap().len(),
        1
    );

    // 删除 Flow 应联动清理该 flow 剩余的 turn_diffs，不伤及 f2
    store.delete_flow("f1").unwrap();
    assert!(store.list_turn_diffs("f1", None).unwrap().is_empty());
    assert_eq!(store.list_turn_diffs("f2", None).unwrap().len(), 1);

    // 删除 Workspace 应联动清理该 workspace 下 flow 的 turn_diffs，不伤及 f2
    store.delete_workspace("ws2").unwrap();
    assert!(store.list_turn_diffs("f3", None).unwrap().is_empty());
    assert_eq!(store.list_turn_diffs("f2", None).unwrap().len(), 1);

    // delete_turn_diffs_for_flow 显式清理
    let cleared = store.delete_turn_diffs_for_flow("f2").unwrap();
    assert_eq!(cleared, 1);
    assert!(store.list_turn_diffs("f2", None).unwrap().is_empty());
}

#[test]
fn transcript_native_checkpoint_roundtrip_preserves_other_metadata() {
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f-cp");

    let t1_id = store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "f-cp",
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("claude-code"),
            model_id: Some("claude-sonnet-4-6"),
            content: "请重构模块 A",
            metadata: serde_json::json!({
                "attachments": [{"name": "spec.md", "size_bytes": 128}],
                "prompt_trace": {"assembled": true, "tokens": 512}
            }),
        })
        .unwrap()
        .id;

    let t2_id = store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "f-cp",
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("agy"),
            model_id: None,
            content: "继续优化测试",
            metadata: serde_json::json!({
                "attachments": []
            }),
        })
        .unwrap()
        .id;

    let sub_id = store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "f-cp",
            channel: "subagent:sub-1",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("codex"),
            model_id: None,
            content: "子代理任务",
            metadata: serde_json::json!({}),
        })
        .unwrap()
        .id;

    let cp1 = StoredNativeCheckpoint {
        runtime_id: "claude-code".into(),
        checkpoint_id: "uuid-u1".into(),
        turn_id: "turn-1".into(),
        user_message_id: Some("uuid-u1".into()),
        fingerprint: None,
        occurrence: None,
        includes_files: true,
    };
    let cp2 = StoredNativeCheckpoint {
        runtime_id: "agy".into(),
        checkpoint_id: "agy-msg-2".into(),
        turn_id: "turn-2".into(),
        user_message_id: None,
        fingerprint: Some("sha256:abcd".into()),
        occurrence: Some(2),
        includes_files: false,
    };
    let cp_sub = StoredNativeCheckpoint {
        runtime_id: "codex".into(),
        checkpoint_id: "codex-turn-s1".into(),
        turn_id: "codex-turn-s1".into(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };

    store.set_transcript_native_checkpoint(t1_id, &cp1).unwrap();
    store.set_transcript_native_checkpoint(t2_id, &cp2).unwrap();
    store
        .set_transcript_native_checkpoint(sub_id, &cp_sub)
        .unwrap();

    // 验证单条 roundtrip、二次幂等覆盖与既有 metadata 字段完整保留
    assert_eq!(
        store.get_transcript_native_checkpoint(t1_id).unwrap(),
        Some(cp1.clone())
    );
    let cp1_updated = StoredNativeCheckpoint {
        checkpoint_id: "uuid-u1-rev2".into(),
        ..cp1.clone()
    };
    store
        .set_transcript_native_checkpoint(t1_id, &cp1_updated)
        .unwrap();
    assert_eq!(
        store.get_transcript_native_checkpoint(t1_id).unwrap(),
        Some(cp1_updated.clone())
    );
    let item1 = store.get_transcript_item(t1_id).unwrap();
    let meta1: serde_json::Value = serde_json::from_str(&item1.metadata_json).unwrap();
    assert_eq!(meta1["attachments"][0]["name"], "spec.md");
    assert_eq!(meta1["prompt_trace"]["assembled"], true);
    assert_eq!(meta1["prompt_trace"]["tokens"], 512);

    // 注入损坏的 native_checkpoint 项，验证 list_transcript_checkpoint_map 容错跳过坏行
    let bad_cp_id = store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "f-cp",
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "assistant",
            runtime_id: Some("claude-code"),
            model_id: None,
            content: "损坏锚点行",
            metadata: serde_json::json!({ "native_checkpoint": "corrupted" }),
        })
        .unwrap()
        .id;
    assert_eq!(
        store.get_transcript_native_checkpoint(bad_cp_id).unwrap(),
        None
    );

    // 验证 list_transcript_checkpoint_map 按通道精准返回
    let orch_map = store
        .list_transcript_checkpoint_map("f-cp", Some("orchestrator"))
        .unwrap();
    assert_eq!(orch_map.len(), 2);
    assert_eq!(orch_map.get(&t1_id), Some(&cp1_updated));
    assert_eq!(orch_map.get(&t2_id), Some(&cp2));
    assert!(!orch_map.contains_key(&sub_id));
    assert!(!orch_map.contains_key(&bad_cp_id));

    let all_map = store.list_transcript_checkpoint_map("f-cp", None).unwrap();
    assert_eq!(all_map.len(), 3);
    assert_eq!(all_map.get(&sub_id), Some(&cp_sub));

    // 不存在的 transcript_id 必须拒绝写入且 get 返回 Ok(None)
    assert!(matches!(
        store.set_transcript_native_checkpoint(999_999, &cp1),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        store.get_transcript_native_checkpoint(999_999).unwrap(),
        None
    );

    // 非 JSON 对象及非法 JSON metadata_json 均必须干净拒绝且不破坏原值
    let non_obj_id = store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "f-cp",
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "system",
            runtime_id: None,
            model_id: None,
            content: "非对象元数据行",
            metadata: serde_json::json!(["keep-me"]),
        })
        .unwrap()
        .id;
    assert!(matches!(
        store.set_transcript_native_checkpoint(non_obj_id, &cp1),
        Err(StoreError::Serde(_))
    ));
    assert_eq!(
        store.get_transcript_item(non_obj_id).unwrap().metadata_json,
        r#"["keep-me"]"#
    );
    {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE transcript_items SET metadata_json = '{broken' WHERE id = ?1",
            params![non_obj_id],
        )
        .unwrap();
    }
    assert!(matches!(
        store.set_transcript_native_checkpoint(non_obj_id, &cp1),
        Err(StoreError::Serde(_))
    ));
    assert_eq!(
        store.get_transcript_item(non_obj_id).unwrap().metadata_json,
        "{broken"
    );

    // 回退删除 transcript 后，对应 checkpoint 自动一致清理
    store
        .delete_transcript_items_from("f-cp", "orchestrator", t2_id)
        .unwrap();
    let after_rewind = store
        .list_transcript_checkpoint_map("f-cp", Some("orchestrator"))
        .unwrap();
    assert_eq!(after_rewind.len(), 1);
    assert_eq!(after_rewind.get(&t1_id), Some(&cp1_updated));
}

#[test]
fn delete_session_runtime_binding_cleans_scope_turn_diffs() {
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f-bind-clean");

    let rec = SessionRuntimeBindingRecord {
        flow_id: "f-bind-clean".into(),
        scope_key: "_orchestrator".into(),
        active_runtime_id: Some("codex".into()),
        active_model_id: None,
        context_epoch: 1,
        handles: BTreeMap::new(),
        pending_handoff: None,
        updated_at: "2027-01-01T00:00:00Z".into(),
    };
    store.upsert_session_runtime_binding(&rec).unwrap();
    store
        .upsert_turn_diff(&TurnDiffRecord {
            flow_id: "f-bind-clean".into(),
            scope_key: "_orchestrator".into(),
            turn_id: "turn-1".into(),
            runtime_id: "codex".into(),
            unified_diff: Some("d1".into()),
            files_json: "[]".into(),
            is_cumulative: false,
            updated_at: "2027-01-01T00:00:01Z".into(),
        })
        .unwrap();
    store
        .upsert_turn_diff(&TurnDiffRecord {
            flow_id: "f-bind-clean".into(),
            scope_key: "node:verify".into(),
            turn_id: "turn-1".into(),
            runtime_id: "codex".into(),
            unified_diff: Some("d2".into()),
            files_json: "[]".into(),
            is_cumulative: false,
            updated_at: "2027-01-01T00:00:01Z".into(),
        })
        .unwrap();

    store
        .delete_session_runtime_binding("f-bind-clean", "_orchestrator")
        .unwrap();
    assert!(store
        .list_turn_diffs("f-bind-clean", Some("_orchestrator"))
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .list_turn_diffs("f-bind-clean", Some("node:verify"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn stage_session_runtime_switch_preserves_existing_turn_diffs() {
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f-switch");

    let d1 = TurnDiffRecord {
        flow_id: "f-switch".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-1".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff-1".into()),
        files_json: r#"[{"path":"src/lib.rs","status":"modified","additions":3,"deletions":1}]"#
            .into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:01Z".into(),
    };
    let d2 = TurnDiffRecord {
        flow_id: "f-switch".into(),
        scope_key: "_orchestrator".into(),
        turn_id: "turn-2".into(),
        runtime_id: "codex".into(),
        unified_diff: Some("diff-2".into()),
        files_json: "[]".into(),
        is_cumulative: false,
        updated_at: "2027-01-01T00:00:02Z".into(),
    };
    store.upsert_turn_diff(&d1).unwrap();
    store.upsert_turn_diff(&d2).unwrap();

    // 无论是否清空旧句柄，切换运行时均不得销毁历史 turn_diffs
    store
        .stage_session_runtime_switch(
            "f-switch",
            "_orchestrator",
            "codex",
            Some("gpt-5.4"),
            "claude-code",
            Some("claude-sonnet-4-6"),
            HandoffReason::ManualSwitch,
            false,
        )
        .unwrap();
    assert_eq!(
        store
            .list_turn_diffs("f-switch", Some("_orchestrator"))
            .unwrap(),
        vec![d1.clone(), d2.clone()]
    );

    store
        .stage_session_runtime_switch(
            "f-switch",
            "_orchestrator",
            "claude-code",
            Some("claude-sonnet-4-6"),
            "pi",
            None,
            HandoffReason::NodeConfigChanged,
            true,
        )
        .unwrap();
    assert_eq!(
        store
            .list_turn_diffs("f-switch", Some("_orchestrator"))
            .unwrap(),
        vec![d1, d2]
    );
}

#[test]
fn list_turn_diffs_uses_strict_total_order_with_mixed_valid_and_invalid_timestamps() {
    let store = Store::open_in_memory().unwrap();
    store.seed_flow_for_test("ws1", "f-sort");

    // 构造在朴素混排比较下会破坏传递性的多时区 + 非法时间字符串组合
    let cases = [
        ("t-invalid-b", "2027-01-01T00:00:00-not-rfc"),
        ("t-utc-z", "2027-01-01T00:00:00Z"),
        ("t-invalid-a", "2027-01-01T00:00:00"),
        ("t-utc-plus0", "2027-01-01T00:00:00+00:00"),
        ("t-earlier-tz", "2027-01-01T00:00:00+02:00"), // UTC 为 2026-12-31T22:00:00Z，最早
        ("t-later-tz", "2027-01-01T00:00:00-02:00"),   // UTC 为 2027-01-01T02:00:00Z，最晚合法
        ("t-garbage", "not-a-timestamp"),
    ];
    for (turn_id, ts) in cases {
        store
            .upsert_turn_diff(&TurnDiffRecord {
                flow_id: "f-sort".into(),
                scope_key: "_orchestrator".into(),
                turn_id: turn_id.into(),
                runtime_id: "codex".into(),
                unified_diff: None,
                files_json: "[]".into(),
                is_cumulative: false,
                updated_at: ts.into(),
            })
            .unwrap();
    }

    let listed = store
        .list_turn_diffs("f-sort", Some("_orchestrator"))
        .unwrap();
    let ordered_ids: Vec<&str> = listed.iter().map(|d| d.turn_id.as_str()).collect();
    assert_eq!(
        ordered_ids,
        vec![
            "t-earlier-tz",
            "t-utc-plus0", // 与 t-utc-z 同 UTC 瞬间，字面 '+' < 'Z'
            "t-utc-z",
            "t-later-tz",
            "t-invalid-a", // 非法串排在所有合法 RFC3339 之后并按字面升序
            "t-invalid-b",
            "t-garbage",
        ]
    );
}
