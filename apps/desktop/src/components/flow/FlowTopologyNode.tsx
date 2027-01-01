import { memo, useEffect } from "react";
import {
  Handle,
  Position,
  useUpdateNodeInternals,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import {
  Bot,
  ChevronDown,
  FolderTree,
  GitFork,
  Layers,
  Maximize2,
  PlayCircle,
  Square,
  StopCircle,
  UnfoldVertical,
} from "lucide-react";
import type { NodeRecord, OutputPortSpec } from "../../types";
import type { LayoutDirection } from "../studio/canvas/types";
import { computeNodeCardWidth } from "../studio/studioLayout";
import { Badge, Card, StatusBadge, resolveNodeDisplayStatus } from "../ui";

export const TOPO_NODE_BASE_WIDTH = 280;
export const TOPO_NODE_HEIGHT = 136;
export const TOPO_CONTROL_SIZE = { width: 152, height: 34 } as const;

export interface FlowTopologyNodeData extends Record<string, unknown> {
  node: NodeRecord;
  order: number;
  selected: boolean;
  isContainer: boolean;
  canEnter: boolean;
  isTemplatePreview?: boolean;
  templateChildCount?: number;
  childCount: number;
  doneChildCount: number;
  hasRunningDescendant: boolean;
  isLiveActive?: boolean;
  latestSessionStatus?: string | null;
  flowStatus?: string;
  agentDisplayName?: string;
  runtimeDisplay?: string;
  isAgentConfigOpen?: boolean;
  canInlineExpand?: boolean;
  hasPendingPlanGate?: boolean;
  layoutDirection?: LayoutDirection;
  onToggleInlineExpand?: (nodeKey: string) => void;
  onOpenGhostPlanGate?: (nodeKey: string) => void;
  onEnterSubworkflow?: (nodeKey: string) => void;
  onViewOrchestratorTrace?: (nodeKey: string) => void;
  onInterruptNode?: (nodeKey: string) => void;
  onConfigureAgent?: (nodeKey: string) => void;
}

export type FlowTopologyNodeType = Node<FlowTopologyNodeData, "flowNode">;

import { normalizeOutputKind } from "../studio/studioModel";

const PORT_TONE_CLASS: Record<"next" | "error", string> = {
  next: "is-next",
  error: "is-error",
};

function isWaitingStatus(status: string): boolean {
  return (
    status === "waiting_approval" ||
    status === "waiting_for_approval" ||
    status === "waiting_review" ||
    status === "waiting_plan_approval"
  );
}

export const FlowTopologyNode = memo(function FlowTopologyNode({
  id,
  data,
}: NodeProps<FlowTopologyNodeType>) {
  const updateNodeInternals = useUpdateNodeInternals();
  const {
    node,
    order,
    selected,
    isContainer,
    canEnter,
    isTemplatePreview,
    templateChildCount,
    childCount,
    doneChildCount,
    hasRunningDescendant,
    isLiveActive,
    latestSessionStatus,
    flowStatus,
    agentDisplayName,
    runtimeDisplay,
    isAgentConfigOpen,
    canInlineExpand,
    hasPendingPlanGate,
    layoutDirection,
    onToggleInlineExpand,
    onOpenGhostPlanGate,
    onEnterSubworkflow,
    onViewOrchestratorTrace,
    onInterruptNode,
    onConfigureAgent,
  } = data;

  const isStart = node.kind === "start";
  const isEnd = node.kind === "end";
  const isControl = isStart || isEnd;
  const isWorkflow = node.kind === "workflow";
  const dir: LayoutDirection = layoutDirection ?? "TB";
  const inPos = dir === "LR" ? Position.Left : Position.Top;
  const outPos = dir === "LR" ? Position.Right : Position.Bottom;
  const controlDisplayStatus =
    isStart && node.status === "running" && flowStatus === "paused"
      ? "paused"
      : node.status;
  const displayStatus = isControl
    ? controlDisplayStatus
    : resolveNodeDisplayStatus(
        node.status,
        node.kind,
        Boolean(isLiveActive),
        hasRunningDescendant,
        latestSessionStatus
      );
  const isRunning = isControl
    ? controlDisplayStatus === "running"
    : Boolean(isLiveActive) ||
      hasRunningDescendant ||
      node.status === "expanding" ||
      node.status === "verifying";
  const isWaiting = isWaitingStatus(displayStatus);
  const isCompleted = displayStatus === "completed";
  const isFailed = displayStatus === "failed";
  const isInterrupted = displayStatus === "interrupted";
  const canStop =
    !isControl &&
    Boolean(onInterruptNode) &&
    (Boolean(isLiveActive) ||
      hasRunningDescendant ||
      node.status === "waiting_for_approval" ||
      node.status === "expanding" ||
      node.status === "verifying");

  const outputs: OutputPortSpec[] = isEnd
    ? []
    : node.outputs && node.outputs.length > 0
    ? node.outputs
    : [{ id: "next", kind: "next", label: "下一步" }];

  const outputsSignature = outputs.map((p) => `${p.id}:${p.label}`).join("|");

  // 方向切换或端口变化后立即通知 React Flow 重算 Handle 边界
  useEffect(() => {
    updateNodeInternals(id);
  }, [id, node.kind, outputsSignature, dir, updateNodeInternals]);

  if (isControl) {
    return (
      <Card
        variant="elevated"
        padding="none"
        radius="pill"
        overflow="visible"
        className={[
          "zf-topo-control-node",
          `is-${node.kind}`,
          dir === "LR" ? "is-dir-lr" : "",
          controlDisplayStatus === "running" ? "is-running" : "",
          isCompleted ? "is-completed" : "",
          selected ? "is-selected" : "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        {!isStart && (
          <Handle id="in" type="target" position={inPos} className="zf-port-handle is-in" />
        )}
        <div className="zf-topo-control-inner">
          {controlDisplayStatus === "running" ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : isStart ? (
            <PlayCircle size={13} className="zf-control-icon is-start" />
          ) : (
            <StopCircle size={13} className="zf-control-icon is-end" />
          )}
          <span>{node.title || (isStart ? "开始" : "结束")}</span>
          <StatusBadge status={controlDisplayStatus} />
        </div>
        {!isEnd && (
          <Handle
            id="next"
            type="source"
            position={outPos}
            className="zf-port-handle is-next"
          />
        )}
      </Card>
    );
  }

  const agentShort =
    agentDisplayName ||
    (node.agent_id
      ? node.agent_id.split("/").pop()?.replace(/\.md$/i, "") ?? node.agent_id
      : isWorkflow
      ? "统一编排 Agent"
      : "默认执行 Agent");
  const effectiveRuntime = runtimeDisplay || node.runtime_id || "default";
  const elapsedLabel = (() => {
    if (!node.started_at) return null;
    const startTs = Date.parse(node.started_at);
    if (Number.isNaN(startTs)) return null;
    const endTs = node.finished_at ? Date.parse(node.finished_at) : Date.now();
    const sec = Math.max(0, Math.floor((endTs - startTs) / 1000));
    if (sec < 60) return `${sec}s`;
    const min = Math.floor(sec / 60);
    if (min < 60) return `${min}m${sec % 60}s`;
    return `${Math.floor(min / 60)}h${min % 60}m`;
  })();
  const rightMetaText = isWorkflow
    ? childCount > 0
      ? `${doneChildCount}/${childCount} 子任务`
      : (templateChildCount ?? 0) > 0
      ? `模板 · ${templateChildCount} 节点`
      : effectiveRuntime
    : node.is_dynamic
    ? childCount > 0
      ? `${doneChildCount}/${childCount} 子任务`
      : "待动态裂化"
    : isContainer && childCount > 0
    ? `${doneChildCount}/${childCount} 节点`
    : `${node.model_id || effectiveRuntime}${elapsedLabel ? ` · ${elapsedLabel}` : ""}${
        node.rework_count > 0 ? ` · R${node.rework_count}` : ""
      }`;
  const cardWidth = computeNodeCardWidth(outputs.length, TOPO_NODE_BASE_WIDTH, dir);
  const cardTooltip = node.last_summary
    ? `${node.title}\n${node.last_summary}`
    : node.title;

  return (
    <Card
      variant="floating"
      padding="none"
      overflow="visible"
      style={{ width: cardWidth }}
      title={cardTooltip}
      className={[
        "zf-flow-node",
        "zf-topo-studio-node",
        isWorkflow ? "is-workflow" : "",
        node.is_dynamic ? "is-dynamic" : "",
        isTemplatePreview ? "is-template-preview" : "",
        isRunning ? "is-running" : "",
        isWaiting ? "is-waiting" : "",
        isCompleted ? "is-completed" : "",
        isFailed ? "is-failed" : "",
        isInterrupted ? "is-interrupted" : "",
        dir === "LR" ? "is-dir-lr" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <Handle id="in" type="target" position={inPos} className="zf-port-handle is-in" />

      <div className="zf-flow-node-body">
        <div className="zf-flow-node-top">
          <div className="zf-flow-node-top-left">
            <span className="zf-flow-node-order">#{String(order).padStart(2, "0")}</span>
            {isWorkflow && (
              <Badge variant="info">
                <FolderTree size={10} /> 工作流
              </Badge>
            )}
            {node.is_dynamic && (
              <Badge variant="dynamic">
                <Layers size={10} /> 动态
              </Badge>
            )}
          </div>

          <div className="zf-topo-node-top-right">
            <StatusBadge status={displayStatus} />
            {canStop && (
              <button
                type="button"
                className="zf-topo-stop-btn nodrag nopan"
                title={isWorkflow ? "停止该编排节点及其内部所有 Agent" : "停止该节点"}
                aria-label={`停止节点 ${node.title}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onInterruptNode?.(node.node_key);
                }}
              >
                <Square size={9} fill="currentColor" />
              </button>
            )}
            {isWorkflow && onViewOrchestratorTrace && (
              <button
                type="button"
                className={`zf-studio-subflow-icon-btn zf-topo-orch-btn nodrag nopan ${
                  selected ? "is-active" : ""
                }`.trim()}
                title="查看该工作流节点的编排 Agent 会话轨迹"
                aria-label={`查看 ${node.title} 编排轨迹`}
                onClick={(e) => {
                  e.stopPropagation();
                  onViewOrchestratorTrace(node.node_key);
                }}
              >
                {isLiveActive ? (
                  <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
                ) : (
                  <Bot size={11} />
                )}
              </button>
            )}
            {canInlineExpand && onToggleInlineExpand && (
              <button
                type="button"
                className={`zf-studio-subflow-icon-btn ${
                  node.is_dynamic && !isWorkflow ? "is-dynamic" : ""
                } nodrag nopan`.trim()}
                title="原地展开复合子图"
                aria-label={`原地展开 ${node.title} 子图`}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleInlineExpand(node.node_key);
                }}
              >
                <UnfoldVertical size={11} />
              </button>
            )}
            {canEnter && onEnterSubworkflow && (
              <button
                type="button"
                className={`zf-studio-subflow-icon-btn ${
                  node.is_dynamic && !isWorkflow ? "is-dynamic" : ""
                } nodrag nopan`.trim()}
                title={
                  childCount > 0
                    ? "进入内部拓扑"
                    : (templateChildCount ?? 0) > 0
                    ? "查看内部模板拓扑（待动态展开）"
                    : "展开查看动态节点"
                }
                aria-label={
                  childCount > 0
                    ? "进入内部拓扑"
                    : (templateChildCount ?? 0) > 0
                    ? "查看内部模板拓扑"
                    : "展开查看动态节点"
                }
                onClick={(e) => {
                  e.stopPropagation();
                  onEnterSubworkflow(node.node_key);
                }}
              >
                <Maximize2 size={11} />
              </button>
            )}
          </div>
        </div>

        <div className="zf-flow-node-title" title={node.title}>
          {node.title}
        </div>

        {hasPendingPlanGate && onOpenGhostPlanGate && (
          <button
            type="button"
            className="zf-ghost-trigger-pill nodrag nopan"
            style={{ alignSelf: "flex-start" }}
            title="打开动态展开计划编辑，调整任务、依赖、模型与并发后启动子图"
            onClick={(e) => {
              e.stopPropagation();
              onOpenGhostPlanGate(node.node_key);
            }}
          >
            <GitFork size={12} /> 展开计划 · 待确认
          </button>
        )}

        <div className="zf-flow-node-meta">
          {onConfigureAgent ? (
            <button
              type="button"
              className={`zf-topo-agent-btn nodrag nopan ${
                isAgentConfigOpen ? "is-active" : ""
              }`.trim()}
              title={
                isWorkflow
                  ? `点击指定子工作流编排 Agent（当前：${agentShort}）`
                  : `点击指定节点执行 Agent（当前：${agentShort}）`
              }
              aria-label={`为节点 ${node.title} 指定 Agent`}
              onClick={(e) => {
                e.stopPropagation();
                onConfigureAgent(node.node_key);
              }}
            >
              <Bot size={11} className="zf-topo-agent-btn-icon" />
              <span className="zf-topo-agent-btn-label">{agentShort}</span>
              <ChevronDown size={10} className="zf-topo-agent-btn-caret" />
            </button>
          ) : (
            <span className="zf-studio-node-agent-chip" title={agentShort}>
              <Bot size={11} />
              <span>{agentShort}</span>
            </span>
          )}
          <span className="zf-flow-node-meta-right" title={`${effectiveRuntime} · ${rightMetaText}`}>
            {rightMetaText}
          </span>
        </div>
      </div>

      <div className="zf-studio-ports-row">
        {outputs.map((port) => {
          const tone = PORT_TONE_CLASS[normalizeOutputKind(port.kind)];
          return (
            <div
              key={port.id}
              className="zf-studio-port-item"
              title={`${port.label || port.id} (${port.id})`}
            >
              <span className={`zf-studio-port-chip ${tone}`}>{port.label || port.id}</span>
              <Handle
                id={port.id}
                type="source"
                position={outPos}
                className={`zf-port-handle ${tone}`}
              />
            </div>
          );
        })}
      </div>
    </Card>
  );
});
