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
  ChevronUp,
  FolderTree,
  GitFork,
  Layers,
  Maximize2,
  Square,
} from "lucide-react";
import type { NodeRecord, OutputPortSpec } from "../../types";
import type { LayoutDirection } from "../studio/canvas/types";
import { Badge, Card, StatusBadge, resolveNodeDisplayStatus } from "../ui";

export const COMPOUND_HEADER_HEIGHT = 44;
export const COMPOUND_PAD_X = 22;
export const COMPOUND_PAD_TOP = 18;
export const COMPOUND_PAD_BOTTOM = 26;

export interface CompoundGroupNodeData extends Record<string, unknown> {
  node: NodeRecord;
  order: number;
  selected: boolean;
  isTemplatePreview?: boolean;
  childCount: number;
  doneChildCount: number;
  hasRunningDescendant: boolean;
  isLiveActive?: boolean;
  latestSessionStatus?: string | null;
  hasPendingPlanGate?: boolean;
  layoutDirection?: LayoutDirection;
  onToggleInlineExpand?: (nodeKey: string) => void;
  onEnterSubworkflow?: (nodeKey: string) => void;
  onViewOrchestratorTrace?: (nodeKey: string) => void;
  onInterruptNode?: (nodeKey: string) => void;
  onOpenGhostPlanGate?: (nodeKey: string) => void;
}

export type CompoundGroupNodeType = Node<CompoundGroupNodeData, "compoundGroup">;

import { normalizeOutputKind } from "../studio/studioModel";

const PORT_TONE_CLASS: Record<"next" | "error", string> = {
  next: "is-next",
  error: "is-error",
};

export const CompoundGroupNode = memo(function CompoundGroupNode({
  id,
  data,
}: NodeProps<CompoundGroupNodeType>) {
  const updateNodeInternals = useUpdateNodeInternals();
  const {
    node,
    order,
    selected,
    isTemplatePreview,
    childCount,
    doneChildCount,
    hasRunningDescendant,
    isLiveActive,
    latestSessionStatus,
    hasPendingPlanGate,
    layoutDirection,
    onToggleInlineExpand,
    onEnterSubworkflow,
    onViewOrchestratorTrace,
    onInterruptNode,
    onOpenGhostPlanGate,
  } = data;

  const isWorkflow = node.kind === "workflow";
  const dir: LayoutDirection = layoutDirection ?? "TB";
  const inPos = dir === "LR" ? Position.Left : Position.Top;
  const outPos = dir === "LR" ? Position.Right : Position.Bottom;
  const displayStatus = resolveNodeDisplayStatus(
    node.status,
    node.kind,
    Boolean(isLiveActive),
    hasRunningDescendant,
    latestSessionStatus
  );
  const isRunning =
    Boolean(isLiveActive) ||
    hasRunningDescendant ||
    node.status === "expanding" ||
    node.status === "verifying";
  const isWaiting =
    displayStatus === "waiting_plan_approval" ||
    displayStatus === "waiting_approval" ||
    displayStatus === "waiting_for_approval" ||
    displayStatus === "waiting_review";
  const isCompleted = displayStatus === "completed";
  const isFailed = displayStatus === "failed";
  const canStop =
    Boolean(onInterruptNode) &&
    (Boolean(isLiveActive) ||
      hasRunningDescendant ||
      node.status === "waiting_for_approval" ||
      node.status === "expanding" ||
      node.status === "verifying");

  const outputs: OutputPortSpec[] =
    node.outputs && node.outputs.length > 0
      ? node.outputs
      : [{ id: "next", kind: "next", label: "下一步" }];
  const outputsSig = outputs.map((p) => `${p.id}:${p.label}`).join("|");

  // 方向切换或端口变化后立即通知 React Flow 重算 Handle 边界
  useEffect(() => {
    updateNodeInternals(id);
  }, [id, outputsSig, dir, updateNodeInternals]);

  return (
    <Card
      variant="elevated"
      tone={node.is_dynamic ? "dynamic" : "info"}
      padding="none"
      radius="xl"
      overflow="visible"
      className={[
        "zf-compound-group",
        isWorkflow ? "is-workflow" : "",
        node.is_dynamic ? "is-dynamic" : "",
        isTemplatePreview ? "is-template-preview" : "",
        isRunning ? "is-running" : "",
        isWaiting ? "is-waiting" : "",
        isCompleted ? "is-completed" : "",
        isFailed ? "is-failed" : "",
        dir === "LR" ? "is-dir-lr" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <Handle id="in" type="target" position={inPos} className="zf-port-handle is-in" />

      <div className="zf-compound-header">
        <div className="zf-compound-header-left">
          <span className="zf-flow-node-order">#{String(order).padStart(2, "0")}</span>
          {isWorkflow && (
            <Badge variant="info">
              <FolderTree size={10} /> 工作流
            </Badge>
          )}
          {node.is_dynamic && (
            <Badge variant="dynamic">
              <Layers size={10} /> 动态子图
            </Badge>
          )}
          {isTemplatePreview && <Badge variant="neutral">模板预览</Badge>}
          <strong className="zf-compound-title" title={node.title}>
            {node.title}
          </strong>
          <StatusBadge status={displayStatus} />
          <span className="zf-compound-progress zf-tabular">
            {doneChildCount}/{childCount}
          </span>
        </div>

        <div className="zf-compound-header-actions nodrag nopan">
          {hasPendingPlanGate && onOpenGhostPlanGate && (
            <button
              type="button"
              className="zf-ghost-trigger-pill"
              title="打开动态展开计划编辑，调整任务依赖、模型与并发后启动子图"
              onClick={(e) => {
                e.stopPropagation();
                onOpenGhostPlanGate(node.node_key);
              }}
            >
              <GitFork size={12} /> 展开计划
            </button>
          )}
          {canStop && (
            <button
              type="button"
              className="zf-topo-stop-btn"
              title="停止该复合子图及其内部所有 Agent"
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
              className="zf-studio-subflow-icon-btn zf-topo-orch-btn"
              title="查看子工作流编排 Agent 轨迹"
              onClick={(e) => {
                e.stopPropagation();
                onViewOrchestratorTrace(node.node_key);
              }}
            >
              <Bot size={11} />
            </button>
          )}
          {onEnterSubworkflow && (
            <button
              type="button"
              className="zf-studio-subflow-icon-btn"
              title="全屏聚焦进入此子图作用域"
              onClick={(e) => {
                e.stopPropagation();
                onEnterSubworkflow(node.node_key);
              }}
            >
              <Maximize2 size={11} />
            </button>
          )}
          {onToggleInlineExpand && (
            <button
              type="button"
              className="zf-studio-subflow-icon-btn"
              title="折叠回紧凑节点卡片"
              onClick={(e) => {
                e.stopPropagation();
                onToggleInlineExpand(node.node_key);
              }}
            >
              <ChevronUp size={12} />
            </button>
          )}
        </div>
      </div>

      {/* 底部出口句柄（与外部边连接） */}
      <div className="zf-compound-ports-bar">
        {outputs.map((port) => {
          const kind = normalizeOutputKind(port.kind);
          const tone = PORT_TONE_CLASS[kind];
          return (
            <div key={port.id} className="zf-studio-port-item">
              <span className={`zf-studio-port-chip ${tone}`} title={`${port.id} (${kind})`}>
                {port.label || port.id}
              </span>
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
