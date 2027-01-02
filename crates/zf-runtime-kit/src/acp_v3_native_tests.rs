//! ACP v3 原生共享协议与方言钩子单测（覆盖 `usage_update`、压缩期屏蔽、并发 `prompt_steers`、
//! `/compact` 状态流转、`session/fork` / `x.ai/session/fork` / Agy `rewind` 与 Grok 工具 Diff）。

#[cfg(unix)]
mod unix_tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Duration;

    use serde_json::Value;
    use zf_contracts::zeroflow_runtime::adapter::AgentSession;
    use zf_contracts::zeroflow_runtime::types::{
        AgentEvent, CheckpointRef, CompactionPhase, ForkRequest, InteractionMode, RewindAction,
        RewindRequest, ToolPolicySpec, TurnRequest,
    };
    use zpf_codec::WitResult;
    use zpf_sdk::InvokeOpts;

    use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
    use crate::acp_v3_native::{extract_grok_tool_diff, AcpCompactPolicy, AcpDialectHooks};

    fn write_executable(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn base_cfg(binary: &Path, cwd: &Path, dialect: AcpDialectHooks) -> AcpWarmConfig {
        AcpWarmConfig {
            binary: binary.to_path_buf(),
            args: vec![],
            cwd: cwd.to_path_buf(),
            env: vec![],
            runtime_name: "test-acp-native".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect,
        }
    }

    fn mk_turn(prompt: &str) -> TurnRequest {
        TurnRequest {
            prompt: prompt.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        }
    }

    /// 1. 验证标准 `sessionUpdate: "usage_update"`、`codebuddy.ai/usageByCategory`、
    /// `_meta.totalTokens` 与 `x.ai/models/update` 的 `contextWindow` 缓存联动。
    #[tokio::test]
    async fn acp_v3_parses_standard_usage_update_and_category_meta() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-usage");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "usage-sess-1"}})
    elif method == "session/prompt":
        # 标准 usage_update + cost + codebuddy.ai/usageByCategory + _meta.totalTokens
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "usage-sess-1",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 18500,
                    "size": 200000,
                    "cost": {"amount": 0.04, "currency": "USD"},
                    "_meta": {
                        "codebuddy.ai/usageByCategory": {
                            "system": 2500,
                            "tools": 4000,
                            "messages": 12000
                        },
                        "totalTokens": 18500
                    }
                }
            }
        })
        # Grok 风格 x.ai/models/update 上报窗口，再由 session/update._meta.totalTokens 补齐占用
        send({
            "jsonrpc": "2.0",
            "method": "x.ai/models/update",
            "params": {
                "contextWindow": 131072
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "usage-sess-1",
                "_meta": {"totalTokens": 24000},
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "done"}
                }
            }
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), AcpDialectHooks::default()))
            .await
            .expect("打开 ACP 会话应成功");
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(mk_turn("check usage"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut usages = Vec::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 usage_update 事件超时")
        {
            match ev {
                AgentEvent::ContextUsage(snap) => usages.push(snap),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("轮次失败: {:?}", f.error),
                _ => {}
            }
        }

        assert!(
            usages.len() >= 2,
            "应收到标准 usage_update 与 _meta.totalTokens 两次 ContextUsage，实际: {usages:?}"
        );
        let first = &usages[0];
        assert_eq!(first.used_tokens, 18500);
        assert_eq!(first.context_window, 200000);
        let breakdown: Value = serde_json::from_str(
            first
                .breakdown_json
                .as_deref()
                .expect("必须将 codebuddy.ai/usageByCategory 序列化到 breakdown_json"),
        )
        .unwrap();
        assert_eq!(breakdown["system"], 2500);
        assert_eq!(breakdown["tools"], 4000);
        assert_eq!(breakdown["messages"], 12000);
        assert_eq!(breakdown["cost"]["currency"], "USD");

        let second = &usages[1];
        assert_eq!(second.used_tokens, 24000);
        assert_eq!(second.context_window, 131072);

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    /// 2. 验证开启 `ignore_usage_during_compaction` 时，压缩期间跳过旧 `usage_update`，压缩完成后恢复。
    #[tokio::test]
    async fn acp_v3_ignores_stale_usage_update_during_compaction_when_enabled() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-compact-usage");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "compact-usage-1"}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text.startswith("/compact"):
            # 压缩进行中推送旧用量，应被屏蔽
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "compact-usage-1",
                    "update": {"sessionUpdate": "usage_update", "used": 95000, "size": 100000}
                }
            })
            # 压缩完成应答
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
            # 压缩完成后立刻推送新用量，必须恢复接收
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "compact-usage-1",
                    "update": {"sessionUpdate": "usage_update", "used": 12000, "size": 100000}
                }
            })
        else:
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "compact-usage-1",
                    "update": {"sessionUpdate": "usage_update", "used": 15000, "size": 100000}
                }
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let dialect = AcpDialectHooks {
            ignore_usage_during_compaction: true,
            compact_via_slash: true,
            compact_supports_instructions: true,
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let compact_res = session.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(compact_res, WitResult::Ok(())),
            "compact 应成功: {compact_res:?}"
        );

        let tid = match session
            .start_turn(mk_turn("after compact"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut used_series = Vec::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待事件超时")
        {
            match ev {
                AgentEvent::ContextUsage(snap) => used_series.push(snap.used_tokens),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("轮次失败: {:?}", f.error),
                _ => {}
            }
        }

        assert!(
            !used_series.contains(&95000),
            "压缩期间的过期 usage_update(95000) 必须被忽略，实际序列: {used_series:?}"
        );
        assert!(
            used_series.contains(&12000),
            "压缩完成后推送的 usage_update(12000) 必须恢复接收，实际序列: {used_series:?}"
        );
        assert!(
            used_series.contains(&15000),
            "后续轮次的 usage_update(15000) 必须正常接收，实际序列: {used_series:?}"
        );

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    /// 3. 验证 `prompt_steers = true` 时 `steer_turn` 直接向活跃会话发送并发 `session/prompt`，而非 `_session/steering`。
    #[tokio::test]
    async fn acp_v3_prompt_steers_sends_concurrent_session_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let method_log = tmp.path().join("methods.log");
        let fake = tmp.path().join("fake-acp-prompt-steers");
        write_executable(
            &fake,
            &format!(
                r#"#!/usr/bin/env python3
import json, sys

log_path = {log:?}

def send(obj):
    print(json.dumps(obj), flush=True)

def record(method, text=""):
    with open(log_path, "a") as f:
        f.write(json.dumps({{"method": method, "text": text}}) + "\n")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        # 故意不声明 _meta.steering.supported，验证 prompt_steers 不依赖 _session/steering
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "steer-sess-1"}}}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        record(method, text)
        if text == "long-task":
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{
                    "sessionId": "steer-sess-1",
                    "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "started"}}}}
                }}
            }})
            next_line = sys.stdin.readline().strip()
            steer_msg = json.loads(next_line)
            steer_method = steer_msg.get("method")
            steer_id = steer_msg.get("id")
            steer_text = steer_msg.get("params", {{}}).get("prompt", [{{}}])[0].get("text", "")
            record(steer_method, steer_text)
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{
                    "sessionId": "steer-sess-1",
                    "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": f"->{{steer_text}}"}}}}
                }}
            }})
            send({{"jsonrpc": "2.0", "id": steer_id, "result": {{"stopReason": "end_turn"}}}})
            send({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
        else:
            send({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
    elif method == "_session/steering":
        record(method, "unexpected")
        send({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32601, "message": "Method not found"}}}})
"#,
                log = method_log.display().to_string()
            ),
        );

        let dialect = AcpDialectHooks {
            prompt_steers: true,
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(mk_turn("long-task"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut text = String::new();
        let mut steered = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 steer 事件超时")
        {
            match ev {
                AgentEvent::TextDelta(c) if c.turn_id == tid => {
                    text.push_str(&c.delta);
                    if !steered && text.contains("started") {
                        let res = session
                            .steer_turn(
                                tid.clone(),
                                "pivot now".into(),
                                vec![],
                                InvokeOpts::default(),
                            )
                            .await
                            .unwrap();
                        assert!(matches!(res, WitResult::Ok(())), "steer_turn 应成功: {res:?}");
                        steered = true;
                    }
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("轮次失败: {:?}", f.error),
                _ => {}
            }
        }

        assert!(steered, "应成功执行 steer_turn");
        assert_eq!(text, "started->pivot now");

        let records: Vec<Value> = std::fs::read_to_string(&method_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["method"], "session/prompt");
        assert_eq!(records[0]["text"], "long-task");
        assert_eq!(records[1]["method"], "session/prompt");
        assert_eq!(records[1]["text"], "pivot now");

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    /// 4. 验证 `compact_via_slash = true` 发送 `/compact [inst]` 并按序发射 `CompactionStatus(Started)` 与 `Completed`。
    #[tokio::test]
    async fn acp_v3_compact_via_slash_emits_compaction_status() {
        let tmp = tempfile::tempdir().unwrap();
        let prompt_log = tmp.path().join("compact-prompts.log");
        let fake = tmp.path().join("fake-acp-compact");
        write_executable(
            &fake,
            &format!(
                r#"#!/usr/bin/env python3
import json, sys

log_path = {log:?}

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "compact-sess-1"}}}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        with open(log_path, "a") as f:
            f.write(text + "\n")
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn", "summary": "已压缩上下文"}}}})
"#,
                log = prompt_log.display().to_string()
            ),
        );

        let dialect = AcpDialectHooks {
            compact_via_slash: true,
            compact_supports_instructions: true,
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let res = session
            .compact(Some("保留 SQL 变更".into()), InvokeOpts::default())
            .await
            .unwrap();
        assert!(matches!(res, WitResult::Ok(())), "带指令 compact 应成功: {res:?}");

        let mut phases = Vec::new();
        let mut completed_summary = None;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 CompactionStatus 超时")
        {
            if let AgentEvent::CompactionStatus(st) = ev {
                phases.push(st.phase);
                if st.phase == CompactionPhase::Completed {
                    completed_summary = st.summary;
                    break;
                }
            }
        }

        assert_eq!(phases, vec![CompactionPhase::Started, CompactionPhase::Completed]);
        assert_eq!(completed_summary.as_deref(), Some("已压缩上下文"));

        let logged = std::fs::read_to_string(&prompt_log).unwrap();
        assert_eq!(logged.trim(), "/compact 保留 SQL 变更");

        let _ = session.close(InvokeOpts::default()).await.unwrap();

        // 验证 compact_supports_instructions=false 时拒绝携带自定义指令，裸 compact 正常发送 "/compact"
        let dialect_no_inst = AcpDialectHooks {
            compact_via_slash: true,
            compact_supports_instructions: false,
            ..AcpDialectHooks::default()
        };
        let warm2 = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect_no_inst))
            .await
            .unwrap();
        let sess2 = AgentSession::local(warm2);
        let rejected = sess2
            .compact(Some("should fail".into()), InvokeOpts::default())
            .await
            .unwrap();
        assert!(
            matches!(rejected, WitResult::Err(_)),
            "不支持指令的压缩必须拒绝自定义指令: {rejected:?}"
        );
        let bare = sess2.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(matches!(bare, WitResult::Ok(())), "裸 compact 应成功: {bare:?}");
        let _ = sess2.close(InvokeOpts::default()).await.unwrap();
    }

    /// 5. 验证默认 `session/fork`、Grok `x.ai/session/fork`、Agy `_meta.jetbrains.air.fork` 回退
    /// 与严格拒绝 `revert_files=true` / 两阶段回退 / MethodNotFound 降级事件。
    #[tokio::test]
    async fn acp_v3_fork_and_agy_fork_point_rewind_reject_revert_files() {
        let tmp = tempfile::tempdir().unwrap();
        let rpc_log = tmp.path().join("fork-rpc.log");
        let fake = tmp.path().join("fake-acp-fork-rewind");
        write_executable(
            &fake,
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

log_path = {log:?}
reject_fork_not_found = os.environ.get("FAKE_REJECT_FORK_METHOD") == "1"

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "orig-sess-1"}}}})
    elif method == "session/prompt":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
    elif method in ("session/fork", "x.ai/session/fork"):
        with open(log_path, "a") as f:
            f.write(json.dumps({{"method": method, "params": params}}) + "\n")
        if reject_fork_not_found:
            send({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32601, "message": "Method not found"}}}})
        elif method == "x.ai/session/fork":
            send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "grok-forked-1"}}}})
        elif "_meta" in params and "jetbrains.air.fork" in params["_meta"]:
            send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "agy-rewound-1"}}}})
        else:
            send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "std-forked-1"}}}})
"#,
                log = rpc_log.display().to_string()
            ),
        );

        // (A) Agy 模式：session/fork + CheckpointRecorded 同指纹 occurrence 递增 + rewind(HistoryOnly)
        let agy_dialect = AcpDialectHooks {
            fork_rpc_method: Some("session/fork"),
            rewind_via_agy_fork_meta: true,
            ..AcpDialectHooks::default()
        };
        let agy_warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), agy_dialect))
            .await
            .unwrap();
        let agy_sess = AgentSession::local(agy_warm);
        let mut agy_rx = agy_sess.events(InvokeOpts::default()).await.unwrap();

        let mut checkpoints: Vec<CheckpointRef> = Vec::new();
        for _ in 0..2 {
            let tid = match agy_sess
                .start_turn(mk_turn("repeated prompt"), InvokeOpts::default())
                .await
                .unwrap()
            {
                WitResult::Ok(id) => id,
                WitResult::Err(e) => panic!("{e}"),
            };
            while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), agy_rx.recv())
                .await
                .unwrap()
            {
                match ev {
                    AgentEvent::CheckpointRecorded(cp) => checkpoints.push(cp),
                    AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                    AgentEvent::TurnFailed(f) => panic!("轮次失败: {:?}", f.error),
                    _ => {}
                }
            }
        }
        assert_eq!(checkpoints.len(), 2, "每轮应发射 CheckpointRecorded");
        assert_eq!(checkpoints[0].fingerprint, checkpoints[1].fingerprint);
        assert!(checkpoints[0].fingerprint.as_deref().is_some_and(|s| !s.is_empty()));
        assert_eq!(checkpoints[0].occurrence, Some(0));
        assert_eq!(checkpoints[1].occurrence, Some(1));
        assert!(!checkpoints[0].includes_files);

        // 普通 session/fork
        let fork_res = agy_sess
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: false,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        match fork_res {
            WitResult::Ok(r) => {
                assert_eq!(r.session_id, "std-forked-1");
                assert!(!r.ephemeral);
            }
            WitResult::Err(e) => panic!("标准 session/fork 应成功: {e}"),
        }

        // Agy HistoryOnly 传 revert_files=true 必须拒绝
        let reject_files = agy_sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(checkpoints[1].clone()),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(reject_files, WitResult::Err(_)),
            "HistoryOnly 收到 revert_files=true 必须返回 Err: {reject_files:?}"
        );

        // 不支持两阶段回退时 Stage / Unrevert / Commit 必须全部拒绝
        for bad_action in [
            RewindAction::Stage,
            RewindAction::Unrevert,
            RewindAction::Commit,
        ] {
            let rej = agy_sess
                .rewind(
                    RewindRequest {
                        action: bad_action,
                        checkpoint: Some(checkpoints[1].clone()),
                        revert_files: false,
                    },
                    InvokeOpts::default(),
                )
                .await
                .unwrap();
            assert!(
                matches!(rej, WitResult::Err(_)),
                "不支持两阶段回退时 {bad_action:?} 必须返回 Err: {rej:?}"
            );
        }

        // Agy 正常历史回退：携带 _meta.jetbrains.air.fork 并返回 new_session_id
        let rew_ok = agy_sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(checkpoints[1].clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        match rew_ok {
            WitResult::Ok(r) => {
                assert_eq!(r.new_session_id.as_deref(), Some("agy-rewound-1"));
                assert!(!r.files_reverted);
                assert!(!r.staged);
            }
            WitResult::Err(e) => panic!("Agy HistoryOnly 回退应成功: {e}"),
        }
        let _ = agy_sess.close(InvokeOpts::default()).await.unwrap();

        // (B) Grok 模式：x.ai/session/fork + rewind=None 必须拒绝
        let grok_dialect = AcpDialectHooks {
            fork_rpc_method: Some("x.ai/session/fork"),
            rewind_via_agy_fork_meta: false,
            ..AcpDialectHooks::default()
        };
        let grok_warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), grok_dialect))
            .await
            .unwrap();
        let grok_sess = AgentSession::local(grok_warm);
        let grok_fork = grok_sess
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: true,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        match grok_fork {
            WitResult::Ok(r) => {
                assert_eq!(r.session_id, "grok-forked-1");
                assert!(r.ephemeral);
            }
            WitResult::Err(e) => panic!("Grok x.ai/session/fork 应成功: {e}"),
        }
        let grok_rewind = grok_sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(checkpoints[0].clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(grok_rewind, WitResult::Err(_)),
            "未启用 rewind 时必须返回 Err: {grok_rewind:?}"
        );
        let _ = grok_sess.close(InvokeOpts::default()).await.unwrap();

        // 校验 RPC 线缆日志中的方法名与 _meta.jetbrains.air.fork 载荷
        let calls: Vec<Value> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0]["method"], "session/fork");
        assert_eq!(calls[1]["method"], "session/fork");
        let air_fork = &calls[1]["params"]["_meta"]["jetbrains.air.fork"];
        assert_eq!(air_fork["version"], 1);
        assert_eq!(air_fork["messageId"], checkpoints[1].checkpoint_id);
        assert_eq!(
            air_fork["messageFingerprint"].as_str(),
            checkpoints[1].fingerprint.as_deref()
        );
        assert_eq!(air_fork["messageOccurrence"], 1);
        assert_eq!(calls[2]["method"], "x.ai/session/fork");

        // (C) 旧版 CLI 返回 Method not found 时发射 CapabilityDegraded 并返回 Err
        let mut degraded_cfg = base_cfg(
            &fake,
            tmp.path(),
            AcpDialectHooks {
                fork_rpc_method: Some("session/fork"),
                ..AcpDialectHooks::default()
            },
        );
        degraded_cfg
            .env
            .push(("FAKE_REJECT_FORK_METHOD".into(), "1".into()));
        let deg_warm = AcpWarmSession::open(degraded_cfg).await.unwrap();
        let deg_sess = AgentSession::local(deg_warm);
        let mut deg_rx = deg_sess.events(InvokeOpts::default()).await.unwrap();
        let deg_res = deg_sess
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: false,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(deg_res, WitResult::Err(_)));
        let _ = deg_sess.close(InvokeOpts::default()).await.unwrap();

        let mut saw_degraded = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), deg_rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CapabilityDegraded(reason) if reason.contains("session/fork") => {
                    saw_degraded = true;
                }
                AgentEvent::SessionEnded(_) => break,
                _ => {}
            }
        }
        assert!(saw_degraded, "MethodNotFound 必须发射 CapabilityDegraded 事件");
    }

    /// 6. 验证 Grok 工具载荷含 `oldText: null`（新建）与修改项时发射 `AgentEvent::TurnDiff` 并缓存供 `get_session_diff()` 查询。
    #[tokio::test]
    async fn acp_v3_extract_grok_tool_diff_emits_turn_diff_and_caches_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-grok-diff");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "grok-diff-1"}})
    elif method == "session/prompt":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "grok-diff-1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-diff-1",
                    "name": "Edit",
                    "kind": "edit",
                    "status": "completed",
                    "content": [
                        {
                            "type": "diff",
                            "path": "src/new_file.rs",
                            "oldText": None,
                            "newText": "pub fn created() {}\n"
                        },
                        {
                            "type": "diff",
                            "path": "src/lib.rs",
                            "oldText": "let x = 1;\n",
                            "newText": "let x = 2;\nlet y = 3;\n"
                        }
                    ]
                }
            }
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let dialect = AcpDialectHooks {
            extract_tool_diff: Some(extract_grok_tool_diff),
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(mk_turn("edit files"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut emitted_diff = None;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 TurnDiff 事件超时")
        {
            match ev {
                AgentEvent::TurnDiff(td) => emitted_diff = Some(td),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("轮次失败: {:?}", f.error),
                _ => {}
            }
        }

        let td = emitted_diff.expect("必须发射 AgentEvent::TurnDiff");
        assert_eq!(td.turn_id, tid);
        assert_eq!(td.files.len(), 2);

        let added = td.files.iter().find(|f| f.path == "src/new_file.rs").unwrap();
        assert_eq!(added.status, "added");
        assert_eq!(added.additions, 1);
        assert_eq!(added.deletions, 0);
        assert!(added.unified_diff.contains("--- /dev/null"));
        assert!(added.unified_diff.contains("+pub fn created() {}"));

        let modified = td.files.iter().find(|f| f.path == "src/lib.rs").unwrap();
        assert_eq!(modified.status, "modified");
        assert_eq!(modified.additions, 2);
        assert_eq!(modified.deletions, 1);
        assert!(modified.unified_diff.contains("-let x = 1;"));
        assert!(modified.unified_diff.contains("+let x = 2;"));

        let cached = match session.get_session_diff(InvokeOpts::default()).await.unwrap() {
            WitResult::Ok(Some(snap)) => snap,
            other => panic!("get_session_diff 必须返回缓存快照，实际: {other:?}"),
        };
        assert_eq!(cached.files.len(), 2);
        assert_eq!(cached.turn_id, tid);

        let _ = session.close(InvokeOpts::default()).await.unwrap();

        // 验证未挂载 extract_tool_diff 时 get_session_diff 必返回 Err
        let plain_warm =
            AcpWarmSession::open(base_cfg(&fake, tmp.path(), AcpDialectHooks::default()))
                .await
                .unwrap();
        let plain_sess = AgentSession::local(plain_warm);
        let unsupported = plain_sess
            .get_session_diff(InvokeOpts::default())
            .await
            .unwrap();
        assert!(
            matches!(unsupported, WitResult::Err(_)),
            "未开启 extract_tool_diff 时 get_session_diff 必须返回 Err: {unsupported:?}"
        );
        let _ = plain_sess.close(InvokeOpts::default()).await.unwrap();
    }

    /// 7. 回归验证（Critical #1）：并发 `prompt_steers` 场景下，先到达的 prompt 错误或中断不会被后到的成功应答吞没。
    #[tokio::test]
    async fn acp_v3_prompt_steers_preserves_earlier_error_and_interrupt() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-steer-outcome");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "steer-out-1"}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text in ("fail-first", "cancel-first"):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "steer-out-1",
                    "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ready"}}
                }
            })
            steer_msg = json.loads(sys.stdin.readline().strip())
            steer_id = steer_msg["id"]
            if text == "fail-first":
                # 先返回主 prompt 错误，再返回 steer prompt 成功
                send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": "primary boom"}})
                send({"jsonrpc": "2.0", "id": steer_id, "result": {"stopReason": "end_turn"}})
            else:
                # 先返回主 prompt cancelled，再返回 steer prompt end_turn
                send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
                send({"jsonrpc": "2.0", "id": steer_id, "result": {"stopReason": "end_turn"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let dialect = AcpDialectHooks {
            prompt_steers: true,
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        // (A) 主 prompt 先失败、steer prompt 后成功 -> 必须以 TurnFailed("primary boom") 收口
        let t1 = match session
            .start_turn(mk_turn("fail-first"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut steered = false;
        let mut err_msg = None;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta(_) if !steered => {
                    let r = session
                        .steer_turn(t1.clone(), "s1".into(), vec![], InvokeOpts::default())
                        .await
                        .unwrap();
                    assert!(matches!(r, WitResult::Ok(())));
                    steered = true;
                }
                AgentEvent::TurnFailed(f) if f.turn_id == t1 => {
                    err_msg = f.error;
                    break;
                }
                AgentEvent::TurnCompleted(c) if c.turn_id == t1 => {
                    panic!("先到达的错误不得被后到达的成功应答吞没: {c:?}");
                }
                _ => {}
            }
        }
        assert_eq!(err_msg.as_deref(), Some("primary boom"));

        // (B) 主 prompt 先 cancelled、steer prompt 后 end_turn -> 必须保留 interrupted=true
        let t2 = match session
            .start_turn(mk_turn("cancel-first"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut steered2 = false;
        let mut saw_interrupted = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta(_) if !steered2 => {
                    let r = session
                        .steer_turn(t2.clone(), "s2".into(), vec![], InvokeOpts::default())
                        .await
                        .unwrap();
                    assert!(matches!(r, WitResult::Ok(())));
                    steered2 = true;
                }
                AgentEvent::TurnCompleted(c) if c.turn_id == t2 => {
                    saw_interrupted = c.interrupted;
                    break;
                }
                AgentEvent::TurnFailed(f) if f.turn_id == t2 => {
                    panic!("预期 interrupted=true 的 TurnCompleted，实际 TurnFailed: {:?}", f.error);
                }
                _ => {}
            }
        }
        assert!(saw_interrupted, "先到达的 interrupted 终态不得被后到的 end_turn 吞没");

        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    /// 8. 回归验证（Critical #2 & Important #5）：`compact` 进行期间与 `start_turn` / `rewind` / 并发 `compact` 严格互斥。
    #[tokio::test]
    async fn acp_v3_compact_blocks_concurrent_start_turn_and_rewind() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-compact-mutex");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "mutex-sess-1"}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "/compact":
            # 等待外部通过 session/fork 放行（零固定 sleep）
            release = json.loads(sys.stdin.readline().strip())
            send({"jsonrpc": "2.0", "id": release["id"], "result": {"sessionId": "release-fork"}})
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let dialect = AcpDialectHooks {
            compact_policy: AcpCompactPolicy::Always,
            fork_rpc_method: Some("session/fork"),
            rewind_via_agy_fork_meta: true,
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = std::sync::Arc::new(AgentSession::local(warm));
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let sess_for_compact = std::sync::Arc::clone(&session);
        let compact_task =
            tokio::spawn(async move { sess_for_compact.compact(None, InvokeOpts::default()).await });

        // 等待 CompactionStatus(Started) 确认 compact 已进入互斥态
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::CompactionStatus(st) if st.phase == CompactionPhase::Started)
            {
                break;
            }
        }

        // 压缩进行中：start_turn、rewind 与第二次 compact 均必须被拒绝
        let turn_blocked = session
            .start_turn(mk_turn("sneak"), InvokeOpts::default())
            .await
            .unwrap();
        assert!(
            matches!(turn_blocked, WitResult::Err(_)),
            "压缩期间 start_turn 必须被互斥拒绝: {turn_blocked:?}"
        );
        let rewind_blocked = session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(CheckpointRef {
                        checkpoint_id: "t1".into(),
                        turn_id: "t1".into(),
                        user_message_id: None,
                        fingerprint: Some("fp".into()),
                        occurrence: Some(0),
                        includes_files: false,
                    }),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(rewind_blocked, WitResult::Err(_)),
            "压缩期间 rewind 必须被互斥拒绝: {rewind_blocked:?}"
        );
        let compact_blocked = session.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(compact_blocked, WitResult::Err(_)),
            "压缩期间重复 compact 必须被拒绝: {compact_blocked:?}"
        );
        assert!(session.health_check(InvokeOpts::default()).await.unwrap().busy);

        // 触发服务端放行 /compact
        let _ = session
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: false,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        let compact_done = compact_task.await.unwrap().unwrap();
        assert!(matches!(compact_done, WitResult::Ok(())));
        assert!(!session.health_check(InvokeOpts::default()).await.unwrap().busy);

        // 压缩完成后 start_turn 恢复正常
        let tid = match session
            .start_turn(mk_turn("after-compact"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("压缩结束后 start_turn 应正常执行: {e}"),
        };
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
                break;
            }
        }
        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }

    /// 9. 回归验证（Critical #3）：`AcpCompactPolicy` 严格执行 `Disabled` / `DefaultEnabledUnlessOmitted` / `DynamicCommandOnly`。
    #[tokio::test]
    async fn acp_v3_compact_policy_enforces_disabled_and_dynamic_degradation() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-compact-policy");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, os, sys

mode = os.environ.get("FAKE_CMD_MODE", "with_compact")

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        cmds = (
            [{"name": "compact", "description": "Compact"}, {"name": "review", "description": "Review"}]
            if mode == "with_compact"
            else [{"name": "review", "description": "Review"}]
        )
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "cp-sess-1",
                "update": {"sessionUpdate": "available_commands_update", "availableCommands": cmds}
            }
        })
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "cp-sess-1"}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "drop-compact":
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "cp-sess-1",
                    "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [{"name": "review", "description": "Review"}]
                    }
                }
            })
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        // (A) Disabled（OpenCode 3A / DSH 3A）：即使服务端广播含 compact 的命令表，compact() 仍必返 Err
        let mut disabled_cfg = base_cfg(
            &fake,
            tmp.path(),
            AcpDialectHooks {
                compact_policy: AcpCompactPolicy::Disabled,
                ..AcpDialectHooks::default()
            },
        );
        disabled_cfg
            .env
            .push(("FAKE_CMD_MODE".into(), "with_compact".into()));
        let disabled_sess = AgentSession::local(AcpWarmSession::open(disabled_cfg).await.unwrap());
        let res = disabled_sess.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(res, WitResult::Err(_)),
            "Disabled 策略严禁被服务端 compact 命令广播绕过: {res:?}"
        );
        let _ = disabled_sess.close(InvokeOpts::default()).await.unwrap();

        // (B) DefaultEnabledUnlessOmitted（Agy）：收到不含 compact 的非空命令表后 compact() 必返 Err
        let mut agy_cfg = base_cfg(
            &fake,
            tmp.path(),
            AcpDialectHooks {
                compact_policy: AcpCompactPolicy::DefaultEnabledUnlessOmitted {
                    initial_enabled: true,
                },
                compact_supports_instructions: true,
                ..AcpDialectHooks::default()
            },
        );
        agy_cfg
            .env
            .push(("FAKE_CMD_MODE".into(), "without_compact".into()));
        let agy_sess = AgentSession::local(AcpWarmSession::open(agy_cfg).await.unwrap());
        let agy_res = agy_sess.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(agy_res, WitResult::Err(_)),
            "Agy 收到不含 compact 的非空命令表后 compact() 必须降级返回 Err: {agy_res:?}"
        );
        let _ = agy_sess.close(InvokeOpts::default()).await.unwrap();

        // (C) DynamicCommandOnly（Qoder）：先有 compact 允许执行，后续命令表移除 compact 后实时拒绝
        let mut qoder_cfg = base_cfg(
            &fake,
            tmp.path(),
            AcpDialectHooks {
                compact_policy: AcpCompactPolicy::DynamicCommandOnly {
                    initial_enabled: false,
                },
                ..AcpDialectHooks::default()
            },
        );
        qoder_cfg
            .env
            .push(("FAKE_CMD_MODE".into(), "with_compact".into()));
        let qoder_sess = AgentSession::local(AcpWarmSession::open(qoder_cfg).await.unwrap());
        let mut qrx = qoder_sess.events(InvokeOpts::default()).await.unwrap();
        let ok1 = qoder_sess.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(matches!(ok1, WitResult::Ok(())), "收到含 compact 命令表后应允许压缩");
        let tid = match qoder_sess
            .start_turn(mk_turn("drop-compact"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), qrx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
                break;
            }
        }
        let rej2 = qoder_sess.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(rej2, WitResult::Err(_)),
            "后续命令表移除 compact 后必须实时拒绝: {rej2:?}"
        );
        let _ = qoder_sess.close(InvokeOpts::default()).await.unwrap();
    }

    /// 10. 回归验证（Important #4 & #5）：非 `usage_update` 不误扫顶层 `size`/`used`；
    /// `rewind` 拦截忙态并裁切指纹计数与清空 `diff_accumulator`。
    #[tokio::test]
    async fn acp_v3_rewind_truncates_fingerprints_clears_diff_and_rejects_busy_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-rewind-state");
        write_executable(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "rw-sess-1"}})
    elif method == "session/fork":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "rw-sess-2"}})
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "with-diff-and-tool-size":
            # 模拟先缓存 128k 窗口，随后 tool_call_update 携带无关顶层 size=4096 与 _meta.totalTokens
            send({"jsonrpc": "2.0", "method": "x.ai/models/update", "params": {"contextWindow": 128000}})
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "rw-sess-1",
                    "_meta": {"totalTokens": 9000},
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "tc-rw",
                        "name": "Edit",
                        "kind": "edit",
                        "status": "completed",
                        "size": 4096,
                        "used": 77,
                        "content": [{"type": "diff", "path": "a.rs", "oldText": None, "newText": "fn a(){}\n"}]
                    }
                }
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        elif text == "hold-turn":
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "rw-sess-1",
                    "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "holding"}}
                }
            })
            for cl in sys.stdin:
                if json.loads(cl.strip()).get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
"#,
        );

        let dialect = AcpDialectHooks {
            fork_rpc_method: Some("session/fork"),
            rewind_via_agy_fork_meta: true,
            extract_tool_diff: Some(extract_grok_tool_diff),
            ..AcpDialectHooks::default()
        };
        let warm = AcpWarmSession::open(base_cfg(&fake, tmp.path(), dialect))
            .await
            .unwrap();
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let mut cps = Vec::new();
        let mut saw_clean_usage = false;
        for prompt in ["alpha", "alpha", "with-diff-and-tool-size"] {
            let tid = match session
                .start_turn(mk_turn(prompt), InvokeOpts::default())
                .await
                .unwrap()
            {
                WitResult::Ok(id) => id,
                WitResult::Err(e) => panic!("{e}"),
            };
            while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
            {
                match ev {
                    AgentEvent::CheckpointRecorded(cp) => cps.push(cp),
                    AgentEvent::ContextUsage(u) => {
                        assert_eq!(u.used_tokens, 9000, "不得误扫 tool_call_update 顶层 used=77");
                        assert_eq!(
                            u.context_window, 128000,
                            "不得误扫 tool_call_update 顶层 size=4096 污染窗口"
                        );
                        saw_clean_usage = true;
                    }
                    AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                    AgentEvent::TurnFailed(f) => panic!("{:?}", f.error),
                    _ => {}
                }
            }
        }
        assert!(saw_clean_usage);
        assert_eq!(cps[0].occurrence, Some(0));
        assert_eq!(cps[1].occurrence, Some(1));
        assert!(matches!(
            session.get_session_diff(InvokeOpts::default()).await.unwrap(),
            WitResult::Ok(Some(_))
        ));

        // 活跃轮次运行中调用 rewind 必须返回 Err
        let hold_tid = match session
            .start_turn(mk_turn("hold-turn"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TextDelta(c) if c.turn_id == hold_tid) {
                break;
            }
        }
        let busy_rewind = session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cps[1].clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(busy_rewind, WitResult::Err(_)),
            "活跃轮次运行中 rewind 必须返回 Err: {busy_rewind:?}"
        );
        let _ = session
            .interrupt_turn(hold_tid.clone(), false, InvokeOpts::default())
            .await
            .unwrap();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == hold_tid) {
                break;
            }
        }

        // 空闲态回退至第 2 轮（cp[1]）：必须清空 diff 缓存并裁切指纹计数
        let rew = session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cps[1].clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(rew, WitResult::Ok(_)));
        assert!(
            matches!(
                session.get_session_diff(InvokeOpts::default()).await.unwrap(),
                WitResult::Ok(None)
            ),
            "回退成功后必须清空 diff_accumulator 缓存"
        );

        // 回退后再发相同 "alpha"，其 occurrence 必须为 1（而非 2）
        let tid_after = match session
            .start_turn(mk_turn("alpha"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut new_cp = None;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CheckpointRecorded(cp) if cp.turn_id == tid_after => new_cp = Some(cp),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid_after => break,
                _ => {}
            }
        }
        assert_eq!(
            new_cp.unwrap().occurrence,
            Some(1),
            "回退裁切后重发 alpha 的 occurrence 必须归位为 1"
        );
        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }
}
