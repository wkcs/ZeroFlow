import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  Handle,
  Position,
  ReactFlow,
  ReactFlowProvider,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  GitBranch,
  GitFork,
  Layers,
  Plus,
  RotateCcw,
  Trash2,
  XCircle,
  Zap,
} from "lucide-react";
import { useTheme } from "../../theme/ThemeProvider";
import type {
  AgentProfile,
  ApprovalRecord,
  PlanGateTaskSummary,
  RuntimeView,
} from "../../types";
import { resolveFlowEdgeMarkerId } from "../studio/FlowEdgeMarkerDefs";
import { computeElkLayout } from "../studio/canvas/elkLayout";
import type { Point } from "../studio/canvas/types";
import { computeStudioLayout } from "../studio/studioLayout";
import {
  isSameBrandAsRuntime,
  resolveModelDisplayInfo,
  resolveNodeEffectiveRuntime,
} from "../../utils/runtimeDisplay";
import {
  Badge,
  Button,
  Card,
  Field,
  FollowRuntimeIcon,
  FollowRuntimeLabel,
  Input,
  ModelBrandIcon,
  ModelBrandLabel,
  RuntimeBrandIcon,
  RuntimeBrandLabel,
  Select,
  Textarea,
  toast,
} from "../ui";

interface GhostTaskNodeData extends Record<string, unknown> {
  task: PlanGateTaskSummary;
  index: number;
  wave: number;
  selected: boolean;
  readOnly: boolean;
  runtimeId: string | null;
  runtimeDisplay: string;
  isFollowRuntime: boolean;
  modelId: string | null;
  modelDisplayLabel: string | null;
  modelDisplayTooltip: string | null;
  modelDisplayMono: boolean;
  onSelect: (taskId: string) => void;
  onDelete: (taskId: string) => void;
}

type GhostTaskNodeType = Node<GhostTaskNodeData, "ghostTask">;

const GhostTaskNode = memo(function GhostTaskNode({
  data,
}: NodeProps<GhostTaskNodeType>) {
  const {
    task,
    index,
    wave,
    selected,
    readOnly,
    runtimeId,
    runtimeDisplay,
    isFollowRuntime,
    modelId,
    modelDisplayLabel,
    modelDisplayTooltip,
    onSelect,
    onDelete,
  } = data;
  const showModelIcon = Boolean(
    modelId && (!runtimeId || !isSameBrandAsRuntime(runtimeId, modelId, modelDisplayLabel))
  );
  const runtimeTooltip = [
    isFollowRuntime ? "运行时：跟随会话" : `运行时：${runtimeDisplay}`,
    modelDisplayTooltip ? `模型：${modelDisplayTooltip}` : null,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <Card
      variant="dashed"
      padding="sm"
      radius="lg"
      overflow="visible"
      className={`zf-ghost-node ${selected ? "is-selected" : ""}`.trim()}
      onClick={() => onSelect(task.id)}
    >
      <Handle
        id="in"
        type="target"
        position={Position.Top}
        className="zf-port-handle is-in"
      />
      <div className="zf-ghost-node-top">
        <div className="zf-ghost-node-top-left">
          <span className="zf-flow-node-order">#{String(index + 1).padStart(2, "0")}</span>
          <Badge variant="dynamic" mono>
            W{wave + 1}
          </Badge>
          <code className="zf-mono zf-text-2xs zf-text-muted">{task.id}</code>
        </div>
        {!readOnly && (
          <button
            type="button"
            className="zf-ghost-del-btn nodrag nopan"
            title="移除此计划子任务"
            onClick={(e) => {
              e.stopPropagation();
              onDelete(task.id);
            }}
          >
            <Trash2 size={11} />
          </button>
        )}
      </div>

      <div className="zf-ghost-node-title" title={task.title}>
        {task.title || "(未命名子任务)"}
      </div>

      <div className="zf-ghost-node-meta">
        <span className="zf-ghost-meta-chip">
          <Bot size={10} /> {task.agent || "继承容器 Agent"}
        </span>
        <span
          className={`zf-ghost-meta-chip ${modelDisplayLabel ? "is-accent" : ""}`.trim()}
          title={runtimeTooltip}
          aria-label={runtimeTooltip}
        >
          {isFollowRuntime || !runtimeId ? (
            <FollowRuntimeIcon size={12} />
          ) : (
            <RuntimeBrandIcon runtimeId={runtimeId} size={12} />
          )}
          {showModelIcon && (
            <ModelBrandIcon modelId={modelId} modelName={modelDisplayLabel} size={12} />
          )}
        </span>
      </div>

      <Handle
        id="next"
        type="source"
        position={Position.Bottom}
        className="zf-port-handle is-next"
      />
    </Card>
  );
});

const GHOST_NODE_TYPES = {
  ghostTask: GhostTaskNode,
};

function computeWavesAndCycle(tasks: PlanGateTaskSummary[]): {
  hasCycle: boolean;
  cycleNodes: string[];
  waves: Map<string, number>;
  maxWave: number;
} {
  const ids = new Set(tasks.map((t) => t.id));
  const indeg = new Map<string, number>();
  const adj = new Map<string, string[]>();
  const waves = new Map<string, number>();

  for (const t of tasks) {
    indeg.set(t.id, 0);
    adj.set(t.id, []);
    waves.set(t.id, 0);
  }
  for (const t of tasks) {
    for (const dep of t.depends_on) {
      if (!ids.has(dep)) continue;
      adj.get(dep)!.push(t.id);
      indeg.set(t.id, (indeg.get(t.id) ?? 0) + 1);
    }
  }

  const q: string[] = [];
  for (const [id, d] of indeg.entries()) {
    if (d === 0) q.push(id);
  }
  let visited = 0;
  let maxWave = 0;
  while (q.length > 0) {
    const u = q.shift()!;
    visited += 1;
    const uWave = waves.get(u) ?? 0;
    for (const v of adj.get(u) ?? []) {
      const nextW = Math.max(waves.get(v) ?? 0, uWave + 1);
      waves.set(v, nextW);
      if (nextW > maxWave) maxWave = nextW;
      const nd = (indeg.get(v) ?? 1) - 1;
      indeg.set(v, nd);
      if (nd === 0) q.push(v);
    }
  }

  const cycleNodes: string[] = [];
  if (visited !== tasks.length) {
    for (const [id, d] of indeg.entries()) {
      if (d > 0) cycleNodes.push(id);
    }
  }
  return {
    hasCycle: visited !== tasks.length,
    cycleNodes,
    waves,
    maxWave,
  };
}

function wouldCreateCycle(
  tasks: PlanGateTaskSummary[],
  sourceId: string,
  targetId: string
): boolean {
  if (sourceId === targetId) return true;
  const clone = tasks.map((t) =>
    t.id === targetId
      ? {
          ...t,
          depends_on: t.depends_on.includes(sourceId)
            ? t.depends_on
            : [...t.depends_on, sourceId],
        }
      : t
  );
  return computeWavesAndCycle(clone).hasCycle;
}

export interface GhostPlanGateEditorProps {
  approval: ApprovalRecord;
  agents?: AgentProfile[];
  runtimeConfigs?: RuntimeView[];
  onApprovePlan: (
    tasks: PlanGateTaskSummary[],
    maxConcurrency: number,
    summary?: string
  ) => Promise<void>;
  onRejectPlan: (reason: string) => Promise<void>;
  compact?: boolean;
}

function GhostPlanGateEditorInner({
  approval,
  agents = [],
  runtimeConfigs = [],
  onApprovePlan,
  onRejectPlan,
  compact = false,
}: GhostPlanGateEditorProps) {
  const { resolvedMode } = useTheme();
  const payload = approval.payload.kind === "plan_gate" ? approval.payload : null;
  const readOnly = approval.status !== "pending";

  const initialTasks = useMemo<PlanGateTaskSummary[]>(
    () =>
      (payload?.tasks ?? []).map((t) => ({
        id: t.id,
        title: t.title,
        depends_on: [...(t.depends_on ?? [])],
        agent: t.agent ?? null,
        runtime: t.runtime ?? null,
        model: t.model ?? null,
        brief: t.brief ?? null,
      })),
    [approval.approval_id, payload]
  );

  const [tasks, setTasks] = useState<PlanGateTaskSummary[]>(initialTasks);
  const [maxConcurrency, setMaxConcurrency] = useState<number>(
    payload?.max_concurrency && payload.max_concurrency >= 1 ? payload.max_concurrency : 4
  );
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(
    initialTasks[0]?.id ?? null
  );
  const [decisionNote, setDecisionNote] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const [rfNodes, setRfNodes, onNodesChange] = useNodesState<Node<GhostTaskNodeData>>([]);
  const [rfEdges, setRfEdges, onEdgesChange] = useEdgesState<Edge>([]);
  // 异步 ELK 布局防竞态请求号与拓扑结构缓存
  const layoutReqIdRef = useRef<number>(0);
  const elkPosCacheRef = useRef<Map<string, Record<string, Point>>>(new Map());

  useEffect(() => {
    setTasks(initialTasks);
    setSelectedTaskId(initialTasks[0]?.id ?? null);
    setMaxConcurrency(
      payload?.max_concurrency && payload.max_concurrency >= 1 ? payload.max_concurrency : 4
    );
    elkPosCacheRef.current.clear();
    layoutReqIdRef.current += 1;
  }, [approval.approval_id, initialTasks, payload?.max_concurrency]);

  const analysis = useMemo(() => computeWavesAndCycle(tasks), [tasks]);
  const selectedTask = useMemo(
    () => tasks.find((t) => t.id === selectedTaskId) ?? null,
    [tasks, selectedTaskId]
  );

  // 仅基于任务 ID 与依赖关系计算拓扑签名，避免编辑标题/模型时反复重排
  const tasksTopoSig = useMemo(
    () =>
      tasks
        .map((t) => `${t.id}:${[...t.depends_on].sort().join(",")}`)
        .sort()
        .join("|"),
    [tasks]
  );

  const handleDeleteTask = useCallback((taskId: string) => {
    setTasks((prev) => {
      if (prev.length <= 1) {
        toast.warn("动态子图至少需要保留 1 个子任务");
        return prev;
      }
      return prev
        .filter((t) => t.id !== taskId)
        .map((t) => ({
          ...t,
          depends_on: t.depends_on.filter((d) => d !== taskId),
        }));
    });
    setSelectedTaskId((cur) => (cur === taskId ? null : cur));
  }, []);

  const handleAddTask = () => {
    let idx = tasks.length + 1;
    let id = `slice-${idx}`;
    while (tasks.some((t) => t.id === id)) {
      idx += 1;
      id = `slice-${idx}`;
    }
    const next: PlanGateTaskSummary = {
      id,
      title: `新子任务 ${idx}`,
      depends_on: [],
      agent: null,
      runtime: null,
      model: null,
      brief: null,
    };
    setTasks((prev) => [...prev, next]);
    setSelectedTaskId(id);
  };

  // 同步 React Flow 幽灵计划图：先用同步布局瞬时占位，再按拓扑签名异步升级为 ELK 无重叠坐标
  useEffect(() => {
    const layoutNodes = tasks.map((t, idx) => ({
      id: t.id,
      order: idx + 1,
      kind: "task" as const,
      outputs: [{ id: "next", kind: "next" as const, label: "下一步" }],
    }));
    const layoutEdges = tasks.flatMap((t) =>
      t.depends_on.map((dep) => ({
        id: `${dep}->${t.id}`,
        source: dep,
        source_output: "next",
        target: t.id,
      }))
    );
    const cachedElkPos = elkPosCacheRef.current.get(tasksTopoSig);
    const positions =
      cachedElkPos ??
      computeStudioLayout(layoutNodes, layoutEdges, {
        centerX: 240,
        topY: 20,
        hGap: 36,
        vGap: 52,
        cardWidth: 224,
        cardHeight: 92,
      });

    setRfNodes((prev) => {
      const prevById = new Map(prev.map((n) => [n.id, n]));
      return tasks.map((t, idx) => {
        const old = prevById.get(t.id);
        return {
          id: t.id,
          type: "ghostTask",
          position:
            positions[t.id] ?? {
              x: 40 + (idx % 3) * 250,
              y: 24 + Math.floor(idx / 3) * 140,
            },
          selected: t.id === selectedTaskId,
          ...(old?.measured ? { measured: old.measured } : {}),
          data: (() => {
            const matchedAgent = t.agent
              ? agents.find((a) => a.id === t.agent) ?? null
              : null;
            const effectiveRt = resolveNodeEffectiveRuntime({
              nodeRuntime: t.runtime,
              agentRuntime: matchedAgent?.runtime_id,
              runtimeConfigs,
            });
            const rawModel = t.model ?? matchedAgent?.model_id ?? null;
            let modelDisplayLabel: string | null = null;
            let modelDisplayTooltip: string | null = null;
            let modelDisplayMono = false;
            if (rawModel) {
              const info = resolveModelDisplayInfo(
                runtimeConfigs,
                effectiveRt.runtimeId,
                rawModel
              );
              modelDisplayLabel = info.label;
              modelDisplayTooltip = info.tooltip;
              modelDisplayMono = !info.isFriendly;
            }
            return {
              task: t,
              index: idx,
              wave: analysis.waves.get(t.id) ?? 0,
              selected: t.id === selectedTaskId,
              readOnly,
              runtimeId: effectiveRt.runtimeId,
              runtimeDisplay: effectiveRt.displayName,
              isFollowRuntime: effectiveRt.isFollow,
              modelId: rawModel,
              modelDisplayLabel,
              modelDisplayTooltip,
              modelDisplayMono,
              onSelect: setSelectedTaskId,
              onDelete: handleDeleteTask,
            };
          })(),
        };
      });
    });

    setRfEdges(
      layoutEdges.map((e) => ({
        id: e.id,
        source: e.source,
        sourceHandle: "next",
        target: e.target,
        targetHandle: "in",
        animated: true,
        style: {
          stroke: "var(--zf-dynamic)",
          strokeWidth: 1.8,
          strokeDasharray: "6 4",
        },
        markerEnd: resolveFlowEdgeMarkerId("dynamic"),
      }))
    );
  }, [
    tasks,
    tasksTopoSig,
    selectedTaskId,
    analysis.waves,
    readOnly,
    handleDeleteTask,
    setRfNodes,
    setRfEdges,
  ]);

  // 拓扑结构变化或切换审批单时异步调用 ELK 计算无重叠坐标，丢弃过期请求结果并在卸载/重跑时取消在途请求
  useEffect(() => {
    const reqId = (layoutReqIdRef.current += 1);
    const cleanup = () => {
      layoutReqIdRef.current += 1;
    };
    if (tasks.length === 0) return cleanup;
    if (elkPosCacheRef.current.has(tasksTopoSig)) return cleanup;
    const layoutNodes = tasks.map((t, idx) => ({
      id: t.id,
      order: idx + 1,
      kind: "task" as const,
      outputs: [{ id: "next", kind: "next" as const, label: "下一步" }],
    }));
    const layoutEdges = tasks.flatMap((t) =>
      t.depends_on.map((dep) => ({
        id: `${dep}->${t.id}`,
        source: dep,
        source_output: "next",
        target: t.id,
      }))
    );
    void computeElkLayout(layoutNodes, layoutEdges, {
      direction: "TB",
      cardWidth: 224,
      cardHeight: 92,
      nodeSpacing: 36,
      layerSpacing: 52,
    })
      .then((res) => {
        if (layoutReqIdRef.current !== reqId) return;
        elkPosCacheRef.current.set(tasksTopoSig, res.positions);
        setRfNodes((prev) =>
          prev.map((n) => {
            const nextPos = res.positions[n.id];
            return nextPos ? { ...n, position: nextPos } : n;
          })
        );
      })
      .catch(() => {
        // 异步 ELK 失败时保持同步占位布局
      });
    return cleanup;
  }, [approval.approval_id, tasksTopoSig, setRfNodes]);

  const handleConnect = useCallback(
    (conn: Connection) => {
      if (readOnly || !conn.source || !conn.target) return;
      if (conn.source === conn.target) return;
      if (wouldCreateCycle(tasks, conn.source, conn.target)) {
        toast.err(`连线 ${conn.source} → ${conn.target} 会形成环路，已拦截`);
        return;
      }
      setTasks((prev) =>
        prev.map((t) =>
          t.id === conn.target && !t.depends_on.includes(conn.source!)
            ? { ...t, depends_on: [...t.depends_on, conn.source!] }
            : t
        )
      );
    },
    [readOnly, tasks]
  );

  const handleEdgeClick = useCallback(
    (_ev: React.MouseEvent, edge: Edge) => {
      if (readOnly) return;
      setTasks((prev) =>
        prev.map((t) =>
          t.id === edge.target
            ? { ...t, depends_on: t.depends_on.filter((d) => d !== edge.source) }
            : t
        )
      );
      toast.info(`已断开依赖边 ${edge.source} → ${edge.target}`);
    },
    [readOnly]
  );

  const mutateSelectedTask = (fn: (t: PlanGateTaskSummary) => PlanGateTaskSummary) => {
    if (!selectedTaskId || readOnly) return;
    setTasks((prev) => prev.map((t) => (t.id === selectedTaskId ? fn(t) : t)));
  };

  const renameSelectedTaskId = (rawNewId: string) => {
    if (!selectedTaskId || readOnly) return;
    const nextId = rawNewId.trim().toLowerCase().replace(/[^a-z0-9_-]/g, "-");
    if (!nextId || nextId === selectedTaskId) return;
    if (tasks.some((t) => t.id === nextId)) {
      toast.warn(`子任务 ID \`${nextId}\` 已存在`);
      return;
    }
    setTasks((prev) =>
      prev.map((t) => ({
        ...t,
        id: t.id === selectedTaskId ? nextId : t.id,
        depends_on: t.depends_on.map((d) => (d === selectedTaskId ? nextId : d)),
      }))
    );
    setSelectedTaskId(nextId);
  };

  const selectedRuntimeModels = useMemo(() => {
    const rtId =
      selectedTask?.runtime ||
      agents.find((a) => a.id === selectedTask?.agent)?.runtime_id ||
      runtimeConfigs.find((r) => r.enabled && r.status === "ready")?.runtime_id ||
      "";
    return runtimeConfigs.find((r) => r.runtime_id === rtId)?.scan?.models ?? [];
  }, [selectedTask, agents, runtimeConfigs]);

  const invalidSlugTasks = useMemo(
    () => tasks.filter((t) => !/^[a-z][a-z0-9_-]{0,63}$/.test(t.id.trim())),
    [tasks]
  );
  const canIgnite =
    !readOnly &&
    tasks.length > 0 &&
    !analysis.hasCycle &&
    invalidSlugTasks.length === 0 &&
    !submitting;

  if (!payload) return null;

  return (
    <div className={`zf-ghost-stage ${compact ? "is-compact" : ""}`.trim()}>
      {/* 顶部控制条：计划摘要 + 并发滑块 + DAG 遥测 */}
      <div className="zf-ghost-toolbar">
        <div className="zf-ghost-toolbar-left">
          <Badge variant="dynamic">
            <GitFork size={12} /> 展开计划审批
          </Badge>
          <span className="zf-text-xs zf-text-muted">
            {payload.summary || `容器 ${approval.node_key} 待裂化`}
          </span>
          <Badge variant="neutral" mono className="zf-tabular">
            {tasks.length} 子任务 · {analysis.maxWave + 1} 波次
          </Badge>
          {analysis.hasCycle && (
            <Badge variant="err">
              <AlertTriangle size={11} /> 存在环路 ({analysis.cycleNodes.join(", ")})
            </Badge>
          )}
          {invalidSlugTasks.length > 0 && (
            <Badge variant="err">
              ID 格式非法：{invalidSlugTasks.map((t) => t.id).join(", ")}
            </Badge>
          )}
        </div>

        <div className="zf-ghost-toolbar-right">
          <label className="zf-ghost-conc-control" title="该动态子图最大同时并行运行的子任务数">
            <Layers size={12} />
            <span>最大并发</span>
            <input
              type="range"
              min={1}
              max={12}
              value={maxConcurrency}
              disabled={readOnly}
              onChange={(e) => setMaxConcurrency(Number(e.target.value))}
            />
            <strong className="zf-mono zf-tabular">{maxConcurrency}</strong>
          </label>
          {!readOnly && (
            <>
              <Button variant="secondary" size="xs" onClick={handleAddTask}>
                <Plus size={12} /> 新增子任务
              </Button>
              <Button
                variant="ghost"
                size="xs"
                title="恢复为 AI 原始拆分计划"
                onClick={() => {
                  setTasks(initialTasks);
                  setSelectedTaskId(initialTasks[0]?.id ?? null);
                  toast.info("已恢复为 AI 原始拆分计划");
                }}
              >
                <RotateCcw size={12} /> 重置
              </Button>
            </>
          )}
        </div>
      </div>

      {/* 中部主体：左展开计划画布 + 右单任务配置器 */}
      <div className="zf-ghost-split">
        <div className="zf-ghost-canvas-wrap">
          <div className="zf-ghost-canvas-inner">
            <ReactFlow
              id="zf-ghost-plan-gate-flow"
              nodes={rfNodes}
              edges={rfEdges}
              nodeTypes={GHOST_NODE_TYPES}
              onNodesChange={onNodesChange}
              onEdgesChange={onEdgesChange}
              onConnect={handleConnect}
              onEdgeClick={handleEdgeClick}
              fitView
              fitViewOptions={{ padding: 0.28 }}
              colorMode={resolvedMode}
              minZoom={0.35}
              maxZoom={1.5}
            >
              <Background
                variant={BackgroundVariant.Dots}
                gap={18}
                size={1.2}
                color="var(--zf-dynamic-border)"
              />
              <Controls showInteractive={false} />
            </ReactFlow>
          </div>
          {!readOnly && (
            <div className="zf-ghost-canvas-hint">
              拖线加依赖 · 点边断依赖 · 点节点微调配置
            </div>
          )}
        </div>

        <Card variant="subtle" padding="sm" radius="lg" className="zf-ghost-inspector">
          {selectedTask ? (
            <>
              <div className="zf-ghost-inspector-head">
                <strong className="zf-text-sm">子任务微调</strong>
                <code className="zf-mono zf-text-2xs zf-text-muted">{selectedTask.id}</code>
              </div>

              <Field label="子任务 ID">
                <Input
                  value={selectedTask.id}
                  disabled={readOnly}
                  onChange={(e) => renameSelectedTaskId(e.target.value)}
                />
              </Field>

              <Field label="任务标题">
                <Input
                  value={selectedTask.title}
                  disabled={readOnly}
                  onChange={(e) =>
                    mutateSelectedTask((t) => ({ ...t, title: e.target.value }))
                  }
                />
              </Field>

              <Field label="专属 Agent 覆写">
                <Select
                  value={selectedTask.agent ?? ""}
                  disabled={readOnly}
                  onChange={(e) =>
                    mutateSelectedTask((t) => ({
                      ...t,
                      agent: e.target.value || null,
                    }))
                  }
                >
                  <option value="">继承容器默认 Agent</option>
                  {agents.map((ag) => (
                    <option key={ag.id} value={ag.id}>
                      {ag.name} ({ag.id})
                    </option>
                  ))}
                </Select>
              </Field>

              <div className="zf-form-grid-2">
                <Field label="运行时覆写">
                  <Select
                    value={selectedTask.runtime ?? ""}
                    disabled={readOnly}
                    onValueChange={(nextRt) =>
                      mutateSelectedTask((t) => ({
                        ...t,
                        runtime: nextRt || null,
                        model: null,
                      }))
                    }
                    options={[
                      {
                        value: "",
                        label: <FollowRuntimeLabel label="跟随会话" size={13} />,
                        textLabel: "跟随会话",
                      },
                      ...runtimeConfigs
                        .filter((r) => r.enabled)
                        .map((r) => ({
                          value: r.runtime_id,
                          label: (
                            <RuntimeBrandLabel
                              runtimeId={r.runtime_id}
                              label={r.display_name}
                              size={14}
                            />
                          ),
                          textLabel: r.display_name,
                        })),
                    ]}
                  />
                </Field>

                <Field label="模型覆写">
                  <Select
                    value={selectedTask.model ?? ""}
                    disabled={readOnly}
                    onValueChange={(nextModel) =>
                      mutateSelectedTask((t) => ({
                        ...t,
                        model: nextModel || null,
                      }))
                    }
                    options={[
                      {
                        value: "",
                        label: <FollowRuntimeLabel label="跟随会话" size={13} />,
                        textLabel: "跟随会话",
                      },
                      ...selectedRuntimeModels.map((m) => ({
                        value: m.id,
                        label: (
                          <ModelBrandLabel
                            modelId={m.id}
                            modelName={m.display_name}
                            label={m.display_name}
                            size={14}
                          />
                        ),
                        textLabel: m.display_name,
                      })),
                    ]}
                  />
                </Field>
              </div>

              <Field label="前置依赖（勾选或画布拖线）">
                <div className="zf-studio-toggle-chips">
                  {tasks
                    .filter((other) => other.id !== selectedTask.id)
                    .map((other) => {
                      const active = selectedTask.depends_on.includes(other.id);
                      return (
                        <button
                          key={other.id}
                          type="button"
                          disabled={readOnly}
                          className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                          onClick={() => {
                            if (active) {
                              mutateSelectedTask((t) => ({
                                ...t,
                                depends_on: t.depends_on.filter((d) => d !== other.id),
                              }));
                            } else {
                              if (wouldCreateCycle(tasks, other.id, selectedTask.id)) {
                                toast.err(`添加依赖 ${other.id} 会形成环路`);
                                return;
                              }
                              mutateSelectedTask((t) => ({
                                ...t,
                                depends_on: [...t.depends_on, other.id],
                              }));
                            }
                          }}
                        >
                          <GitBranch size={10} /> {other.id}
                        </button>
                      );
                    })}
                  {tasks.length <= 1 && (
                    <span className="zf-text-2xs zf-text-faint">暂无其他前置任务</span>
                  )}
                </div>
              </Field>

              <Field label="任务补充简报（可选）">
                <Textarea
                  rows={3}
                  disabled={readOnly}
                  value={selectedTask.brief ?? ""}
                  placeholder="补充范围或约束"
                  onChange={(e) =>
                    mutateSelectedTask((t) => ({
                      ...t,
                      brief: e.target.value || null,
                    }))
                  }
                />
              </Field>
            </>
          ) : (
            <div className="zf-text-xs zf-text-muted" style={{ padding: 12 }}>
              选择左侧子任务节点进行配置
            </div>
          )}
        </Card>
      </div>

      {/* 底部决策栏 */}
      {!readOnly ? (
        <div className="zf-ghost-footer">
          <Input
            value={decisionNote}
            placeholder="评审备注（可选）"
            onChange={(e) => setDecisionNote(e.target.value)}
            style={{ flex: 1 }}
          />
          <Button
            variant="danger"
            size="sm"
            disabled={submitting}
            onClick={async () => {
              setSubmitting(true);
              try {
                await onRejectPlan(decisionNote.trim() || "拆分粒度或依赖需重新调整");
              } finally {
                setSubmitting(false);
              }
            }}
          >
            <XCircle size={13} /> 打回重拆
          </Button>
          <Button
            variant="success"
            size="sm"
            disabled={!canIgnite}
            onClick={async () => {
              setSubmitting(true);
              try {
                await onApprovePlan(
                  tasks,
                  maxConcurrency,
                  decisionNote.trim() || `确认并点燃 ${tasks.length} 个子任务（最大并发 ${maxConcurrency}）`
                );
              } finally {
                setSubmitting(false);
              }
            }}
          >
            <Zap size={13} /> 批准并点燃子图 ({tasks.length})
          </Button>
        </div>
      ) : (
        <div className="zf-ghost-footer">
          <Badge variant="ok">
            <CheckCircle2 size={12} /> 该动态裂化计划已裁决
          </Badge>
        </div>
      )}
    </div>
  );
}

export function GhostPlanGateEditor(props: GhostPlanGateEditorProps) {
  return (
    <ReactFlowProvider>
      <GhostPlanGateEditorInner {...props} />
    </ReactFlowProvider>
  );
}
