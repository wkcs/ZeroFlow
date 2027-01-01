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
import {
  buildChronologicalSegments,
  buildTimelineTurns,
  formatActionRow,
  isStepSegmentActive,
  resolveStepGroupOpen,
} from "../src/components/chat/timelineLogic";
import { applyDeltaBatchToLiveTurn } from "../src/components/chat/liveTurnDelta";
import type { AgentStreamDeltaPayload, WorkEntryItem } from "../src/components/chat/chatTypes";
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

describe("StepGroupBlock 工具执行过程自动折叠", () => {
  test("流式执行过程中自动展开，开始输出正文与回合结束后自动折叠", () => {
    // 1. 思考 + 第一个工具执行中：末尾步骤分组应保持展开
    let live = applyDeltaBatchToLiveTurn(null, [
      makeOrchDelta("flow-collapse", "thinking", "分析项目目录结构"),
      makeOrchDelta("flow-collapse", "tool_call", "readme.md", {
        call_id: "tc-read-1",
        tool_name: "Read",
        tool_input: '{"file_path":"readme.md"}',
      }),
    ]);
    let turn = buildTimelineTurns([], live)[0];
    let segments = buildChronologicalSegments(turn.work.entries);
    expect(segments.length).toBe(1);
    expect(segments[0].kind).toBe("steps");
    expect(isStepSegmentActive(segments, 0, turn.streaming)).toBe(true);
    expect(resolveStepGroupOpen(null, isStepSegmentActive(segments, 0, turn.streaming))).toBe(true);

    // 2. 第一个工具返回结果、等待下一工具或回复期间：仍在末尾步骤分组，不闪烁折叠
    live = applyDeltaBatchToLiveTurn(live, [
      makeOrchDelta("flow-collapse", "tool_result", "# README", {
        call_id: "tc-read-1",
        is_error: false,
      }),
    ]);
    turn = buildTimelineTurns([], live)[0];
    segments = buildChronologicalSegments(turn.work.entries);
    expect(isStepSegmentActive(segments, 0, turn.streaming)).toBe(true);

    // 3. 正文开始输出：前置工具执行过程立即自动折叠
    live = applyDeltaBatchToLiveTurn(live, [
      makeOrchDelta("flow-collapse", "assistant", "已读取项目说明，"),
    ]);
    turn = buildTimelineTurns([], live)[0];
    segments = buildChronologicalSegments(turn.work.entries);
    expect(segments.map((s) => s.kind)).toEqual(["steps", "text"]);
    expect(isStepSegmentActive(segments, 0, turn.streaming)).toBe(false);
    expect(resolveStepGroupOpen(null, isStepSegmentActive(segments, 0, turn.streaming))).toBe(
      false
    );

    // 4. 同一轮次发起第二段工具执行：前段保持折叠，新工具段展开
    live = applyDeltaBatchToLiveTurn(live, [
      makeOrchDelta("flow-collapse", "tool_call", "git status", {
        call_id: "tc-cmd-2",
        tool_name: "Bash",
        tool_input: '{"command":"git status"}',
      }),
    ]);
    turn = buildTimelineTurns([], live)[0];
    segments = buildChronologicalSegments(turn.work.entries);
    expect(segments.map((s) => s.kind)).toEqual(["steps", "text", "steps"]);
    expect(isStepSegmentActive(segments, 0, turn.streaming)).toBe(false);
    expect(isStepSegmentActive(segments, 2, turn.streaming)).toBe(true);

    // 5. 第二段工具完成并输出后续正文：两段工具过程均自动折叠
    live = applyDeltaBatchToLiveTurn(live, [
      makeOrchDelta("flow-collapse", "tool_result", "clean", {
        call_id: "tc-cmd-2",
        is_error: false,
      }),
      makeOrchDelta("flow-collapse", "assistant", "仓库工作区干净。"),
    ]);
    turn = buildTimelineTurns([], live)[0];
    segments = buildChronologicalSegments(turn.work.entries);
    expect(segments.map((s) => s.kind)).toEqual(["steps", "text", "steps", "text"]);
    expect(isStepSegmentActive(segments, 0, turn.streaming)).toBe(false);
    expect(isStepSegmentActive(segments, 2, turn.streaming)).toBe(false);

    // 6. 回合结束并落盘历史记录：默认全部折叠
    const persisted = buildTimelineTurns(
      [
        {
          ...makeTranscript(10, "flow-collapse", "assistant", "已完成检查"),
          metadata_json: JSON.stringify({
            duration_ms: 5200,
            tool_calls: [
              {
                id: "tc-read-1",
                kind: "read",
                title: "Read",
                target: "readme.md",
                status: "done",
                duration_ms: 40,
              },
            ],
          }),
        },
      ],
      null
    )[0];
    const persistedSegs = buildChronologicalSegments(persisted.work.entries);
    expect(persistedSegs.map((s) => s.kind)).toEqual(["steps", "text"]);
    expect(isStepSegmentActive(persistedSegs, 0, persisted.streaming)).toBe(false);
  });

  test("穿插系统提示、无正文收口与历史残留 running 状态的边界折叠逻辑", () => {
    // 工具仍在执行时穿插 system 提示，原步骤分组保持展开
    const entriesWithRunningAndSys: WorkEntryItem[] = [
      {
        kind: "tool",
        id: "tc-run-1",
        tool: { id: "tc-run-1", kind: "command", title: "Bash", target: "cargo test", status: "running" },
      },
      { kind: "system", id: "sys-1", content: "上下文接近阈值" },
    ];
    const segsRunningSys = buildChronologicalSegments(entriesWithRunningAndSys);
    expect(segsRunningSys.map((s) => s.kind)).toEqual(["steps", "system"]);
    expect(isStepSegmentActive(segsRunningSys, 0, true)).toBe(true);

    // 工具完成且后接 system 提示后自动折叠
    const entriesDoneAndSys: WorkEntryItem[] = [
      {
        kind: "tool",
        id: "tc-run-1",
        tool: { id: "tc-run-1", kind: "command", title: "Bash", target: "cargo test", status: "done" },
      },
      { kind: "system", id: "sys-1", content: "上下文接近阈值" },
    ];
    const segsDoneSys = buildChronologicalSegments(entriesDoneAndSys);
    expect(isStepSegmentActive(segsDoneSys, 0, true)).toBe(false);

    // 即使工具因异常缺失 tool_result 仍标为 running，只要正文已开始输出仍自动折叠
    const entriesOrphanRunningAndText: WorkEntryItem[] = [
      {
        kind: "tool",
        id: "tc-orphan",
        tool: { id: "tc-orphan", kind: "read", title: "Read", target: "a.ts", status: "running" },
      },
      { kind: "text", id: "txt-1", content: "最终答复" },
    ];
    const segsOrphanText = buildChronologicalSegments(entriesOrphanRunningAndText);
    expect(isStepSegmentActive(segsOrphanText, 0, true)).toBe(false);

    // 非流式历史记录（含纯工具无正文回合或残留 running 状态）一律默认折叠
    const segsToolOnly = buildChronologicalSegments([entriesWithRunningAndSys[0]]);
    expect(isStepSegmentActive(segsToolOnly, 0, false)).toBe(false);
  });

  test("用户手动展开或折叠优先于自动状态", () => {
    // 未手动干预时完全跟随活跃执行态
    expect(resolveStepGroupOpen(null, true)).toBe(true);
    expect(resolveStepGroupOpen(null, false)).toBe(false);

    // 执行中手动收起后保持收起
    expect(resolveStepGroupOpen(false, true)).toBe(false);
    expect(resolveStepGroupOpen(false, false)).toBe(false);

    // 完成后手动展开后保持展开
    expect(resolveStepGroupOpen(true, false)).toBe(true);
    expect(resolveStepGroupOpen(true, true)).toBe(true);
  });
});
