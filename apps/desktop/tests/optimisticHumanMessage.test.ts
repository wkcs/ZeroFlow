import { describe, expect, test } from "bun:test";
import {
  latestTranscriptId,
  mergeOptimisticHumanMessage,
} from "../src/components/chat/chatTypes";
import type { TranscriptItemRecord } from "../src/types";

let seq = 0;
function item(role: "human" | "assistant", content: string): TranscriptItemRecord {
  seq += 1;
  return {
    id: seq,
    flow_id: "f1",
    channel: "orchestrator",
    node_key: null,
    attempt: 1,
    role,
    runtime_id: null,
    model_id: null,
    content,
    metadata_json: "{}",
    created_at: "2026-12-28T00:00:00Z",
  };
}

describe("mergeOptimisticHumanMessage", () => {
  test("无乐观消息时直接返回已落盘记录", () => {
    seq = 0;
    const persisted = [item("human", "你好"), item("assistant", "你好！")];
    expect(mergeOptimisticHumanMessage(persisted, null, 0)).toBe(persisted);
  });

  test("真实用户消息尚未到达时在末尾追加乐观消息", () => {
    seq = 0;
    const persisted = [item("human", "第一问"), item("assistant", "第一答")];
    const optimistic = { ...item("human", "第二问"), id: -1 };
    const merged = mergeOptimisticHumanMessage(persisted, optimistic, latestTranscriptId(persisted));
    expect(merged.map((m) => m.content)).toEqual(["第一问", "第一答", "第二问"]);
  });

  test("回合进行中真实用户消息已落盘时不再重复渲染乐观消息", () => {
    seq = 0;
    const before = [item("human", "第一问"), item("assistant", "第一答")];
    const anchor = latestTranscriptId(before);
    const optimistic = { ...item("human", "第二问"), id: -1 };
    // 后端在回合开始时已追加本轮用户消息
    const duringTurn = [...before, item("human", "第二问")];
    expect(mergeOptimisticHumanMessage(duringTurn, optimistic, anchor)).toBe(duringTurn);
  });

  test("仅 ID 大于锚点的用户消息才视为已到达（忽略更早的助手/系统记录）", () => {
    seq = 0;
    const before = [item("human", "第一问"), item("assistant", "第一答")];
    const anchor = latestTranscriptId(before);
    const optimistic = { ...item("human", "第二问"), id: -1 };
    const onlyAssistantAfter = [...before, item("assistant", "追加的助手记录")];
    const merged = mergeOptimisticHumanMessage(onlyAssistantAfter, optimistic, anchor);
    expect(merged.length).toBe(onlyAssistantAfter.length + 1);
    expect(merged[merged.length - 1].content).toBe("第二问");
  });

  test("latestTranscriptId 对空列表返回 0", () => {
    expect(latestTranscriptId([])).toBe(0);
  });
});
