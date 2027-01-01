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
  Square,
  UnfoldVertical,
} from "lucide-react";
import type { NodeRecord, OutputPortSpec } from "../../types";
import type { LayoutDirection } from "../studio/canvas/types";
import { computeNodeCardWidth } from "../studio/studioLayout";
import { normalizeOutputKind } from "../studio/studioModel";
import { shouldShowPortFooter } from "../studio/StudioFlowNode";
import { isSameBrandAsRuntime } from "../../utils/runtimeDisplay";
import {
  Card,
  FollowRuntimeIcon,
  ModelBrandIcon,
  RuntimeBrandIcon,
  resolveNodeDisplayStatus,
} from "../ui";

export const TOPO_NODE_BASE_WIDTH = 280;
export const TOPO_NODE_HEIGHT = 112;
export const TOPO_CONTROL_SIZE = { width: 140, height: 34 } as const;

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
  /** 实际生效的运行时 ID（设置为跟随且当前不确定时为 null） */
  runtimeId?: string | null;
  runtimeDisplay?: string;
  /** 是否处于跟随会话且运行时不确定状态 */
  isFollowRuntime?: boolean;
  /** 实际生效的模型 ID */
  modelId?: string | null;
  /** 模型友好展示名 */
  modelDisplay?: string;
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

const PORT_TONE_CLASS: Record<"next" | "error", string> = {
  next: "is-next",
  error: "is-error",
};

const NODE_STATUS_META: Record<
  string,
  { label: string; dot: "idle" | "info" | "warn" | "ok" | "err" | "dynamic"; live?: boolean }
> = {
  running: { label: "运行中", dot: "info", live: true },
  expanding: { label: "裂化中", dot: "dynamic", live: true },
  verifying: { label: "验证中", dot: "info", live: true },
  waiting_children: { label: "等待子任务", dot: "info" },
  waiting_approval: { label: "待审批", dot: "warn" },
  waiting_for_approval: { label: "待审批", dot: "warn" },
  waiting_review: { label: "待评审", dot: "warn" },
  waiting_plan_approval: { label: "待确认计划", dot: "warn" },
  completed: { label: "已完成", dot: "ok" },
  failed: { label: "失败", dot: "err" },
  interrupted: { label: "已中断", dot: "warn" },
  paused: { label: "已暂停", dot: "warn" },
  skipped: { label: "已跳过", dot: "idle" },
  blocked: { label: "阻塞", dot: "err" },
  pending: { label: "待执行", dot: "idle" },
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
    runtimeId,
    runtimeDisplay,
    isFollowRuntime,
    modelId,
    modelDisplay,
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
  const statusMeta = NODE_STATUS_META[displayStatus] ?? {
    label: displayStatus,
    dot: "idle" as const,
  };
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

  const showPortFooter = !isControl && shouldShowPortFooter(outputs);
  const outputsSignature = `${showPortFooter ? "1" : "0"}|${outputs
    .map((p) => `${p.id}:${p.label}`)
    .join("|")}`;

  // 方向切换或端口变化后立即通知 React Flow 重算 Handle 边界
  useEffect(() => {
    updateNodeInternals(id);
  }, [id, node.kind, outputsSignature, dir, updateNodeInternals]);

  if (isControl) {
    return (
      <Card
        variant="default"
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
          <span
            className={`zf-node-status-dot is-${statusMeta.dot} ${
              statusMeta.live ? "is-live" : ""
            }`.trim()}
            aria-hidden="true"
          />
          <span>{node.title || (isStart ? "开始" : "结束")}</span>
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
      ? "编排 Agent"
      : "默认 Agent");
  const concreteRuntimeId =
    isFollowRuntime === false && runtimeId
      ? runtimeId
      : isFollowRuntime
        ? null
        : runtimeId || (node.runtime_id && node.runtime_id !== "default" ? node.runtime_id : null);
  const isFollow = Boolean(isFollowRuntime || !concreteRuntimeId);
  const effectiveRuntime = isFollow
    ? runtimeDisplay || "跟随会话"
    : runtimeDisplay || concreteRuntimeId || "";
  const effectiveModelId = modelId ?? node.model_id ?? null;
  const effectiveModelLabel = modelDisplay || effectiveModelId || "";
  const showModelIcon = Boolean(
    !isWorkflow &&
      !node.is_dynamic &&
      !(isContainer && childCount > 0) &&
      effectiveModelId &&
      (!concreteRuntimeId ||
        !isSameBrandAsRuntime(concreteRuntimeId, effectiveModelId, effectiveModelLabel))
  );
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
      ? `${templateChildCount} 节点`
      : effectiveRuntime
    : node.is_dynamic
    ? childCount > 0
      ? `${doneChildCount}/${childCount} 子任务`
      : "待裂化"
    : isContainer && childCount > 0
    ? `${doneChildCount}/${childCount} 节点`
    : [
        effectiveModelLabel || effectiveRuntime,
        elapsedLabel,
        node.rework_count > 0 ? `R${node.rework_count}` : null,
      ]
        .filter(Boolean)
        .join(" · ");
  const rightMetaTooltip = [
    isFollow ? "运行时：跟随会话" : `运行时：${effectiveRuntime}`,
    effectiveModelLabel ? `模型：${effectiveModelLabel}` : null,
    rightMetaText && rightMetaText !== effectiveRuntime && rightMetaText !== effectiveModelLabel
      ? rightMetaText
      : null,
  ]
    .filter(Boolean)
    .join(" · ");

  const cardWidth = computeNodeCardWidth(
    showPortFooter ? outputs.length : 1,
    TOPO_NODE_BASE_WIDTH,
    dir
  );
  const cardTooltip = node.last_summary ? `${node.title}\n${node.last_summary}` : node.title;

  return (
    <Card
      variant="default"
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
            <span className="zf-flow-node-order zf-tabular">
              {String(order).padStart(2, "0")}
            </span>
            {isWorkflow && node.is_dynamic ? (
              <span className="zf-node-kind-cue is-dynamic">
                <FolderTree size={11} strokeWidth={1.5} /> 动态子流
              </span>
            ) : isWorkflow ? (
              <span className="zf-node-kind-cue is-workflow">
                <FolderTree size={11} strokeWidth={1.5} /> 子流程
              </span>
            ) : node.is_dynamic ? (
              <span className="zf-node-kind-cue is-dynamic">
                <Layers size={11} strokeWidth={1.5} /> 动态
              </span>
            ) : null}
          </div>

          <div className="zf-topo-node-top-right">
            <span className={`zf-topo-status-inline is-${statusMeta.dot}`}>
              <span
                className={`zf-node-status-dot is-${statusMeta.dot} ${
                  statusMeta.live ? "is-live" : ""
                }`.trim()}
                aria-hidden="true"
              />
              <span>{statusMeta.label}</span>
            </span>

            {canStop && (
              <button
                type="button"
                className="zf-topo-stop-btn nodrag nopan"
                title={isWorkflow ? "停止该子流程" : "停止该节点"}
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
                title="查看编排轨迹"
                aria-label={`查看 ${node.title} 编排轨迹`}
                onClick={(e) => {
                  e.stopPropagation();
                  onViewOrchestratorTrace(node.node_key);
                }}
              >
                <Bot size={12} strokeWidth={1.5} />
              </button>
            )}
            {canInlineExpand && onToggleInlineExpand && (
              <button
                type="button"
                className="zf-studio-subflow-icon-btn nodrag nopan"
                title="原地展开子图"
                aria-label={`原地展开 ${node.title} 子图`}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleInlineExpand(node.node_key);
                }}
              >
                <UnfoldVertical size={12} strokeWidth={1.5} />
              </button>
            )}
            {canEnter && onEnterSubworkflow && (
              <button
                type="button"
                className="zf-studio-subflow-icon-btn nodrag nopan"
                title={childCount > 0 ? "进入内部拓扑" : "查看子图"}
                aria-label={childCount > 0 ? "进入内部拓扑" : "查看子图"}
                onClick={(e) => {
                  e.stopPropagation();
                  onEnterSubworkflow(node.node_key);
                }}
              >
                <Maximize2 size={12} strokeWidth={1.5} />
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
            title="打开展开计划审批"
            onClick={(e) => {
              e.stopPropagation();
              onOpenGhostPlanGate(node.node_key);
            }}
          >
            <GitFork size={12} strokeWidth={1.5} /> 展开计划 · 待确认
          </button>
        )}

        <div className="zf-flow-node-meta">
          {onConfigureAgent ? (
            <button
              type="button"
              className={`zf-topo-agent-btn nodrag nopan ${
                isAgentConfigOpen ? "is-active" : ""
              }`.trim()}
              title={`当前 Agent：${agentShort}`}
              aria-label={`为节点 ${node.title} 指定 Agent`}
              onClick={(e) => {
                e.stopPropagation();
                onConfigureAgent(node.node_key);
              }}
            >
              <Bot size={12} strokeWidth={1.5} className="zf-topo-agent-btn-icon" />
              <span className="zf-topo-agent-btn-label">{agentShort}</span>
              <ChevronDown size={10} strokeWidth={1.5} className="zf-topo-agent-btn-caret" />
            </button>
          ) : (
            <span className="zf-studio-node-agent-chip" title={agentShort}>
              <Bot size={12} strokeWidth={1.5} />
              <span>{agentShort}</span>
            </span>
          )}
          <span
            className="zf-flow-node-meta-right zf-tabular"
            title={rightMetaTooltip}
          >
            {isFollow ? (
              <FollowRuntimeIcon size={12} />
            ) : (
              <RuntimeBrandIcon runtimeId={concreteRuntimeId!} size={12} />
            )}
            {showModelIcon && (
              <ModelBrandIcon
                modelId={effectiveModelId}
                modelName={effectiveModelLabel}
                size={12}
              />
            )}
            <span className="zf-flow-node-meta-right-text">{rightMetaText}</span>
          </span>
        </div>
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
