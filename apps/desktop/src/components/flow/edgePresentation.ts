import type { EdgeRecord, NodeRecord } from "../../types";
import type { FlowEdgeMarkerTone } from "../studio/FlowEdgeMarkerDefs";
import { normalizeOutputKind } from "../studio/studioModel";

/**
 * 运行态拓扑连线的视觉阶段：
 * - 出口类型仅两类：`next`（常规正向流转）与 `error`（异常回退）；
 * - `next` 连线严格按执行生命周期着色（不再被动态节点属性覆盖），确保进度一眼可辨：
 *   未执行（idle）→ 等待/待审批（waiting）→ 执行中（active）→ 已完成（done），未走分支为已跳过（skipped）。
 */
export type TopoEdgeStage =
  | "idle"
  | "waiting"
  | "active"
  | "done"
  | "skipped"
  | "error";

export interface TopoEdgePresentation {
  stage: TopoEdgeStage;
  cls: string;
  markerTone: FlowEdgeMarkerTone;
  tone: TopoEdgeStage;
}

/** 节点自身处于执行前沿的忙态集合（用于判断无活跃会话时是否仍在推进）。 */
export const LIVE_BUSY_NODE_STATUSES = new Set(["expanding", "verifying"]);

/** 需要等待人工介入、审批、解阻或就绪待派发的目标节点状态集合。 */
const WAITING_TARGET_STATUSES = new Set([
  "ready",
  "waiting_approval",
  "waiting_for_approval",
  "waiting_review",
  "waiting_plan_approval",
  "blocked",
  "interrupted",
  "reworking",
]);

/**
 * 解析运行态拓扑图中单条连线的阶段样式与端头色调。
 */
export function resolveTopoEdgePresentation(
  edge: EdgeRecord,
  src: NodeRecord | undefined,
  tgt: NodeRecord | undefined,
  isFlowTerminal: boolean,
  isFlowPending: boolean,
  activeKeySet: Set<string>,
  runningContainerSet: Set<string>
): TopoEdgePresentation {
  const sourceOutput = edge.source_output || "next";
  const outPort = src?.outputs?.find((p) => p.id === sourceOutput);
  const isErrorPort = outPort
    ? normalizeOutputKind(outPort.kind) === "error"
    : sourceOutput === "error";

  const isNodeLive = (node: NodeRecord | undefined): boolean =>
    Boolean(
      node &&
        (activeKeySet.has(node.node_key) ||
          runningContainerSet.has(node.node_key) ||
          LIVE_BUSY_NODE_STATUSES.has(node.status))
    );
  const tgtInFlight = isNodeLive(tgt);
  const srcRunning = isNodeLive(src);

  // 1. 异常/返工回退边（error）：专属朱红短虚线，活跃返工时带流动动效
  if (isErrorPort) {
    const errorFlowing = !isFlowTerminal && !isFlowPending && edge.active && tgtInFlight;
    return {
      stage: "error",
      cls: errorFlowing ? "zf-edge-error is-active" : "zf-edge-error",
      markerTone: "err",
      tone: "error",
    };
  }

  // 2. 尚未启动（Pending）的工作流：全部常规边呈清晰未执行态
  if (isFlowPending) {
    return {
      stage: "idle",
      cls: "zf-edge-idle",
      markerTone: "idle",
      tone: "idle",
    };
  }

  // 3. 已跳过 / 未命中分支（skipped）：节点被剪枝或上游多出口选择了其他出口
  const unselectedBranch =
    src?.status === "completed" &&
    Boolean(src.active_output) &&
    src.active_output !== sourceOutput;
  if (tgt?.status === "skipped" || src?.status === "skipped" || unselectedBranch) {
    return {
      stage: "skipped",
      cls: "zf-edge-skipped",
      markerTone: "skipped",
      tone: "skipped",
    };
  }

  const srcTriggered =
    edge.active ||
    src?.status === "completed" ||
    (src?.kind === "start" && src.status === "running");

  // 4. 已完成（done）：源节点已流转且目标节点已稳态完成
  const isDone =
    tgt?.status === "completed" &&
    (srcTriggered || (isFlowTerminal && (src?.status === "completed" || src?.kind === "start")));
  if (isDone) {
    return {
      stage: "done",
      cls: "zf-edge-done",
      markerTone: "done",
      tone: "done",
    };
  }

  // 5. 已结束/失败/取消的终态流程：严禁任何流动动画；停滞失败前沿标琥珀警示
  if (isFlowTerminal) {
    if (
      srcTriggered &&
      tgt &&
      (WAITING_TARGET_STATUSES.has(tgt.status) ||
        tgt.status === "failed" ||
        tgt.status === "cancelled")
    ) {
      return {
        stage: "waiting",
        cls: "zf-edge-waiting",
        markerTone: "waiting",
        tone: "waiting",
      };
    }
    return {
      stage: "idle",
      cls: "zf-edge-idle",
      markerTone: "idle",
      tone: "idle",
    };
  }

  // 6. 运行中活跃推进前沿（active）
  const normalFlowing =
    (src?.kind === "start" && src.status === "running" && tgtInFlight) ||
    (edge.active && tgtInFlight) ||
    (srcRunning && tgtInFlight);
  if (normalFlowing) {
    return {
      stage: "active",
      cls: "zf-edge-active",
      markerTone: "active",
      tone: "active",
    };
  }

  // 7. 等待人工介入 / 待审批 / 阻断 / 就绪待派发前沿（waiting）
  const isWaitingTarget = Boolean(
    tgt && (WAITING_TARGET_STATUSES.has(tgt.status) || tgt.status === "failed")
  );
  if (srcTriggered && isWaitingTarget) {
    return {
      stage: "waiting",
      cls: "zf-edge-waiting",
      markerTone: "waiting",
      tone: "waiting",
    };
  }

  // 8. 尚未执行的常规后继路径（idle）
  return {
    stage: "idle",
    cls: "zf-edge-idle",
    markerTone: "idle",
    tone: "idle",
  };
}
