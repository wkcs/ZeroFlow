/**
 * 总编排通道流式 delta → `LiveStreamingTurn` 的纯函数归约器。
 *
 * 工作流会话页（FlowDetailView）与普通对话页（PlainChatView）共用，
 * 保证两处对 thinking / assistant / tool_call / tool_result / status / system 事件的渲染语义一致。
 */

import {
  inferToolKind,
  type AgentStreamDeltaPayload,
  type LiveStreamingTurn,
} from "./chatTypes";

export function applyDeltaBatchToLiveTurn(
  prev: LiveStreamingTurn | null,
  batch: AgentStreamDeltaPayload[]
): LiveStreamingTurn {
  const first = batch[0];
  let next: LiveStreamingTurn = prev
    ? {
        ...prev,
        tool_calls: prev.tool_calls.map((t) => ({ ...t })),
        child_nodes: prev.child_nodes.map((c) => ({ ...c })),
        work_entries: prev.work_entries.map((w) =>
          w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
        ),
        warnings: [...prev.warnings],
      }
    : {
        runtime_id: first.runtime_id,
        model_id: first.model_id ?? null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: null,
        warnings: [],
      };

  for (const d of batch) {
    if (d.model_id) next.model_id = d.model_id;
    switch (d.role) {
      case "thinking": {
        if (next.thinkingStartedAt == null) {
          next.thinkingStartedAt = Date.now();
        }
        next.thinking += d.content;
        const lastEntry = next.work_entries[next.work_entries.length - 1];
        if (lastEntry && lastEntry.kind === "thinking") {
          lastEntry.content += d.content;
        } else {
          next.work_entries.push({
            kind: "thinking",
            id: `live-th-${Date.now()}-${next.work_entries.length}`,
            content: d.content,
            startedAt: Date.now(),
          });
        }
        next.statusText = null;
        break;
      }
      case "assistant": {
        if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
          next.thinkingDoneAt = Date.now();
        }
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        if (d.content) {
          if (prevEntry && prevEntry.kind === "text") {
            prevEntry.content += d.content;
          } else {
            next.work_entries.push({
              kind: "text",
              id: `live-txt-${Date.now()}-${next.work_entries.length}`,
              content: d.content,
            });
          }
          next.content += d.content;
        }
        next.statusText = null;
        break;
      }
      case "tool_call": {
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        const cid = d.call_id ?? `tc-${Date.now()}-${next.tool_calls.length}`;
        const title = d.tool_name ?? "tool";
        const idx = next.tool_calls.findIndex((t) => t.id === cid);
        const existingTool = idx >= 0 ? next.tool_calls[idx] : undefined;
        const resolvedInput = d.tool_input || existingTool?.input;
        const tcObj = {
          id: cid,
          kind: inferToolKind(title),
          title,
          target: d.content || existingTool?.target || undefined,
          input: resolvedInput || undefined,
          status: "running" as const,
        };
        if (idx >= 0) {
          next.tool_calls[idx] = {
            ...next.tool_calls[idx],
            ...tcObj,
          };
        } else {
          next.tool_calls.push(tcObj);
        }
        const wIdx = next.work_entries.findIndex((w) => w.kind === "tool" && w.id === cid);
        if (wIdx >= 0) {
          const existing = next.work_entries[wIdx];
          if (existing.kind === "tool") {
            existing.tool = { ...existing.tool, ...tcObj };
          }
        } else {
          next.work_entries.push({ kind: "tool", id: cid, tool: { ...tcObj } });
        }
        next.statusText = null;
        break;
      }
      case "tool_result": {
        const cid = d.call_id;
        const idx = cid
          ? next.tool_calls.findIndex((t) => t.id === cid)
          : next.tool_calls.length - 1;
        if (idx >= 0) {
          const updatedTool = {
            ...next.tool_calls[idx],
            status: d.is_error ? ("error" as const) : ("done" as const),
            output: d.content || next.tool_calls[idx].output,
          };
          next.tool_calls[idx] = updatedTool;
          const wEntry = [...next.work_entries]
            .reverse()
            .find((w) => w.kind === "tool" && (!cid || w.id === cid));
          if (wEntry && wEntry.kind === "tool") {
            wEntry.tool = { ...updatedTool };
          }
        }
        next.statusText = null;
        break;
      }
      case "child_node": {
        const nodeKey = d.tool_name || d.call_id?.replace(/^node:/, "") || "node";
        const status =
          d.is_error === true ? "error" : d.is_error === false ? "done" : "running";
        const idx = next.child_nodes.findIndex((c) => c.node_key === nodeKey);
        if (idx >= 0) {
          next.child_nodes[idx] = {
            ...next.child_nodes[idx],
            message: d.content,
            status,
            updatedAt: Date.now(),
          };
        } else {
          next.child_nodes.push({
            id: d.call_id ?? `node:${nodeKey}`,
            node_key: nodeKey,
            message: d.content,
            status,
            updatedAt: Date.now(),
          });
        }
        // Attach status onto matching running dispatch/resume/send tool entry so we don't duplicate rows
        const matchingTool = [...next.work_entries].reverse().find(
          (w) =>
            w.kind === "tool" &&
            w.tool.title.toLowerCase().includes("zf_") &&
            (w.tool.target?.includes(nodeKey) || w.tool.status === "running")
        );
        if (matchingTool && matchingTool.kind === "tool") {
          matchingTool.childStatus =
            status === "running" ? "等待子节点返回..." : status === "error" ? "执行失败" : "已返回";
        } else {
          const existingChild = next.work_entries.find(
            (w) => w.kind === "child_node" && w.node_key === nodeKey
          );
          if (existingChild && existingChild.kind === "child_node") {
            existingChild.message = d.content;
            existingChild.status = status;
          } else {
            next.work_entries.push({
              kind: "child_node",
              id: d.call_id ?? `cn:${nodeKey}`,
              node_key: nodeKey,
              message: d.content,
              status,
            });
          }
        }
        next.statusText = null;
        break;
      }
      case "status": {
        if (
          !next.thinking &&
          next.tool_calls.length === 0 &&
          next.child_nodes.length === 0 &&
          !next.content
        ) {
          next.statusText = d.content.trim() || null;
        }
        break;
      }
      case "system": {
        const msg = d.content.trim();
        if (msg) {
          next.warnings.push(msg);
          next.work_entries.push({
            kind: "system",
            id: `live-sys-${Date.now()}-${next.work_entries.length}`,
            content: msg,
            isError: Boolean(d.is_error),
          });
        }
        break;
      }
      default:
        break;
    }
  }
  return next;
}

export function isOrchestratorDelta(d: AgentStreamDeltaPayload): boolean {
  if (d.subagent_id?.trim()) return false;
  return d.channel === "orchestrator" || d.node_key === "_orchestrator";
}

/** 判断是否为携带 `subagent_id` 的高频原生子代理明细流事件（仅路由至子分片，绝不唤醒父时间线）。 */
export function isNativeSubagentStreamDelta(d: AgentStreamDeltaPayload): boolean {
  const sid = d.subagent_id?.trim();
  if (!sid) return false;
  return (
    d.role === "thinking" ||
    d.role === "assistant" ||
    d.role === "tool_call" ||
    d.role === "tool_result"
  );
}

/** 判断是否为原生子代理生命周期汇总事件（用于更新父会话 `nativeSubagentRuns` 摘要及合并临时 ID）。 */
export function isSubagentLifecycleDelta(d: AgentStreamDeltaPayload): boolean {
  return d.role === "subagent_lifecycle";
}

/** 判断是否为 Phase 3A 运行时原生状态流式增量（context_usage / turn_diff / compaction_status）。 */
export function isRuntimeV3StateDelta(d: AgentStreamDeltaPayload): boolean {
  if (d.subagent_id?.trim()) return false;
  return (
    d.role === "context_usage" ||
    d.role === "turn_diff" ||
    d.role === "compaction_status"
  );
}

/**
 * 按批次归约总编排 delta：`turn_end` 会结束当前流式回合；
 * 在尚未建立回合且不允许从子节点状态创建时，丢弃孤立的 child_node 事件。
 */
export function applyOrchestratorDeltaBatch(
  prev: LiveStreamingTurn | null,
  batch: AgentStreamDeltaPayload[],
  allowCreateFromChildStatus: boolean
): LiveStreamingTurn | null {
  let current = prev;
  let chunk: AgentStreamDeltaPayload[] = [];

  const flushChunk = () => {
    if (chunk.length === 0) return;
    if (
      current === null &&
      !allowCreateFromChildStatus &&
      chunk.every((d) => d.role === "child_node")
    ) {
      chunk = [];
      return;
    }
    current = applyDeltaBatchToLiveTurn(current, chunk);
    chunk = [];
  };

  for (const d of batch) {
    if (isRuntimeV3StateDelta(d)) {
      continue;
    }
    if (d.role === "turn_end") {
      chunk = [];
      current = null;
      continue;
    }
    chunk.push(d);
  }
  flushChunk();
  return current;
}
