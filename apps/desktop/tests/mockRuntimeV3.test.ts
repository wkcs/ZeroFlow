import { describe, expect, it } from "bun:test";
import { mockBackend } from "../src/preview/mockBackend";
import { localPreviewRpcDelegate } from "../src/preview/localPreviewRpc";
import { mockHostBackend } from "../src/preview/mockHostBackend";
import { V3_DEMO_PLAIN_FLOW_ID } from "../src/preview/mockRuntimeV3Fixtures";
import type {
  FlowRecord,
  FlowRuntimeV3State,
  RewindOrchestratorOutcome,
  SideQuestionOutcome,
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

    // 5. Remote mock host supports Phase 3A RPC routing cleanly
    const remoteState = (await mockHostBackend.hostRpc(
      "ssh:prod-dev",
      "get_flow_runtime_v3_state",
      { flow_id: "remote-flow-1" }
    )) as FlowRuntimeV3State;
    expect(remoteState.flow_id).toBe("remote-flow-1");
    const remoteRewind = (await mockHostBackend.hostRpc(
      "ssh:prod-dev",
      "rewind_orchestrator_turn_v3",
      { flow_id: "remote-flow-1", target_transcript_id: 10, revert_files: false, action: "apply" }
    )) as RewindOrchestratorOutcome;
    expect(remoteRewind.action).toBe("apply");
  });
});
