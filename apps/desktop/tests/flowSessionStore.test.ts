import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import {
  applyFlowDynamicOptions,
  applyRuntimeCommandsUpdated,
  clearFlowSession,
  clearNativeSubagentStreamsForFlow,
  getDraft,
  getFlowRuntimeV3StreamSeq,
  getFlowSessionSnapshot,
  getLiveRuntimeCommands,
  getNativeSubagentStream,
  handleRuntimeOptionsUpdatedEvent,
  handleRuntimePermissionEvent,
  ingestAgentDeltaBatch,
  makeFlowSessionKey,
  makeNativeSubagentKey,
  makeRuntimeCommandsKey,
  mergeNativeSubagentStreams,
  removeFlowPendingPermission,
  resetFlowSessionStoreForTests,
  resolveEffectiveRuntimeSelection,
  setCachedMessages,
  setDraft,
  setFlowBusy,
  setFlowNativeSubagentRuns,
  setFlowRuntimeOptionsState,
  setFlowSending,
  setOptimisticHuman,
  setQueuedMessages,
  setRuntimeSelection,
  storeApplyRuntimeV3Delta,
  storeClearQueuedMessages,
  storeHydrateRuntimeV3State,
  storeReorderQueuedMessage,
  storeSetQueueHeld,
  storeUpdateQueuedMessage,
  subscribeFlowSession,
  subscribeLiveRuntimeCommands,
  subscribeNativeSubagentStream,
  upsertFlowNativeSubagentRun,
} from "../src/components/chat/flowSessionStore";
import {
  FLOW_QUEUE_STORAGE_PREFIX,
  loadPersistedQueue,
  makeFlowQueueStorageKey,
  savePersistedQueue,
} from "../src/components/chat/flowQueuePersistence";
import { normalizeUpdateFlowRuntimeOptionsInput } from "../src/runtimeV3Types";
import {
  buildChronologicalSegments,
  buildTimelineTurns,
  formatActionRow,
  isStepSegmentActive,
  resolveStepGroupOpen,
} from "../src/components/chat/timelineLogic";
import { applyDeltaBatchToLiveTurn } from "../src/components/chat/liveTurnDelta";
import {
  parseTranscriptItem,
  type AgentStreamDeltaPayload,
  type LiveStreamingTurn,
  type WorkEntryItem,
} from "../src/components/chat/chatTypes";
import type {
  FlowRuntimeV3State,
  RuntimeView,
  SubagentRunRecord,
  TranscriptItemRecord,
  TurnDiffRecord,
} from "../src/types";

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

describe("flowSessionStore v3 原生子代理分片与运行时选项", () => {
  beforeEach(() => {
    resetFlowSessionStoreForTests();
  });

  test("原生子代理高频流严格隔离父会话通知与跨主机串台", () => {
    const parentKey = makeFlowSessionKey("local", "flow-sub-1");
    const remoteKey = makeFlowSessionKey("ssh-prod", "flow-sub-1");
    expect(makeNativeSubagentKey(parentKey, "sub-1")).toBe("local::flow-sub-1::sub-1");
    expect(makeNativeSubagentKey(remoteKey, "sub-1")).toBe("ssh-prod::flow-sub-1::sub-1");

    let parentNotifies = 0;
    let sub1Notifies = 0;
    let sub2Notifies = 0;
    let remoteSub1Notifies = 0;
    const unsubParent = subscribeFlowSession(parentKey, () => {
      parentNotifies += 1;
    });
    const unsubSub1 = subscribeNativeSubagentStream(parentKey, "sub-1", () => {
      sub1Notifies += 1;
    });
    const unsubSub2 = subscribeNativeSubagentStream(parentKey, "sub-2", () => {
      sub2Notifies += 1;
    });
    const unsubRemote = subscribeNativeSubagentStream(remoteKey, "sub-1", () => {
      remoteSub1Notifies += 1;
    });

    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-sub-1",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "thinking",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          content: "正在检查模块边界",
        },
        {
          flow_id: "flow-sub-1",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "tool_call",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          call_id: "tc-sub-1",
          tool_name: "Read",
          content: "src/types.ts",
        },
        {
          flow_id: "flow-sub-1",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "tool_result",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          call_id: "tc-sub-1",
          is_error: false,
          content: "ok",
        },
        {
          flow_id: "flow-sub-1",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "assistant",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          content: "模块边界清晰",
        },
      ],
      "local"
    );

    // 仅命中 sub-1 分片订阅，父时间线及其他子代理/主机零重绘
    expect(sub1Notifies).toBe(1);
    expect(sub2Notifies).toBe(0);
    expect(remoteSub1Notifies).toBe(0);
    expect(parentNotifies).toBe(0);

    const stream = getNativeSubagentStream(parentKey, "sub-1");
    expect(stream?.thinking).toBe("正在检查模块边界");
    expect(stream?.content).toBe("模块边界清晰");
    expect(stream?.tool_calls.length).toBe(1);
    expect(stream?.tool_calls[0].status).toBe("done");
    expect(getNativeSubagentStream(remoteKey, "sub-1")).toBeNull();
    expect(getFlowSessionSnapshot(parentKey).orchestratorLiveTurn).toBeNull();

    // 清理本机 flow-sub-1 的子代理分片不影响远端分片
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-sub-1",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "assistant",
          runtime_id: "codex",
          subagent_id: "sub-1",
          content: "远端输出",
        },
      ],
      "ssh-prod"
    );
    clearNativeSubagentStreamsForFlow(parentKey);
    expect(getNativeSubagentStream(parentKey, "sub-1")).toBeNull();
    expect(getNativeSubagentStream(remoteKey, "sub-1")?.content).toBe("远端输出");

    unsubParent();
    unsubSub1();
    unsubSub2();
    unsubRemote();
  });

  test("subagent_lifecycle 原子合并 replaces_provisional_id 且不丢失缓冲流与嵌套子父引用", () => {
    const parentKey = makeFlowSessionKey("local", "flow-merge-1");
    let parentNotifies = 0;
    let provNotifies = 0;
    let canonNotifies = 0;
    const unsubParent = subscribeFlowSession(parentKey, () => {
      parentNotifies += 1;
    });
    const unsubProv = subscribeNativeSubagentStream(parentKey, "prov-1", () => {
      provNotifies += 1;
    });
    const unsubCanon = subscribeNativeSubagentStream(parentKey, "canon-1", () => {
      canonNotifies += 1;
    });

    // 乱序帧先到达临时 ID，同时存在挂在 prov-1 下的嵌套子代理
    const nestedChild: SubagentRunRecord = {
      subagent_id: "child-nested",
      flow_id: "flow-merge-1",
      parent_turn_id: "turn-1",
      parent_subagent_id: "prov-1",
      parent_call_id: null,
      runtime_id: "claude-code",
      model_id: "claude-sonnet-4-6",
      reasoning_effort: null,
      title: "嵌套子代理",
      description: null,
      role_label: null,
      status: "running",
      current_action: null,
      summary: null,
      error: null,
      input_tokens: 0,
      output_tokens: 0,
      tool_calls_count: 0,
      started_at: "2027-01-01T00:00:02Z",
      updated_at: "2027-01-01T00:00:02Z",
      finished_at: null,
    };
    setFlowNativeSubagentRuns(parentKey, [
      {
        ...nestedChild,
        subagent_id: "prov-1",
        parent_subagent_id: null,
        title: "临时记录",
        tool_calls_count: 2,
        input_tokens: 120,
        output_tokens: 45,
        started_at: "2027-01-01T00:00:01Z",
      },
      nestedChild,
    ]);
    const beforeMergeParentNotifies = parentNotifies;

    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-merge-1",
          channel: "subagent:prov-1",
          node_key: "_orchestrator",
          role: "thinking",
          runtime_id: "claude-code",
          subagent_id: "prov-1",
          content: "临时思考-",
        },
        {
          flow_id: "flow-merge-1",
          channel: "subagent:prov-1",
          node_key: "_orchestrator",
          role: "tool_call",
          runtime_id: "claude-code",
          subagent_id: "prov-1",
          call_id: "tc-shared",
          tool_name: "Grep",
          content: "subagent_id",
        },
        {
          flow_id: "flow-merge-1",
          channel: "subagent:canon-1",
          node_key: "_orchestrator",
          role: "tool_result",
          runtime_id: "claude-code",
          subagent_id: "canon-1",
          call_id: "tc-shared",
          is_error: false,
          content: "3 hits",
        },
        {
          flow_id: "flow-merge-1",
          channel: "subagent:canon-1",
          node_key: "_orchestrator",
          role: "assistant",
          runtime_id: "claude-code",
          subagent_id: "canon-1",
          content: "规范输出",
        },
      ],
      "local"
    );
    expect(parentNotifies).toBe(beforeMergeParentNotifies);

    // 合并事件到来：迁移 prov-1 -> canon-1 并通知父会话及两侧子代理监听器
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-merge-1",
          channel: "orchestrator",
          node_key: "_orchestrator",
          role: "subagent_lifecycle",
          runtime_id: "claude-code",
          subagent_id: "canon-1",
          content: JSON.stringify({
            action: "merged",
            subagent_id: "canon-1",
            replaces_provisional_id: "prov-1",
            parent_turn_id: "turn-1",
            parent_subagent_id: null,
            parent_call_id: "call-agent-1",
            runtime_id: "claude-code",
            model_id: "claude-sonnet-4-6",
            reasoning_effort: "high",
            title: "模块审查",
            description: "核查边界",
            role_label: "reviewer",
            status: "running",
            current_action: "读取类型",
            summary: null,
            error: null,
            input_tokens: 100,
            output_tokens: 30,
            tool_calls_count: 1,
            started_at: "2027-01-01T00:00:03Z",
            updated_at: "2027-01-01T00:00:04Z",
            finished_at: null,
          }),
        },
      ],
      "local"
    );

    const snap = getFlowSessionSnapshot(parentKey);
    expect(parentNotifies).toBe(beforeMergeParentNotifies + 1);
    // 单批次归约仅通知 1 次，加上合并迁移 1 次，精确合计 2 次
    expect(provNotifies).toBe(2);
    expect(canonNotifies).toBe(2);
    expect(snap.nativeSubagentRuns["prov-1"]).toBeUndefined();
    expect(snap.nativeSubagentRuns["canon-1"]?.title).toBe("模块审查");
    expect(snap.nativeSubagentRuns["canon-1"]?.tool_calls_count).toBe(2);
    expect(snap.nativeSubagentRuns["canon-1"]?.input_tokens).toBe(120);
    expect(snap.nativeSubagentRuns["canon-1"]?.output_tokens).toBe(45);
    expect(snap.nativeSubagentRuns["canon-1"]?.started_at).toBe("2027-01-01T00:00:01Z");
    expect(snap.nativeSubagentRuns["child-nested"]?.parent_subagent_id).toBe("canon-1");

    // 临时流已迁入规范键，原有缓冲思考与工具调用完整保留
    expect(getNativeSubagentStream(parentKey, "prov-1")).toBeNull();
    const mergedStream = getNativeSubagentStream(parentKey, "canon-1");
    expect(mergedStream?.thinking).toBe("临时思考-");
    expect(mergedStream?.content).toBe("规范输出");
    expect(mergedStream?.tool_calls.length).toBe(1);
    expect(mergedStream?.tool_calls[0].id).toBe("tc-shared");
    expect(mergedStream?.tool_calls[0].status).toBe("done");
    expect(mergedStream?.tool_calls[0].output).toBe("3 hits");

    // 终态记录不接受迟到的 running 倒退更新
    upsertFlowNativeSubagentRun(parentKey, {
      ...snap.nativeSubagentRuns["canon-1"]!,
      status: "completed",
      summary: "审查通过",
      finished_at: "2027-01-01T00:00:10Z",
    });
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-merge-1",
          channel: "orchestrator",
          node_key: "_orchestrator",
          role: "subagent_lifecycle",
          runtime_id: "claude-code",
          subagent_id: "canon-1",
          content: JSON.stringify({
            action: "updated",
            subagent_id: "canon-1",
            parent_turn_id: "turn-1",
            runtime_id: "claude-code",
            title: "模块审查",
            status: "running",
            input_tokens: 150,
            output_tokens: 60,
            tool_calls_count: 3,
            started_at: "2027-01-01T00:00:01Z",
            updated_at: "2027-01-01T00:00:11Z",
          }),
        },
      ],
      "local"
    );
    const afterLate = getFlowSessionSnapshot(parentKey).nativeSubagentRuns["canon-1"]!;
    expect(afterLate.status).toBe("completed");
    expect(afterLate.summary).toBe("审查通过");
    expect(afterLate.tool_calls_count).toBe(3);

    unsubParent();
    unsubProv();
    unsubCanon();
  });

  test("运行时选项状态同步不覆盖活跃 orchestratorLiveTurn 且 clearFlowSession 清理子流", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-opts-1");
    setFlowBusy(sessionKey, true);
    ingestAgentDeltaBatch(
      [makeOrchDelta("flow-opts-1", "assistant", "进行中的主回答")],
      "local"
    );
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-opts-1",
          channel: "subagent:sub-opt",
          node_key: "_orchestrator",
          role: "assistant",
          runtime_id: "claude-code",
          subagent_id: "sub-opt",
          content: "子流缓冲",
        },
      ],
      "local"
    );

    const liveBefore = getFlowSessionSnapshot(sessionKey).orchestratorLiveTurn;
    expect(liveBefore?.content).toBe("进行中的主回答");

    setFlowRuntimeOptionsState(sessionKey, {
      permissionMode: "acceptEdits",
      interactionMode: "plan",
      pendingRestartNotice: "需重启当前进程后生效",
    });

    const snap = getFlowSessionSnapshot(sessionKey);
    expect(snap.orchestratorLiveTurn).toBe(liveBefore);
    expect(snap.permissionMode).toBe("acceptEdits");
    expect(snap.interactionMode).toBe("plan");
    expect(snap.pendingRestartNotice).toBe("需重启当前进程后生效");

    // 显式置 null 清空 permissionMode 与 pendingRestartNotice，不重置 interactionMode
    setFlowRuntimeOptionsState(sessionKey, {
      permissionMode: null,
      pendingRestartNotice: null,
    });
    const clearedSnap = getFlowSessionSnapshot(sessionKey);
    expect(clearedSnap.permissionMode).toBeNull();
    expect(clearedSnap.interactionMode).toBe("plan");
    expect(clearedSnap.pendingRestartNotice).toBeNull();
    expect(clearedSnap.orchestratorLiveTurn).toBe(liveBefore);

    clearFlowSession(sessionKey);
    expect(getNativeSubagentStream(sessionKey, "sub-opt")).toBeNull();
    expect(getFlowSessionSnapshot(sessionKey).permissionMode).toBeNull();
    expect(getFlowSessionSnapshot(sessionKey).interactionMode).toBe("default");
  });

  test("normalizeUpdateFlowRuntimeOptionsInput 精确区分省略字段与显式 null 清空", () => {
    const omitted = normalizeUpdateFlowRuntimeOptionsInput({
      flow_id: "f1",
      interaction_mode: "plan",
    });
    expect("permission_mode" in omitted).toBe(false);
    expect("reasoning_effort" in omitted).toBe(false);
    expect(omitted.clear_permission_mode).toBeUndefined();
    expect(omitted.clear_reasoning_effort).toBeUndefined();

    const clearedByNull = normalizeUpdateFlowRuntimeOptionsInput({
      flow_id: "f1",
      permission_mode: null,
      reasoning_effort: null,
    });
    expect(clearedByNull.permission_mode).toBeNull();
    expect(clearedByNull.clear_permission_mode).toBe(true);
    expect(clearedByNull.reasoning_effort).toBeNull();
    expect(clearedByNull.clear_reasoning_effort).toBe(true);

    const clearedByFlag = normalizeUpdateFlowRuntimeOptionsInput({
      flow_id: "f1",
      clear_permission_mode: true,
      clear_reasoning_effort: true,
    });
    expect(clearedByFlag.permission_mode).toBeNull();
    expect(clearedByFlag.clear_permission_mode).toBe(true);
    expect(clearedByFlag.reasoning_effort).toBeNull();
    expect(clearedByFlag.clear_reasoning_effort).toBe(true);
  });

  test("同批内乱序 [tool_result, tool_call] 正确重放并结算为 done 与完整输出", () => {
    const parentKey = makeFlowSessionKey("local", "flow-intra-batch");
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-intra-batch",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "tool_result",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          call_id: "tc-1",
          is_error: false,
          content: "done output",
        },
        {
          flow_id: "flow-intra-batch",
          channel: "subagent:sub-1",
          node_key: "_orchestrator",
          role: "tool_call",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          call_id: "tc-1",
          tool_name: "Read",
          content: "src/app.ts",
        },
      ],
      "local"
    );

    const stream = getNativeSubagentStream(parentKey, "sub-1");
    expect(stream).not.toBeNull();
    expect(stream!.tool_calls.length).toBe(1);
    expect(stream!.tool_calls[0].id).toBe("tc-1");
    expect(stream!.tool_calls[0].status).toBe("done");
    expect(stream!.tool_calls[0].output).toBe("done output");
    const workTool = stream!.work_entries.find((w) => w.kind === "tool" && w.id === "tc-1");
    expect(workTool?.kind === "tool" ? workTool.tool.status : null).toBe("done");
    expect(workTool?.kind === "tool" ? workTool.tool.output : null).toBe("done output");
  });

  test("mergeNativeSubagentStreams 单调保护已结算工具终态与非空输出不被 running 覆盖", () => {
    const prov: LiveStreamingTurn = {
      runtime_id: "claude-code",
      model_id: "claude-sonnet-4-6",
      startedAt: 100,
      thinking: "",
      thinkingStartedAt: null,
      thinkingDoneAt: null,
      tool_calls: [
        {
          id: "tc-1",
          kind: "read",
          title: "Read",
          target: "a.ts",
          status: "done",
          output: "ok",
        },
      ],
      child_nodes: [],
      work_entries: [
        {
          kind: "tool",
          id: "tc-1",
          tool: {
            id: "tc-1",
            kind: "read",
            title: "Read",
            target: "a.ts",
            status: "done",
            output: "ok",
          },
        },
      ],
      content: "",
      statusText: null,
      warnings: [],
    };
    const canon: LiveStreamingTurn = {
      runtime_id: "claude-code",
      model_id: "claude-sonnet-4-6",
      startedAt: 105,
      thinking: "",
      thinkingStartedAt: null,
      thinkingDoneAt: null,
      tool_calls: [
        {
          id: "tc-1",
          kind: "read",
          title: "Read",
          target: "a.ts",
          status: "running",
          output: "",
        },
      ],
      child_nodes: [],
      work_entries: [
        {
          kind: "tool",
          id: "tc-1",
          tool: {
            id: "tc-1",
            kind: "read",
            title: "Read",
            target: "a.ts",
            status: "running",
          },
        },
      ],
      content: "",
      statusText: null,
      warnings: [],
    };

    const merged = mergeNativeSubagentStreams(prov, canon);
    expect(merged.tool_calls[0].status).toBe("done");
    expect(merged.tool_calls[0].output).toBe("ok");
    const entry = merged.work_entries[0];
    expect(entry.kind).toBe("tool");
    if (entry.kind === "tool") {
      expect(entry.tool.status).toBe("done");
      expect(entry.tool.output).toBe("ok");
    }
  });

  test("携带 subagent_id 的非流式事件（如 turn_end）绝不误清父编排 orchestratorLiveTurn", () => {
    const parentKey = makeFlowSessionKey("local", "flow-sub-turn-end");
    setFlowBusy(parentKey, true);
    ingestAgentDeltaBatch(
      [makeOrchDelta("flow-sub-turn-end", "assistant", "父会话进行中")],
      "local"
    );
    expect(getFlowSessionSnapshot(parentKey).orchestratorLiveTurn?.content).toBe("父会话进行中");

    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-sub-turn-end",
          channel: "orchestrator",
          node_key: "_orchestrator",
          role: "turn_end",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          content: "",
        },
        {
          flow_id: "flow-sub-turn-end",
          channel: "orchestrator",
          node_key: "_orchestrator",
          role: "status",
          runtime_id: "claude-code",
          subagent_id: "sub-1",
          content: "子代理状态",
        },
      ],
      "local"
    );

    const snap = getFlowSessionSnapshot(parentKey);
    expect(snap.orchestratorLiveTurn?.content).toBe("父会话进行中");
    expect(Object.keys(snap.subagentLiveTurns).length).toBe(0);
  });

  test("setFlowNativeSubagentRuns 保留已终态子代理状态与可读标题不被陈旧响应降级", () => {
    const parentKey = makeFlowSessionKey("local", "flow-stale-runs");
    upsertFlowNativeSubagentRun(parentKey, {
      subagent_id: "sub-1",
      flow_id: "flow-stale-runs",
      parent_turn_id: "turn-1",
      parent_subagent_id: null,
      parent_call_id: null,
      runtime_id: "claude-code",
      model_id: "claude-sonnet-4-6",
      reasoning_effort: null,
      title: "代码审查",
      description: null,
      role_label: "reviewer",
      status: "completed",
      current_action: null,
      summary: "已完成",
      error: null,
      input_tokens: 100,
      output_tokens: 50,
      tool_calls_count: 4,
      started_at: "2027-01-01T00:00:01Z",
      updated_at: "2027-01-01T00:00:09Z",
      finished_at: "2027-01-01T00:00:09Z",
    });

    setFlowNativeSubagentRuns(parentKey, [
      {
        subagent_id: "sub-1",
        flow_id: "flow-stale-runs",
        parent_turn_id: "turn-1",
        parent_subagent_id: null,
        parent_call_id: null,
        runtime_id: "claude-code",
        model_id: null,
        reasoning_effort: null,
        title: "sub-1",
        description: null,
        role_label: null,
        status: "running",
        current_action: "读取文件",
        summary: null,
        error: null,
        input_tokens: 20,
        output_tokens: 10,
        tool_calls_count: 1,
        started_at: "2027-01-01T00:00:02Z",
        updated_at: "2027-01-01T00:00:03Z",
        finished_at: null,
      },
    ]);

    const rec = getFlowSessionSnapshot(parentKey).nativeSubagentRuns["sub-1"]!;
    expect(rec.status).toBe("completed");
    expect(rec.title).toBe("代码审查");
    expect(rec.tool_calls_count).toBe(4);
    expect(rec.finished_at).toBe("2027-01-01T00:00:09Z");
  });

  test("parseTranscriptItem 在 subagent 工作项上完整保留 role_label、model_id 与 tool_calls_count", () => {
    const parsed = parseTranscriptItem({
      ...makeTranscript(42, "flow-sub-entry", "assistant", ""),
      metadata_json: JSON.stringify({
        work_entries: [
          {
            entry_kind: "subagent",
            subagent_id: "sub-1",
            title: "模块分析",
            role_label: "reviewer",
            model_id: "claude-sonnet-4-6",
            status: "completed",
            tool_calls_count: 7,
          },
        ],
      }),
    });

    expect(parsed.work_entries.length).toBe(1);
    const entry = parsed.work_entries[0];
    expect(entry.kind).toBe("subagent");
    if (entry.kind === "subagent") {
      expect(entry.subagent_id).toBe("sub-1");
      expect(entry.title).toBe("模块分析");
      expect(entry.role_label).toBe("reviewer");
      expect(entry.model_id).toBe("claude-sonnet-4-6");
      expect(entry.status).toBe("completed");
      expect(entry.tool_calls_count).toBe(7);
    }
  });

  test("handleRuntimeOptionsUpdatedEvent 按主机隔离同步选项并在回合结束时清除 pendingRestartNotice", () => {
    const localKey = makeFlowSessionKey("local", "flow-shared");
    const remoteKey = makeFlowSessionKey("ssh-prod", "flow-shared");
    setFlowBusy(localKey, true);

    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-shared",
        permission_mode: "acceptEdits",
        interaction_mode: "plan",
        reasoning_effort: "high",
        outcome: "requires_restart",
      },
      "local"
    );

    const localSnap = getFlowSessionSnapshot(localKey);
    expect(localSnap.permissionMode).toBe("acceptEdits");
    expect(localSnap.interactionMode).toBe("plan");
    expect(localSnap.pendingRestartNotice).toBe("requires_restart");
    expect(getFlowSessionSnapshot(remoteKey).permissionMode).toBeNull();

    setFlowBusy(localKey, false);
    expect(getFlowSessionSnapshot(localKey).pendingRestartNotice).toBeNull();

    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-shared",
        permission_mode: "default",
        interaction_mode: "default",
        reasoning_effort: null,
        outcome: "applied_live",
      },
      "ssh-prod"
    );
    expect(getFlowSessionSnapshot(remoteKey).permissionMode).toBe("default");
    expect(getFlowSessionSnapshot(remoteKey).pendingRestartNotice).toBeNull();
    expect(getFlowSessionSnapshot(localKey).permissionMode).toBe("acceptEdits");
  });

  test("空闲态收到 requires_restart 不写入 pendingRestartNotice，进入下一轮亦不会冒出陈旧提示", () => {
    const idleKey = makeFlowSessionKey("local", "flow-idle-restart");
    expect(getFlowSessionSnapshot(idleKey).busy).toBe(false);

    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-idle-restart",
        permission_mode: "bypassPermissions",
        interaction_mode: "default",
        reasoning_effort: null,
        outcome: "requires_restart",
      },
      "local"
    );
    expect(getFlowSessionSnapshot(idleKey).permissionMode).toBe("bypassPermissions");
    expect(getFlowSessionSnapshot(idleKey).pendingRestartNotice).toBeNull();

    setFlowRuntimeOptionsState(idleKey, {
      pendingRestartNotice: "requires_restart",
    });
    expect(getFlowSessionSnapshot(idleKey).pendingRestartNotice).toBeNull();

    // 即使进入下一轮忙碌态，也不会浮现此前空闲期的陈旧提示
    setFlowBusy(idleKey, true);
    expect(getFlowSessionSnapshot(idleKey).pendingRestartNotice).toBeNull();
  });

  test("handleRuntimePermissionEvent 维护高危与子代理元数据并在 resolved/withdrawn/手动移除后清理", () => {
    const localKey = makeFlowSessionKey("local", "flow-perm");
    const remoteKey = makeFlowSessionKey("ssh-dev", "flow-perm");

    handleRuntimePermissionEvent(
      {
        event: "opened",
        approval_id: "apr-1",
        flow_id: "flow-perm",
        node_key: "_orchestrator",
        source: "native_callback",
        request_id: "req-1",
        turn_id: "turn-1",
        session_generation: 2,
        subagent_id: "sub-9",
        subagent_title: "安全巡检",
        tool_name: "Bash",
        tool_kind: "bash",
        title: "执行删除命令",
        command: "rm -rf dist",
        target_paths: [],
        arguments_json: "{}",
        plan_markdown: "# 执行计划",
        reason: "高危操作",
        is_destructive: true,
        destructive_reason: "rm -rf",
        allow_session_grant: false,
        grant_key: null,
        created_at: "2027-01-01T00:00:00Z",
      },
      "local"
    );

    const stored = getFlowSessionSnapshot(localKey).pendingPermissions["apr-1"];
    expect(stored?.is_destructive).toBe(true);
    expect(stored?.allow_session_grant).toBe(false);
    expect(stored?.subagent_id).toBe("sub-9");
    expect(stored?.plan_markdown).toBe("# 执行计划");
    expect(getFlowSessionSnapshot(remoteKey).pendingPermissions["apr-1"]).toBeUndefined();

    handleRuntimePermissionEvent(
      {
        event: "withdrawn",
        flow_id: "flow-perm",
        approval_id: "apr-1",
        session_generation: 2,
        reason: "session_ended",
      },
      "local"
    );
    expect(getFlowSessionSnapshot(localKey).pendingPermissions["apr-1"]).toBeUndefined();

    handleRuntimePermissionEvent(
      {
        event: "opened",
        approval_id: "apr-2",
        flow_id: "flow-perm",
        node_key: "_orchestrator",
        source: "hook_pre_tool",
        request_id: "req-2",
        turn_id: null,
        session_generation: null,
        subagent_id: null,
        subagent_title: null,
        tool_name: "Edit",
        tool_kind: "edit",
        title: "修改文件",
        command: null,
        target_paths: ["src/a.ts"],
        arguments_json: "{}",
        plan_markdown: null,
        reason: "需要确认",
        is_destructive: false,
        destructive_reason: null,
        allow_session_grant: true,
        grant_key: "edit:src",
        created_at: "2027-01-01T00:01:00Z",
      },
      "ssh-dev"
    );
    removeFlowPendingPermission(remoteKey, "apr-2");
    expect(getFlowSessionSnapshot(remoteKey).pendingPermissions["apr-2"]).toBeUndefined();
  });

  test("applyRuntimeCommandsUpdated 按 hostId::workspaceId::runtimeId 严格隔离实时命令流", () => {
    expect(makeRuntimeCommandsKey("local", "ws-1", "claude-code")).toBe(
      "local::ws-1::claude-code"
    );
    expect(makeRuntimeCommandsKey("", "ws-1", "claude-code")).toBe("");

    let localNotifies = 0;
    let remoteNotifies = 0;
    let otherWsNotifies = 0;
    const unsubLocal = subscribeLiveRuntimeCommands("local", "ws-1", "claude-code", () => {
      localNotifies += 1;
    });
    const unsubRemote = subscribeLiveRuntimeCommands("ssh-prod", "ws-1", "claude-code", () => {
      remoteNotifies += 1;
    });
    const unsubOtherWs = subscribeLiveRuntimeCommands("local", "ws-2", "claude-code", () => {
      otherWsNotifies += 1;
    });

    applyRuntimeCommandsUpdated(
      {
        flow_id: "f-1",
        workspace_id: "ws-1",
        runtime_id: "claude-code",
        commands: [
          {
            name: "mcp__gh__pr",
            description: "查看 PR",
            kind: "mcp_prompt",
            source: "mcp",
            aliases: ["pr"],
            insert_only: true,
          },
        ],
      },
      "local"
    );

    expect(localNotifies).toBe(1);
    expect(remoteNotifies).toBe(0);
    expect(otherWsNotifies).toBe(0);
    expect(getLiveRuntimeCommands("local", "ws-1", "claude-code")).toHaveLength(1);
    expect(getLiveRuntimeCommands("local", "ws-1", "claude-code")[0]?.name).toBe("mcp__gh__pr");
    expect(getLiveRuntimeCommands("ssh-prod", "ws-1", "claude-code")).toEqual([]);
    expect(getLiveRuntimeCommands("local", "ws-2", "claude-code")).toEqual([]);

    unsubLocal();
    unsubRemote();
    unsubOtherWs();
  });

  test("applyFlowDynamicOptions 与双形态 runtime-options-updated 事件按字段增量合并互不覆写", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-dual-opts");
    setFlowBusy(sessionKey, true);

    // 1. 持久化事件写入权限、交互模式与 extra_options
    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-dual-opts",
        permission_mode: "acceptEdits",
        interaction_mode: "plan",
        reasoning_effort: "high",
        extra_options: { service_tier: "fast" },
        outcome: "applied_live",
      },
      "local"
    );

    // 2. 热会话 options-only 事件仅更新 dynamicOptions，绝不清空既有字段
    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-dual-opts",
        workspace_id: "ws-1",
        runtime_id: "codex",
        options: [
          {
            id: "service_tier",
            label: "Speed",
            kind: "select",
            role: "speed",
            choices: [
              { value: "standard", label: "Standard" },
              { value: "fast", label: "Fast" },
            ],
            current_value: "fast",
          },
        ],
      },
      "local"
    );

    const mid = getFlowSessionSnapshot(sessionKey);
    expect(mid.permissionMode).toBe("acceptEdits");
    expect(mid.interactionMode).toBe("plan");
    expect(mid.extraOptions).toEqual({ service_tier: "fast" });
    expect(mid.dynamicOptions.length).toBe(1);
    expect(mid.dynamicOptions[0]?.id).toBe("service_tier");

    // 3. 再次收到不含 options 的持久化事件，绝不清空已有的 dynamicOptions
    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-dual-opts",
        permission_mode: "default",
        interaction_mode: "default",
        reasoning_effort: null,
        extra_options: { service_tier: "standard" },
        outcome: "applied_live",
      },
      "local"
    );

    const afterPersist = getFlowSessionSnapshot(sessionKey);
    expect(afterPersist.permissionMode).toBe("default");
    expect(afterPersist.interactionMode).toBe("default");
    expect(afterPersist.extraOptions).toEqual({ service_tier: "standard" });
    expect(afterPersist.dynamicOptions.length).toBe(1);

    // 4. applyFlowDynamicOptions 直接更新动态选项而不影响其余字段
    applyFlowDynamicOptions(sessionKey, []);
    const afterDirect = getFlowSessionSnapshot(sessionKey);
    expect(afterDirect.dynamicOptions).toEqual([]);
    expect(afterDirect.dynamicOptionsRuntimeId).toBeNull();
    expect(afterDirect.permissionMode).toBe("default");
    expect(afterDirect.extraOptions).toEqual({ service_tier: "standard" });
  });

  test("dynamicOptionsRuntimeId 追踪来源运行时并忽略晚到的异构运行时 options-only 事件", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-rt-guard");
    setRuntimeSelection(sessionKey, {
      runtimeId: "codex",
      modelId: "gpt-5-codex",
      effort: "medium",
    });

    // 1. 来自当前运行时的 options-only 事件正常写入并记录来源运行时
    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-rt-guard",
        workspace_id: "ws-1",
        runtime_id: "codex",
        options: [
          {
            id: "service_tier",
            label: "Speed",
            kind: "select",
            role: "speed",
            choices: [{ value: "fast", label: "Fast" }],
            current_value: "fast",
          },
        ],
      },
      "local"
    );
    const snap1 = getFlowSessionSnapshot(sessionKey);
    expect(snap1.dynamicOptionsRuntimeId).toBe("codex");
    expect(snap1.dynamicOptions.map((o) => o.id)).toEqual(["service_tier"]);

    // 2. 晚到的 claude-code options-only 事件必须被忽略，不覆盖 codex 快照
    handleRuntimeOptionsUpdatedEvent(
      {
        flow_id: "flow-rt-guard",
        workspace_id: "ws-1",
        runtime_id: "claude-code",
        options: [
          {
            id: "stale_claude_opt",
            label: "Stale",
            kind: "boolean",
            role: "other",
            choices: [],
          },
        ],
      },
      "local"
    );
    const snap2 = getFlowSessionSnapshot(sessionKey);
    expect(snap2.dynamicOptionsRuntimeId).toBe("codex");
    expect(snap2.dynamicOptions.map((o) => o.id)).toEqual(["service_tier"]);

    // 3. 显式清空动态选项时同步清空来源运行时标记
    applyFlowDynamicOptions(sessionKey, [], "codex");
    const snap3 = getFlowSessionSnapshot(sessionKey);
    expect(snap3.dynamicOptions).toEqual([]);
    expect(snap3.dynamicOptionsRuntimeId).toBeNull();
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

  test("原生子代理分段独立聚合，且前置已完成步骤在切入子代理后自动折叠", () => {
    const entries: WorkEntryItem[] = [
      {
        kind: "tool",
        id: "tc-pre-1",
        tool: { id: "tc-pre-1", kind: "read", title: "Read", target: "spec.md", status: "done" },
      },
      {
        kind: "subagent",
        id: "sub-entry-1",
        subagent_id: "sub-1",
        title: "并行检索源码",
        status: "running",
      },
      {
        kind: "subagent",
        id: "sub-entry-2",
        subagent_id: "sub-2",
        title: "核对测试基线",
        status: "running",
      },
    ];
    const segments = buildChronologicalSegments(entries);
    expect(segments.map((s) => s.kind)).toEqual(["steps", "subagents"]);
    if (segments[1]?.kind === "subagents") {
      expect(segments[1].entries.map((e) => e.subagent_id)).toEqual(["sub-1", "sub-2"]);
    }
    expect(isStepSegmentActive(segments, 0, true)).toBe(false);
    expect(isStepSegmentActive(segments, 1, true)).toBe(false);
  });
});

function createMemoryStorage() {
  const map = new Map<string, string>();
  return {
    map,
    getItem(key: string): string | null {
      return map.has(key) ? map.get(key)! : null;
    },
    setItem(key: string, value: string): void {
      map.set(key, value);
    },
    removeItem(key: string): void {
      map.delete(key);
    },
  };
}

describe("flowSessionStore Phase 3A 实时原生状态对账、队列持久化与显式 Hold", () => {
  const originalLocalStorageDescriptor = Object.getOwnPropertyDescriptor(
    globalThis,
    "localStorage"
  );

  function installMockLocalStorage(storage: ReturnType<typeof createMemoryStorage>) {
    Object.defineProperty(globalThis, "localStorage", {
      value: storage,
      configurable: true,
      writable: true,
    });
  }

  beforeEach(() => {
    resetFlowSessionStoreForTests();
  });

  afterEach(() => {
    resetFlowSessionStoreForTests();
    if (originalLocalStorageDescriptor) {
      Object.defineProperty(globalThis, "localStorage", originalLocalStorageDescriptor);
    } else {
      delete (globalThis as Record<string, unknown>).localStorage;
    }
  });

  test("实时 context_usage / turn_diff / compaction_status 增量即时更新且不被更旧快照覆盖", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-v3-reconcile");
    let notifies = 0;
    const unsub = subscribeFlowSession(sessionKey, () => {
      notifies += 1;
    });

    const seqBeforeStream = getFlowRuntimeV3StreamSeq(sessionKey);

    ingestAgentDeltaBatch(
      [
        makeOrchDelta(
          "flow-v3-reconcile",
          "context_usage",
          JSON.stringify({
            used_tokens: 82_000,
            context_window: 200_000,
            auto_compact_window: 160_000,
            cache_read_tokens: 40_000,
            cache_write_tokens: 1_500,
            breakdown_json: '{"system":4000}',
            updated_at: "2027-01-02T03:00:10Z",
          })
        ),
        makeOrchDelta(
          "flow-v3-reconcile",
          "turn_diff",
          JSON.stringify({
            turn_id: "turn-2",
            unified_diff: "diff --git a/src/a.ts b/src/a.ts\n+const x = 2;\n",
            files: [
              {
                path: "src/a.ts",
                old_path: null,
                status: "modified",
                unified_diff: "+const x = 2;\n",
                additions: 1,
                deletions: 0,
              },
            ],
            is_cumulative: false,
            updated_at: "2027-01-02T03:00:10Z",
          }),
          { runtime_id: "codex" }
        ),
        makeOrchDelta(
          "flow-v3-reconcile",
          "compaction_status",
          JSON.stringify({
            phase: "started",
            summary: "聚焦压缩中",
            error: null,
            pre_tokens: 82_000,
            post_tokens: null,
            updated_at: "2027-01-02T03:00:10Z",
          })
        ),
      ],
      "local"
    );

    const afterStream = getFlowSessionSnapshot(sessionKey);
    expect(notifies).toBe(1);
    // 绝不因原生状态事件误创建空白流式回复回合
    expect(afterStream.orchestratorLiveTurn).toBeNull();
    expect(afterStream.contextUsage?.used_tokens).toBe(82_000);
    expect(afterStream.contextUsage?.auto_compact_window).toBe(160_000);
    expect(afterStream.turnDiffs).toHaveLength(1);
    expect(afterStream.turnDiffs[0]?.turn_id).toBe("turn-2");
    expect(afterStream.turnDiffs[0]?.files[0]?.path).toBe("src/a.ts");
    expect(afterStream.compactionStatus?.phase).toBe("started");
    expect(getFlowRuntimeV3StreamSeq(sessionKey)).toBeGreaterThan(seqBeforeStream);

    // 迟到的旧快照（更早时间戳与旧 turnDiffs）不得覆盖活跃实时流状态
    const staleState: FlowRuntimeV3State = {
      flow_id: "flow-v3-reconcile",
      active_runtime_id: "codex",
      vendor_session_id: "thr-1",
      has_native_session: true,
      context_usage: {
        used_tokens: 30_000,
        context_window: 200_000,
        auto_compact_window: null,
        cache_read_tokens: 5_000,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: "2027-01-02T03:00:02Z",
      },
      auto_compaction_enabled: true,
      queue_modes: {
        steering_mode: "one-at-a-time",
        followup_mode: "all",
      },
      staged_rewind: null,
      checkpoint_ids_by_transcript: { "12": "turn-2" },
    };
    const staleDiffs: TurnDiffRecord[] = [
      {
        flow_id: "flow-v3-reconcile",
        scope_key: "orchestrator",
        turn_id: "turn-2",
        runtime_id: "codex",
        unified_diff: "diff --git a/src/a.ts b/src/a.ts\n+const x = 1;\n",
        files: [
          {
            path: "src/a.ts",
            old_path: null,
            status: "modified",
            unified_diff: "+const x = 1;\n",
            additions: 1,
            deletions: 0,
          },
        ],
        is_cumulative: false,
        updated_at: "2027-01-02T03:00:02Z",
      },
    ];

    storeHydrateRuntimeV3State(sessionKey, staleState, {
      turnDiffs: staleDiffs,
      snapshotSeq: seqBeforeStream,
    });

    const afterStale = getFlowSessionSnapshot(sessionKey);
    // 流式更新的字段必须被保护，同时其他合法后端元数据照常合入
    expect(afterStale.contextUsage?.used_tokens).toBe(82_000);
    expect(afterStale.turnDiffs[0]?.unified_diff).toContain("const x = 2");
    expect(afterStale.compactionStatus?.phase).toBe("started");
    expect(afterStale.hasNativeSession).toBe(true);
    expect(afterStale.autoCompactionEnabled).toBe(true);
    expect(afterStale.queueSteeringMode).toBe("one-at-a-time");
    expect(afterStale.queueFollowupMode).toBe("all");
    expect(afterStale.checkpointByTranscriptId).toEqual({ "12": "turn-2" });

    // 时间戳更旧的空快照也不得将流式 contextUsage 抹为 null
    storeHydrateRuntimeV3State(sessionKey, {
      ...staleState,
      context_usage: null,
    });
    expect(getFlowSessionSnapshot(sessionKey).contextUsage?.used_tokens).toBe(82_000);

    // 直接调用 storeApplyRuntimeV3Delta 忽略更旧时间戳，接纳更新时间戳
    const ignored = storeApplyRuntimeV3Delta(
      sessionKey,
      makeOrchDelta(
        "flow-v3-reconcile",
        "context_usage",
        JSON.stringify({
          used_tokens: 10_000,
          context_window: 200_000,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
          updated_at: "2027-01-02T03:00:05Z",
        })
      )
    );
    expect(ignored).toBe(false);
    expect(getFlowSessionSnapshot(sessionKey).contextUsage?.used_tokens).toBe(82_000);

    // 较新的后端快照可正常推进 contextUsage
    storeHydrateRuntimeV3State(sessionKey, {
      ...staleState,
      context_usage: {
        used_tokens: 28_000,
        context_window: 200_000,
        auto_compact_window: 160_000,
        cache_read_tokens: 12_000,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: "2027-01-02T03:00:20Z",
      },
    });
    expect(getFlowSessionSnapshot(sessionKey).contextUsage?.used_tokens).toBe(28_000);

    // 显式 force: true（如 /clear 或 rewind 后）强制重置状态与清空压缩提示
    storeHydrateRuntimeV3State(
      sessionKey,
      {
        ...staleState,
        has_native_session: false,
        context_usage: null,
        checkpoint_ids_by_transcript: {},
      },
      { force: true, turnDiffs: [] }
    );
    const afterForce = getFlowSessionSnapshot(sessionKey);
    expect(afterForce.contextUsage).toBeNull();
    expect(afterForce.compactionStatus).toBeNull();
    expect(afterForce.turnDiffs).toEqual([]);
    expect(afterForce.hasNativeSession).toBe(false);
    expect(afterForce.checkpointByTranscriptId).toEqual({});

    unsub();
  });

  test("队列 localStorage 持久化往返恢复、剥离大 blob、截断上限与损坏 JSON 安全回退", () => {
    const storage = createMemoryStorage();
    installMockLocalStorage(storage);

    const sessionKey = makeFlowSessionKey("local", "flow-queue-persist");
    const storageKey = makeFlowQueueStorageKey(sessionKey);
    expect(storageKey).toBe(`${FLOW_QUEUE_STORAGE_PREFIX}${sessionKey}`);

    setQueuedMessages(sessionKey, [
      {
        id: "q-1",
        text: "先跑单测",
        attachments: [
          {
            id: "att-1",
            name: "screenshot.png",
            size: 1024,
            mime: "image/png",
            kind: "image",
            relative_path: "uploads/screenshot.png",
            dataBase64: "A".repeat(100_000),
            thumbnail_data_url: "data:image/png;base64,BBBB",
            previewUrl: "blob:http://localhost/fake",
          },
        ],
        createdAt: 1001,
      },
      {
        id: "q-2",
        text: "再检查护栏",
        attachments: [],
        createdAt: 1002,
      },
    ]);

    // 确认已落盘且剥离 base64 / previewUrl / thumbnail_data_url 等大体积临时字段
    const rawSaved = storage.getItem(storageKey);
    expect(rawSaved).not.toBeNull();
    expect(rawSaved!).not.toContain("AAAA");
    expect(rawSaved!).not.toContain("blob:http");
    expect(rawSaved!).not.toContain("data:image/png");

    // 模拟桌面端重启重新初始化 store
    resetFlowSessionStoreForTests();

    const restored1 = getFlowSessionSnapshot(sessionKey);
    const restored2 = getFlowSessionSnapshot(sessionKey);
    // 引用稳定（满足 React useSyncExternalStore 要求）
    expect(restored1).toBe(restored2);
    expect(restored1.queuedMessages.map((q) => q.id)).toEqual(["q-1", "q-2"]);
    expect(restored1.queuedMessages[0]?.text).toBe("先跑单测");
    expect(restored1.queuedMessages[0]?.attachments[0]?.name).toBe("screenshot.png");
    expect(restored1.queuedMessages[0]?.attachments[0]?.dataBase64).toBeUndefined();

    // 模拟桌面端重启后尚未读取快照、直接函数式追加新草稿：不得覆盖丢失已持久化草稿
    resetFlowSessionStoreForTests();
    setQueuedMessages(sessionKey, (prev) => [
      ...prev,
      { id: "q-3", text: "重启后追加", attachments: [], createdAt: 1003 },
    ]);
    expect(getFlowSessionSnapshot(sessionKey).queuedMessages.map((q) => q.id)).toEqual([
      "q-1",
      "q-2",
      "q-3",
    ]);

    // 上限保护：最多 20 条、单条文本上限 16KB
    const manyItems = Array.from({ length: 25 }, (_, i) => ({
      id: `bulk-${i}`,
      text: i === 0 ? "x".repeat(20_000) : `条目 ${i}`,
      attachments: [],
      createdAt: 2000 + i,
    }));
    savePersistedQueue(sessionKey, manyItems, storage);
    const loadedBounded = loadPersistedQueue(sessionKey, storage);
    expect(loadedBounded).toHaveLength(20);
    expect(new TextEncoder().encode(loadedBounded[0]!.text).length).toBeLessThanOrEqual(16 * 1024);

    // 损坏 JSON 安全回退空数组，绝不抛出异常
    const corruptKey = makeFlowSessionKey("local", "flow-corrupt-queue");
    storage.setItem(makeFlowQueueStorageKey(corruptKey), "{not valid json[[");
    resetFlowSessionStoreForTests();
    expect(loadPersistedQueue(corruptKey, storage)).toEqual([]);
    expect(getFlowSessionSnapshot(corruptKey).queuedMessages).toEqual([]);
  });

  test("队列重排（上移/下移）、行内编辑更新、清空与 queueHeld 跨会话保留", () => {
    const storage = createMemoryStorage();
    installMockLocalStorage(storage);

    const keyA = makeFlowSessionKey("local", "flow-hold-a");
    const keyB = makeFlowSessionKey("local", "flow-hold-b");

    setQueuedMessages(keyA, [
      { id: "q1", text: "第一条", attachments: [], createdAt: 10 },
      { id: "q2", text: "第二条", attachments: [], createdAt: 20 },
      { id: "q3", text: "第三条", attachments: [], createdAt: 30 },
    ]);

    // 上移与下移重排
    storeReorderQueuedMessage(keyA, "q3", "up");
    expect(getFlowSessionSnapshot(keyA).queuedMessages.map((q) => q.id)).toEqual([
      "q1",
      "q3",
      "q2",
    ]);
    storeReorderQueuedMessage(keyA, "q1", "down");
    expect(getFlowSessionSnapshot(keyA).queuedMessages.map((q) => q.id)).toEqual([
      "q3",
      "q1",
      "q2",
    ]);
    // 边界位置移动应为安全 no-op
    const snapBeforeNoop = getFlowSessionSnapshot(keyA);
    storeReorderQueuedMessage(keyA, "q3", "up");
    expect(getFlowSessionSnapshot(keyA)).toBe(snapBeforeNoop);

    // 行内更新内容并同步持久化
    storeUpdateQueuedMessage(keyA, "q1", "第一条（已修订）");
    expect(getFlowSessionSnapshot(keyA).queuedMessages[1]?.text).toBe("第一条（已修订）");
    expect(loadPersistedQueue(keyA, storage)[1]?.text).toBe("第一条（已修订）");

    // 中断后显式 queueHeld = true，切换操作会话 B 互不干扰，切回会话 A 仍保持暂停态
    storeSetQueueHeld(keyA, true);
    expect(getFlowSessionSnapshot(keyA).queueHeld).toBe(true);
    expect(getFlowSessionSnapshot(keyB).queueHeld).toBe(false);

    setQueuedMessages(keyB, [{ id: "qb1", text: "会话B消息", attachments: [], createdAt: 40 }]);
    expect(getFlowSessionSnapshot(keyB).queueHeld).toBe(false);
    expect(getFlowSessionSnapshot(keyA).queueHeld).toBe(true);

    // 清空队列同时重置 queueHeld 并删除 localStorage 持久化记录
    storeClearQueuedMessages(keyA);
    expect(getFlowSessionSnapshot(keyA).queuedMessages).toEqual([]);
    expect(getFlowSessionSnapshot(keyA).queueHeld).toBe(false);
    expect(storage.getItem(makeFlowQueueStorageKey(keyA))).toBeNull();
  });

  test("DAG 子节点发出的 context_usage / turn_diff / compaction_status 不得污染主编排会话或误建子代理流", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-dag-isolation");
    ingestAgentDeltaBatch(
      [
        makeOrchDelta(
          "flow-dag-isolation",
          "context_usage",
          JSON.stringify({
            used_tokens: 45_000,
            context_window: 200_000,
            auto_compact_window: 160_000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            updated_at: "2027-01-02T03:00:01Z",
          })
        ),
      ],
      "local"
    );

    let notifies = 0;
    const unsub = subscribeFlowSession(sessionKey, () => {
      notifies += 1;
    });

    // Workflow DAG 子节点（channel: "subagent", node_key: "node_build"）发射 v3 状态事件
    ingestAgentDeltaBatch(
      [
        {
          flow_id: "flow-dag-isolation",
          channel: "subagent",
          node_key: "node_build",
          role: "context_usage",
          runtime_id: "codex",
          content: JSON.stringify({
            used_tokens: 199_000,
            context_window: 200_000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            updated_at: "2027-01-02T03:00:09Z",
          }),
        },
        {
          flow_id: "flow-dag-isolation",
          channel: "subagent",
          node_key: "node_build",
          role: "turn_diff",
          runtime_id: "codex",
          content: JSON.stringify({
            turn_id: "dag-turn-1",
            unified_diff: "+leak",
            files: [],
            is_cumulative: false,
            updated_at: "2027-01-02T03:00:09Z",
          }),
        },
        {
          flow_id: "flow-dag-isolation",
          channel: "subagent",
          node_key: "node_build",
          role: "compaction_status",
          runtime_id: "codex",
          content: JSON.stringify({
            phase: "started",
            updated_at: "2027-01-02T03:00:09Z",
          }),
        },
      ],
      "local"
    );

    const snap = getFlowSessionSnapshot(sessionKey);
    expect(notifies).toBe(0);
    expect(snap.contextUsage?.used_tokens).toBe(45_000);
    expect(snap.turnDiffs).toEqual([]);
    expect(snap.compactionStatus).toBeNull();
    expect(Object.keys(snap.subagentLiveTurns)).toEqual([]);
    unsub();
  });

  test("冷启动直接调用 setQueuedMessages(key, []) 必须清理 localStorage 旧队列，防止下次重启复活", () => {
    const storage = createMemoryStorage();
    installMockLocalStorage(storage);

    const sessionKey = makeFlowSessionKey("local", "flow-cold-clear");
    setQueuedMessages(sessionKey, [
      { id: "old-1", text: "旧待发消息", attachments: [], createdAt: 100 },
    ]);
    expect(storage.getItem(makeFlowQueueStorageKey(sessionKey))).not.toBeNull();

    // 模拟冷启动：尚未读取快照，直接调用 setQueuedMessages(key, [])（例如 /clear 或回退）
    resetFlowSessionStoreForTests();
    setQueuedMessages(sessionKey, []);
    expect(storage.getItem(makeFlowQueueStorageKey(sessionKey))).toBeNull();

    // 再次模拟重启：旧待发消息绝不可复活
    resetFlowSessionStoreForTests();
    expect(getFlowSessionSnapshot(sessionKey).queuedMessages).toEqual([]);
  });

  test("turn_diff.scope_key 对齐 _orchestrator、无时间戳流式增量不被在途旧快照覆盖、auto_compact_window=0 归一 null 且重复帧短路", () => {
    const sessionKey = makeFlowSessionKey("local", "flow-v3-edge-guards");
    const seqBeforeStream = getFlowRuntimeV3StreamSeq(sessionKey);

    // 1. 无时间戳流式 context_usage（含 auto_compact_window: 0）与无时间戳 turn_diff（缺 scope_key）
    ingestAgentDeltaBatch(
      [
        makeOrchDelta(
          "flow-v3-edge-guards",
          "context_usage",
          JSON.stringify({
            used_tokens: 77_000,
            context_window: 200_000,
            auto_compact_window: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
          })
        ),
        makeOrchDelta(
          "flow-v3-edge-guards",
          "turn_diff",
          JSON.stringify({
            turn_id: "turn-no-ts",
            unified_diff: "+fresh-live",
            files: [],
            is_cumulative: false,
          }),
          { runtime_id: "codex" }
        ),
      ],
      "local"
    );

    const afterLive = getFlowSessionSnapshot(sessionKey);
    expect(afterLive.contextUsage?.used_tokens).toBe(77_000);
    expect(afterLive.contextUsage?.auto_compact_window).toBeNull();
    expect(afterLive.turnDiffs[0]?.scope_key).toBe("_orchestrator");

    // 2. 在途旧快照（带时间戳，发起于流之前）绝不能覆盖无时间戳实时流增量
    storeHydrateRuntimeV3State(
      sessionKey,
      {
        flow_id: "flow-v3-edge-guards",
        has_native_session: true,
        context_usage: {
          used_tokens: 12_000,
          context_window: 200_000,
          auto_compact_window: 0,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
          updated_at: "2027-01-02T03:00:05Z",
        },
        queue_modes: {},
        checkpoint_ids_by_transcript: {},
      },
      {
        snapshotSeq: seqBeforeStream,
        turnDiffs: [
          {
            flow_id: "flow-v3-edge-guards",
            scope_key: "_orchestrator",
            turn_id: "turn-no-ts",
            runtime_id: "codex",
            unified_diff: "+stale-snapshot",
            files: [],
            is_cumulative: false,
            updated_at: "2027-01-02T03:00:05Z",
          },
        ],
      }
    );
    const afterStale = getFlowSessionSnapshot(sessionKey);
    expect(afterStale.contextUsage?.used_tokens).toBe(77_000);
    expect(afterStale.turnDiffs[0]?.unified_diff).toBe("+fresh-live");

    // 3. 重复全等流式帧应短路不触发多余订阅通知
    let dupNotifies = 0;
    const unsub = subscribeFlowSession(sessionKey, () => {
      dupNotifies += 1;
    });
    const dupApplied = storeApplyRuntimeV3Delta(
      sessionKey,
      makeOrchDelta(
        "flow-v3-edge-guards",
        "context_usage",
        JSON.stringify({
          used_tokens: 77_000,
          context_window: 200_000,
          auto_compact_window: 0,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
        })
      )
    );
    expect(dupApplied).toBe(false);
    expect(dupNotifies).toBe(0);
    unsub();
  });
});
