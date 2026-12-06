import { memo, useEffect } from "react";
import {
  Handle,
  Position,
  useUpdateNodeInternals,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { FolderTree, Layers, Maximize2 } from "lucide-react";
import type { NodeKind, OutputPortSpec } from "../../types";
import { Badge } from "../ui";

export interface StudioFlowNodeData extends Record<string, unknown> {
  nodeId: string;
  order: number;
  title: string;
  kind: NodeKind;
  dynamic: boolean;
  outputs: OutputPortSpec[];
  runtime?: string;
  agent?: string;
  subNodeCount?: number;
  onEnterSubworkflow?: (nodeId: string) => void;
}

export type StudioFlowNodeType = Node<StudioFlowNodeData, "studioNode">;

const PORT_TONE_CLASS: Record<string, string> = {
  next: "is-next",
  error: "is-error",
  end: "is-end",
  branch: "is-branch",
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

  const outputs: OutputPortSpec[] = isEnd
    ? []
    : data.outputs && data.outputs.length > 0
    ? data.outputs
    : [{ id: "next", kind: "next", label: "下一步" }];

  const outputsSignature = outputs.map((p) => `${p.id}:${p.label}`).join("|");

  useEffect(() => {
    updateNodeInternals(id);
  }, [id, data.kind, outputsSignature, updateNodeInternals]);

  if (isControl) {
    return (
      <div
        className={`zf-studio-control-node is-${data.kind} ${selected ? "is-selected" : ""}`.trim()}
      >
        {!isStart && (
          <Handle id="in" type="target" position={Position.Top} className="zf-port-handle is-in" />
        )}
        <span className="zf-studio-control-title">{isStart ? "开始" : "结束"}</span>
        {!isEnd && (
          <Handle
            id="next"
            type="source"
            position={Position.Bottom}
            className="zf-port-handle is-next"
          />
        )}
      </div>
    );
  }

  return (
    <div
      className={[
        "zf-flow-node",
        isWorkflow ? "is-workflow" : "",
        data.dynamic ? "is-dynamic" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <Handle id="in" type="target" position={Position.Top} className="zf-port-handle is-in" />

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
          <span>{data.runtime || "default"}</span>
          <span className="zf-flow-node-meta-right">
            {isWorkflow
              ? `${data.subNodeCount ?? 0} 节点`
              : data.agent
              ? data.agent.split("/").pop()
              : "agent"}
          </span>
        </div>
      </div>

      <div className="zf-studio-ports-row">
        {outputs.map((port) => {
          const tone = PORT_TONE_CLASS[port.kind] ?? "is-next";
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
                position={Position.Bottom}
                className={`zf-port-handle ${tone}`}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
});
