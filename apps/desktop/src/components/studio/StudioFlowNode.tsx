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
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Maximize2,
  RotateCcw,
  ShieldCheck,
} from "lucide-react";
import type { NodeKind, OutputPortSpec } from "../../types";
import type { LayoutDirection } from "./canvas/types";
import { Badge, Card } from "../ui";

export interface StudioFlowNodeData extends Record<string, unknown> {
  nodeId: string;
  order: number;
  title: string;
  kind: NodeKind;
  dynamic: boolean;
  outputs: OutputPortSpec[];
  layoutDirection?: LayoutDirection;
  agentLabel?: string;
  agentRuntime?: string;
  subNodeCount?: number;
  artifactCount?: number;
  hasReviewGate?: boolean;
  reviewRequired?: boolean;
  hasWhen?: boolean;
  worktreeMode?: string;
  hasFailurePolicy?: boolean;
  gate?: string;
  verifyCount?: number;
  onSelectNode?: (nodeId: string) => void;
  onEnterSubworkflow?: (nodeId: string) => void;
}

export type StudioFlowNodeType = Node<StudioFlowNodeData, "studioNode">;

import { normalizeOutputKind } from "./studioModel";

const PORT_TONE_CLASS: Record<"next" | "error", string> = {
  next: "is-next",
  error: "is-error",
};

export const StudioFlowNode = memo(function StudioFlowNode({
  id,
  data,
  selected,
}: NodeProps<StudioFlowNodeType>) {
  const updateNodeInternals = useUpdateNodeInternals();
  const isStart = data.kind === "start";
  const isEnd = data.kind === "end";
  const isWorkflow = data.kind === "workflow";
  const isControl = isStart || isEnd;
  const dir: LayoutDirection = data.layoutDirection ?? "TB";
  const inPos = dir === "LR" ? Position.Left : Position.Top;
  const outPos = dir === "LR" ? Position.Right : Position.Bottom;

  const outputs: OutputPortSpec[] = isEnd
    ? []
    : data.outputs && data.outputs.length > 0
    ? data.outputs
    : [{ id: "next", kind: "next", label: isStart ? "开始" : "下一步" }];

  const outputsSignature = outputs.map((p) => `${p.id}:${p.label}:${p.kind}`).join("|");

  // 方向切换或端口变化后立即通知 React Flow 重算 Handle 边界
  useEffect(() => {
    updateNodeInternals(id);
  }, [id, data.kind, outputsSignature, dir, updateNodeInternals]);

  const handleCardPointerDown = (e: React.PointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest(".react-flow__handle, .zf-studio-subflow-icon-btn")) return;
    data.onSelectNode?.(data.nodeId);
  };

  if (isControl) {
    return (
      <Card
        variant="elevated"
        padding="none"
        radius="pill"
        overflow="visible"
        className={[
          "zf-studio-control-node",
          `is-${data.kind}`,
          dir === "LR" ? "is-dir-lr" : "",
          selected ? "is-selected" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        onPointerDown={handleCardPointerDown}
      >
        {!isStart && (
          <Handle id="in" type="target" position={inPos} className="zf-port-handle is-in" />
        )}
        <span className="zf-studio-control-title">{data.title || (isStart ? "开始" : "结束")}</span>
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

  const hasIndicators =
    (data.artifactCount ?? 0) > 0 ||
    Boolean(data.hasReviewGate) ||
    Boolean(data.hasWhen) ||
    data.worktreeMode === "isolated" ||
    Boolean(data.hasFailurePolicy) ||
    data.gate === "orchestrator" ||
    (data.verifyCount ?? 0) > 0;

  return (
    <Card
      variant="floating"
      padding="none"
      overflow="visible"
      className={[
        "zf-flow-node",
        "zf-studio-card",
        isWorkflow ? "is-workflow" : "",
        data.dynamic ? "is-dynamic" : "",
        dir === "LR" ? "is-dir-lr" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      onPointerDown={handleCardPointerDown}
    >
      <Handle id="in" type="target" position={inPos} className="zf-port-handle is-in" />

      <div className="zf-flow-node-body">
        <div className="zf-flow-node-top">
          <div className="zf-flow-node-top-left">
            <span className="zf-flow-node-order">#{String(data.order).padStart(2, "0")}</span>
            {isWorkflow && (
              <Badge variant="info">
                <FolderTree size={10} /> 工作流
              </Badge>
            )}
            {data.dynamic && (
              <Badge variant="dynamic">
                <Layers size={10} /> 动态
              </Badge>
            )}
          </div>

          {isWorkflow && data.onEnterSubworkflow && (
            <button
              type="button"
              className="zf-studio-subflow-icon-btn nodrag nopan"
              title="展开内部编排"
              aria-label="展开内部编排"
              onClick={(e) => {
                e.stopPropagation();
                data.onEnterSubworkflow?.(data.nodeId);
              }}
            >
              <Maximize2 size={12} />
            </button>
          )}
        </div>

        <div className="zf-flow-node-title" title={data.title}>
          {data.title}
        </div>

        <div className="zf-flow-node-meta">
          <span className="zf-studio-node-agent-chip" title={`跟随 Agent: ${data.agentLabel || "未指定"}`}>
            <Bot size={11} />
            <span>{data.agentLabel || "未指定 Agent"}</span>
          </span>
          <span className="zf-flow-node-meta-right">
            {isWorkflow
              ? `${data.subNodeCount ?? 0} 节点`
              : data.agentRuntime || "跟随 Agent"}
          </span>
        </div>

        {hasIndicators && (
          <div className="zf-studio-node-indicators">
            {(data.artifactCount ?? 0) > 0 && (
              <span className="zf-studio-node-ind" title={`声明 ${data.artifactCount} 个交付产物`}>
                <FileText size={10} /> {data.artifactCount}
              </span>
            )}
            {data.hasReviewGate && (
              <span
                className={`zf-studio-node-ind ${data.reviewRequired ? "is-warn" : "is-info"}`}
                title={data.reviewRequired ? "必经人工评审门禁" : "可选人工评审门禁"}
              >
                <ShieldCheck size={10} /> 门禁
              </span>
            )}
            {data.hasWhen && (
              <span className="zf-studio-node-ind" title="配置了条件执行表达式">
                <GitBranch size={10} /> 条件
              </span>
            )}
            {data.worktreeMode === "isolated" && (
              <span className="zf-studio-node-ind" title="独立 Worktree 隔离">
                隔离
              </span>
            )}
            {data.hasFailurePolicy && (
              <span className="zf-studio-node-ind is-err" title="配置了失败返工策略">
                <RotateCcw size={10} /> 返工
              </span>
            )}
            {data.gate === "orchestrator" && (
              <span className="zf-studio-node-ind is-info" title="完成后唤醒编排者过目">
                编排闸门
              </span>
            )}
            {(data.verifyCount ?? 0) > 0 && (
              <span
                className="zf-studio-node-ind zf-tabular"
                title={`配置了 ${data.verifyCount} 条验证门禁`}
              >
                验证 {data.verifyCount}
              </span>
            )}
          </div>
        )}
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
