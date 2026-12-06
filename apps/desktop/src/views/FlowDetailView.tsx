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
  Square,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import { ChatComposer } from "../components/chat/ChatComposer";
import { InlineApprovalDock } from "../components/chat/InlineApprovalDock";
import { T3MessagesTimeline } from "../components/chat/T3MessagesTimeline";
import {
  inferToolKind,
  type AgentStreamDeltaPayload,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
import { FlowTopologyGraph } from "../components/flow/FlowTopologyGraph";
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

const LIVE_SUBAGENT_STATUSES = new Set([
  "running",
  "expanding",
  "verifying",
  "waiting_approval",
  "waiting_for_approval",
  "waiting_review",
  "waiting_plan_approval",
]);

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
        child_nodes: prev.child_nodes.map((c) => ({ ...c })),
        work_entries: prev.work_entries.map((w) =>
          w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
        ),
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
        child_nodes: [],
        work_entries: [],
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
        const lastEntry = next.work_entries[next.work_entries.length - 1];
        if (lastEntry && lastEntry.kind === "thinking") {
          lastEntry.content += d.content;
        } else {
          next.work_entries.push({
            kind: "thinking",
            id: `live-th-${Date.now()}-${next.work_entries.length}`,
            content: d.content,
            startedAt: Date.now(),
          });
        }
        next.statusText = null;
        break;
      }
      case "assistant": {
        if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
          next.thinkingDoneAt = Date.now();
        }
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        if (d.content) {
          if (prevEntry && prevEntry.kind === "text") {
            prevEntry.content += d.content;
          } else {
            next.work_entries.push({
              kind: "text",
              id: `live-txt-${Date.now()}-${next.work_entries.length}`,
              content: d.content,
            });
          }
          next.content += d.content;
        }
        next.statusText = null;
        break;
      }
      case "tool_call": {
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        const cid = d.call_id ?? `tc-${Date.now()}-${next.tool_calls.length}`;
        const title = d.tool_name ?? "tool";
        const idx = next.tool_calls.findIndex((t) => t.id === cid);
        const tcObj = {
          id: cid,
          kind: inferToolKind(title),
          title,
          target: d.content || undefined,
          status: "running" as const,
        };
        if (idx >= 0) {
          next.tool_calls[idx] = {
            ...next.tool_calls[idx],
            title,
            target: d.content || next.tool_calls[idx].target,
            status: "running",
          };
        } else {
          next.tool_calls.push(tcObj);
        }
        const wIdx = next.work_entries.findIndex((w) => w.kind === "tool" && w.id === cid);
        if (wIdx >= 0) {
          const existing = next.work_entries[wIdx];
          if (existing.kind === "tool") {
            existing.tool = { ...existing.tool, ...tcObj };
          }
        } else {
          next.work_entries.push({ kind: "tool", id: cid, tool: { ...tcObj } });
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
          const updatedTool = {
            ...next.tool_calls[idx],
            status: d.is_error ? ("error" as const) : ("done" as const),
            output: d.content || next.tool_calls[idx].output,
          };
          next.tool_calls[idx] = updatedTool;
          const wEntry = [...next.work_entries]
            .reverse()
            .find((w) => w.kind === "tool" && (!cid || w.id === cid));
          if (wEntry && wEntry.kind === "tool") {
            wEntry.tool = { ...updatedTool };
          }
        }
        next.statusText = null;
        break;
      }
      case "child_node": {
        const nodeKey = d.tool_name || d.call_id?.replace(/^node:/, "") || "node";
        const status =
          d.is_error === true ? "error" : d.is_error === false ? "done" : "running";
        const idx = next.child_nodes.findIndex((c) => c.node_key === nodeKey);
        if (idx >= 0) {
          next.child_nodes[idx] = {
            ...next.child_nodes[idx],
            message: d.content,
            status,
            updatedAt: Date.now(),
          };
        } else {
          next.child_nodes.push({
            id: d.call_id ?? `node:${nodeKey}`,
            node_key: nodeKey,
            message: d.content,
            status,
            updatedAt: Date.now(),
          });
        }
        // Attach status onto matching running dispatch/resume/send tool entry so we don't duplicate rows
        const matchingTool = [...next.work_entries].reverse().find(
          (w) =>
            w.kind === "tool" &&
            w.tool.title.toLowerCase().includes("zf_") &&
            (w.tool.target?.includes(nodeKey) || w.tool.status === "running")
        );
        if (matchingTool && matchingTool.kind === "tool") {
          matchingTool.childStatus =
            status === "running" ? "等待子节点返回..." : status === "error" ? "执行失败" : "已返回";
        } else {
          const existingChild = next.work_entries.find(
            (w) => w.kind === "child_node" && w.node_key === nodeKey
          );
          if (existingChild && existingChild.kind === "child_node") {
            existingChild.message = d.content;
            existingChild.status = status;
          } else {
            next.work_entries.push({
              kind: "child_node",
              id: d.call_id ?? `cn:${nodeKey}`,
              node_key: nodeKey,
              message: d.content,
              status,
            });
          }
        }
        next.statusText = null;
        break;
      }
      case "status": {
        if (
          !next.thinking &&
          next.tool_calls.length === 0 &&
          next.child_nodes.length === 0 &&
          !next.content
        ) {
          next.statusText = d.content.trim() || null;
        }
        break;
      }
      case "system": {
        const msg = d.content.trim();
        if (msg) {
          next.warnings.push(msg);
          next.work_entries.push({
            kind: "system",
            id: `live-sys-${Date.now()}-${next.work_entries.length}`,
            content: msg,
            isError: Boolean(d.is_error),
          });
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
  const [queuedMessages, setQueuedMessages] = useState<QueuedFollowupItem[]>([]);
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
  const interruptedByUserRef = useRef(false);
  const prevBusyRef = useRef(false);
  const optimisticAnchorIdRef = useRef<number>(0);
  const sendingChatRef = useRef(false);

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
    setSelectedNode((prev) => prev ?? d.nodes.find((n) => n.kind === "task")?.node_key ?? d.nodes[0]?.node_key ?? null);
    const orch = await api.listTranscripts(flowId, "orchestrator");
    setOrchMessages(orch);
    if (!d.orchestrator_busy && !sendingChatRef.current) {
      setLiveTurn(null);
    }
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

    void subscribeTauriEvent<string>("zeroflow://approval-updated", (fid) => {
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
    if (!detail) return;
    const liveNodeKeys = new Set<string>(
      (detail.active_nodes ?? []).map((nk) => `node:${nk}`)
    );
    for (const n of detail.nodes) {
      if (LIVE_SUBAGENT_STATUSES.has(n.status)) {
        liveNodeKeys.add(`node:${n.node_key}`);
      }
    }

    let cancelled = false;
    const syncSubTraceAndPrune = async () => {
      if (selectedNode) {
        try {
          const items = await api.listTranscripts(flowId, "subagent", selectedNode);
          if (!cancelled) {
            setSubMessages(items);
          }
        } catch {
          // ignore transient fetch errors
        }
      }
      if (cancelled) return;
      setLiveSubTurns((prev) => {
        let changed = false;
        const next: Record<string, LiveStreamingTurn> = {};
        for (const [k, v] of Object.entries(prev)) {
          if (liveNodeKeys.has(k)) {
            next[k] = v;
          } else {
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    };

    void syncSubTraceAndPrune();
    return () => {
      cancelled = true;
    };
  }, [flowId, selectedNode, detail]);

  const buildChatPrompt = (text: string, attachments: ChatAttachment[], slashCommand?: string) => {
    const parts: string[] = [];
    if (attachments.length > 0) {
      parts.push(`[files:${attachments.map((a) => a.name).join(",")}]`);
    }
    const baseText = text || (slashCommand ?? "");
    parts.push(baseText);
    const textAttachments = attachments.filter((a) => a.textPreview);
    if (textAttachments.length > 0) {
      parts.push(
        textAttachments
          .map((a) => `\n\n--- ${a.name} ---\n${a.textPreview!.slice(0, 4000)}`)
          .join("")
      );
    }
    return { baseText, fullPrompt: parts.join(" ") };
  };

  const handleSendChat = useCallback(
    async ({
      text,
      attachments,
      slashCommand,
    }: {
      text: string;
      attachments: ChatAttachment[];
      slashCommand?: string;
    }) => {
      interruptedByUserRef.current = false;
      const { baseText, fullPrompt } = buildChatPrompt(text, attachments, slashCommand);
      const displayPrompt = baseText || "(附件)";
      optimisticAnchorIdRef.current = orchMessages.reduce(
        (maxId, m) => (m.id > maxId ? m.id : maxId),
        0
      );

      setOptimisticHuman({
        id: -Date.now(),
        flow_id: flowId,
        channel: "orchestrator",
        node_key: null,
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
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: null,
        warnings: [],
      });

      sendingChatRef.current = true;
      try {
        await api.chatOrchestrator(
          workspaceId,
          flowId,
          fullPrompt,
          runtimeChoice || undefined,
          modelChoice || undefined,
          effortChoice || undefined
        );
        await loadAll();
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll().catch(() => {});
      } finally {
        sendingChatRef.current = false;
        setOptimisticHuman(null);
        setLiveTurn(null);
      }
    },
    [workspaceId, flowId, runtimeChoice, modelChoice, effortChoice, loadAll]
  );

  const isOrchestratorBusy =
    Boolean(liveTurn) || Boolean(detail?.orchestrator_busy);

  // Auto-drain queued follow-up messages when turn completes cleanly (NOT when manually interrupted)
  useEffect(() => {
    const wasBusy = prevBusyRef.current;
    prevBusyRef.current = isOrchestratorBusy;
    if (wasBusy && !isOrchestratorBusy && queuedMessages.length > 0 && !interruptedByUserRef.current) {
      const [nextItem, ...rest] = queuedMessages;
      setQueuedMessages(rest);
      void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
    }
  }, [isOrchestratorBusy, queuedMessages, handleSendChat]);

  const handleInterrupt = async () => {
    interruptedByUserRef.current = true;
    try {
      const interruptedNodes = await api.interruptOrchestrator(workspaceId, flowId);
      setBusyMsg(
        interruptedNodes.length > 0
          ? `已停止编排及子节点：${interruptedNodes.join(", ")}`
          : "已停止当前编排会话"
      );
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

  const handleRevertTurn = async (transcriptItemId: number) => {
    interruptedByUserRef.current = true;
    try {
      const deleted = await api.revertOrchestratorTurn(workspaceId, flowId, transcriptItemId);
      setQueuedMessages([]);
      setBusyMsg(`已退回该轮次（移除 ${deleted} 条对话记录，并重置恢复会话）`);
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

  const handleQueueMessage = (payload: { text: string; attachments: ChatAttachment[] }) => {
    setQueuedMessages((prev) => [
      ...prev,
      {
        id: `q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        text: payload.text,
        attachments: payload.attachments,
        createdAt: Date.now(),
      },
    ]);
  };

  const handleSteerMessage = async (payload: { text: string; attachments: ChatAttachment[] }) => {
    const { fullPrompt } = buildChatPrompt(payload.text, payload.attachments);
    try {
      const delivered = await api.sendOrchestratorFollowup(workspaceId, flowId, fullPrompt);
      if (delivered) {
        await loadAll();
        return;
      }
      handleQueueMessage(payload);
      setBusyMsg("当前 Runtime 暂不支持运行中实时插入，已放入待发送队列");
    } catch (e) {
      handleQueueMessage(payload);
      setBusyMsg(`实时插入失败（已入队）：${String(e)}`);
    }
  };

  const handlePromoteQueuedToSteer = (item: QueuedFollowupItem) => {
    setQueuedMessages((prev) => prev.filter((q) => q.id !== item.id));
    void handleSteerMessage({ text: item.text, attachments: item.attachments });
  };

  const handleRecover = async () => {
    const rec = await api.recoverFlow(workspaceId, flowId);
    setBusyMsg(
      rec.interrupted_nodes.length > 0
        ? `中断节点: ${rec.interrupted_nodes.join(", ")}`
        : "恢复扫描完成，无中断节点"
    );
    await loadAll();
  };

  const handleInterruptNode = useCallback(
    (nodeKey: string) => {
      void (async () => {
        try {
          await api.interruptNode(workspaceId, flowId, nodeKey);
          await loadAll();
        } catch (e) {
          setBusyMsg(String(e));
        }
      })();
    },
    [workspaceId, flowId, loadAll]
  );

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
  const isArchived = detail.flow.status === "archived";
  const persistedHumanArrived = Boolean(
    optimisticHuman &&
      orchMessages.some(
        (m) => m.role === "human" && m.id > optimisticAnchorIdRef.current
      )
  );
  const displayedOrchMessages =
    optimisticHuman && !persistedHumanArrived
      ? [...orchMessages, optimisticHuman]
      : orchMessages;
  const activeRightSubTurn = selectedNode ? liveSubTurns[`node:${selectedNode}`] ?? null : null;
  const selectedNodeRec = selectedNode
    ? detail.nodes.find((n) => n.node_key === selectedNode) ?? null
    : null;
  const canStopSelectedNode = Boolean(
    selectedNodeRec &&
      (LIVE_SUBAGENT_STATUSES.has(selectedNodeRec.status) ||
        detail.active_nodes.includes(selectedNodeRec.node_key))
  );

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
        {/* 左栏：对齐编排器风格的实时节点拓扑（支持子工作流钻取与面包屑导航） */}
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
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              flex: 1,
              minHeight: 0,
              position: "relative",
            }}
          >
            <FlowTopologyGraph
              flowId={detail.flow.flow_id}
              flowStatus={detail.flow.status}
              nodes={detail.nodes}
              edges={detail.edges}
              selectedNodeKey={selectedNode}
              onSelectNode={setSelectedNode}
              onInterruptNode={handleInterruptNode}
            />
          </div>
        </Panel>

        {/* 中栏：T3 Code 1:1 编排会话区 */}
        <Panel>
          <PanelHeader title="编排会话" icon={<Bot size={14} />} />

          <T3MessagesTimeline
            items={displayedOrchMessages}
            liveTurn={liveTurn}
            onRevertTurn={(id) => void handleRevertTurn(id)}
          />

          <InlineApprovalDock
            workspaceId={workspaceId}
            approvals={detail.approvals}
            onResolved={loadAll}
            onOpenApprovalCenter={onOpenApprovals}
          />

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
            isBusy={isOrchestratorBusy}
            queuedMessages={queuedMessages}
            onInterrupt={() => void handleInterrupt()}
            onQueueMessage={handleQueueMessage}
            onSteerMessage={handleSteerMessage}
            onRemoveQueued={(id) =>
              setQueuedMessages((prev) => prev.filter((q) => q.id !== id))
            }
            onPromoteQueuedToSteer={handlePromoteQueuedToSteer}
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
                      gap: 6,
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <code className="zf-inline-code">{selectedNode ?? "-"}</code>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                      {canStopSelectedNode && selectedNode && (
                        <Button
                          variant="danger"
                          size="xs"
                          onClick={() => handleInterruptNode(selectedNode)}
                        >
                          <Square size={10} fill="currentColor" /> 停止
                        </Button>
                      )}
                      <Badge variant="neutral">Read-Only</Badge>
                    </div>
                  </div>

                  <T3MessagesTimeline
                    items={subMessages}
                    liveTurn={activeRightSubTurn}
                    emptyTitle="暂无轨迹"
                    readOnly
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
        <p style={{ margin: 0, fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确认删除工作流 <code className="zf-inline-code">{detail.flow.flow_id}</code>？此操作不可恢复。
        </p>
      </Modal>
    </div>
  );
}
