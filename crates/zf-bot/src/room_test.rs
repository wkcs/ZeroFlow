use super::*;
use zf_contracts::bot::BotConfig;

#[test]
fn select_target_bots_filters_all_and_prevents_pile_on() {
    let now = Utc::now().to_rfc3339();
    let room = CollaborationRoomRecord {
        id: "r1".into(),
        name: "测试群".into(),
        topic: String::new(),
        blackboard: RoomBlackboard::default(),
        primary_bot_id: Some("bot-a".into()),
        external_channel_kind: Some("feishu".into()),
        external_account_id: Some("acc-a".into()),
        external_chat_id: Some("oc_1".into()),
        max_bot_hops: 3,
        archived: false,
        created_at: now.clone(),
        avatar: None,
    };
    let members = vec![
        RoomMemberRecord {
            room_id: "r1".into(),
            member_kind: "human".into(),
            member_id: "owner".into(),
            display_name: Some("我".into()),
            external_id: None,
            bound_account_id: None,
            joined_at: now.clone(),
        },
        RoomMemberRecord {
            room_id: "r1".into(),
            member_kind: "bot".into(),
            member_id: "bot-a".into(),
            display_name: Some("助手A".into()),
            external_id: Some("ou_a".into()),
            bound_account_id: Some("acc-a".into()),
            joined_at: now.clone(),
        },
        RoomMemberRecord {
            room_id: "r1".into(),
            member_kind: "bot".into(),
            member_id: "bot-b".into(),
            display_name: Some("助手B".into()),
            external_id: Some("ou_b".into()),
            bound_account_id: Some("acc-b".into()),
            joined_at: now,
        },
    ];
    let mut cfgs = HashMap::new();
    cfgs.insert("bot-a".into(), BotConfig::new_blank("bot-a", "助手A"));
    cfgs.insert("bot-b".into(), BotConfig::new_blank("bot-b", "助手B"));
    let accs = HashMap::new();

    // @all 必须返回空
    let all = vec![MentionTarget {
        id: "all".into(),
        name: Some("所有人".into()),
        is_bot: false,
        is_all: true,
    }];
    assert!(select_target_bots(&room, &members, &cfgs, &accs, &all, "@_all 公告", true).is_empty());

    // 显式 @bot-b 只命中 bot-b
    let mb = vec![MentionTarget {
        id: "ou_b".into(),
        name: Some("助手B".into()),
        is_bot: true,
        is_all: false,
    }];
    assert_eq!(
        select_target_bots(&room, &members, &cfgs, &accs, &mb, "帮忙评审", true),
        vec!["bot-b".to_string()]
    );

    // 文本 @显示名称 只命中对应 bot，且不误伤邮箱
    assert_eq!(
        select_target_bots(&room, &members, &cfgs, &accs, &[], "@助手B 看下这个问题", false),
        vec!["bot-b".to_string()]
    );
    assert!(select_explicit_bot_mentions(&members, &cfgs, &accs, &[], "发邮件给 test@bot-a.com").is_empty());

    // 未点名时只路由给 primary_bot_id
    assert_eq!(
        select_target_bots(&room, &members, &cfgs, &accs, &[], "今天进度如何", false),
        vec!["bot-a".to_string()]
    );

    // resolve_room_mentions 能同时识别人类（@主人 / @owner / @我）与助手（@助手B / @bot-a）
    let contacts = HashMap::new();
    let refs = resolve_room_mentions(&members, &cfgs, &contacts, &[], "@主人 请确认，@助手B 同步补充");
    assert!(mention_refs_include_owner(&refs));
    assert!(refs.iter().any(|r| r.kind == "bot" && r.id == "bot-b" && r.display_name == "助手B"));
    assert_eq!(
        replace_internal_mentions_with_names("@owner 请和 @bot-b 确认", &members, &cfgs, &contacts),
        "@主人 请和 @助手B 确认"
    );
}

#[tokio::test]
async fn room_delegate_enforces_max_bot_hops_and_echo_suppression() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("room.db")).unwrap();
    let bots = Arc::new(BotManager::new(dir.path().join("bots"), store.clone()).unwrap());
    let zpf_rt = dir.path().join("zpf_rt");
    let builtins = dir.path().join("builtins");
    std::fs::create_dir_all(&zpf_rt).unwrap();
    std::fs::create_dir_all(&builtins).unwrap();
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_options(
            &zpf_rt,
            &builtins,
            zf_host::HostBootOptions {
                market_dir: Some(dir.path().join("market")),
                plugins_dir: Some(dir.path().join("plugins")),
                bundled_plugins_dir: None,
                autoload_dynamic_plugins: false,
            },
            &[],
        )
        .await
        .unwrap(),
    );
    let mgr = RoomManager::new(store.clone(), Arc::clone(&bots), zpf_host);

    bots.create_bot(crate::registry::CreateBotInput {
        id: "alpha".into(),
        name: "Alpha 助手".into(),
        ..Default::default()
    })
    .unwrap();
    bots.create_bot(crate::registry::CreateBotInput {
        id: "beta".into(),
        name: "Beta 助手".into(),
        ..Default::default()
    })
    .unwrap();

    let detail = mgr
        .create_room(CreateRoomInput {
            name: "协同群".into(),
            goal: "验证委托上限".into(),
            bot_ids: vec!["alpha".into(), "beta".into()],
            max_bot_hops: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();

    // 建群后人类 owner 与 Bot 应作为对等成员同时在册，并填充 display_name
    assert!(detail
        .members
        .iter()
        .any(|m| m.member_kind == "human" && m.member_id == "owner" && m.display_name.as_deref() == Some("我")));
    assert!(detail
        .members
        .iter()
        .any(|m| m.member_kind == "bot" && m.member_id == "alpha" && m.display_name.as_deref() == Some("Alpha 助手")));

    // Bot 发言 @主人 应写入结构化 mentions
    let sent = mgr
        .send_message(
            &detail.room.id,
            "bot",
            "alpha",
            "@主人 方案已就绪，请帮忙确认。",
            0,
            None,
            false,
        )
        .await
        .unwrap();
    assert!(mention_refs_include_owner(&sent.posted.mentions));

    // 回声抑制登记与命中
    assert!(!mgr.is_known_outbound_message("om_out_1").await);
    mgr.record_outbound_message("om_out_1").await;
    assert!(mgr.is_known_outbound_message("om_out_1").await);

    // 超过 max_bot_hops 必须硬拒绝并记录系统收敛提示（且 @主人 提醒）
    let err = mgr
        .delegate_bot(&detail.room.id, "alpha", "beta", "继续接力", 2)
        .await
        .unwrap_err();
    assert!(err.contains("防循环保护"));
    let msgs = mgr.list_messages(&detail.room.id, 10).unwrap();
    assert!(msgs
        .iter()
        .any(|m| m.sender_id == "moderator" && mention_refs_include_owner(&m.mentions)));

    // 更新群共享黑板后应可立即读回最新内容
    let updated = mgr
        .update_blackboard(
            &detail.room.id,
            RoomBlackboard {
                goal: "验证黑板在线更新".into(),
                linked_workspace_id: Some("ws-demo".into()),
                linked_flow_ids: vec!["flow-1".into(), "flow-2".into()],
                notes: vec!["达成发布共识".into()],
            },
        )
        .unwrap();
    assert_eq!(updated.room.blackboard.goal, "验证黑板在线更新");
    assert_eq!(updated.room.blackboard.linked_flow_ids, vec!["flow-1", "flow-2"]);
    assert_eq!(updated.room.blackboard.notes, vec!["达成发布共识"]);

    // 校验英文别名大小写不敏感与 Markdown 粗体包裹的 @提及
    let (members, bot_configs, contact_names, accounts) =
        mgr.load_room_directory(&detail.room.id, &detail.room.created_at);
    assert_eq!(
        select_explicit_bot_mentions(&members, &bot_configs, &accounts, &[], "**@BETA** 请看下"),
        vec!["beta".to_string()]
    );

    // 校验 Bot 之间 A -> B -> A 可正常接力（不再被永久 visited 拦住），直到超过 max_bot_hops 才收敛
    let mut queue: VecDeque<RoomTriggerContext> = VecDeque::new();
    mgr.enqueue_bot_relay_targets(
        &detail.room,
        "alpha",
        &["beta".to_string()],
        &bot_configs,
        0,
        "@Beta 帮忙复核",
        None,
        &mut queue,
    )
    .await;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].target_bot_id, "beta");
    assert_eq!(queue[0].hop_depth, 1);

    // 下一跳 B -> A (hop=1 -> hop=2 <= max_bot_hops=2) 仍可入队接力
    mgr.enqueue_bot_relay_targets(
        &detail.room,
        "beta",
        &["alpha".to_string()],
        &bot_configs,
        1,
        "@Alpha 复核完成",
        None,
        &mut queue,
    )
    .await;
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[1].target_bot_id, "alpha");
    assert_eq!(queue[1].hop_depth, 2);

    // 校验续聊增量上下文：当 alpha 已有 room:<id> 持久会话时，只注入它上次发言后的新增消息
    let sess_path = bots.bot_dir("alpha").join("runtime").join("sessions.json");
    std::fs::create_dir_all(sess_path.parent().unwrap()).unwrap();
    let scope_key = format!("room:{}", detail.room.id);
    std::fs::write(
        &sess_path,
        serde_json::json!({ scope_key: "sid-alpha-001" }).to_string(),
    )
    .unwrap();
    let t0 = chrono::Utc::now() + chrono::Duration::seconds(10);
    store
        .insert_room_message(&RoomMessageRecord {
            id: "m-old".into(),
            room_id: detail.room.id.clone(),
            sender_kind: "human".into(),
            sender_id: "owner".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 0,
            content: "这是很早之前的旧消息".into(),
            mentions: vec![],
            reactions: vec![],
            card_state_json: None,
            created_at: t0.to_rfc3339(),
        })
        .unwrap();
    store
        .insert_room_message(&RoomMessageRecord {
            id: "m-alpha-prev".into(),
            room_id: detail.room.id.clone(),
            sender_kind: "bot".into(),
            sender_id: "alpha".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 0,
            content: "我上次的回复".into(),
            mentions: vec![],
            reactions: vec![],
            card_state_json: None,
            created_at: (t0 + chrono::Duration::seconds(1)).to_rfc3339(),
        })
        .unwrap();
    store
        .insert_room_message(&RoomMessageRecord {
            id: "m-beta-new".into(),
            room_id: detail.room.id.clone(),
            sender_kind: "bot".into(),
            sender_id: "beta".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 1,
            content: "这是 alpha 上次发言后的新增讨论".into(),
            mentions: vec![],
            reactions: vec![],
            card_state_json: None,
            created_at: (t0 + chrono::Duration::seconds(2)).to_rfc3339(),
        })
        .unwrap();
    store
        .insert_room_message(&RoomMessageRecord {
            id: "m-trigger".into(),
            room_id: detail.room.id.clone(),
            sender_kind: "human".into(),
            sender_id: "owner".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 0,
            content: "@Alpha 继续跟进".into(),
            mentions: vec![],
            reactions: vec![],
            card_state_json: None,
            created_at: (t0 + chrono::Duration::seconds(3)).to_rfc3339(),
        })
        .unwrap();

    let inc_prompt = mgr.build_room_context_prompt(
        &updated.room,
        &members,
        &bot_configs,
        &contact_names,
        "alpha",
        "message",
        None,
        Some("主人"),
        0,
        "@Alpha 继续跟进",
        Some("m-trigger"),
    );
    assert!(!inc_prompt.contains("这是很早之前的旧消息"));
    assert!(!inc_prompt.contains("群聊协作规范"));
    assert!(inc_prompt.contains("这是 alpha 上次发言后的新增讨论"));
    assert_eq!(inc_prompt.matches("@Alpha 继续跟进").count(), 1);

    // 校验防重复投递辅助函数：只命中 prev_last_id 之后同 Bot 主动写入的消息
    let all_msgs = store.list_room_messages(&detail.room.id, 30).unwrap();
    assert!(find_bot_self_posted_after(&all_msgs, Some("m-trigger"), "alpha").is_none());
    assert!(find_bot_self_posted_after(&all_msgs, Some("m-old"), "alpha")
        .is_some_and(|m| m.id == "m-alpha-prev"));
    assert!(find_bot_self_posted_after(&all_msgs, Some("m-alpha-prev"), "alpha").is_none());
    assert!(find_bot_self_posted_after(&all_msgs, Some("m-alpha-prev"), "beta")
        .is_some_and(|m| m.id == "m-beta-new"));
}

#[tokio::test]
async fn cross_host_room_member_routes_via_remote_invoker_and_never_falls_back() {
    struct MockRemoteInvoker {
        reply: Result<String, String>,
        captured: Arc<tokio::sync::Mutex<Vec<(String, String, String, String, Option<String>)>>>,
    }

    #[async_trait::async_trait]
    impl RemoteBotInvoker for MockRemoteInvoker {
        async fn invoke_remote_bot(
            &self,
            host_id: &str,
            bot_id: &str,
            scope: &str,
            prompt: &str,
            display_message: Option<&str>,
        ) -> Result<String, String> {
            self.captured.lock().await.push((
                host_id.to_string(),
                bot_id.to_string(),
                scope.to_string(),
                prompt.to_string(),
                display_message.map(ToString::to_string),
            ));
            self.reply.clone()
        }
    }

    // 畸形复合成员 ID 必须被拒绝（含空侧、前导 `-`、换行与 Shell 元字符）
    assert!(parse_room_bot_member_id("::ops").is_err());
    assert!(parse_room_bot_member_id("ssh:dev::").is_err());
    assert!(parse_room_bot_member_id("-oProxyCommand=id::ops").is_err());
    assert!(parse_room_bot_member_id("ssh:dev;rm -rf /::ops").is_err());
    assert!(parse_room_bot_member_id("ssh:dev\nwhoami::ops").is_err());
    assert_eq!(
        parse_room_bot_member_id("local-bot").unwrap(),
        ("local".to_string(), "local-bot".to_string())
    );
    assert_eq!(
        parse_room_bot_member_id("ssh:prod-dev::ops-bot").unwrap(),
        ("ssh:prod-dev".to_string(), "ops-bot".to_string())
    );

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("cross-room.db")).unwrap();
    let bots = Arc::new(BotManager::new(dir.path().join("bots"), store.clone()).unwrap());
    let zpf_rt = dir.path().join("zpf_rt");
    let builtins = dir.path().join("builtins");
    std::fs::create_dir_all(&zpf_rt).unwrap();
    std::fs::create_dir_all(&builtins).unwrap();
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_options(
            &zpf_rt,
            &builtins,
            zf_host::HostBootOptions {
                market_dir: Some(dir.path().join("market")),
                plugins_dir: Some(dir.path().join("plugins")),
                bundled_plugins_dir: None,
                autoload_dynamic_plugins: false,
            },
            &[],
        )
        .await
        .unwrap(),
    );
    let mgr = RoomManager::new(store.clone(), Arc::clone(&bots), zpf_host);
    bots.create_bot(crate::registry::CreateBotInput {
        id: "alpha".into(),
        name: "本机协调助手".into(),
        ..Default::default()
    })
    .unwrap();

    let mut display_names = HashMap::new();
    display_names.insert("ssh:prod-dev::ops-bot".into(), "远端运维助手".into());
    let detail = mgr
        .create_room(CreateRoomInput {
            name: "跨机联调群".into(),
            bot_ids: vec!["alpha".into(), "ssh:prod-dev::ops-bot".into()],
            bot_display_names: display_names,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(detail.members.iter().any(|m| {
        m.member_kind == "bot"
            && m.member_id == "ssh:prod-dev::ops-bot"
            && m.display_name.as_deref() == Some("远端运维助手")
    }));

    // 1. 未注入 invoker 时必须报错并写入系统错误消息，绝不回退本机
    let sent_no_invoker = mgr
        .send_message(
            &detail.room.id,
            "human",
            "owner",
            "@远端运维助手 检查远端服务",
            0,
            None,
            true,
        )
        .await
        .unwrap();
    assert!(sent_no_invoker.bot_replies.is_empty());
    let msgs_after_missing = mgr.list_messages(&detail.room.id, 20).unwrap();
    assert!(msgs_after_missing
        .iter()
        .any(|m| m.sender_kind == "system" && m.sender_id == "error" && m.content.contains("未注入跨机助手调用器")));

    // 2. 注入 mock invoker 后透明路由至远端主机并落库复合 sender_id
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    mgr.set_remote_bot_invoker(Arc::new(MockRemoteInvoker {
        reply: Ok("远端服务健康，CPU 占用 18%".into()),
        captured: Arc::clone(&captured),
    }))
    .await;

    let sent_ok = mgr
        .send_message(
            &detail.room.id,
            "human",
            "owner",
            "@ops-bot@ssh:prod-dev 汇报当前负载",
            0,
            None,
            true,
        )
        .await
        .unwrap();
    assert_eq!(sent_ok.bot_replies.len(), 1);
    assert_eq!(sent_ok.bot_replies[0].sender_id, "ssh:prod-dev::ops-bot");
    assert!(sent_ok.bot_replies[0].content.contains("CPU 占用 18%"));
    let calls = captured.lock().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "ssh:prod-dev");
    assert_eq!(calls[0].1, "ops-bot");
    assert_eq!(calls[0].2, format!("room:{}", detail.room.id));
    assert!(calls[0].3.contains("汇报当前负载"));
    assert!(
        calls[0]
            .4
            .as_deref()
            .is_some_and(|dm| dm.contains("[群聊 · 跨机联调群]") && dm.contains("汇报当前负载")),
        "display_message 必须透传精简群聊文本: {:?}",
        calls[0].4
    );
    drop(calls);

    // 2.5 验证 invite_members 邀请远端成员时持久化 bot_display_names
    let mut invite_names = HashMap::new();
    invite_names.insert("pair:gpu-01::trainer".into(), "GPU 训练助手".into());
    let after_invite = mgr
        .invite_members(
            &detail.room.id,
            &["pair:gpu-01::trainer".into()],
            &[],
            Some(&invite_names),
        )
        .await
        .unwrap();
    assert!(after_invite.members.iter().any(|m| {
        m.member_kind == "bot"
            && m.member_id == "pair:gpu-01::trainer"
            && m.display_name.as_deref() == Some("GPU 训练助手")
    }));

    // 3. 远端离线报错时记录错误条，绝不回退本机
    mgr.set_remote_bot_invoker(Arc::new(MockRemoteInvoker {
        reply: Err("HOST_OFFLINE: 远端主机未连接".into()),
        captured: Arc::clone(&captured),
    }))
    .await;
    let sent_offline = mgr
        .send_message(
            &detail.room.id,
            "human",
            "owner",
            "@远端运维助手 再查一次",
            0,
            None,
            true,
        )
        .await
        .unwrap();
    assert!(sent_offline.bot_replies.is_empty());
    let msgs_offline = mgr.list_messages(&detail.room.id, 30).unwrap();
    assert!(msgs_offline
        .iter()
        .any(|m| m.sender_kind == "system" && m.sender_id == "error" && m.content.contains("HOST_OFFLINE")));
}
