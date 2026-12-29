import { beforeEach, describe, expect, test } from "bun:test";
import {
  clearFlowSession,
  getDraft,
  getFlowSessionSnapshot,
  ingestAgentDeltaBatch,
  resetFlowSessionStoreForTests,
  resolveEffectiveRuntimeSelection,
  setCachedMessages,
  setDraft,
  setFlowBusy,
  setFlowSending,
  setOptimisticHuman,
  setQueuedMessages,
  setRuntimeSelection,
  subscribeFlowSession,
} from "../src/components/chat/flowSessionStore";
import { formatActionRow } from "../src/components/chat/timelineLogic";
import type { AgentStreamDeltaPayload } from "../src/components/chat/chatTypes";
import type { RuntimeView, TranscriptItemRecord } from "../src/types";

function makeOrchDelta(
  flowId: string,
  role: string,
  content: string,
  extra: Partial<AgentStreamDeltaPayload> = {}
): AgentStreamDeltaPayload {
  return {
    flow_id: flowId,
    channel: "orchestrator",
    node_key: "_orchestrator",
    role,
    runtime_id: "claude-code",
    model_id: "claude-sonnet-4-5",
    content,
    ...extra,
  };
}

function makeTranscript(
  id: number,
  flowId: string,
  role: "human" | "assistant",
  content: string
): TranscriptItemRecord {
  return {
    id,
    flow_id: flowId,
    channel: "orchestrator",
    node_key: null,
    attempt: 1,
    role,
    runtime_id: "claude-code",
    model_id: "claude-sonnet-4-5",
    content,
    metadata_json: "{}",
    created_at: "2026-12-29T00:00:00Z",
  };
}

describe("flowSessionStore", () => {
  beforeEach(() => {
    resetFlowSessionStoreForTests();
  });

  test("未初始化会话返回共享的稳定空快照引用", () => {
    const a1 = getFlowSessionSnapshot("flow-a");
    const a2 = getFlowSessionSnapshot("flow-a");
    const b1 = getFlowSessionSnapshot("flow-b");
    expect(a1).toBe(a2);
    expect(a1).toBe(b1);
    expect(a1.orchestratorLiveTurn).toBeNull();
    expect(a1.queuedMessages).toEqual([]);
  });

  test("会话 A 在后台持续接收流式增量时内容完整保留且与会话 B 严格隔离", () => {
    setFlowSending("flow-a", true);
    setFlowBusy("flow-b", true);

    ingestAgentDeltaBatch([
      makeOrchDelta("flow-a", "thinking", "先分析需求"),
      makeOrchDelta("flow-a", "tool_call", '{"skill":"brainstorming"}', {
        call_id: "tc-1",
        tool_name: "Skill",
        tool_input: '{"skill":"brainstorming"}',
      }),
      makeOrchDelta("flow-a", "tool_result", "Launching skill: brainstorming", {
        call_id: "tc-1",
        is_error: false,
      }),
      makeOrchDelta("flow-a", "assistant", "会话A第一段"),
      makeOrchDelta("flow-b", "assistant", "会话B回复"),
    ]);

    // 模拟切走后会话 A 继续收到流式内容
    ingestAgentDeltaBatch([makeOrchDelta("flow-a", "assistant", " + 第二段")]);

    const snapA = getFlowSessionSnapshot("flow-a");
    const snapB = getFlowSessionSnapshot("flow-b");

    expect(snapA.orchestratorLiveTurn?.thinking).toBe("先分析需求");
    expect(snapA.orchestratorLiveTurn?.tool_calls.length).toBe(1);
    expect(snapA.orchestratorLiveTurn?.tool_calls[0].title).toBe("Skill");
    expect(snapA.orchestratorLiveTurn?.tool_calls[0].status).toBe("done");
    expect(snapA.orchestratorLiveTurn?.tool_calls[0].output).toBe(
      "Launching skill: brainstorming"
    );
    expect(snapA.orchestratorLiveTurn?.content).toBe("会话A第一段 + 第二段");
    expect(snapB.orchestratorLiveTurn?.content).toBe("会话B回复");
  });

  test("turn_end 仅清理对应会话的 liveTurn，不影响其他会话且仅通知目标订阅者", () => {
    setFlowBusy("flow-a", true);
    setFlowBusy("flow-b", true);
    ingestAgentDeltaBatch([
      makeOrchDelta("flow-a", "assistant", "A-live"),
      makeOrchDelta("flow-b", "assistant", "B-live"),
    ]);

    let notifiedA = 0;
    let notifiedB = 0;
    const unsubA = subscribeFlowSession("flow-a", () => {
      notifiedA += 1;
    });
    const unsubB = subscribeFlowSession("flow-b", () => {
      notifiedB += 1;
    });

    ingestAgentDeltaBatch([makeOrchDelta("flow-a", "turn_end", "")]);

    expect(getFlowSessionSnapshot("flow-a").orchestratorLiveTurn).toBeNull();
    expect(getFlowSessionSnapshot("flow-b").orchestratorLiveTurn?.content).toBe("B-live");
    expect(notifiedA).toBe(1);
    expect(notifiedB).toBe(0);

    unsubA();
    unsubB();
  });

  test("setCachedMessages 在真实用户消息到达后自动清理乐观消息", () => {
    const before = [makeTranscript(1, "flow-a", "human", "第一问")];
    setCachedMessages("flow-a", before);
    setOptimisticHuman("flow-a", makeTranscript(-1, "flow-a", "human", "第二问"), 1);
    expect(getFlowSessionSnapshot("flow-a").optimisticHuman).not.toBeNull();

    // 仅旧消息或助手消息到达时保留乐观消息
    setCachedMessages("flow-a", [
      ...before,
      makeTranscript(2, "flow-a", "assistant", "旧回合补充"),
    ]);
    expect(getFlowSessionSnapshot("flow-a").optimisticHuman).not.toBeNull();

    // 真实 user 消息（id > anchorId）到达后自动移除乐观消息
    setCachedMessages("flow-a", [
      ...before,
      makeTranscript(2, "flow-a", "assistant", "旧回合补充"),
      makeTranscript(3, "flow-a", "human", "第二问"),
    ]);
    expect(getFlowSessionSnapshot("flow-a").optimisticHuman).toBeNull();
  });

  test("queuedMessages 与 draft 按会话隔离，clearFlowSession 彻底清理", () => {
    setQueuedMessages("flow-a", [
      { id: "q1", text: "待发消息A", attachments: [], createdAt: 100 },
    ]);
    setDraft("plain:flow-a", { text: "草稿A", attachments: [] });
    setDraft("plain:flow-b", { text: "草稿B", attachments: [] });

    expect(getFlowSessionSnapshot("flow-a").queuedMessages.length).toBe(1);
    expect(getFlowSessionSnapshot("flow-b").queuedMessages.length).toBe(0);
    expect(getDraft("plain:flow-a").text).toBe("草稿A");
    expect(getDraft("plain:flow-b").text).toBe("草稿B");

    clearFlowSession("flow-a");
    expect(getFlowSessionSnapshot("flow-a").queuedMessages.length).toBe(0);
    expect(getDraft("plain:flow-a").text).toBe("");
    expect(getDraft("plain:flow-b").text).toBe("草稿B");
  });

  test("setCachedMessages 写入空数组也会标记 messagesLoaded，runtimeSelection 按会话隔离", () => {
    expect(getFlowSessionSnapshot("flow-empty").messagesLoaded).toBe(false);
    setCachedMessages("flow-empty", []);
    expect(getFlowSessionSnapshot("flow-empty").messagesLoaded).toBe(true);

    setRuntimeSelection("flow-a", {
      runtimeId: "codex",
      modelId: "gpt-5",
      effort: "high",
    });
    setRuntimeSelection("flow-b", {
      runtimeId: "claude-code",
      modelId: "claude-sonnet-4-5",
      effort: "medium",
    });

    expect(getFlowSessionSnapshot("flow-a").runtimeSelection).toEqual({
      runtimeId: "codex",
      modelId: "gpt-5",
      effort: "high",
    });
    expect(getFlowSessionSnapshot("flow-b").runtimeSelection).toEqual({
      runtimeId: "claude-code",
      modelId: "claude-sonnet-4-5",
      effort: "medium",
    });

    clearFlowSession("flow-a");
    expect(getFlowSessionSnapshot("flow-a").runtimeSelection).toBeNull();
    expect(getFlowSessionSnapshot("flow-b").runtimeSelection?.runtimeId).toBe("claude-code");
  });

  test("resolveEffectiveRuntimeSelection 保持原会话选择并正确处理未加载与禁用回退", () => {
    const runtimes = [
      {
        runtime_id: "claude-code",
        display_name: "Claude Code",
        enabled: true,
        status: "ready",
        default_model: "claude-sonnet-4-5",
        default_reasoning_effort: "medium",
        scan: {
          models: [
            { id: "claude-sonnet-4-5", display_name: "Claude Sonnet 4.5", is_default: true },
          ],
          slash_commands: [],
        },
      },
      {
        runtime_id: "codex",
        display_name: "Codex",
        enabled: true,
        status: "ready",
        default_model: "gpt-5",
        default_reasoning_effort: "high",
        scan: {
          models: [{ id: "gpt-5", display_name: "GPT-5", is_default: true }],
          slash_commands: [],
        },
      },
    ] as unknown as RuntimeView[];

    const history = [
      {
        ...makeTranscript(1, "flow-a", "human", "第一问"),
        runtime_id: "claude-code",
        model_id: "claude-sonnet-4-5",
      },
    ];

    // 已存储的用户选择优先级最高，不会被历史消息覆写
    const kept = resolveEffectiveRuntimeSelection({
      stored: { runtimeId: "codex", modelId: "gpt-5", effort: "low" },
      messages: history,
      messagesLoaded: true,
      runtimeConfigs: runtimes,
      preferCodexOrClaude: true,
    });
    expect(kept).toEqual({
      selection: { runtimeId: "codex", modelId: "gpt-5", effort: "low" },
      shouldPersist: false,
    });

    // 消息未加载完成且无存储选择时，不提前锁定默认运行时
    const waiting = resolveEffectiveRuntimeSelection({
      stored: null,
      messages: [],
      messagesLoaded: false,
      runtimeConfigs: runtimes,
      preferCodexOrClaude: true,
    });
    expect(waiting).toEqual({ selection: null, shouldPersist: false });

    // 空会话加载完成后优先使用 inputs_json 偏好
    const fromInputs = resolveEffectiveRuntimeSelection({
      stored: null,
      messages: [],
      messagesLoaded: true,
      runtimeConfigs: runtimes,
      inputsJson: JSON.stringify({ runtime_id: "codex", model_id: "gpt-5" }),
    });
    expect(fromInputs).toEqual({
      selection: { runtimeId: "codex", modelId: "gpt-5", effort: "high" },
      shouldPersist: true,
    });

    // 无存储选择时从最近一条用户消息恢复
    const fromHistory = resolveEffectiveRuntimeSelection({
      stored: null,
      messages: history,
      messagesLoaded: true,
      runtimeConfigs: runtimes,
    });
    expect(fromHistory).toEqual({
      selection: {
        runtimeId: "claude-code",
        modelId: "claude-sonnet-4-5",
        effort: "medium",
      },
      shouldPersist: true,
    });

    // 已存储的运行时被临时禁用时回退到其他可用运行时，但不覆写原选择
    const disabledRuntimes = runtimes.map((r) =>
      r.runtime_id === "codex" ? { ...r, enabled: false } : r
    );
    const fallback = resolveEffectiveRuntimeSelection({
      stored: { runtimeId: "codex", modelId: "gpt-5", effort: "low" },
      messages: [],
      messagesLoaded: true,
      runtimeConfigs: disabledRuntimes,
      preferCodexOrClaude: true,
    });
    expect(fallback).toEqual({
      selection: {
        runtimeId: "claude-code",
        modelId: "claude-sonnet-4-5",
        effort: "medium",
      },
      shouldPersist: false,
    });
  });
});

describe("formatActionRow Skill 工具展示", () => {
  test("running 与 done 状态下正确显示中文技能加载文案", () => {
    const running = formatActionRow({
      id: "tc-skill-1",
      kind: "command",
      title: "Skill",
      target: '{"skill":"brainstorming"}',
      input: '{"skill":"brainstorming"}',
      status: "running",
    });
    expect(running.iconKind).toBe("read");
    expect(running.label).toBe("正在加载技能 brainstorming");

    const done = formatActionRow({
      id: "tc-skill-1",
      kind: "command",
      title: "Skill",
      target: "zf-workflow-studio",
      input: '{"skill":"zf-workflow-studio"}',
      status: "done",
    });
    expect(done.iconKind).toBe("read");
    expect(done.label).toBe("已加载技能 zf-workflow-studio");
  });
});
