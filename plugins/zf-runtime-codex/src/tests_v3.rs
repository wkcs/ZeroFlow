//! OpenAI Codex Runtime v3 契约测试与专项单元测试（零外网、零真实 `$ZF_HOME`、事件驱动零 `sleep`）。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::adapter::{Adapter, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, HookEventKind, HookSpec, InteractionMode, McpServerSpec,
    McpTransport, OptionPatch, OptionUpdateOutcome, PermissionEnforcement, PermissionReply,
    PermissionReplyDecision, RuntimeInfo, SessionOpenSpec, SkillDeliveryMode, SkillRootSpec,
    SlashCommandDescriptor, SubagentStatus, ToolPolicySpec, TransportMode, TurnRequest,
};
use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};
use zpf_codec::WitResult;
use zpf_sdk::{InvokeOpts, Result};

use crate::permissions::{
    build_codex_approval_response, build_codex_collaboration_mode,
    build_codex_permission_request_event, build_codex_thread_request, build_codex_turn_params,
    check_codex_tool_policy_hard_deny, codex_full_access_approval_policy,
    resolve_codex_permission_modes, resolve_codex_turn_policy, CODEX_MODE_AUTO_REVIEW,
    CODEX_MODE_FULL_ACCESS, CODEX_MODE_READ_ONLY, CODEX_MODE_WORKSPACE_WRITE,
};
use crate::session_v3::CodexWarmSession;
use crate::shared_server::{compute_shared_server_key, SharedAppServerPool};
use crate::subagent::{CodexSubagentTracker, CollabPhase};
use crate::{
    build_codex_user_inputs, codex_capabilities, extract_codex_file_change_output,
    extract_codex_file_change_spec, extract_codex_item_output, extract_codex_item_spec,
    parse_codex_skills_list, parse_codex_slash_action, prepare_codex_overlay_and_args,
    probe_codex_runtime, rewrite_codex_skill_tokens, truncate_head_tail_utf8, CodexSlashAction,
};

fn base_open_spec(cwd: &Path, stage_dir: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "gpt-5".into(),
        reasoning_effort: Some("medium".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: None,
        extra_args: vec![],
        system_prompt: "你是架构师".into(),
        env: vec![],
        mcp_servers: vec![],
        hooks: vec![],
        skill_roots: vec![],
        tool_policy: ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            zf_bin_path: "/bin/zf".into(),
        },
        resume_session_id: None,
    }
}

fn plain_turn(prompt: &str) -> TurnRequest {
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

#[test]
fn codex_full_access_uses_granular_approval_policy_preserving_mcp_elicitations() {
    let policy = ToolPolicySpec {
        allow_shell: true,
        allow_file_write: true,
        allowed_tools: vec![],
        disallowed_tools: vec![],
        zf_bin_path: "/bin/zf".into(),
    };

    // 1. full-access 必须使用细粒度对象（保留 mcp_elicitations=true），绝不允许退化为 "never"
    let resolved = resolve_codex_turn_policy(Some(CODEX_MODE_FULL_ACCESS), &policy, "/workspace");
    assert_eq!(resolved.effective_mode, CODEX_MODE_FULL_ACCESS);
    assert_eq!(resolved.sandbox, "danger-full-access");
    assert_eq!(resolved.sandbox_policy["type"], "dangerFullAccess");
    assert_ne!(
        resolved.approval_policy,
        json!("never"),
        "full-access 严禁使用 \"never\" 吞掉 MCP 授权"
    );
    assert_eq!(
        resolved.approval_policy,
        codex_full_access_approval_policy()
    );
    assert_eq!(resolved.approval_policy["mcp_elicitations"], true);
    assert_eq!(resolved.approval_policy["request_permissions"], false);
    assert_eq!(resolved.approval_policy["rules"], false);
    assert_eq!(resolved.approval_policy["sandbox_approval"], false);
    assert_eq!(resolved.approval_policy["skill_approval"], false);

    // 2. read-only / workspace-write / auto-review 精确映射
    let ro = resolve_codex_turn_policy(Some(CODEX_MODE_READ_ONLY), &policy, "/workspace");
    assert_eq!(ro.approval_policy, "on-request");
    assert_eq!(ro.sandbox_policy, json!({ "type": "readOnly" }));
    assert_eq!(ro.approvals_reviewer, "user");

    let ww = resolve_codex_turn_policy(Some(CODEX_MODE_WORKSPACE_WRITE), &policy, "/workspace");
    assert_eq!(ww.approval_policy, "on-request");
    assert_eq!(
        ww.sandbox_policy,
        json!({ "type": "workspaceWrite", "writableRoots": ["/workspace"] })
    );
    assert_eq!(ww.approvals_reviewer, "user");

    let ar = resolve_codex_turn_policy(Some(CODEX_MODE_AUTO_REVIEW), &policy, "/workspace");
    assert_eq!(ar.approval_policy, "on-request");
    assert_eq!(
        ar.sandbox_policy,
        json!({ "type": "workspaceWrite", "writableRoots": ["/workspace"] })
    );
    assert_eq!(ar.approvals_reviewer, "auto_review");

    // 3. allow_file_write=false 时，即便指定 full-access 也必须强制收紧到 read-only
    let ro_policy = ToolPolicySpec {
        allow_file_write: false,
        ..policy
    };
    let clamped =
        resolve_codex_turn_policy(Some(CODEX_MODE_FULL_ACCESS), &ro_policy, "/workspace");
    assert_eq!(clamped.effective_mode, CODEX_MODE_READ_ONLY);
    assert_eq!(clamped.sandbox, "read-only");
    assert_eq!(clamped.sandbox_policy["type"], "readOnly");
    assert_eq!(clamped.approval_policy, "on-request");
}

#[test]
fn codex_orthogonal_plan_sets_collaboration_mode_in_turn_start() {
    let policy = ToolPolicySpec {
        allow_shell: true,
        allow_file_write: true,
        allowed_tools: vec![],
        disallowed_tools: vec![],
        zf_bin_path: "/bin/zf".into(),
    };
    let plan_collab =
        build_codex_collaboration_mode(InteractionMode::Plan, Some("gpt-5"), Some("high"));
    assert_eq!(plan_collab["mode"], "plan");
    assert_eq!(plan_collab["settings"]["model"], "gpt-5");
    assert_eq!(plan_collab["settings"]["reasoning_effort"], "high");

    let turn_plan = build_codex_turn_params(
        "thr_1",
        "/workspace",
        vec![json!({"type": "text", "text": "先出方案"})],
        Some("gpt-5"),
        Some("high"),
        None,
        Some(CODEX_MODE_FULL_ACCESS),
        InteractionMode::Plan,
        &policy,
    );
    assert_eq!(turn_plan["collaborationMode"]["mode"], "plan");
    assert_eq!(turn_plan["collaborationMode"]["settings"]["model"], "gpt-5");
    assert_eq!(
        turn_plan["collaborationMode"]["settings"]["reasoning_effort"],
        "high"
    );
    assert_eq!(turn_plan["approvalPolicy"]["mcp_elicitations"], true);
    assert_eq!(turn_plan["sandboxPolicy"]["type"], "dangerFullAccess");

    let turn_default = build_codex_turn_params(
        "thr_1",
        "/workspace",
        vec![json!({"type": "text", "text": "开始实现"})],
        Some("gpt-5"),
        None,
        None,
        Some(CODEX_MODE_WORKSPACE_WRITE),
        InteractionMode::Default,
        &policy,
    );
    assert_eq!(turn_default["collaborationMode"]["mode"], "default");
    assert_eq!(turn_default["approvalsReviewer"], "user");
}

#[test]
fn codex_permission_modes_pruned_by_config_requirements() {
    let (all_modes, def) = resolve_codex_permission_modes(None);
    let ids: Vec<&str> = all_modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            CODEX_MODE_READ_ONLY,
            CODEX_MODE_WORKSPACE_WRITE,
            CODEX_MODE_AUTO_REVIEW,
            CODEX_MODE_FULL_ACCESS,
        ]
    );
    assert!(all_modes
        .iter()
        .all(|m| m.enforcement == PermissionEnforcement::Native && !m.requires_restart && !m.is_plan));
    assert_eq!(def.as_deref(), Some(CODEX_MODE_WORKSPACE_WRITE));

    // MDM / configRequirements 禁止 danger-full-access 且只允许 user 审校
    let reqs = json!({
        "allowedSandboxModes": ["read-only", "workspace-write"],
        "allowedApprovalPolicies": ["untrusted", "on-request"],
        "allowedApprovalsReviewers": ["user"]
    });
    let (pruned, pruned_def) = resolve_codex_permission_modes(Some(&reqs));
    let pruned_ids: Vec<&str> = pruned.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        pruned_ids,
        vec![CODEX_MODE_READ_ONLY, CODEX_MODE_WORKSPACE_WRITE]
    );
    assert_eq!(pruned_def.as_deref(), Some(CODEX_MODE_WORKSPACE_WRITE));

    // 仅允许 read-only 时默认回退 read-only
    let ro_only = json!({
        "allowedSandboxModes": ["read-only"]
    });
    let (ro_modes, ro_def) = resolve_codex_permission_modes(Some(&ro_only));
    assert_eq!(ro_modes.len(), 1);
    assert_eq!(ro_modes[0].id, CODEX_MODE_READ_ONLY);
    assert_eq!(ro_def.as_deref(), Some(CODEX_MODE_READ_ONLY));
}

#[test]
fn codex_zero_pollution_approval_reply_and_hard_policy_precheck() {
    // AllowOnce 与 AllowSession 均只能回复 accept，严禁回传 acceptForSession / acceptWithExecpolicyAmendment
    let allow_once = build_codex_approval_response(&PermissionReply {
        decision: PermissionReplyDecision::AllowOnce,
        feedback: None,
        updated_input_json: None,
    });
    assert_eq!(allow_once, json!({ "decision": "accept" }));

    let allow_session = build_codex_approval_response(&PermissionReply {
        decision: PermissionReplyDecision::AllowSession,
        feedback: None,
        updated_input_json: None,
    });
    assert_eq!(allow_session, json!({ "decision": "accept" }));

    let deny_with_fb = build_codex_approval_response(&PermissionReply {
        decision: PermissionReplyDecision::Deny,
        feedback: Some("请改用只读测试命令".into()),
        updated_input_json: None,
    });
    assert_eq!(deny_with_fb["decision"], "decline");
    assert!(deny_with_fb["reason"]
        .as_str()
        .unwrap()
        .contains("请改用只读测试命令"));

    let cancel = build_codex_approval_response(&PermissionReply {
        decision: PermissionReplyDecision::Cancel,
        feedback: None,
        updated_input_json: None,
    });
    assert_eq!(cancel, json!({ "decision": "cancel" }));

    // 硬策略前置拦截
    let restricted = ToolPolicySpec {
        allow_shell: false,
        allow_file_write: false,
        allowed_tools: vec![],
        disallowed_tools: vec!["web_search".into()],
        zf_bin_path: "/bin/zf".into(),
    };
    assert!(check_codex_tool_policy_hard_deny(
        "item/commandExecution/requestApproval",
        &json!({ "command": "rm -rf /tmp/x" }),
        &restricted
    )
    .is_some());
    assert!(check_codex_tool_policy_hard_deny(
        "item/commandExecution/requestApproval",
        &json!({ "command": "/bin/zf status" }),
        &restricted
    )
    .is_none());
    assert!(check_codex_tool_policy_hard_deny(
        "item/fileChange/requestApproval",
        &json!({ "changes": [{ "path": "src/lib.rs" }] }),
        &restricted
    )
    .is_some());

    // PermissionRequestEvent 字段提取完整性
    let ev = build_codex_permission_request_event(
        "codex-perm-1".into(),
        "turn-1".into(),
        Some("thr_child".into()),
        "item/commandExecution/requestApproval",
        &json!({
            "command": "cargo test -p zf-runtime-codex",
            "cwd": "/repo",
            "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]
        }),
    );
    assert_eq!(ev.subagent_id.as_deref(), Some("thr_child"));
    assert_eq!(ev.command.as_deref(), Some("cargo test -p zf-runtime-codex"));
    assert_eq!(ev.tool_kind, "execute");
    assert!(ev.native_options_json.contains("acceptForSession"));
}

#[test]
fn codex_subagent_tracker_handles_collab_nesting_provisional_merge_and_orphans() {
    let mut tracker = CodexSubagentTracker::new("thr_main".into());

    // 1. 先收到不含 receiverThreadIds 的 collab started -> 生成 provisional
    let (new_threads, evs1) = tracker.handle_collab_tool_item(
        CollabPhase::Started,
        &json!({
            "id": "call_collab_1",
            "type": "collabAgentToolCall",
            "tool": "spawnAgent",
            "senderThreadId": "thr_main",
            "prompt": "分析模块依赖",
            "role": "researcher"
        }),
        Some("thr_main"),
        "turn-1",
    );
    assert!(new_threads.is_empty());
    assert_eq!(evs1.len(), 1);
    let prov_id = match &evs1[0] {
        AgentEvent::SubagentStarted(s) => {
            assert!(s.replaces_provisional_id.is_none());
            assert_eq!(s.parent_call_id.as_deref(), Some("call_collab_1"));
            s.subagent_id.clone()
        }
        other => panic!("预期 SubagentStarted，实际: {other:?}"),
    };

    // 2. 收到 receiverThreadIds -> 通过 replaces_provisional_id 原地合并为规范 child threadId
    let (new_threads2, evs2) = tracker.handle_collab_tool_item(
        CollabPhase::Completed,
        &json!({
            "id": "call_collab_1",
            "type": "collabAgentToolCall",
            "tool": "spawnAgent",
            "senderThreadId": "thr_main",
            "receiverThreadIds": ["thr_child_1"],
            "agentsStates": {
                "thr_child_1": { "status": "running" }
            }
        }),
        Some("thr_main"),
        "turn-1",
    );
    assert_eq!(new_threads2, vec!["thr_child_1"]);
    assert!(evs2.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "thr_child_1"
                && s.replaces_provisional_id.as_deref() == Some(prov_id.as_str())
    )));

    // 3. 子线程发起嵌套孙子代理
    let (new_threads3, evs3) = tracker.handle_collab_tool_item(
        CollabPhase::Started,
        &json!({
            "id": "call_collab_2",
            "type": "collabAgentToolCall",
            "tool": "spawnAgent",
            "senderThreadId": "thr_child_1",
            "receiverThreadIds": ["thr_grandchild_1"],
            "prompt": "深度核查"
        }),
        Some("thr_child_1"),
        "turn-1",
    );
    assert_eq!(new_threads3, vec!["thr_grandchild_1"]);
    assert!(evs3.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "thr_grandchild_1"
                && s.parent_subagent_id.as_deref() == Some("thr_child_1")
    )));

    // 4. 重复唤醒计数
    let _ = tracker.handle_collab_tool_item(
        CollabPhase::Started,
        &json!({
            "id": "call_send_1",
            "type": "collabAgentToolCall",
            "tool": "sendInput",
            "senderThreadId": "thr_main",
            "receiverThreadIds": ["thr_child_1"],
            "prompt": "补充检查边界"
        }),
        Some("thr_main"),
        "turn-1",
    );
    assert!(tracker.wake_count("thr_child_1") >= 2);

    // 5. 父轮次结束时孤儿子代理全部确定性收口
    let orphans = tracker.finalize_turn_orphans("turn-1", false, false);
    assert_eq!(orphans.len(), 2);
    assert!(orphans.iter().all(|e| matches!(
        e,
        AgentEvent::SubagentFinished(f) if f.status == SubagentStatus::Stopped
    )));
}

#[cfg(unix)]
fn write_mock_codex_app_server(dir: &Path, name: &str, spawn_log: &Path, rpc_log: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
printf "%s\n" "$$" >> "{spawn_log}"
thr_seq=0
turn_seq=0
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock-codex-v3"}}}}}}\n' "$id"
      ;;
    *'"method":"account/read"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"requiresOpenaiAuth":true,"account":{{"email":"dev@example.com","type":"chatgpt","planType":"pro"}}}}}}\n' "$id"
      ;;
    *'"method":"model/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[{{"id":"gpt-5","displayName":"GPT-5","isDefault":true,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{{"reasoningEffort":"low"}},{{"reasoningEffort":"medium"}},{{"reasoningEffort":"high"}}]}}]}}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[]}}}}\n' "$id"
      ;;
    *'"method":"configRequirements/read"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"skills/extraRoots/set"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      thr_seq=$((thr_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_s%s"}}}}}}\n' "$id" "$thr_seq"
      ;;
    *'"method":"thread/resume"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"%s"}}}}}}\n' "$id" "$tid"
      ;;
    *'"method":"thread/compact/start"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_seq=$((turn_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_%s"}}}}}}\n' "$id" "$turn_seq"
      printf '{{"jsonrpc":"2.0","method":"item/started","params":{{"threadId":"%s","item":{{"id":"cmp_%s","type":"contextCompaction"}}}}}}\n' "$tid" "$turn_seq"
      printf '{{"jsonrpc":"2.0","method":"item/completed","params":{{"threadId":"%s","item":{{"id":"cmp_%s","type":"contextCompaction","status":"completed"}}}}}}\n' "$tid" "$turn_seq"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"trn_%s","status":"completed"}}}}}}\n' "$tid" "$turn_seq"
      ;;
    *'"method":"turn/start"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_seq=$((turn_seq + 1))
      trn="trn_${{tid}}_${{turn_seq}}"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"%s"}}}}}}\n' "$id" "$trn"
      printf '{{"jsonrpc":"2.0","method":"turn/started","params":{{"threadId":"%s","turn":{{"id":"%s"}}}}}}\n' "$tid" "$trn"
      case "$line" in
        *'"text":"PERM_FLOW"'*)
          printf '{{"jsonrpc":"2.0","id":9001,"method":"item/commandExecution/requestApproval","params":{{"threadId":"%s","turnId":"%s","command":"echo perm-ok","cwd":"/tmp","availableDecisions":["accept","acceptForSession","decline","cancel"]}}}}\n' "$tid" "$trn"
          # 等待客户端响应 9001
          while IFS= read -r resp_line; do
            printf "%s\n" "$resp_line" >> "{rpc_log}"
            case "$resp_line" in
              *'"id":9001'*)
                printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"perm-handled"}}}}\n' "$tid"
                printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
                break
                ;;
            esac
          done
          ;;
        *'"text":"USER_INPUT_FLOW"'*)
          printf '{{"jsonrpc":"2.0","id":9002,"method":"item/tool/requestUserInput","params":{{"threadId":"%s","turnId":"%s","questions":[{{"id":"q1","question":"选择环境"}}]}}}}\n' "$tid" "$trn"
          while IFS= read -r resp_line; do
            printf "%s\n" "$resp_line" >> "{rpc_log}"
            case "$resp_line" in
              *'"id":9002'*)
                printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"input-handled"}}}}\n' "$tid"
                printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
                break
                ;;
            esac
          done
          ;;
        *'"text":"SUBAGENT_FLOW"'*)
          # 1. 先发无 receiverThreadIds 的 collab started（触发 provisional）
          printf '{{"jsonrpc":"2.0","method":"item/started","params":{{"threadId":"%s","item":{{"id":"col_1","type":"collabAgentToolCall","tool":"spawnAgent","senderThreadId":"%s","prompt":"worker A"}}}}}}\n' "$tid" "$tid"
          # 2. 合并为规范 child threadId
          printf '{{"jsonrpc":"2.0","method":"item/completed","params":{{"threadId":"%s","item":{{"id":"col_1","type":"collabAgentToolCall","tool":"spawnAgent","senderThreadId":"%s","receiverThreadIds":["thr_child_a"],"agentsStates":{{"thr_child_a":{{"status":"running"}}}}}}}}}}\n' "$tid" "$tid"
          # 3. 子线程产生思考、文本与嵌套孙子线程
          printf '{{"jsonrpc":"2.0","method":"turn/started","params":{{"threadId":"thr_child_a","turn":{{"id":"trn_child_1"}}}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"item/reasoning/textDelta","params":{{"threadId":"thr_child_a","delta":"child-thinking"}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"thr_child_a","delta":"child-text"}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"item/started","params":{{"threadId":"thr_child_a","item":{{"id":"col_nested","type":"collabAgentToolCall","tool":"spawnAgent","senderThreadId":"thr_child_a","receiverThreadIds":["thr_grandchild_a"],"prompt":"nested worker"}}}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_grandchild_a","turn":{{"id":"trn_gc_1","status":"completed"}}}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_child_a","turn":{{"id":"trn_child_1","status":"completed"}}}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
          ;;
        *'"text":"INTERRUPT_FLOW"'*)
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"running"}}}}\n' "$tid"
          # 不主动完成，等待 turn/interrupt
          ;;
        *)
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"reply:%s"}}}}\n' "$tid" "$tid"
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
          ;;
      esac
      ;;
    *'"method":"turn/interrupt"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      trn=$(printf "%s" "$line" | sed -n 's/.*"turnId":"\([^"]*\)".*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"interrupted"}}}}}}\n' "$tid" "$trn"
      ;;
  esac
done
"#,
        spawn_log = spawn_log.display(),
        rpc_log = rpc_log.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

#[cfg(unix)]
struct MockCodexContractAdapter {
    binary: String,
    pool: Arc<SharedAppServerPool>,
    fake_codex_home: std::path::PathBuf,
}

#[cfg(unix)]
#[zpf_sdk::async_trait]
impl Adapter for MockCodexContractAdapter {
    async fn probe(&self) -> Result<RuntimeInfo> {
        let env = vec![EnvPair {
            key: "CODEX_HOME".into(),
            value: self.fake_codex_home.display().to_string(),
        }];
        Ok(probe_codex_runtime(Some(&self.binary), &env).await)
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(probe_codex_runtime(
            binary_path.as_deref().or(Some(&self.binary)),
            &env,
        )
        .await)
    }

    async fn probe_commands(
        &self,
        _cwd: Option<String>,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(vec![])
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        match CodexWarmSession::open_with_pool(spec, self.binary.clone(), Arc::clone(&self.pool))
            .await
        {
            Ok(s) => Ok(WitResult::Ok(AgentSession::local(s))),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codex_passes_full_v3_adapter_contract_suite() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_app_server(tmp.path(), "mock-codex-contract", &spawn_log, &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let adapter = MockCodexContractAdapter {
        binary: mock_bin.display().to_string(),
        pool: Arc::clone(&pool),
        fake_codex_home: fake_home.clone(),
    };

    let mut open_spec = base_open_spec(tmp.path(), &stage_dir);
    open_spec.binary_path = Some(mock_bin.display().to_string());
    open_spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });

    let mut fixture = ContractFixture::new(
        open_spec,
        plain_turn("turn one"),
        plain_turn("turn two"),
        OptionPatch {
            model: Some("gpt-5".into()),
            reasoning_effort: Some("high".into()),
            clear_reasoning_effort: false,
            permission_mode: Some(CODEX_MODE_FULL_ACCESS.into()),
            interaction_mode: Some(InteractionMode::Plan),
            extra_options: vec![],
        },
    );
    fixture.expected_permission_mode_ids = vec![
        CODEX_MODE_READ_ONLY.into(),
        CODEX_MODE_WORKSPACE_WRITE.into(),
        CODEX_MODE_AUTO_REVIEW.into(),
        CODEX_MODE_FULL_ACCESS.into(),
    ];
    fixture.expected_option_outcome = Some(OptionUpdateOutcome::ApplyOnNextTurn);
    fixture.permission_turn = Some(plain_turn("PERM_FLOW"));
    fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
    fixture.subagent_turn = Some(plain_turn("SUBAGENT_FLOW"));
    fixture.require_nested_subagent = true;
    fixture.require_provisional_merge = true;
    fixture.interrupt_turn = Some(plain_turn("INTERRUPT_FLOW"));
    fixture.event_timeout = Duration::from_secs(5);

    run_adapter_contract_suite(&adapter, fixture)
        .await
        .expect("Codex 必须完整通过全部 5 项 v3 契约测试");

    // 校验审批回包严格零污染：AllowSession 回传 "accept"，不含 acceptForSession
    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(rpc_text.contains(r#""id":9001"#));
    assert!(rpc_text.contains(r#""decision":"accept""#));
    assert!(!rpc_text.contains(r#""decision":"acceptForSession""#));
    assert!(!rpc_text.contains(r#""decision":"acceptWithExecpolicyAmendment""#));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_shared_app_server_multiplexes_two_sessions_and_isolates_events_by_thread_id() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage1 = tmp.path().join("stage-1");
    let stage2 = tmp.path().join("stage-2");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage1).unwrap();
    std::fs::create_dir_all(&stage2).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_app_server(tmp.path(), "mock-codex-mux", &spawn_log, &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec1 = base_open_spec(tmp.path(), &stage1);
    spec1.binary_path = Some(mock_bin.display().to_string());
    spec1.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });
    let mut spec2 = spec1.clone();
    spec2.stage_dir = stage2.display().to_string();

    // 校验两个不同 stage_dir 但同 binary/overlay内容/env 算出相同共享键
    let k1 = compute_shared_server_key(&mock_bin.display().to_string(), &spec1, None).unwrap();
    let k2 = compute_shared_server_key(&mock_bin.display().to_string(), &spec2, None).unwrap();
    assert_eq!(k1, k2);

    let s1 = AgentSession::local(
        CodexWarmSession::open_with_pool(spec1, mock_bin.display().to_string(), Arc::clone(&pool))
            .await
            .unwrap(),
    );
    let s2 = AgentSession::local(
        CodexWarmSession::open_with_pool(spec2, mock_bin.display().to_string(), Arc::clone(&pool))
            .await
            .unwrap(),
    );

    // 两个会话必须共享同一个 codex app-server 进程（仅 spawn 一次！）
    let spawns: Vec<String> = std::fs::read_to_string(&spawn_log)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        spawns.len(),
        1,
        "两个同配置会话必须复用同一个 SharedAppServer 进程，实际 spawn 记录: {spawns:?}"
    );

    let mut rx1 = s1.events(InvokeOpts::default()).await.unwrap();
    let mut rx2 = s2.events(InvokeOpts::default()).await.unwrap();

    let t1 = match s1.start_turn(plain_turn("hello-1"), InvokeOpts::default()).await.unwrap() {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("s1 start_turn 失败: {e}"),
    };
    let mut s1_texts = Vec::new();
    let mut s1_thread = String::new();
    while let Some(Ok(ev)) = rx1.recv().await {
        match ev {
            AgentEvent::SessionBound(id) => s1_thread = id,
            AgentEvent::TextDelta(c) => s1_texts.push(c.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == t1 => break,
            _ => {}
        }
    }
    assert_eq!(s1_thread, "thr_s1");
    assert_eq!(s1_texts, vec!["reply:thr_s1"]);

    // 关闭 s1 后，共享进程必须保持存活，s2 继续正常执行回合
    let _ = s1.close(InvokeOpts::default()).await.unwrap();
    assert!(!s1.health_check(InvokeOpts::default()).await.unwrap().alive);
    assert!(s2.health_check(InvokeOpts::default()).await.unwrap().alive);

    let t2 = match s2.start_turn(plain_turn("hello-2"), InvokeOpts::default()).await.unwrap() {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("s2 start_turn 失败: {e}"),
    };
    let mut s2_texts = Vec::new();
    let mut s2_thread = String::new();
    while let Some(Ok(ev)) = rx2.recv().await {
        match ev {
            AgentEvent::SessionBound(id) => s2_thread = id,
            AgentEvent::TextDelta(c) => s2_texts.push(c.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == t2 => break,
            _ => {}
        }
    }
    assert_eq!(s2_thread, "thr_s2");
    assert_eq!(s2_texts, vec!["reply:thr_s2"]);

    // s2 也关闭后，全部租约归零，共享进程与 Overlay 彻底释放
    let _ = s2.close(InvokeOpts::default()).await.unwrap();
    assert!(!s2.health_check(InvokeOpts::default()).await.unwrap().alive);
    assert_eq!(pool.active_server_count().await, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_bridges_request_user_input_and_apply_on_next_turn_options() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_app_server(tmp.path(), "mock-codex-ui", &spawn_log, &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 切换 full-access + 正交 Plan，校验 ApplyOnNextTurn
    let outcome = session
        .update_options(
            OptionPatch {
                model: Some("gpt-5".into()),
                reasoning_effort: Some("high".into()),
                clear_reasoning_effort: false,
                permission_mode: Some(CODEX_MODE_FULL_ACCESS.into()),
                interaction_mode: Some(InteractionMode::Plan),
                extra_options: vec![],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(outcome, WitResult::Ok(OptionUpdateOutcome::ApplyOnNextTurn)));

    let tid = match session
        .start_turn(plain_turn("USER_INPUT_FLOW"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    let mut answered = false;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::UserInputRequested(req) => {
                assert_eq!(req.turn_id, tid);
                assert!(req.payload_json.contains("选择环境"));
                let res = session
                    .respond_user_input(
                        req.request_id,
                        r#"{"q1":{"answers":["staging"]}}"#.into(),
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
                assert!(matches!(res, WitResult::Ok(())));
                answered = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    assert!(answered);
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    let turn_start_line = rpc_text
        .lines()
        .find(|l| l.contains(r#""method":"turn/start""#))
        .expect("应包含 turn/start 请求");
    let parsed: Value = serde_json::from_str(turn_start_line).unwrap();
    assert_eq!(parsed["params"]["collaborationMode"]["mode"], "plan");
    assert_eq!(parsed["params"]["approvalPolicy"]["mcp_elicitations"], true);
    assert_eq!(parsed["params"]["sandboxPolicy"]["type"], "dangerFullAccess");
}

#[test]
fn codex_v3_preserves_existing_helpers_overlay_and_parsing() {
    let caps = codex_capabilities(true);
    assert_eq!(caps.transport, TransportMode::AppServer);
    assert!(caps.supports_orthogonal_plan);
    assert!(caps.supports_native_subagents);
    assert!(caps.supports_stop_subagent);
    assert!(caps.supports_live_permission_callback);
    assert!(caps.supports_user_input_callback);
    assert_eq!(caps.skill_delivery, SkillDeliveryMode::NativeRoots);
    assert!(!caps.instructions_each_start);

    // 保留现有辅助函数行为
    assert_eq!(
        parse_codex_slash_action("/compact", false),
        CodexSlashAction::Compact
    );
    assert_eq!(
        parse_codex_slash_action("/review check errors", false),
        CodexSlashAction::Review {
            instructions: Some("check errors".into())
        }
    );
    assert_eq!(
        rewrite_codex_skill_tokens("请用 /skill:sp-tdd 检查"),
        "请用 $sp-tdd 检查"
    );

    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("ui.png");
    std::fs::write(&img, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
    let items = build_codex_user_inputs(
        "检查截图",
        &[AttachmentItem {
            name: "ui.png".into(),
            mime: "image/png".into(),
            path: img.display().to_string(),
            size_bytes: 4,
            is_image: true,
        }],
    );
    assert_eq!(items.len(), 2);
    assert_eq!(items[1]["type"], "localImage");

    // 验证 Overlay 隔离与零污染
    let fake_user_home = dir.path().join("real-codex-home");
    let stage = dir.path().join("stage");
    std::fs::create_dir_all(&fake_user_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(fake_user_home.join("auth.json"), r#"{"access_token":"ok"}"#).unwrap();
    std::fs::write(
        fake_user_home.join("config.toml"),
        "model = \"gpt-5\"\n[mcp_servers.user_own]\nurl = \"https://u.example.com\"\n",
    )
    .unwrap();
    let mut spec = base_open_spec(dir.path(), &stage);
    spec.mcp_servers.push(McpServerSpec {
        id: "zeroflow-ui".into(),
        transport: McpTransport::Stdio,
        command: Some("/bin/zf".into()),
        args: vec!["ui-mcp".into()],
        url: None,
        headers: vec![],
        env: vec![],
        priority: true,
    });
    spec.hooks.push(HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".into()),
        command: "/bin/zf".into(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 5,
    });
    spec.skill_roots.push(SkillRootSpec {
        id: "s1".into(),
        root_dir: "/tmp/flat".into(),
        plugin_dir: "/tmp/plugin".into(),
    });
    let (thread_method, thread_params) = build_codex_thread_request(&spec);
    assert_eq!(thread_method, "thread/start");
    assert_ne!(thread_params["approvalPolicy"], "never");

    let cfg_before = std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap();
    {
        let prepared =
            prepare_codex_overlay_and_args(&spec, Some(fake_user_home.clone())).unwrap();
        assert!(prepared.overlay.root().join("auth.json").exists());
        assert!(prepared
            .env
            .iter()
            .any(|(k, v)| k == "ZF_RUNTIME" && v == "codex"));
    }
    assert_eq!(
        std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap(),
        cfg_before
    );

    // 验证 skills 解析、file_change 与头尾截断辅助函数
    let parsed_skills = parse_codex_skills_list(&json!({
        "result": { "data": [{ "skills": [{ "name": "tdd", "enabled": true, "description": "desc" }] }] }
    }));
    assert_eq!(parsed_skills.len(), 1);
    let fc = json!({
        "id": "fc1",
        "type": "fileChange",
        "changes": [{ "path": "src/a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n" }]
    });
    assert!(extract_codex_file_change_spec(&fc).unwrap().starts_with("file_change:"));
    assert!(extract_codex_file_change_output(&fc).unwrap().contains("+b"));
    assert!(extract_codex_item_spec("webSearch", &json!({"query":"rust"})).starts_with("web_search:"));
    assert!(extract_codex_item_output("commandExecution", &json!({"exitCode":2,"aggregatedOutput":"boom"}), "failed").contains("[exit=2]"));
    assert!(truncate_head_tail_utf8(&format!("头{}尾", "中".repeat(400)), 256).contains("尾"));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_stop_subagent_sends_turn_interrupt_on_child_thread_and_hard_policy_blocks_shell() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-codex-sub-stop");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_main_stop"}}}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_main_1"}}}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/started","params":{{"threadId":"thr_main_stop","turn":{{"id":"trn_main_1"}}}}}}\n'
      # 1. 先发一个会被 tool_policy(allow_shell=false) 直接 decline 的审批请求
      printf '{{"jsonrpc":"2.0","id":9100,"method":"item/commandExecution/requestApproval","params":{{"threadId":"thr_main_stop","command":"echo forbidden"}}}}\n'
      while IFS= read -r rline; do
        printf "%s\n" "$rline" >> "{rpc_log}"
        case "$rline" in
          *'"id":9100'*) break ;;
        esac
      done
      # 2. 启动长驻子线程等待 stop_subagent
      printf '{{"jsonrpc":"2.0","method":"item/started","params":{{"threadId":"thr_main_stop","item":{{"id":"col_stop_1","type":"collabAgentToolCall","tool":"spawnAgent","senderThreadId":"thr_main_stop","receiverThreadIds":["thr_child_stop"],"prompt":"long job"}}}}}}\n'
      printf '{{"jsonrpc":"2.0","method":"turn/started","params":{{"threadId":"thr_child_stop","turn":{{"id":"trn_child_stop_1"}}}}}}\n'
      printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"thr_child_stop","delta":"child-working"}}}}\n'
      ;;
    *'"method":"turn/interrupt"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_child_stop","turn":{{"id":"trn_child_stop_1","status":"interrupted"}}}}}}\n'
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_main_stop","turn":{{"id":"trn_main_1","status":"completed"}}}}}}\n'
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.tool_policy.allow_shell = false;
    spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });

    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();
    let tid = match session
        .start_turn(plain_turn("run"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };

    let mut saw_perm_event = false;
    let mut child_stopped = false;
    let mut stop_sent = false;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequested(_) => saw_perm_event = true,
            AgentEvent::TextDelta(chunk) if chunk.subagent_id.as_deref() == Some("thr_child_stop") && !stop_sent => {
                stop_sent = true;
                let res = session
                    .stop_subagent("thr_child_stop".into(), InvokeOpts::default())
                    .await
                    .unwrap();
                assert!(matches!(res, WitResult::Ok(())));
            }
            AgentEvent::SubagentFinished(f) if f.subagent_id == "thr_child_stop" => {
                assert_eq!(f.status, SubagentStatus::Stopped);
                child_stopped = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    assert!(!saw_perm_event, "allow_shell=false 必须硬拦截审批，绝不上报 PermissionRequested");
    assert!(child_stopped);
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(rpc_text.contains(r#""id":9100"#) && rpc_text.contains(r#""decision":"decline""#));
    assert!(rpc_text.contains(r#""method":"turn/interrupt""#));
    assert!(rpc_text.contains(r#""threadId":"thr_child_stop""#));
    assert!(rpc_text.contains(r#""turnId":"trn_child_stop_1""#));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_steer_error_isolation_and_handoff_inject_and_skills_degradation() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(
        stage.join("handoff-inject-items.json"),
        json!({
            "items": [{ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "state" }] }],
            "user_prompt": "CLEAN_MSG",
            "fallback_prompt": "FALLBACK_PRELUDE\n\nCLEAN_MSG"
        })
        .to_string(),
    )
    .unwrap();

    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-codex-degrade");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/extraRoots/set"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"not supported"}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_deg_1"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/inject_items"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"inject not found"}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_deg_1"}}}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"thr_deg_1","delta":"working"}}}}\n'
      ;;
    *'"method":"turn/steer"'*)
      case "$line" in
        *bad-steer*)
          printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"steer rejected"}}}}\n' "$id"
          ;;
        *)
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"thr_deg_1","delta":"-ok"}}}}\n'
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_deg_1","turn":{{"id":"trn_deg_1","status":"completed"}}}}}}\n'
          ;;
      esac
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });
    spec.skill_roots.push(SkillRootSpec {
        id: "sk1".into(),
        root_dir: "/tmp/skills-x".into(),
        plugin_dir: "/tmp/plugin-x".into(),
    });

    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();
    let tid = match session
        .start_turn(plain_turn("CLEAN_MSG"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };

    let mut degraded = Vec::new();
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::CapabilityDegraded(code) => degraded.push(code),
            AgentEvent::TextDelta(c) if c.delta == "working" => break,
            _ => {}
        }
    }
    assert!(degraded.iter().any(|c| c == "codex_skills_extra_roots_unsupported"));
    assert!(degraded.iter().any(|c| c == "codex_thread_inject_items_unsupported"));

    // steer 被拒不误杀主轮次，随后合法 steer 成功收敛
    let bad = session
        .steer_turn(tid.clone(), "bad-steer".into(), vec![], InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(bad, WitResult::Err(ref m) if m.contains("steer rejected")));
    let good = session
        .steer_turn(tid.clone(), "good-steer".into(), vec![], InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(good, WitResult::Ok(())));

    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
            break;
        }
    }
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    let turn_line = rpc_text
        .lines()
        .find(|l| l.contains(r#""method":"turn/start""#))
        .unwrap();
    assert!(turn_line.contains("FALLBACK_PRELUDE"));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_evict_if_sole_lease_respects_lease_count_atomically() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage1 = tmp.path().join("stage-1");
    let stage2 = tmp.path().join("stage-2");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage1).unwrap();
    std::fs::create_dir_all(&stage2).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_app_server(tmp.path(), "mock-codex-evict", &spawn_log, &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec1 = base_open_spec(tmp.path(), &stage1);
    spec1.binary_path = Some(mock_bin.display().to_string());
    spec1.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });
    let mut spec2 = spec1.clone();
    spec2.stage_dir = stage2.display().to_string();

    let key = compute_shared_server_key(&mock_bin.display().to_string(), &spec1, None).unwrap();
    let (lease1, _rx1) = pool.acquire(&mock_bin.display().to_string(), &spec1).await.unwrap();
    let (lease2, _rx2) = pool.acquire(&mock_bin.display().to_string(), &spec2).await.unwrap();
    let srv = Arc::clone(lease1.server());
    assert_eq!(srv.lease_count(), 2);

    // 2 条租约共存时原子驱逐必须返回 false，且共享实例仍在池中
    assert!(!pool.evict_if_sole_lease(&key, &srv).await);
    assert_eq!(pool.active_server_count().await, 1);

    // 释放一条租约后仅剩独占租约，原子驱逐必须返回 true 并立即摘除
    lease2.release().await;
    assert_eq!(srv.lease_count(), 1);
    assert!(pool.evict_if_sole_lease(&key, &srv).await);
    assert_eq!(pool.active_server_count().await, 0);
    // 再次调用应返回 false（幂等）
    assert!(!pool.evict_if_sole_lease(&key, &srv).await);

    lease1.release().await;
    assert_eq!(pool.active_server_count().await, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_retired_thread_late_notification_does_not_crosstalk_to_sibling_session() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage1 = tmp.path().join("stage-1");
    let stage2 = tmp.path().join("stage-2");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage1).unwrap();
    std::fs::create_dir_all(&stage2).unwrap();

    let mock_bin = tmp.path().join("mock-codex-retired-thread");
    let script = r#"#!/bin/sh
thread_seq=0
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock"}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      thread_seq=$((thread_seq + 1))
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thr_sib_%s"}}}\n' "$id" "$thread_seq"
      ;;
    *'"method":"turn/start"'*)
      case "$line" in
        *'"threadId":"thr_sib_2"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_sib_2"}}}\n' "$id"
          # s1 已关闭，此时 s2 是唯一存活会话；故意注入已退休 thr_sib_1、其子线程及未知线程的迟到帧
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_sib_1","delta":"LEAK_FROM_S1"}}\n'
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_sib_1_child","parentThreadId":"thr_sib_1","delta":"LEAK_FROM_S1_CHILD"}}\n'
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_unknown_999","delta":"LEAK_FROM_UNKNOWN"}}\n'
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_sib_2","delta":"GOOD_S2"}}\n'
          printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thr_sib_2","turn":{"id":"trn_sib_2","status":"completed"}}}\n'
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_sib_1"}}}\n' "$id"
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_sib_1","delta":"OK_S1"}}\n'
          printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thr_sib_1","turn":{"id":"trn_sib_1","status":"completed"}}}\n'
          ;;
      esac
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec1 = base_open_spec(tmp.path(), &stage1);
    spec1.binary_path = Some(mock_bin.display().to_string());
    spec1.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });
    let mut spec2 = spec1.clone();
    spec2.stage_dir = stage2.display().to_string();

    let s1 = AgentSession::local(
        CodexWarmSession::open_with_pool(spec1, mock_bin.display().to_string(), Arc::clone(&pool))
            .await
            .unwrap(),
    );
    let s2 = AgentSession::local(
        CodexWarmSession::open_with_pool(spec2, mock_bin.display().to_string(), Arc::clone(&pool))
            .await
            .unwrap(),
    );
    let mut rx2 = s2.events(InvokeOpts::default()).await.unwrap();

    // 先关闭 s1，确保共享服务端内仅剩 s2 一个存活会话
    let _ = s1.close(InvokeOpts::default()).await.unwrap();

    let t2 = match s2
        .start_turn(plain_turn("check-isolation"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("s2 start_turn 失败: {e}"),
    };
    let mut s2_texts = Vec::new();
    while let Some(Ok(ev)) = rx2.recv().await {
        match ev {
            AgentEvent::TextDelta(c) => s2_texts.push(c.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == t2 => break,
            _ => {}
        }
    }
    assert_eq!(
        s2_texts,
        vec!["GOOD_S2"],
        "已注销或未知 thread_id 的迟到通知绝不可串话到存活的兄弟会话"
    );

    let _ = s2.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_retired_turn_id_late_completed_and_deltas_ignored_while_codex_turn_id_none() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();

    let mock_bin = tmp.path().join("mock-codex-retired-turn");
    let script = r#"#!/bin/sh
turn_seq=0
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock"}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thr_ret_turn"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      turn_seq=$((turn_seq + 1))
      if [ "$turn_seq" -eq 1 ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_old_1"}}}\n' "$id"
        printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_ret_turn","turnId":"trn_old_1","delta":"FIRST_OK"}}\n'
        printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thr_ret_turn","turn":{"id":"trn_old_1","status":"completed"}}}\n'
      else
        # 刻意延迟 turn/start 响应，使新轮次保持 codex_turn_id == None 窗口；先注入旧轮次迟到帧并用审批回包做零 sleep FIFO 屏障
        printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_ret_turn","turnId":"trn_old_1","delta":"STALE_DELTA"}}\n'
        printf '{"jsonrpc":"2.0","method":"error","params":{"threadId":"thr_ret_turn","turnId":"trn_old_1","error":{"message":"STALE_ERROR"}}}\n'
        printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thr_ret_turn","turn":{"id":"trn_old_1","status":"completed"}}}\n'
        printf '{"jsonrpc":"2.0","id":9501,"method":"item/commandExecution/requestApproval","params":{"threadId":"thr_ret_turn","command":"echo sync-barrier"}}\n'
        while IFS= read -r rline; do
          case "$rline" in
            *'"id":9501'*) break ;;
          esac
        done
        printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_new_2"}}}\n' "$id"
        printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thr_ret_turn","turnId":"trn_new_2","delta":"FRESH_DELTA"}}\n'
        printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thr_ret_turn","turn":{"id":"trn_new_2","status":"completed"}}}\n'
      fi
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });

    let session = Arc::new(AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    ));
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 轮次 1 正常完成，trn_old_1 进入 retired_codex_turn_ids
    let t1 = match session
        .start_turn(plain_turn("turn-1"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("turn 1 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t1) {
            break;
        }
    }

    // 轮次 2 在 tokio::spawn 中发起（turn/start 响应刻意挂在 FIFO 屏障之后），主任务立即消费事件
    let session_for_t2 = Arc::clone(&session);
    let t2_handle = tokio::spawn(async move {
        match session_for_t2
            .start_turn(plain_turn("turn-2"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("turn 2 失败: {e}"),
        }
    });

    let mut t2_texts = Vec::new();
    let mut t2_warnings = Vec::new();
    let mut saw_barrier = false;
    let mut started_t2_id = None;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::TurnStarted(id) => started_t2_id = Some(id),
            AgentEvent::TextDelta(c) => t2_texts.push(c.delta),
            AgentEvent::Warning(w) => t2_warnings.push(w),
            AgentEvent::PermissionRequested(req) => {
                // 到达屏障时前面三条迟到帧已完成处理，t2 仍必须保持活跃
                saw_barrier = true;
                assert!(
                    session.health_check(InvokeOpts::default()).await.unwrap().busy,
                    "迟到 turn/completed 不得在 codex_turn_id == None 窗口误收口新轮次"
                );
                let _ = session
                    .respond_permission(
                        req.request_id,
                        PermissionReply {
                            decision: PermissionReplyDecision::AllowOnce,
                            feedback: None,
                            updated_input_json: None,
                        },
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
            }
            AgentEvent::TurnCompleted(done) => {
                assert!(saw_barrier, "t2 不得在 FIFO 屏障放行前就被迟到帧收口");
                assert_eq!(started_t2_id.as_deref(), Some(done.turn_id.as_str()));
                break;
            }
            _ => {}
        }
    }
    let t2 = t2_handle.await.unwrap();
    assert_eq!(started_t2_id.as_deref(), Some(t2.as_str()));
    assert_eq!(t2_texts, vec!["FRESH_DELTA"]);
    assert!(
        t2_warnings.is_empty(),
        "迟到 error 不得污染新轮次，实际 warnings: {t2_warnings:?}"
    );
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_exposes_service_tier_option_and_passes_on_turn_start() {
    use std::os::unix::fs::PermissionsExt;
    use zf_contracts::zeroflow_runtime::types::{OptionKind, OptionRole, OptionValue};

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-codex-speed");
    // 故意先返回 model/list 再返回 account/read（带 supportsFastMode: true），校验乱序合并也能挂载 service_tier。
    let script = format!(
        r#"#!/bin/sh
turn_seq=0
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock-speed"}}}}}}\n' "$id"
      ;;
    *'"method":"model/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[{{"id":"gpt-5","displayName":"GPT-5","isDefault":true,"supportedServiceTiers":["default","fast"],"serviceTier":"default"}},{{"id":"gpt-5-acct","displayName":"GPT-5 Acct"}},{{"id":"gpt-5-nofast","displayName":"GPT-5 NoFast","supportsFastMode":false}}]}}}}\n' "$id"
      ;;
    *'"method":"account/read"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"requiresOpenaiAuth":true,"supportsFastMode":true,"account":{{"email":"speed@example.com","type":"chatgpt","planType":"pro"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[]}}}}\n' "$id"
      ;;
    *'"method":"configRequirements/read"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_speed_1"}}}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      turn_seq=$((turn_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_sp_%s"}}}}}}\n' "$id" "$turn_seq"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_speed_1","turn":{{"id":"trn_sp_%s","status":"completed"}}}}}}\n' "$turn_seq"
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env = vec![EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    }];
    let info = probe_codex_runtime(Some(&mock_bin.display().to_string()), &env).await;
    let gpt5 = info.models.iter().find(|m| m.id == "gpt-5").unwrap();
    let tier_opt = gpt5
        .options
        .iter()
        .find(|o| o.id == "service_tier")
        .expect("model/list 声明 serviceTier 时必须挂接 service_tier 选项");
    assert_eq!(tier_opt.label, "Speed");
    assert_eq!(tier_opt.kind, OptionKind::Select);
    assert_eq!(tier_opt.role, OptionRole::Speed);
    let choice_vals: Vec<&str> = tier_opt.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(choice_vals, vec!["default", "fast"]);

    let acct_model = info.models.iter().find(|m| m.id == "gpt-5-acct").unwrap();
    assert!(
        acct_model.options.iter().any(|o| o.id == "service_tier"),
        "account/read 表明支持 fast tier 时也应挂接 service_tier"
    );
    let nofast_model = info.models.iter().find(|m| m.id == "gpt-5-nofast").unwrap();
    assert!(
        !nofast_model.options.iter().any(|o| o.id == "service_tier"),
        "模型显式声明 supportsFastMode=false 时不应挂接 service_tier"
    );

    // 边界回归：裸 serviceTier="default" 或仅 ["default"] 均不得暴露 service_tier，也不得伪造 "fast"。
    let default_only_acct = crate::extract_account_service_tier_support(&json!({
        "serviceTier": "default",
        "supportedServiceTiers": ["default"]
    }));
    assert!(!default_only_acct.supports_fast);
    assert!(
        crate::extract_codex_service_tier_option(
            &json!({ "id": "m-default-only", "serviceTier": "default" }),
            &default_only_acct
        )
        .is_none(),
        "裸 serviceTier=default 不得暴露 service_tier 选项"
    );
    assert!(
        crate::extract_codex_service_tier_option(
            &json!({ "id": "m-arr-default", "supportedServiceTiers": ["default"] }),
            &default_only_acct
        )
        .is_none(),
        "supportedServiceTiers=[\"default\"] 不得伪造 fast 选项"
    );
    // 账号声明真实 ["default", "flex"] 时，模型应复用账号声明而非硬编码 ["default", "fast"]。
    let flex_acct = crate::extract_account_service_tier_support(&json!({
        "supportedServiceTiers": ["default", "flex"]
    }));
    assert!(flex_acct.supports_fast);
    let flex_opt = crate::extract_codex_service_tier_option(&json!({ "id": "m-flex" }), &flex_acct)
        .expect("账号声明多档位时应挂接 service_tier");
    let flex_vals: Vec<&str> = flex_opt.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(flex_vals, vec!["default", "flex"]);
    assert!(
        crate::extract_codex_service_tier_option(
            &json!({ "id": "m-block", "supportsFastMode": false, "supportedServiceTiers": ["default"] }),
            &flex_acct
        )
        .is_none(),
        "模型显式 supportsFastMode=false 且自身无非 default 档位时不得继承账号级支持"
    );
    assert!(
        crate::extract_codex_service_tier_option(
            &json!({ "id": "m-only-default", "supportedServiceTiers": ["default"] }),
            &flex_acct
        )
        .is_none(),
        "模型显式仅声明 [\"default\"] 时不得伪造或继承其他档位"
    );

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env = env;
    spec.extra_options = vec![
        OptionValue {
            id: "  __zf_speed ".into(),
            value: "fast".into(),
        },
        OptionValue {
            id: " service_tier ".into(),
            value: "fast".into(),
        },
    ];

    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 轮次 1：继承会话 extra_options 中的 service_tier=fast，且剥离 __zf_* 合成选项。
    let t1 = match session
        .start_turn(plain_turn("turn-fast"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t1 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t1) {
            break;
        }
    }

    // 轮次 2：extra_options_override 将 service_tier 设为 default，应省略 serviceTier 字段。
    let mut override_turn = plain_turn("turn-default-override");
    override_turn.extra_options_override = vec![OptionValue {
        id: "service_tier".into(),
        value: "default".into(),
    }];
    let t2 = match session
        .start_turn(override_turn, InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t2 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t2) {
            break;
        }
    }

    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_lines: Vec<Value> = std::fs::read_to_string(&rpc_log)
        .unwrap()
        .lines()
        .filter(|l| l.contains(r#""method":"turn/start""#))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rpc_lines.len(), 2);
    assert_eq!(rpc_lines[0]["params"]["serviceTier"], "fast");
    assert!(rpc_lines[0]["params"].get("__zf_speed").is_none());
    assert!(rpc_lines[1]["params"].get("serviceTier").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn codex_clear_reasoning_effort_omits_effort_on_next_turn() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-codex-clear-effort");
    let script = format!(
        r#"#!/bin/sh
turn_seq=0
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[]}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_ce_1"}}}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      turn_seq=$((turn_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_ce_%s"}}}}}}\n' "$id" "$turn_seq"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_ce_1","turn":{{"id":"trn_ce_%s","status":"completed"}}}}}}\n' "$turn_seq"
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.reasoning_effort = Some("high".into());
    spec.env.push(EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    });

    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let t1 = match session
        .start_turn(plain_turn("first"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t1 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t1) {
            break;
        }
    }

    let outcome = session
        .update_options(
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: true,
                permission_mode: None,
                interaction_mode: None,
                extra_options: Vec::new(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(outcome, WitResult::Ok(OptionUpdateOutcome::ApplyOnNextTurn)));

    let t2 = match session
        .start_turn(plain_turn("second"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t2 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t2) {
            break;
        }
    }
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_lines: Vec<Value> = std::fs::read_to_string(&rpc_log)
        .unwrap()
        .lines()
        .filter(|l| l.contains(r#""method":"turn/start""#))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rpc_lines.len(), 2);
    assert_eq!(rpc_lines[0]["params"]["effort"], "high");
    assert!(
        rpc_lines[1]["params"].get("effort").is_none(),
        "clear_reasoning_effort 后下一轮 turn/start 必须省略 effort"
    );
    assert!(
        rpc_lines[1]["params"]["collaborationMode"]["settings"]
            .get("reasoning_effort")
            .is_none(),
        "clear_reasoning_effort 后 collaborationMode.settings 不应再含 reasoning_effort"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn codex_probe_commands_includes_local_dot_codex_prompts_and_emits_commands_updated() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("proj");
    let fake_home = tmp.path().join("fake-codex-home");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(cwd.join(".codex/prompts")).unwrap();
    std::fs::create_dir_all(fake_home.join("prompts")).unwrap();
    std::fs::create_dir_all(&stage).unwrap();

    std::fs::write(
        cwd.join(".codex/prompts/review-pr.md"),
        "---\ndescription: Review pull request\nargument-hint: \"{{pr}}\"\n---\nReview {{pr}}\n",
    )
    .unwrap();
    std::fs::write(
        fake_home.join("prompts/global-note.md"),
        "---\ndescription: Global note\n---\nWrite concise notes\n",
    )
    .unwrap();
    // 同名 compact 模板不应把已有内置命令 compact 的 insert_only 翻转为 true。
    std::fs::write(
        cwd.join(".codex/prompts/compact.md"),
        "---\ndescription: Local compact\nargument-hint: \"{{focus}}\"\n---\nCompact {{focus}}\n",
    )
    .unwrap();

    let mock_bin = tmp.path().join("mock-codex-cmds");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock-cmds"}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"data":[{"skills":[{"name":"tdd-check","enabled":true,"description":"Run TDD","scope":"repo"},{"name":"mcp__github__open_pr","enabled":true,"description":"Open PR","scope":"mcp"}]}]}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thr_cmds_1"}}}\n' "$id"
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env = vec![EnvPair {
        key: "CODEX_HOME".into(),
        value: fake_home.display().to_string(),
    }];
    let cmds = crate::CodexRuntimeImpl
        .probe_commands(
            Some(cwd.display().to_string()),
            Some(mock_bin.display().to_string()),
            env.clone(),
        )
        .await
        .unwrap();

    assert!(cmds.iter().any(|c| c.name == "compact" && !c.insert_only));
    assert!(cmds.iter().any(|c| c.name == "review-pr" && c.insert_only));
    assert!(cmds.iter().any(|c| c.name == "global-note"));
    assert!(cmds.iter().any(|c| c.name == "tdd-check" && c.kind == "skill"));
    assert!(cmds
        .iter()
        .any(|c| c.name == "mcp__github__open_pr" && c.kind == "mcp_prompt"));

    // 合并回归：即使主命令为非 builtin 且缺少 argument_hint，本地模板也不得翻转主命令 insert_only。
    let primary_cmd = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: Some("Run deploy".into()),
        argument_hint: None,
        kind: "command".into(),
        aliases: Vec::new(),
        insert_only: false,
        source: Some("custom".into()),
    }];
    let local_tpl = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: None,
        argument_hint: Some("{{env}}".into()),
        kind: "command".into(),
        aliases: Vec::new(),
        insert_only: true,
        source: Some("project".into()),
    }];
    let merged_cmd = crate::merge_codex_slash_commands(primary_cmd, local_tpl);
    assert_eq!(merged_cmd.len(), 1);
    assert_eq!(merged_cmd[0].argument_hint.as_deref(), Some("{{env}}"));
    assert!(
        !merged_cmd[0].insert_only,
        "合并副项本地模板时绝不得将主命令 insert_only 翻转为 true"
    );

    let pool = Arc::new(SharedAppServerPool::new());
    let mut spec = base_open_spec(&cwd, &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env = env;
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let emitted = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(ev)) = rx.recv().await {
            if let AgentEvent::CommandsUpdated(list) = ev {
                return Some(list);
            }
        }
        None
    })
    .await
    .expect("等待 CommandsUpdated 超时")
    .expect("会话初始化后必须发射 CommandsUpdated");

    assert!(emitted.iter().any(|c| c.name == "review-pr"));
    assert!(emitted.iter().any(|c| c.name == "global-note"));
    assert!(emitted
        .iter()
        .any(|c| c.name == "mcp__github__open_pr" && c.kind == "mcp_prompt"));
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_context_window_prefers_rpc_then_cache_then_known_family() {
    use std::os::unix::fs::PermissionsExt;
    use zf_contracts::zeroflow_runtime::types::AuthState;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("fake-codex-home");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::write(
        fake_home.join("models_cache.json"),
        json!({
            "models": [
                { "slug": "gpt-5", "context_window": 333_000 },
                { "slug": "gpt-5-cache", "context_window": 272_000 }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let mock_bin = tmp.path().join("mock-codex-ctx");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock-ctx"}}}\n' "$id"
      ;;
    *'"method":"account/read"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"requiresOpenaiAuth":true,"account":null}}\n' "$id"
      ;;
    *'"method":"model/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"data":[{"id":"gpt-5","contextWindow":500000},{"id":"gpt-5-cache"},{"id":"gpt-5.1"},{"id":"o3-mini"},{"id":"o4-mini"},{"id":"codex-mini-latest"},{"id":"totally-unknown-x1"},{"id":"o30-not-o3"}]}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"data":[]}}\n' "$id"
      ;;
    *'"method":"configRequirements/read"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 显式置空 OPENAI_API_KEY，避免宿主机 shell 环境变量干扰未登录断言。
    let env = vec![
        EnvPair {
            key: "CODEX_HOME".into(),
            value: fake_home.display().to_string(),
        },
        EnvPair {
            key: "OPENAI_API_KEY".into(),
            value: String::new(),
        },
    ];
    let info = probe_codex_runtime(Some(&mock_bin.display().to_string()), &env).await;
    assert_eq!(info.auth.state, AuthState::Unauthenticated);
    assert_eq!(info.auth.login_hint.as_deref(), Some("codex login"));

    let cw = |id: &str| {
        info.models
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("缺少模型 {id}"))
            .context_window
    };
    assert_eq!(cw("gpt-5"), 500_000, "应优先采用 model/list 返回的 contextWindow");
    assert_eq!(cw("gpt-5-cache"), 272_000, "缺失 RPC 字段时应回退到 models_cache.json");
    assert_eq!(cw("gpt-5.1"), 400_000, "gpt-5* 已知家族回退");
    assert_eq!(cw("o3-mini"), 200_000, "o3* 已知家族回退");
    assert_eq!(cw("o4-mini"), 200_000, "o4* 已知家族回退");
    assert_eq!(cw("codex-mini-latest"), 200_000, "codex* 已知家族回退");
    assert_eq!(cw("totally-unknown-x1"), 0, "未知模型必须诚实填 0");
    assert_eq!(cw("o30-not-o3"), 0, "不得把非 o3 家族误匹配为 o3*");

    // 探测 RPC 异常退出且无 OPENAI_API_KEY 时应诚实返回 AuthState::Unknown。
    let broken_bin = tmp.path().join("mock-codex-broken");
    std::fs::write(&broken_bin, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&broken_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let unknown_info = probe_codex_runtime(Some(&broken_bin.display().to_string()), &env).await;
    assert_eq!(unknown_info.auth.state, AuthState::Unknown);
    assert_eq!(unknown_info.auth.login_hint.as_deref(), Some("codex login"));
}
