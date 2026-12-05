import { memo } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import { Layers, Play, RotateCcw, Sparkles } from "lucide-react";
import type { NodeRecord, StepRecord } from "../../types";
import { Badge, Button, StatusBadge } from "../ui";

export interface FlowTopologyNodeData extends Record<string, unknown> {
  node: NodeRecord;
  steps: StepRecord[];
  selected: boolean;
  childCount: number;
  onRunNode: (nodeKey: string) => void;
  onRunStep: (stepKey: string) => void;
  onExpandDynamic: (nodeKey: string) => void;
  onRework: (nodeKey: string) => void;
}

export type FlowTopologyNodeType = Node<FlowTopologyNodeData, "flowNode">;

export const FlowTopologyNode = memo(function FlowTopologyNode({
  data,
}: NodeProps<FlowTopologyNodeType>) {
  const {
    node,
    steps,
    selected,
    childCount,
    onRunNode,
    onRunStep,
    onExpandDynamic,
    onRework,
  } = data;

  const isDynamic = node.mode === "dynamic_dag";
  const isRunning = node.status === "running";
  const isCompleted = node.status === "completed";

  return (
    <div
      className={[
        "zf-topo-node",
        isDynamic ? "is-dynamic" : "",
        isRunning ? "is-running" : "",
        isCompleted ? "is-completed" : "",
        selected ? "is-selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <Handle type="target" position={Position.Top} />

      <div className="zf-topo-node-head">
        <div className="zf-topo-node-title" title={node.title}>
          {node.title}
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
        {isDynamic && (
          <Badge variant="dynamic">
            <Layers size={10} />
            {childCount > 0 ? `${childCount} 子任务` : "DAG"}
          </Badge>
        )}
      </div>

      {steps.length > 0 && (
        <div className="zf-topo-steps">
          {steps.map((s, idx) => (
            <div key={s.step_key} className="zf-topo-step-wrap">
              {idx > 0 && <div className="zf-topo-step-arrow" aria-hidden="true" />}
              <div className={`zf-topo-step is-${s.status}`}>
                <span className="zf-topo-step-left">
                  <span
                    className={`zf-dot ${s.status === "running" ? "zf-dot-pulse" : ""}`}
                    style={{
                      background:
                        s.status === "completed"
                          ? "var(--zf-ok)"
                          : s.status === "running"
                          ? "var(--zf-info)"
                          : s.status === "reworking"
                          ? "var(--zf-warn)"
                          : "var(--zf-text-faint)",
                    }}
                  />
                  <span className="zf-mono">{s.step_id}</span>
                </span>
                {(s.status === "ready" || s.status === "reworking") && (
                  <button
                    type="button"
                    className="zf-topo-step-run nodrag nopan"
                    title={`运行 ${s.step_id}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onRunStep(s.step_key);
                    }}
                  >
                    <Play size={10} />
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      )}

      {((isDynamic && node.status === "ready") ||
        (!isDynamic && (node.status === "ready" || node.status === "reworking")) ||
        node.status === "completed") && (
        <div className="zf-topo-node-actions nodrag nopan">
          {isDynamic && node.status === "ready" && (
            <Button
              variant="primary"
              size="xs"
              onClick={(e) => {
                e.stopPropagation();
                onExpandDynamic(node.node_key);
              }}
            >
              <Sparkles size={11} /> 展开
            </Button>
          )}
          {!isDynamic && (node.status === "ready" || node.status === "reworking") && (
            <Button
              variant="secondary"
              size="xs"
              onClick={(e) => {
                e.stopPropagation();
                onRunNode(node.node_key);
              }}
            >
              <Play size={11} /> 派发
            </Button>
          )}
          {node.status === "completed" && (
            <Button
              variant="ghost"
              size="xs"
              onClick={(e) => {
                e.stopPropagation();
                onRework(node.node_key);
              }}
            >
              <RotateCcw size={11} /> 返工
            </Button>
          )}
        </div>
      )}

      <Handle type="source" position={Position.Bottom} />
    </div>
  );
});
