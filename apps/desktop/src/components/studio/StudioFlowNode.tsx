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
  FolderTree,
  Layers,
  Maximize2,
} from "lucide-react";
import type { NodeKind, OutputPortSpec } from "../../types";
import type { LayoutDirection } from "./canvas/types";
import { isSameBrandAsRuntime } from "../../utils/runtimeDisplay";
import { Card, FollowRuntimeIcon, ModelBrandIcon, RuntimeBrandIcon } from "../ui";
import { normalizeOutputKind } from "./studioModel";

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
  /** 节点实际生效的运行时 ID（设置为跟随且不确定时为 null） */
  runtimeId?: string | null;
  /** 运行时友好展示名或「跟随会话」 */
  runtimeDisplay?: string;
  /** 是否处于跟随会话且运行时不确定状态 */
  isFollowRuntime?: boolean;
  /** 节点或 Agent 显式配置的模型 ID */
  modelId?: string | null;
  /** 模型友好展示名 */
  modelDisplay?: string;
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

const PORT_TONE_CLASS: Record<"next" | "error", string> = {
  next: "is-next",
  error: "is-error",
};

/** 单一默认「下一步」出口直接锚定在卡片边沿，不渲染冗余底部端口栏；多出口/异常/自定义标签才展开端口栏 */
export function shouldShowPortFooter(outputs: OutputPortSpec[]): boolean {
  if (outputs.length === 0) return false;
  if (outputs.length > 1) return true;
  const only = outputs[0];
  if (normalizeOutputKind(only.kind) === "error") return true;
  const label = (only.label || "").trim();
  return Boolean(label && label !== "下一步" && label !== "next" && label !== "开始");
}

interface NodeCue {
  key: string;
  label: string;
  tone: "muted" | "warn" | "info" | "err";
}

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

  const showPortFooter = !isControl && shouldShowPortFooter(outputs);
  const outputsSignature = `${showPortFooter ? "1" : "0"}|${outputs
    .map((p) => `${p.id}:${p.label}:${p.kind}`)
    .join("|")}`;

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
        variant="default"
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
        <span className={`zf-node-control-dot is-${data.kind}`} aria-hidden="true" />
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

  // 将配置项浓缩为至多 3 个轻声文字信号，避免满卡片塞满带框小胶囊
  const cues: NodeCue[] = [];
  if (data.hasReviewGate) {
    cues.push({
      key: "review",
      label: "评审",
      tone: data.reviewRequired ? "warn" : "info",
    });
  }
  if ((data.artifactCount ?? 0) > 0) {
    cues.push({ key: "art", label: `${data.artifactCount} 产物`, tone: "muted" });
  }
  if ((data.verifyCount ?? 0) > 0) {
    cues.push({ key: "verify", label: `${data.verifyCount} 验证`, tone: "muted" });
  }
  if (data.hasFailurePolicy) {
    cues.push({ key: "rework", label: "返工", tone: "err" });
  }
  if (data.gate === "orchestrator") {
    cues.push({ key: "gate", label: "编排闸门", tone: "info" });
  }
  if (data.hasWhen) {
    cues.push({ key: "when", label: "条件", tone: "muted" });
  }
  if (data.worktreeMode === "isolated") {
    cues.push({ key: "wt", label: "隔离", tone: "muted" });
  }

  const visibleCues = cues.slice(0, 3);
  const hiddenCueCount = Math.max(0, cues.length - visibleCues.length);
  const fullCueTooltip = cues.map((c) => c.label).join(" · ");

  return (
    <Card
      variant="default"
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
            <span className="zf-flow-node-order zf-tabular">
              {String(data.order).padStart(2, "0")}
            </span>
            {isWorkflow && data.dynamic ? (
              <span className="zf-node-kind-cue is-dynamic">
                <FolderTree size={11} strokeWidth={1.5} /> 动态子流
              </span>
            ) : isWorkflow ? (
              <span className="zf-node-kind-cue is-workflow">
                <FolderTree size={11} strokeWidth={1.5} /> 子流程
              </span>
            ) : data.dynamic ? (
              <span className="zf-node-kind-cue is-dynamic">
                <Layers size={11} strokeWidth={1.5} /> 动态
              </span>
            ) : null}
          </div>

          {isWorkflow && data.onEnterSubworkflow && (
            <button
              type="button"
              className="zf-studio-subflow-icon-btn nodrag nopan"
              title="进入子流程"
              aria-label="进入子流程"
              onClick={(e) => {
                e.stopPropagation();
                data.onEnterSubworkflow?.(data.nodeId);
              }}
            >
              <Maximize2 size={12} strokeWidth={1.5} />
            </button>
          )}
        </div>

        <div className="zf-flow-node-title" title={data.title}>
          {data.title}
        </div>

        <div className="zf-flow-node-meta">
          <span
            className="zf-studio-node-agent-chip"
            title={data.agentLabel || "未指定 Agent"}
          >
            <Bot size={12} strokeWidth={1.5} />
            <span>{data.agentLabel || "跟随会话"}</span>
          </span>
          {(() => {
            const concreteRt =
              data.isFollowRuntime === false && data.runtimeId
                ? data.runtimeId
                : data.isFollowRuntime
                  ? null
                  : data.runtimeId || data.agentRuntime || null;
            const isFollow = Boolean(data.isFollowRuntime || !concreteRt);
            const rtText = isFollow
              ? data.runtimeDisplay || "跟随会话"
              : data.runtimeDisplay || concreteRt || "";
            const showModelIcon = Boolean(
              !isWorkflow &&
                data.modelId &&
                (!concreteRt ||
                  !isSameBrandAsRuntime(concreteRt, data.modelId, data.modelDisplay))
            );
            const rightLabel = isWorkflow ? `${data.subNodeCount ?? 0} 节点` : "";
            const rightTitle = isFollow
              ? isWorkflow
                ? `运行时：跟随会话 · ${data.subNodeCount ?? 0} 节点`
                : "运行时：跟随会话"
              : [
                  `运行时：${rtText}`,
                  data.modelDisplay ? `模型：${data.modelDisplay}` : null,
                  isWorkflow ? `${data.subNodeCount ?? 0} 节点` : null,
                ]
                  .filter(Boolean)
                  .join(" · ");
            return (
              <span
                className="zf-flow-node-meta-right zf-tabular"
                title={rightTitle}
                aria-label={rightTitle}
              >
                {isFollow ? (
                  <FollowRuntimeIcon size={13} />
                ) : (
                  <RuntimeBrandIcon runtimeId={concreteRt!} size={13} />
                )}
                {showModelIcon && (
                  <ModelBrandIcon
                    modelId={data.modelId}
                    modelName={data.modelDisplay}
                    size={13}
                  />
                )}
                {rightLabel && (
                  <span className="zf-flow-node-meta-right-text">{rightLabel}</span>
                )}
              </span>
            );
          })()}
        </div>

        {visibleCues.length > 0 && (
          <div className="zf-node-cue-line" title={fullCueTooltip}>
            {visibleCues.map((cue, i) => (
              <span key={cue.key} className={`zf-node-cue is-${cue.tone}`}>
                {i > 0 && <span className="zf-node-cue-sep" aria-hidden="true">·</span>}
                <span>{cue.label}</span>
              </span>
            ))}
            {hiddenCueCount > 0 && (
              <span className="zf-node-cue is-muted zf-tabular">
                <span className="zf-node-cue-sep" aria-hidden="true">·</span>+{hiddenCueCount}
              </span>
            )}
          </div>
        )}
      </div>

      {showPortFooter ? (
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
      ) : (
        outputs[0] && (
          <Handle
            id={outputs[0].id}
            type="source"
            position={outPos}
            className="zf-port-handle is-next"
          />
        )
      )}
    </Card>
  );
});
