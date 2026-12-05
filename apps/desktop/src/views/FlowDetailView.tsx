import { useCallback, useEffect, useRef, useState } from "react";
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  Bot,
  FileCode2,
  FileText,
  GitBranch,
  PanelRightClose,
  PanelRightOpen,
  RotateCcw,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import { ChatComposer } from "../components/chat/ChatComposer";
import { CodexChatTimeline } from "../components/chat/CodexChatTimeline";
import {
  inferToolKind,
  type AgentStreamDeltaPayload,
  type ChatAttachment,
  type LiveStreamingTurn,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
import { FlowTopologyGraph } from "../components/flow/FlowTopologyGraph";
import type { LiveOutputTarget } from "../components/flow/FlowTopologyNode";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  StatusBadge,
  ToastBanner,
} from "../components/ui";
import type {
  FlowDetail,
  RuntimeView,
  TranscriptItemRecord,
  WorkspaceRecord,
} from "../types";

interface Props {
  workspaceId: string;
  flowId: string;
  runtimeConfigs: RuntimeView[];
  activeWorkspace: WorkspaceRecord | null;
  onBack: () => void;
  onOpenApprovals: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function applyDeltaBatchToLiveTurn(
  prev: LiveStreamingTurn | null,
  batch: AgentStreamDeltaPayload[]
): LiveStreamingTurn {
  const first = batch[0];
  let next: LiveStreamingTurn = prev
    ? {
        ...prev,
        tool_calls: prev.tool_calls.map((t) => ({ ...t })),
        warnings: [...prev.warnings],
      }
    : {
        runtime_id: first.runtime_id,
        model_id: first.model_id ?? null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        content: "",
        statusText: null,
        warnings: [],
      };

  for (const d of batch) {
    if (d.model_id) next.model_id = d.model_id;
    switch (d.role) {
      case "thinking": {
        if (next.thinkingStartedAt == null) {
          next.thinkingStartedAt = Date.now();
        }
        next.thinking += d.content;
        next.statusText = null;
        break;
      }
      case "assistant": {
        if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
          next.thinkingDoneAt = Date.now();
        }
        next.content += d.content;
        next.statusText = null;
        break;
      }
      case "tool_call": {
        const cid = d.call_id ?? `tc-${Date.now()}-${next.tool_calls.length}`;
        const title = d.tool_name ?? "tool";
        const idx = next.tool_calls.findIndex((t) => t.id === cid);
        if (idx >= 0) {
          next.tool_calls[idx] = {
            ...next.tool_calls[idx],
            title,
            target: d.content || next.tool_calls[idx].target,
            status: "running",
          };
        } else {
          next.tool_calls.push({
            id: cid,
            kind: inferToolKind(title),
            title,
            target: d.content || undefined,
            status: "running",
          });
        }
        next.statusText = null;
        break;
      }
      case "tool_result": {
        const cid = d.call_id;
        const idx = cid
          ? next.tool_calls.findIndex((t) => t.id === cid)
          : next.tool_calls.length - 1;
        if (idx >= 0) {
          next.tool_calls[idx] = {
            ...next.tool_calls[idx],
            status: d.is_error ? "error" : "done",
            output: d.content || next.tool_calls[idx].output,
          };
        }
        next.statusText = null;
        break;
      }
      case "status": {
        if (!next.thinking && next.tool_calls.length === 0 && !next.content) {
          next.statusText = d.content.trim() || null;
        }
        break;
      }
      case "system": {
        if (d.content.trim()) {
          next.warnings.push(d.content.trim());
        }
        break;
      }
      default:
        break;
    }
  }
  return next;
}

export function FlowDetailView({
  workspaceId,
  flowId,
  runtimeConfigs,
  activeWorkspace,
  onBack,
  onOpenApprovals,
}: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [optimisticHuman, setOptimisticHuman] = useState<TranscriptItemRecord | null>(null);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);
  const [subMessages, setSubMessages] = useState<TranscriptItemRecord[]>([]);
  const [liveSubTurns, setLiveSubTurns] = useState<Record<string, LiveStreamingTurn>>({});
  const [inspectTarget, setInspectTarget] = useState<LiveOutputTarget | null>(null);
  const [inspectMessages, setInspectMessages] = useState<TranscriptItemRecord[]>([]);
  const [runtimeChoice, setRuntimeChoice] = useState<string>("");
  const [modelChoice, setModelChoice] = useState<string>("");
  const [effortChoice, setEffortChoice] = useState<string>("");
  const [rightOpen, setRightOpen] = useState(true);
  const [rightTab, setRightTab] = useState<"subagent" | "artifacts" | "docs">("subagent");
  const [docTab, setDocTab] = useState<"readme" | "resume">("readme");
  const [diffText, setDiffText] = useState<string | null>(null);
  const [diffArtifact, setDiffArtifact] = useState<string | null>(null);
  const [busyMsg, setBusyMsg] = useState<string | null>(null);
  const [deleteModalOpen, setDeleteModalOpen] = useState(false);

  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);

  useEffect(() => {
    if (runtimeChoice || runtimeConfigs.length === 0) return;

    const wsRt = activeWorkspace?.default_runtime
      ? runtimeConfigs.find((r) => r.runtime_id === activeWorkspace.default_runtime)
      : undefined;

    const chosenRt =
      (wsRt && wsRt.enabled && (wsRt.scan?.models.length ?? 0) > 0 ? wsRt : undefined) ??
      runtimeConfigs.find(
        (r) =>
          r.enabled &&
          r.status === "ready" &&
          (r.runtime_id === "claude-code" || r.runtime_id === "codex") &&
          (r.scan?.models.length ?? 0) > 0
      ) ??
      runtimeConfigs.find(
        (r) => r.enabled && r.status === "ready" && (r.scan?.models.length ?? 0) > 0
      ) ??
      runtimeConfigs.find((r) => r.enabled && (r.scan?.models.length ?? 0) > 0) ??
      runtimeConfigs[0];

    if (!chosenRt) return;
    const models = chosenRt.scan?.models ?? [];
    const wsModel =
      activeWorkspace?.default_model &&
      models.some((m) => m.id === activeWorkspace.default_model)
        ? activeWorkspace.default_model
        : null;
    const pickedModel =
      wsModel ??
      chosenRt.default_model ??
      models.find((m) => m.is_default)?.id ??
      models[0]?.id ??
      "";
    const modelObj = models.find((m) => m.id === pickedModel);
    const pickedEffort =
      activeWorkspace?.default_reasoning_effort ??
      chosenRt.default_reasoning_effort ??
      modelObj?.default_reasoning_effort ??
      "";

    setRuntimeChoice(chosenRt.runtime_id);
    setModelChoice(pickedModel);
    setEffortChoice(pickedEffort);
  }, [runtimeChoice, runtimeConfigs, activeWorkspace]);

  const loadAll = useCallback(async () => {
    const d = await api.getFlowDetail(workspaceId, flowId);
    setDetail(d);
    setSelectedNode((prev) => prev ?? d.nodes[0]?.node_key ?? null);
    const orch = await api.listTranscripts(flowId, "orchestrator");
    setOrchMessages(orch);
  }, [workspaceId, flowId]);

  useEffect(() => {
    void loadAll();
    let active = true;
    const cleanups: Array<() => void> = [];
    void subscribeTauriEvent<string>("zeroflow://flow-updated", (fid) => {
      if (active && fid === flowId) {
        void loadAll();
      }
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (delta) => {
      if (!active || delta.flow_id !== flowId) return;
      pendingDeltasRef.current.push(delta);
      if (!rafScheduledRef.current) {
        rafScheduledRef.current = true;
        requestAnimationFrame(() => {
          rafScheduledRef.current = false;
          const batch = pendingDeltasRef.current.splice(0);
          if (batch.length === 0) return;

          const orchBatch = batch.filter(
            (d) => d.channel === "orchestrator" || d.node_key === "_orchestrator"
          );
          const subBatch = batch.filter(
            (d) => d.channel !== "orchestrator" && d.node_key !== "_orchestrator"
          );

          if (orchBatch.length > 0) {
            setLiveTurn((prev) => applyDeltaBatchToLiveTurn(prev, orchBatch));
          }

          if (subBatch.length > 0) {
            setLiveSubTurns((prev) => {
              const next = { ...prev };
              for (const d of subBatch) {
                const nKey = `node:${d.node_key}`;
                next[nKey] = applyDeltaBatchToLiveTurn(next[nKey] ?? null, [d]);
                if (d.step_key) {
                  const sKey = `step:${d.step_key}`;
                  next[sKey] = applyDeltaBatchToLiveTurn(next[sKey] ?? null, [d]);
                }
              }
              return next;
            });
          }
        });
      }
    }).then((fn) => cleanups.push(fn));

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [workspaceId, flowId, loadAll]);

  useEffect(() => {
    if (!selectedNode) return;
    void api.listTranscripts(flowId, "subagent", selectedNode).then(setSubMessages);
  }, [flowId, selectedNode, detail?.flow.updated_at]);

  useEffect(() => {
    if (!inspectTarget) {
      setInspectMessages([]);
      return;
    }
    void api
      .listTranscripts(flowId, "subagent", inspectTarget.nodeKey, inspectTarget.stepKey)
      .then(setInspectMessages);
  }, [flowId, inspectTarget?.nodeKey, inspectTarget?.stepKey, detail?.flow.updated_at]);

  useEffect(() => {
    if (!detail) return;
    const runningNodes = new Set(
      detail.nodes.filter((n) => n.status === "running").map((n) => `node:${n.node_key}`)
    );
    const runningSteps = new Set(
      detail.steps.filter((s) => s.status === "running").map((s) => `step:${s.step_key}`)
    );
    setLiveSubTurns((prev) => {
      let changed = false;
      const next: Record<string, LiveStreamingTurn> = {};
      for (const [k, v] of Object.entries(prev)) {
        const alive = runningNodes.has(k) || runningSteps.has(k);
        if (alive) {
          next[k] = v;
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [detail]);

  const handleSendChat = async ({
    text,
    attachments,
    slashCommand,
  }: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => {
    const parts: string[] = [];
    if (attachments.length > 0) {
      parts.push(`[files:${attachments.map((a) => a.name).join(",")}]`);
    }
    const baseText = text || (slashCommand ?? "");
    parts.push(baseText);

    const textAttachments = attachments.filter((a) => a.textPreview);
    if (textAttachments.length > 0) {
      const snippets = textAttachments
        .map((a) => `\n\n--- ${a.name} ---\n${a.textPreview!.slice(0, 4000)}`)
        .join("");
      parts.push(snippets);
    }

    const displayPrompt = baseText || "(附件)";
    setOptimisticHuman({
      id: -Date.now(),
      flow_id: flowId,
      channel: "orchestrator",
      node_key: null,
      step_key: null,
      attempt: 1,
      role: "human",
      runtime_id: runtimeChoice || null,
      model_id: modelChoice || null,
      content: displayPrompt,
      metadata_json: JSON.stringify({
        attachments: attachments.map((a) => ({ id: a.id, name: a.name, size: a.size, mime: a.mime })),
        slash_command: slashCommand,
      }),
      created_at: new Date().toISOString(),
    });
    setLiveTurn({
      runtime_id: runtimeChoice || "runtime",
      model_id: modelChoice || null,
      startedAt: Date.now(),
      thinking: "",
      thinkingStartedAt: null,
      thinkingDoneAt: null,
      tool_calls: [],
      content: "",
      statusText: null,
      warnings: [],
    });

    try {
      await api.chatOrchestrator(
        workspaceId,
        flowId,
        parts.join(" "),
        runtimeChoice || undefined,
        modelChoice || undefined,
        effortChoice || undefined
      );
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
      await loadAll().catch(() => {});
    } finally {
      setOptimisticHuman(null);
      setLiveTurn(null);
    }
  };

  const handleRunNode = useCallback(
    async (nodeKey: string) => {
      const rtOverride = runtimeChoice || undefined;
      const seedKey = `node:${nodeKey}`;
      setLiveSubTurns((prev) => ({
        ...prev,
        [seedKey]: {
          runtime_id: rtOverride || "runtime",
          model_id: modelChoice || null,
          startedAt: Date.now(),
          thinking: "",
          thinkingStartedAt: null,
          thinkingDoneAt: null,
          tool_calls: [],
          content: "",
          statusText: "正在启动 Agent...",
          warnings: [],
        },
      }));
      setBusyMsg(`${nodeKey} → ${rtOverride ?? "default"}`);
      try {
        await api.executeNodeWithRuntime(
          workspaceId,
          flowId,
          nodeKey,
          `执行节点 ${nodeKey}`,
          rtOverride,
          modelChoice || undefined,
          effortChoice || undefined
        );
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll().catch(() => {});
      } finally {
        setLiveSubTurns((prev) => {
          const next = { ...prev };
          delete next[seedKey];
          return next;
        });
      }
    },
    [workspaceId, flowId, runtimeChoice, modelChoice, effortChoice, loadAll]
  );

  const handleRunStep = useCallback(
    async (stepKey: string) => {
      const rtOverride = runtimeChoice || undefined;
      const stepRec = detail?.steps.find((s) => s.step_key === stepKey);
      const seedStepKey = `step:${stepKey}`;
      const seedNodeKey = stepRec ? `node:${stepRec.node_key}` : null;
      const initialTurn: LiveStreamingTurn = {
        runtime_id: rtOverride || "runtime",
        model_id: modelChoice || null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        content: "",
        statusText: "正在启动 Agent...",
        warnings: [],
      };
      setLiveSubTurns((prev) => ({
        ...prev,
        [seedStepKey]: initialTurn,
        ...(seedNodeKey ? { [seedNodeKey]: initialTurn } : {}),
      }));
      setBusyMsg(`${stepKey} → ${rtOverride ?? "default"}`);
      try {
        await api.executeStepWithRuntime(
          workspaceId,
          flowId,
          stepKey,
          `执行 Step ${stepKey}`,
          rtOverride,
          modelChoice || undefined,
          effortChoice || undefined
        );
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll().catch(() => {});
      } finally {
        setLiveSubTurns((prev) => {
          const next = { ...prev };
          delete next[seedStepKey];
          if (seedNodeKey) delete next[seedNodeKey];
          return next;
        });
      }
    },
    [workspaceId, flowId, detail, runtimeChoice, modelChoice, effortChoice, loadAll]
  );

  const handleExpandDynamic = useCallback(
    async (containerKey: string) => {
      setBusyMsg(`正在展开 ${containerKey}...`);
      try {
        await api.expandDynamicNode(workspaceId, flowId, containerKey);
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
      }
    },
    [workspaceId, flowId, loadAll]
  );

  const handleRework = useCallback(
    async (nodeKey: string) => {
      await api.triggerRework(workspaceId, flowId, nodeKey, "手动触发局部返工");
      await loadAll();
    },
    [workspaceId, flowId, loadAll]
  );

  const handleRecover = async () => {
    const rec = await api.recoverFlow(workspaceId, flowId);
    setBusyMsg(
      rec.interrupted_steps.length > 0
        ? `中断步: ${rec.interrupted_steps.join(", ")}`
        : "恢复扫描完成，无中断步"
    );
    await loadAll();
  };

  const handleToggleArchive = async () => {
    if (!detail) return;
    try {
      if (detail.flow.status === "archived") {
        await api.unarchiveFlow(workspaceId, flowId);
      } else {
        await api.archiveFlow(workspaceId, flowId);
      }
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

  const handleConfirmDelete = async () => {
    try {
      await api.deleteFlow(workspaceId, flowId);
      setDeleteModalOpen(false);
      onBack();
    } catch (e) {
      setBusyMsg(String(e));
      setDeleteModalOpen(false);
    }
  };

  const handleExecuteSlash = async (cmd: SlashCommandDef): Promise<boolean> => {
    if (!detail) return false;
    switch (cmd.command) {
      case "/expand": {
        const readyDyn = detail.nodes.find(
          (n) => n.mode === "dynamic_dag" && n.status === "ready"
        );
        if (readyDyn) {
          await handleExpandDynamic(readyDyn.node_key);
        } else {
          setBusyMsg("当前没有处于就绪状态的 dynamic_dag 节点");
        }
        return true;
      }
      case "/dispatch": {
        const readyNode = detail.nodes.find(
          (n) => n.mode !== "dynamic_dag" && (n.status === "ready" || n.status === "reworking")
        );
        if (readyNode) {
          await handleRunNode(readyNode.node_key);
        } else {
          setBusyMsg("当前没有可派发的就绪节点");
        }
        return true;
      }
      case "/rework": {
        if (selectedNode) {
          await handleRework(selectedNode);
        } else {
          setBusyMsg("请先在左侧流程图选中节点");
        }
        return true;
      }
      case "/diff": {
        setRightOpen(true);
        setRightTab("artifacts");
        return true;
      }
      case "/recover": {
        await handleRecover();
        return true;
      }
      default:
        return false;
    }
  };

  if (!detail) {
    return (
      <Card padding="lg" style={{ margin: "32px auto", maxWidth: 360 }}>
        <EmptyState title="加载中..." />
      </Card>
    );
  }

  const pendingApprovals = detail.approvals.filter((a) => a.status === "pending").length;
  const headerBadgeText = `${runtimeChoice || "default"}${modelChoice ? ` · ${modelChoice}` : ""}${
    effortChoice ? ` · ${effortChoice}` : ""
  }`;
  const isArchived = detail.flow.status === "archived";
  const displayedOrchMessages = optimisticHuman
    ? [...orchMessages, optimisticHuman]
    : orchMessages;

  const inspectNodeRec = inspectTarget
    ? detail.nodes.find((n) => n.node_key === inspectTarget.nodeKey) ?? null
    : null;
  const inspectStepRec =
    inspectTarget?.kind === "step" && inspectTarget.stepKey
      ? detail.steps.find((s) => s.step_key === inspectTarget.stepKey) ?? null
      : null;
  const inspectStatus = inspectStepRec?.status ?? inspectNodeRec?.status ?? "pending";
  const inspectRuntimeId =
    inspectStepRec?.runtime_id ?? inspectNodeRec?.runtime_id ?? runtimeChoice ?? "runtime";
  const inspectModelId = inspectStepRec?.model_id ?? inspectNodeRec?.model_id ?? null;
  const inspectLiveKey = inspectTarget
    ? inspectTarget.kind === "step" && inspectTarget.stepKey
      ? `step:${inspectTarget.stepKey}`
      : `node:${inspectTarget.nodeKey}`
    : null;
  const activeInspectLiveTurn: LiveStreamingTurn | null = inspectLiveKey
    ? liveSubTurns[inspectLiveKey] ??
      (inspectStatus === "running"
        ? {
            runtime_id: inspectRuntimeId,
            model_id: inspectModelId,
            startedAt: Date.now(),
            thinking: "",
            thinkingStartedAt: null,
            thinkingDoneAt: null,
            tool_calls: [],
            content: "",
            statusText: "Agent 运行中，等待输出...",
            warnings: [],
          }
        : null)
    : null;
  const activeRightSubTurn = selectedNode ? liveSubTurns[`node:${selectedNode}`] ?? null : null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Button variant="secondary" size="sm" onClick={onBack}>
            <ArrowLeft size={14} /> 返回
          </Button>
          <h2 className="zf-view-title">{detail.flow.workflow_name}</h2>
          <Badge variant="neutral" mono>
            {detail.flow.flow_id}
          </Badge>
          <StatusBadge status={detail.flow.status} />
        </div>

        <div className="zf-view-actions">
          {pendingApprovals > 0 && (
            <Button variant="primary" size="sm" onClick={onOpenApprovals}>
              <ShieldAlert size={14} /> 待审批 ({pendingApprovals})
            </Button>
          )}
          <Button variant="secondary" size="sm" onClick={() => void handleRecover()}>
            <RotateCcw size={14} /> 恢复扫描
          </Button>
          <Button variant="secondary" size="sm" onClick={() => void handleToggleArchive()}>
            {isArchived ? <ArchiveRestore size={14} /> : <Archive size={14} />}
            {isArchived ? "恢复" : "归档"}
          </Button>
          <Button variant="danger" size="sm" onClick={() => setDeleteModalOpen(true)}>
            <Trash2 size={14} /> 删除
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title={rightOpen ? "收起右侧面板" : "展开右侧面板"}
            aria-label="切换右侧面板"
            onClick={() => setRightOpen((prev) => !prev)}
          >
            {rightOpen ? <PanelRightClose size={15} /> : <PanelRightOpen size={15} />}
          </Button>
        </div>
      </div>

      {busyMsg && (
        <ToastBanner tone="info" onClose={() => setBusyMsg(null)}>
          {busyMsg}
        </ToastBanner>
      )}

      <div className={`zf-flow-detail-grid ${rightOpen ? "" : "is-right-collapsed"}`.trim()}>
        {/* 左栏：动态带箭头拓扑流程图 */}
        <Panel>
          <PanelHeader
            title="节点拓扑"
            icon={<GitBranch size={14} />}
            actions={
              <Badge variant="neutral" className="zf-tabular">
                {detail.nodes.length}
              </Badge>
            }
          />
          <div style={{ flex: 1, minHeight: 0, position: "relative" }}>
            <FlowTopologyGraph
              nodes={detail.nodes}
              steps={detail.steps}
              selectedNodeKey={selectedNode}
              onSelectNode={setSelectedNode}
              onRunNode={(nk) => void handleRunNode(nk)}
              onRunStep={(sk) => void handleRunStep(sk)}
              onExpandDynamic={(nk) => void handleExpandDynamic(nk)}
              onRework={(nk) => void handleRework(nk)}
              onOpenLiveOutput={(target) => {
                setSelectedNode(target.nodeKey);
                setInspectTarget(target);
              }}
            />
          </div>
        </Panel>

        {/* 中栏：实时流式对话区 */}
        <Panel>
          <PanelHeader
            title="编排会话"
            icon={<Bot size={14} />}
            actions={
              <Badge variant="neutral" mono>
                {headerBadgeText}
              </Badge>
            }
          />

          <CodexChatTimeline items={displayedOrchMessages} liveTurn={liveTurn} />

          <ChatComposer
            runtimeConfigs={runtimeConfigs}
            selectedRuntimeId={runtimeChoice}
            selectedModelId={modelChoice}
            selectedEffort={effortChoice}
            onSelectModel={(rtId, mId, defEffort) => {
              setRuntimeChoice(rtId);
              setModelChoice(mId);
              setEffortChoice(defEffort ?? "");
            }}
            onSelectEffort={setEffortChoice}
            onSend={handleSendChat}
            onExecuteSlash={handleExecuteSlash}
            disabled={Boolean(liveTurn)}
          />
        </Panel>

        {/* 右栏：轨迹 / 产物 / 文档 */}
        {rightOpen && (
          <Panel>
            <PanelHeader>
              <SegmentedControl<"subagent" | "artifacts" | "docs">
                fullWidth
                value={rightTab}
                onChange={setRightTab}
                options={[
                  { value: "subagent", label: "轨迹" },
                  { value: "artifacts", label: "交付件", count: detail.artifacts.length },
                  { value: "docs", label: "文档" },
                ]}
              />
            </PanelHeader>

            <PanelBody>
              {rightTab === "subagent" && (
                <>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <code className="zf-inline-code">{selectedNode ?? "-"}</code>
                    <Badge variant="neutral">Read-Only</Badge>
                  </div>

                  <CodexChatTimeline
                    items={subMessages}
                    liveTurn={activeRightSubTurn}
                    emptyTitle="暂无轨迹"
                  />
                </>
              )}

              {rightTab === "artifacts" && (
                <>
                  {detail.artifacts.length === 0 ? (
                    <EmptyState icon={<FileCode2 size={16} />} title="暂无交付件" />
                  ) : (
                    detail.artifacts.map((a) => (
                      <Card
                        key={`${a.artifact_key}@${a.version}`}
                        variant="subtle"
                        padding="sm"
                        style={{ display: "flex", flexDirection: "column", gap: 6 }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                          <strong
                            className="zf-mono"
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 5,
                            }}
                          >
                            <FileCode2 size={13} />
                            {a.artifact_key} (v{a.version})
                          </strong>
                          <Badge variant={a.artifact_type === "code" ? "accent" : "neutral"}>
                            {a.artifact_type}
                          </Badge>
                        </div>
                        <div
                          className="zf-mono"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        >
                          {a.relative_path} · {formatBytes(a.size_bytes)}
                        </div>
                        {a.artifact_type !== "binary" && (
                          <div>
                            <Button
                              variant="outline"
                              size="xs"
                              onClick={async () => {
                                const d = await api.getArtifactDiff(
                                  workspaceId,
                                  flowId,
                                  a.artifact_key,
                                  a.version > 1 ? a.version - 1 : 0,
                                  a.version
                                );
                                setDiffArtifact(`${a.artifact_key} v${a.version}`);
                                setDiffText(d);
                              }}
                            >
                              Diff
                            </Button>
                          </div>
                        )}
                      </Card>
                    ))
                  )}
                  {diffText !== null && (
                    <CodeBlock
                      title={diffArtifact ?? "Diff"}
                      language="diff"
                      code={diffText || "(无文本差异)"}
                      maxHeight={260}
                    />
                  )}
                </>
              )}

              {rightTab === "docs" && (
                <>
                  <SegmentedControl<"readme" | "resume">
                    fullWidth
                    value={docTab}
                    onChange={setDocTab}
                    options={[
                      { value: "readme", label: "README.md", icon: <FileText size={12} /> },
                      { value: "resume", label: "RESUME.md", icon: <RotateCcw size={12} /> },
                    ]}
                  />
                  <CodeBlock
                    title={docTab === "readme" ? "README.md" : "RESUME.md"}
                    language="markdown"
                    code={docTab === "readme" ? detail.readme_md : detail.resume_md}
                  />
                </>
              )}
            </PanelBody>
          </Panel>
        )}
      </div>

      <Modal
        open={Boolean(inspectTarget)}
        onClose={() => setInspectTarget(null)}
        size="xl"
        title={
          inspectTarget ? (
            <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <span>{inspectTarget.title}</span>
              <StatusBadge status={inspectStatus} />
            </span>
          ) : (
            ""
          )
        }
        subtitle={
          inspectTarget ? (
            <span className="zf-mono">
              {inspectTarget.stepKey ?? inspectTarget.nodeKey}
              {inspectRuntimeId ? ` · ${inspectRuntimeId}` : ""}
              {inspectModelId ? ` · ${inspectModelId}` : ""}
            </span>
          ) : undefined
        }
        footer={
          <Button variant="secondary" size="sm" onClick={() => setInspectTarget(null)}>
            关闭
          </Button>
        }
      >
        <div className="zf-live-modal-stream">
          <CodexChatTimeline
            items={inspectMessages}
            liveTurn={activeInspectLiveTurn}
            emptyTitle="暂无输出"
          />
        </div>
      </Modal>

      <Modal
        open={deleteModalOpen}
        onClose={() => setDeleteModalOpen(false)}
        title="删除工作流"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteModalOpen(false)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>
              删除
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定永久删除 <strong className="zf-mono">{detail.flow.flow_id}</strong>（{detail.flow.workflow_name}）？此操作不可撤销。
        </div>
      </Modal>
    </div>
  );
}
