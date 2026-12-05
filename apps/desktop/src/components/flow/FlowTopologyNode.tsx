import { memo } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import { Layers, Play, Radio, RotateCcw, Sparkles } from "lucide-react";
import type { NodeRecord, StepRecord } from "../../types";
import { Badge, Button, StatusBadge } from "../ui";

export interface LiveOutputTarget {
  kind: "node" | "step";
  nodeKey: string;
  stepKey?: string;
  title: string;
}

export interface FlowTopologyNodeData extends Record<string, unknown> {
  node: NodeRecord;
  steps: StepRecord[];
  selected: boolean;
  childCount: number;
  onRunNode: (nodeKey: string) => void;
  onRunStep: (stepKey: string) => void;
  onExpandDynamic: (nodeKey: string) => void;
  onRework: (nodeKey: string) => void;
  onOpenLiveOutput: (target: LiveOutputTarget) => void;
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
    onOpenLiveOutput,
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
      title={isRunning ? "点击查看 Agent 实时输出" : undefined}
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
          {steps.map((s, idx) => {
            const stepRunning = s.status === "running";
            const prevStep = idx > 0 ? steps[idx - 1] : null;
            const arrowFlowing = Boolean(
              prevStep &&
                (prevStep.status === "running" ||
                  stepRunning ||
                  (prevStep.status === "completed" &&
                    (s.status === "ready" || s.status === "reworking")))
            );
            const arrowDone = Boolean(
              prevStep && prevStep.status === "completed" && s.status === "completed"
            );

            return (
              <div key={s.step_key} className="zf-topo-step-wrap">
                {idx > 0 && (
                  <div
                    className={`zf-topo-step-arrow ${
                      arrowFlowing ? "is-flowing" : arrowDone ? "is-done" : ""
                    }`.trim()}
                    aria-hidden="true"
                  >
                    <svg width="10" height="14" viewBox="0 0 10 14" fill="none">
                      <line
                        x1="5"
                        y1="0"
                        x2="5"
                        y2="10"
                        stroke="currentColor"
                        strokeWidth="1.5"
                        strokeLinecap="round"
                        className={arrowFlowing ? "zf-step-arrow-flow" : undefined}
                      />
                      <path
                        d="M2.2 8.2L5 12L7.8 8.2"
                        stroke="currentColor"
                        strokeWidth="1.5"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                        className={arrowFlowing ? "zf-step-arrow-chevron" : undefined}
                      />
                    </svg>
                  </div>
                )}
                <div
                  className={`zf-topo-step is-${s.status}${stepRunning ? " nodrag nopan" : ""}`}
                  title={stepRunning ? "点击查看实时输出" : undefined}
                  onClick={
                    stepRunning
                      ? (e) => {
                          e.stopPropagation();
                          onOpenLiveOutput({
                            kind: "step",
                            nodeKey: node.node_key,
                            stepKey: s.step_key,
                            title: `${node.title} / ${s.step_id}`,
                          });
                        }
                      : undefined
                  }
                >
                  <span className="zf-topo-step-left">
                    {stepRunning ? (
                      <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
                    ) : (
                      <span
                        className="zf-dot"
                        style={{
                          background:
                            s.status === "completed"
                              ? "var(--zf-ok)"
                              : s.status === "reworking"
                              ? "var(--zf-warn)"
                              : "var(--zf-text-faint)",
                        }}
                      />
                    )}
                    <span className="zf-mono">{s.step_id}</span>
                  </span>
                  {stepRunning ? (
                    <span className="zf-topo-live-pill">
                      <Radio size={10} /> 实时
                    </span>
                  ) : (
                    (s.status === "ready" || s.status === "reworking") && (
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
                    )
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {isRunning && (
        <div className="zf-topo-live-hint">
          <Radio size={11} /> 点击查看实时输出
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
