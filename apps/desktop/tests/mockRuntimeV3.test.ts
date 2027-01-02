import { describe, expect, it } from "bun:test";
import { mockBackend } from "../src/preview/mockBackend";
import { localPreviewRpcDelegate } from "../src/preview/localPreviewRpc";
import { mockHostBackend } from "../src/preview/mockHostBackend";
import { createMockRuntimeV3Ops } from "../src/preview/mockRuntimeV3";
import { enrichMockRuntimesV3, V3_DEMO_PLAIN_FLOW_ID } from "../src/preview/mockRuntimeV3Fixtures";
import type {
  FlowRecord,
  FlowRuntimeV3State,
  RewindOrchestratorOutcome,
  SideQuestionOutcome,
  TranscriptItemRecord,
  TurnDiffRecord,
} from "../src/types";

describe("Phase 3A 6-runtime mock capability matrix & RPC parity", () => {
  it("exposes honest 6-class Phase 3A capabilities in probeRuntimes", async () => {
    const runtimes = await mockBackend.probeRuntimes();
    const byId = new Map(runtimes.map((r) => [r.id, r.capabilities]));

    expect(byId.get("claude-code")?.rewind).toBe("history-and-files");
    expect(byId.get("claude-code")?.side_question).toBe("native");
    expect(byId.get("claude-code")?.supports_compact_instructions).toBe(true);
    expect(byId.get("claude-code")?.supports_fork).toBe(true);

    expect(byId.get("codex")?.rewind).toBe("history-only");
    expect(byId.get("codex")?.side_question).toBe("ephemeral-fork");
    expect(byId.get("codex")?.supports_turn_diff).toBe(true);
    expect(byId.get("codex")?.supports_compact_instructions).toBe(false);

    expect(byId.get("pi")?.rewind).toBe("history-only");
    expect(byId.get("pi")?.supports_auto_compaction_toggle).toBe(true);
    expect(byId.get("pi")?.supports_native_followup_queue).toBe(true);
    expect(byId.get("pi")?.supports_queue_mode).toBe(true);

    expect(byId.get("agy")?.rewind).toBe("history-only");
    expect(byId.get("agy")?.steering).toBe("inject-live");

    expect(byId.get("grok-build")?.rewind).toBe("none");
    expect(byId.get("grok-build")?.supports_turn_diff).toBe(true);

    expect(byId.get("dsh")?.rewind).toBe("none");
    expect(byId.get("dsh")?.supports_fork).toBe(false);
    expect(byId.get("dsh")?.side_question).toBe("none");
    expect(byId.get("dsh")?.supports_turn_diff).toBe(false);
  });

  it("handles all 8 Phase 3A RPCs + native fork via localPreviewRpcDelegate across runtimes", async () => {
    // 1. Claude demo flow: auto_compact_window + breakdown_json + native /btw + compaction + PlainChat fork
    const claudeState = (await localPreviewRpcDelegate("get_flow_runtime_v3_state", {
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
    })) as FlowRuntimeV3State;
    expect(claudeState.active_runtime_id).toBe("claude-code");
    expect(claudeState.context_usage?.auto_compact_window).toBe(165_000);
    expect(claudeState.context_usage?.breakdown_json).toBeTruthy();
    expect(claudeState.checkpoint_ids_by_transcript["9001"]).toBe("claude-cp-9001");

    const btw = (await localPreviewRpcDelegate("ask_side_question", {
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      question: "总结当前子代理状态",
      history: [{ role: "user", content: "先看下概况" }],
    })) as SideQuestionOutcome;
    expect(btw.route).toBe("native");
    expect(btw.runtime_id).toBe("claude-code");

    const beforeTokens = claudeState.context_usage!.used_tokens;
    await localPreviewRpcDelegate("compact_orchestrator_session", {
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      instructions: "保留架构要点",
    });
    const afterCompact = (await localPreviewRpcDelegate("get_flow_runtime_v3_state", {
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
    })) as FlowRuntimeV3State;
    expect(afterCompact.context_usage!.used_tokens).toBeLessThan(beforeTokens);

    const forkedPlain = (await localPreviewRpcDelegate("fork_orchestrator_turn", {
      workspace_id: "ws-zeroflow",
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      transcript_item_id: 9002,
      new_title: "原生分支验证",
    })) as FlowRecord;
    expect(forkedPlain.flow_id).not.toBe(V3_DEMO_PLAIN_FLOW_ID);
    expect(forkedPlain.orchestrator_session_id).toContain("mock-fork-claude-code");
    expect(forkedPlain.session_title).toBe("原生分支验证");

    // 2. Codex flow: TurnDiff + history-only rejects revert_files=true
    const codexFlow = await mockBackend.startPlainChat("ws-zeroflow", "codex", "gpt-6.2-sol");
    const codexDiffs = (await localPreviewRpcDelegate("get_session_turn_diffs", {
      flow_id: codexFlow.flow_id,
    })) as TurnDiffRecord[];
    expect(codexDiffs.length).toBeGreaterThan(0);
    expect(codexDiffs[0].files.length).toBeGreaterThan(0);

    await expect(
      localPreviewRpcDelegate("rewind_orchestrator_turn_v3", {
        flow_id: codexFlow.flow_id,
        target_transcript_id: 1,
        revert_files: true,
        action: "apply",
      })
    ).rejects.toThrow("history-only");

    // 3. Pi flow: auto-compaction toggle + native followup queue + queue mode
    const piFlow = await mockBackend.startPlainChat("ws-zeroflow", "pi", "magpie/auto/gemini-4-neon");
    await localPreviewRpcDelegate("set_orchestrator_auto_compaction", {
      flow_id: piFlow.flow_id,
      enabled: false,
    });
    await localPreviewRpcDelegate("enqueue_native_followup", {
      flow_id: piFlow.flow_id,
      message: "下一轮补充单测",
      attachments: [],
    });
    await localPreviewRpcDelegate("configure_native_queue", {
      flow_id: piFlow.flow_id,
      steering_mode: "all",
      followup_mode: "one-at-a-time",
      clear: false,
    });
    const piState = (await localPreviewRpcDelegate("get_flow_runtime_v3_state", {
      flow_id: piFlow.flow_id,
    })) as FlowRuntimeV3State;
    expect(piState.auto_compaction_enabled).toBe(false);
    expect(piState.queue_modes.steering_mode).toBe("all");
    expect(piState.queue_modes.followup_mode).toBe("one-at-a-time");

    // 4. DSH flow: honestly rejects rewind, fork, /btw, compact
    const dshFlow = await mockBackend.startPlainChat(
      "ws-zeroflow",
      "dsh",
      '["deepseek-official","deepseek-v4-flash"]'
    );
    await expect(
      localPreviewRpcDelegate("rewind_orchestrator_turn_v3", {
        flow_id: dshFlow.flow_id,
        target_transcript_id: 1,
        revert_files: false,
        action: "apply",
      })
    ).rejects.toThrow("rewind=none");
    await expect(
      localPreviewRpcDelegate("ask_side_question", {
        flow_id: dshFlow.flow_id,
        question: "测试",
        history: [],
      })
    ).rejects.toThrow("不支持");
    await expect(
      localPreviewRpcDelegate("fork_orchestrator_turn", {
        workspace_id: "ws-zeroflow",
        flow_id: dshFlow.flow_id,
        transcript_item_id: 1,
      })
    ).rejects.toThrow("supports_fork=false");

    // 5. Remote mock host enforces full Phase 3A capability gating + fork/revert parity
    const remoteCodexFlow = (await mockHostBackend.hostRpc("ssh:prod-dev", "start_plain_chat", {
      workspace_id: "ws-prod-api",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
    })) as FlowRecord;
    const remoteState = (await mockHostBackend.hostRpc(
      "ssh:prod-dev",
      "get_flow_runtime_v3_state",
      { flow_id: remoteCodexFlow.flow_id }
    )) as FlowRuntimeV3State;
    expect(remoteState.flow_id).toBe(remoteCodexFlow.flow_id);
    expect(remoteState.active_runtime_id).toBe("codex");

    // Codex 远端拒绝 revert_files=true、带指令压缩、自动压缩开关、原生跟进队列与队列策略配置
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "rewind_orchestrator_turn_v3", {
        flow_id: remoteCodexFlow.flow_id,
        target_transcript_id: 10,
        revert_files: true,
        action: "apply",
      })
    ).rejects.toThrow("history-only");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "compact_orchestrator_session", {
        flow_id: remoteCodexFlow.flow_id,
        instructions: "不允许带指令",
      })
    ).rejects.toThrow("不支持附带自定义指令");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "set_orchestrator_auto_compaction", {
        flow_id: remoteCodexFlow.flow_id,
        enabled: true,
      })
    ).rejects.toThrow("不支持");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "enqueue_native_followup", {
        flow_id: remoteCodexFlow.flow_id,
        message: "跟进",
        attachments: [],
      })
    ).rejects.toThrow("不支持");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "configure_native_queue", {
        flow_id: remoteCodexFlow.flow_id,
        steering_mode: "all",
      })
    ).rejects.toThrow("不支持");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "ask_side_question", {
        flow_id: remoteCodexFlow.flow_id,
        question: "   ",
      })
    ).rejects.toThrow("不能为空");

    // Codex 远端合法操作：ephemeral-fork /btw、TurnDiff、history-only rewind、revert 与 fork_orchestrator_turn
    const remoteBtw = (await mockHostBackend.hostRpc("ssh:prod-dev", "ask_side_question", {
      flow_id: remoteCodexFlow.flow_id,
      question: "检查远端支线路由",
      history: [],
    })) as SideQuestionOutcome;
    expect(remoteBtw.route).toBe("ephemeral-fork");
    const remoteDiffs = (await mockHostBackend.hostRpc("ssh:prod-dev", "get_session_turn_diffs", {
      flow_id: remoteCodexFlow.flow_id,
    })) as TurnDiffRecord[];
    expect(remoteDiffs.length).toBeGreaterThan(0);

    const remoteForked = (await mockHostBackend.hostRpc("ssh:prod-dev", "fork_orchestrator_turn", {
      workspace_id: "ws-prod-api",
      flow_id: remoteCodexFlow.flow_id,
      transcript_item_id: 0,
      new_title: "远端分叉验证",
    })) as FlowRecord;
    expect(remoteForked.flow_id).not.toBe(remoteCodexFlow.flow_id);
    expect(remoteForked.session_title).toBe("远端分叉验证");

    const remoteRewind = (await mockHostBackend.hostRpc(
      "ssh:prod-dev",
      "rewind_orchestrator_turn_v3",
      {
        flow_id: remoteCodexFlow.flow_id,
        target_transcript_id: 1,
        revert_files: false,
        action: "apply",
      }
    )) as RewindOrchestratorOutcome;
    expect(remoteRewind.action).toBe("apply");
    expect(remoteRewind.files_reverted).toBe(false);

    const remoteRevertCount = (await mockHostBackend.hostRpc(
      "ssh:prod-dev",
      "revert_orchestrator_turn",
      {
        workspace_id: "ws-prod-api",
        flow_id: remoteCodexFlow.flow_id,
        transcript_item_id: 1,
      }
    )) as number;
    expect(typeof remoteRevertCount).toBe("number");

    // 远端 DSH 会话同样严格拒绝 rewind / fork / /btw
    const remoteDshFlow = (await mockHostBackend.hostRpc("ssh:prod-dev", "start_plain_chat", {
      workspace_id: "ws-prod-api",
      runtime_id: "dsh",
    })) as FlowRecord;
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "rewind_orchestrator_turn_v3", {
        flow_id: remoteDshFlow.flow_id,
        target_transcript_id: 1,
        revert_files: false,
        action: "apply",
      })
    ).rejects.toThrow("rewind=none");
    await expect(
      mockHostBackend.hostRpc("ssh:prod-dev", "fork_orchestrator_turn", {
        workspace_id: "ws-prod-api",
        flow_id: remoteDshFlow.flow_id,
        transcript_item_id: 1,
      })
    ).rejects.toThrow("supports_fork=false");
  });

  it("isolates flowStates by flowId::runtimeId on runtime switch and rejects commit without stagedRewind", async () => {
    const baseRuntimes = enrichMockRuntimesV3(await mockBackend.probeRuntimes()).map((rt) =>
      rt.id === "claude-code"
        ? {
            ...rt,
            capabilities: {
              ...rt.capabilities,
              supports_staged_rewind: true,
            },
          }
        : rt
    );
    const flow: FlowRecord = {
      flow_id: "flow-switch-iso",
      workspace_id: "ws-iso",
      workflow_id: "zeroflow:plain-chat",
      workflow_name: "普通对话",
      workflow_version: "0.0.1",
      status: "running",
      workflow_yaml: "id: zeroflow:plain-chat\n",
      inputs_json: JSON.stringify({ runtime_id: "claude-code" }),
      session_title: "切换隔离测试",
      orchestrator_session_id: "sess-claude-iso",
      active_node_key: null,
      total_reworks: 0,
      total_human_turns: 1,
      created_at: "2027-01-01T00:00:00Z",
      updated_at: "2027-01-01T00:00:00Z",
    };
    const transcripts: TranscriptItemRecord[] = [
      {
        id: 101,
        flow_id: flow.flow_id,
        channel: "orchestrator",
        node_key: null,
        attempt: 1,
        role: "human",
        runtime_id: "claude-code",
        model_id: "sonnet",
        content: "第一轮",
        metadata_json: "{}",
        created_at: "2027-01-01T00:00:01Z",
      },
    ];
    const ops = createMockRuntimeV3Ops(
      { flows: [flow], workspaces: [], transcripts, runtimes: baseRuntimes },
      new Map(),
      () => {}
    );

    // 1. commit 未经 stage 必须抛错拒绝且保留消息
    await expect(
      ops.rewindOrchestratorTurnV3(flow.flow_id, 101, false, "commit")
    ).rejects.toThrow("不存在已暂存的回退状态");
    expect(transcripts.length).toBe(1);

    // 2. Claude 初始状态具有 auto_compact_window=165000；同会话切到 Codex 后不得沿用 Claude 状态
    const claudeSnap = await ops.getFlowRuntimeV3State(flow.flow_id);
    expect(claudeSnap.active_runtime_id).toBe("claude-code");
    expect(claudeSnap.context_usage?.auto_compact_window).toBe(165_000);
    expect((await ops.getSessionTurnDiffs(flow.flow_id)).length).toBe(0);

    flow.inputs_json = JSON.stringify({ runtime_id: "codex" });
    const codexSnap = await ops.getFlowRuntimeV3State(flow.flow_id);
    expect(codexSnap.active_runtime_id).toBe("codex");
    expect(codexSnap.context_usage?.auto_compact_window).toBeNull();
    expect(codexSnap.context_usage?.context_window).toBe(400_000);
    expect((await ops.getSessionTurnDiffs(flow.flow_id)).length).toBeGreaterThan(0);

    // 3. 切到 DSH 后 context_usage 必须为 null（不得残留 Codex/Claude 水位）
    flow.inputs_json = JSON.stringify({ runtime_id: "dsh" });
    const dshSnap = await ops.getFlowRuntimeV3State(flow.flow_id);
    expect(dshSnap.active_runtime_id).toBe("dsh");
    expect(dshSnap.context_usage).toBeNull();
    expect((await ops.getSessionTurnDiffs(flow.flow_id)).length).toBe(0);
  });
});
