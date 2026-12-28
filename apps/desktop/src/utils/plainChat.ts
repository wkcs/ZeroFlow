import type { FlowRecord } from "../types";

/**
 * 非工作流模式「普通对话」会话的哨兵工作流 ID。
 * 必须与后端 `zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID` 保持一致。
 */
export const PLAIN_CHAT_WORKFLOW_ID = "zeroflow:plain-chat";

/** 判断会话是否为非工作流模式的「普通对话」会话（直接透传给原生 Runtime）。 */
export function isPlainChatFlow(
  flow: Pick<FlowRecord, "workflow_id"> | null | undefined
): boolean {
  return (flow?.workflow_id ?? "").trim() === PLAIN_CHAT_WORKFLOW_ID;
}
