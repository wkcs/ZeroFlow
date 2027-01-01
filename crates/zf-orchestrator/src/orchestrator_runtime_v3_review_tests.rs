//! `orchestrator_runtime_v3` 二期终审回归测试：模型偏好隔离、空值删除哨兵与活会话原生斜杠命令可见性。

use super::*;

#[tokio::test]
async fn update_flow_runtime_options_skips_pref_copy_on_model_only_and_filters_empty_wit_sentinels()
{
    let (_dir, _cleanup, orch, flow_id, state, event_tx, turn_started, _, _, _) =
        setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;
    let store = orch.engine().store();

    // 预置旧模型偏好与会话状态：high + fast_mode=true
    let mut init_extra = BTreeMap::new();
    init_extra.insert("fast_mode".into(), "true".into());
    store
        .update_flow_runtime_options_full(
            &flow_id,
            Some("default"),
            Some("default"),
            Some("high"),
            Some(&init_extra),
        )
        .unwrap();

    // 启动热会话以观察 wit_patch 实际透传内容
    let orch_turn = orch.clone();
    let fid = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_turn
            .chat_with_plain_runtime(&fid, "测试选项补丁", &[], Some("scripted-v3"), None, None, None)
            .await
    });
    turn_started.notified().await;

    // 1. 仅传 model（未传 effort / extra_options）：不得把旧会话 high / fast_mode 写入 model-new 的偏好记忆
    let model_only_res = orch
        .update_flow_runtime_options(
            &flow_id,
            Some("scripted-v3"),
            FlowRuntimeOptionsPatch {
                model: Some("model-new".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(model_only_res.outcome, OptionUpdateOutcome::AppliedLive);
    assert!(
        store
            .get_model_option_preference("scripted-v3", "model-new")
            .unwrap()
            .is_none(),
        "仅切模型时不得把旧模型的 effort/extra_options 写入新模型偏好"
    );

    // 2. 仅传空值删除哨兵：应从 DB 删除 fast_mode，但不向适配器透传空白值选项
    let remove_res = orch
        .update_flow_runtime_options(
            &flow_id,
            Some("scripted-v3"),
            FlowRuntimeOptionsPatch {
                extra_options: vec![OptionValue {
                    id: "fast_mode".into(),
                    value: "".into(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(remove_res.outcome, OptionUpdateOutcome::AppliedLive);
    assert!(!remove_res.extra_options.contains_key("fast_mode"));
    assert!(
        !store
            .get_flow(&flow_id)
            .unwrap()
            .extra_options
            .contains_key("fast_mode"),
        "空值哨兵必须从 DB 删除键"
    );

    // 3. 同时传 model 与空值哨兵：wit_patch 只应包含 model，不应携带空白值 extra_options
    let mixed_res = orch
        .update_flow_runtime_options(
            &flow_id,
            Some("scripted-v3"),
            FlowRuntimeOptionsPatch {
                model: Some("model-clean".into()),
                extra_options: vec![
                    OptionValue {
                        id: "fast_mode".into(),
                        value: "   ".into(),
                    },
                    OptionValue {
                        id: "service_tier".into(),
                        value: "fast".into(),
                    },
                ],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(mixed_res.outcome, OptionUpdateOutcome::AppliedLive);

    {
        let st = state.lock().unwrap();
        assert_eq!(
            st.applied_patches.len(),
            2,
            "纯空值哨兵补丁不应调用适配器 apply_options"
        );
        assert_eq!(st.applied_patches[0].model.as_deref(), Some("model-new"));
        assert!(st.applied_patches[0].extra_options.is_empty());
        assert_eq!(st.applied_patches[1].model.as_deref(), Some("model-clean"));
        assert_eq!(st.applied_patches[1].extra_options.len(), 1);
        assert_eq!(st.applied_patches[1].extra_options[0].id, "service_tier");
        assert_eq!(st.applied_patches[1].extra_options[0].value, "fast");
    }

    let _ = event_tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
        turn_id: "turn-1".into(),
        summary: Some("ok".into()),
        error: None,
        interrupted: false,
    }));
    turn_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn guard_plain_chat_slash_command_respects_live_commands_updated_native_status_and_diff() {
    let (_dir, _cleanup, orch, flow_id, _state, _event_tx, _turn_started, _, _, _) =
        setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;

    // 初始无 cached_scan_json 也无活会话命令，/status 与 /diff 应被拒绝
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/status", None)
        .is_err());
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/diff", None)
        .is_err());

    // 仅推送 skill/mcp_prompt 同名条目不得放行 /status 或 /diff
    orch.notify_commands_updated(
        &flow_id,
        "scripted-v3",
        vec![
            SlashCommandDescriptor {
                name: "status".into(),
                description: Some("Skill status".into()),
                argument_hint: None,
                kind: "skill".into(),
                source: Some("project".into()),
                aliases: Vec::new(),
                insert_only: false,
            },
            SlashCommandDescriptor {
                name: "diff".into(),
                description: Some("MCP diff".into()),
                argument_hint: None,
                kind: "mcp_prompt".into(),
                source: Some("mcp:git".into()),
                aliases: Vec::new(),
                insert_only: false,
            },
        ],
    );
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/status", None)
        .is_err());
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/diff", None)
        .is_err());

    // 活会话推送原生 provider /status 与 /diff 后，PlainChat 应放行二者，同时仍拒绝 /dispatch
    orch.notify_commands_updated(
        &flow_id,
        "scripted-v3",
        vec![
            SlashCommandDescriptor {
                name: "status".into(),
                description: Some("Native status".into()),
                argument_hint: None,
                kind: "command".into(),
                source: Some("builtin".into()),
                aliases: Vec::new(),
                insert_only: false,
            },
            SlashCommandDescriptor {
                name: "diff".into(),
                description: Some("Native diff".into()),
                argument_hint: None,
                kind: "native".into(),
                source: Some("native".into()),
                aliases: Vec::new(),
                insert_only: false,
            },
        ],
    );
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/status", None)
        .is_ok());
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/diff", None)
        .is_ok());
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "scripted-v3", None, "/dispatch", None)
        .is_err());
    // 异构运行时未收到 CommandsUpdated，不得串用其他运行时的活会话命令
    assert!(orch
        .guard_plain_chat_slash_command(&flow_id, "other-rt", None, "/status", None)
        .is_err());
}
