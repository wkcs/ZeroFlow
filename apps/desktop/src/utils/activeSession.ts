import type { FlowRecord, HostId } from "../types";
import { isPlainChatFlow } from "./plainChat";

/** 构造多机项目映射复合键（`<hostId>::<workspaceId>`），防止本机与远端同名工作区冲突。 */
export function makeHostWorkspaceKey(hostId: HostId, workspaceId: string): string {
  return `${hostId}::${workspaceId}`;
}

/**
 * 严格在 `activeHostId` 作用域内解析当前选中的 `FlowRecord`：
 * - 优先查找当前 `(activeHostId, activeWsId)` 下的会话；
 * - 兜底仅扫描同一 `activeHostId` 下的其他工作区，绝不跨机串到其他主机的同名或旧 `flowId`。
 */
export function resolveActiveFlowRecord(
  activeHostId: HostId,
  activeWsId: string | null,
  activeFlowId: string | null,
  flowsByWsKey: Record<string, FlowRecord[]>
): FlowRecord | null {
  if (!activeFlowId) return null;
  if (activeWsId) {
    const hit = (flowsByWsKey[makeHostWorkspaceKey(activeHostId, activeWsId)] ?? []).find(
      (f) => f.flow_id === activeFlowId
    );
    if (hit) return hit;
  }
  const hostPrefix = `${activeHostId}::`;
  for (const [key, list] of Object.entries(flowsByWsKey)) {
    if (!key.startsWith(hostPrefix)) continue;
    const hit = list.find((f) => f.flow_id === activeFlowId);
    if (hit) return hit;
  }
  return null;
}

export type ActiveFlowViewMode = "flow" | "plain_chat" | "empty";

/**
 * 判定工作区会话页应渲染工作流视图、普通对话视图还是空态：
 * - 仅当 `activeFlow` 在当前主机下真实存在且工作区有效时才渲染详情视图；
 * - 彻底阻断「切换至远端项目但残留本机旧 `activeFlowId`」时误挂 `<FlowDetailView>` 卡死在「加载中…」。
 */
export function resolveActiveFlowViewMode(
  effectiveFlowWsId: string | null,
  activeFlowId: string | null,
  activeFlow: FlowRecord | null
): ActiveFlowViewMode {
  if (!effectiveFlowWsId || !activeFlowId || !activeFlow) {
    return "empty";
  }
  return isPlainChatFlow(activeFlow) ? "plain_chat" : "flow";
}

/**
 * 将刚创建或分叉得到的会话同步写入目标主机的 `flowsByWsKey` 映射，
 * 确保在列表刷新返回前前端即可立即解析到对应的 `activeFlow`（避免空窗期闪回空态或错判类型）。
 */
export function upsertFlowInWsMap(
  prev: Record<string, FlowRecord[]>,
  hostId: HostId,
  workspaceId: string,
  flow: FlowRecord,
  sortFn: (list: FlowRecord[]) => FlowRecord[]
): Record<string, FlowRecord[]> {
  const key = makeHostWorkspaceKey(hostId, workspaceId);
  const existing = prev[key] ?? [];
  const merged = sortFn([flow, ...existing.filter((f) => f.flow_id !== flow.flow_id)]);
  return {
    ...prev,
    [key]: merged,
  };
}
