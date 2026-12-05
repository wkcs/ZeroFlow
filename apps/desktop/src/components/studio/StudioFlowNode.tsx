import { memo } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import { Layers } from "lucide-react";
import { Badge } from "../ui";

export interface StudioFlowNodeData extends Record<string, unknown> {
  order: number;
  title: string;
  mode: "standard" | "dynamic_dag";
  runtime?: string;
  agent?: string;
}

export type StudioFlowNodeType = Node<StudioFlowNodeData, "studioNode">;

export const StudioFlowNode = memo(function StudioFlowNode({
  data,
  selected,
}: NodeProps<StudioFlowNodeType>) {
  const isDynamic = data.mode === "dynamic_dag";

  return (
    <div
      className={`zf-flow-node ${isDynamic ? "is-dynamic" : ""} ${
        selected ? "is-selected" : ""
      }`.trim()}
    >
      <Handle type="target" position={Position.Left} />
      <div className="zf-flow-node-top">
        <span className="zf-flow-node-order">#{String(data.order).padStart(2, "0")}</span>
        {isDynamic ? (
          <Badge variant="dynamic">
            <Layers size={10} /> dynamic_dag
          </Badge>
        ) : (
          <Badge variant="neutral">standard</Badge>
        )}
      </div>

      <div className="zf-flow-node-title">{data.title}</div>

      <div className="zf-flow-node-meta">
        <span>{data.runtime || "default"}</span>
        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
          {data.agent ? data.agent.split("/").pop() : isDynamic ? "sub-dag" : "agent"}
        </span>
      </div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
});
