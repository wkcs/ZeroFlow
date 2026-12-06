import { memo } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import {
  ChevronDown,
  ChevronRight,
  FolderTree,
  Layers,
  PlayCircle,
  StopCircle,
} from "lucide-react";
import type { NodeRecord, OutputPortSpec } from "../../types";
import { Badge, StatusBadge } from "../ui";

export interface FlowTopologyNodeData extends Record<string, unknown> {
  node: NodeRecord;
  selected: boolean;
  isContainer: boolean;
  isExpanded: boolean;
  childCount: number;
  doneChildCount: number;
  onToggleExpand?: (nodeKey: string) => void;
}

export type FlowTopologyNodeType = Node<FlowTopologyNodeData, "flowNode">;

const PORT_TONE: Record<string, string> = {
  next: "is-next",
  error: "is-error",
  end: "is-end",
  branch: "is-branch",
};

export const FlowTopologyNode = memo(function FlowTopologyNode({
  data,
}: NodeProps<FlowTopologyNodeType>) {
  const {
    node,
    selected,
    isContainer,
    isExpanded,
    childCount,
    doneChildCount,
    onToggleExpand,
  } = data;

  const isStart = node.kind === "start";
  const isEnd = node.kind === "end";
  const isControl = isStart || isEnd;
  const isWorkflow = node.kind === "workflow";
  const isRunning = node.status === "running";
  const isCompleted = node.status === "completed";

  const outputs: OutputPortSpec[] = isEnd
    ? []
    : node.outputs && node.outputs.length > 0
    ? node.outputs
    : [{ id: "next", kind: "next", label: "下一步" }];

  if (isControl) {
    return (
      <div
        className={[
          "zf-topo-control-node",
          `is-${node.kind}`,
          isRunning ? "is-running" : "",
          isCompleted ? "is-completed" : "",
          selected ? "is-selected" : "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        {!isStart && <Handle id="in" type="target" position={Position.Top} />}
        <div className="zf-topo-control-inner">
          {isRunning ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : isStart ? (
            <PlayCircle size={13} className="zf-control-icon is-start" />
          ) : (
            <StopCircle size={13} className="zf-control-icon is-end" />
          )}
          <span>{node.title}</span>
          <StatusBadge status={node.status} />
        </div>
        {!isEnd && <Handle id="next" type="source" position={Position.Bottom} />}
      </div>
    );
  }

  return (
    <div
      className={[
        "zf-topo-node",
        isWorkflow ? "is-workflow" : "",
        node.is_dynamic ? "is-dynamic" : "",
        isRunning ? "is-running" : "",
        isCompleted ? "is-completed" : "",
        isExpanded ? "is-expanded" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <Handle id="in" type="target" position={Position.Top} />

      <div className="zf-topo-node-head">
        <div
          className="zf-topo-node-title"
          title={node.title}
          style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}
        >
          {isRunning && (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          )}
          <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {node.title}
          </span>
        </div>
        <StatusBadge status={node.status} />
      </div>

      <div className="zf-topo-node-meta">
        <span className="zf-mono">{node.node_id}</span>
        <span>·</span>
        <span className="zf-mono">{node.runtime_id ?? "default"}</span>
        {node.attempts > 0 && (
          <>
            <span>·</span>
            <span className="zf-tabular">#{node.attempts}</span>
          </>
        )}
        {isWorkflow && (
          <Badge variant="info">
            <FolderTree size={10} /> 工作流
          </Badge>
        )}
        {node.is_dynamic && (
          <Badge variant="dynamic">
            <Layers size={10} /> dynamic
          </Badge>
        )}
      </div>

      {isContainer && (
        <button
          type="button"
          className="zf-topo-wf-toggle nodrag nopan"
          onClick={(e) => {
            e.stopPropagation();
            onToggleExpand?.(node.node_key);
          }}
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
            {isExpanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            <span>{isExpanded ? "收起内部节点" : "展开内部节点"}</span>
          </span>
          <span className="zf-mono zf-tabular">
            {doneChildCount}/{childCount}
          </span>
        </button>
      )}

      {node.last_summary && !isContainer && (
        <div className="zf-topo-summary" title={node.last_summary}>
          {node.last_summary}
        </div>
      )}

      {outputs.map((port, idx) => {
        const leftPct = ((idx + 1) / (outputs.length + 1)) * 100;
        const tone = PORT_TONE[port.kind] ?? "is-next";
        return (
          <Handle
            key={port.id}
            id={port.id}
            type="source"
            position={Position.Bottom}
            style={{ left: `${leftPct}%` }}
            className={`zf-port-handle ${tone}`}
            title={`${port.label || port.id} (${port.kind})`}
          />
        );
      })}
    </div>
  );
});
