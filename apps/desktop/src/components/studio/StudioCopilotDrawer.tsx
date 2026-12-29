import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  ArrowRight,
  Bot,
  Check,
  ChevronDown,
  ChevronUp,
  Code2,
  FolderGit2,
  GitCompare,
  Loader2,
  Maximize2,
  Minimize2,
  Minus,
  Plus,
  RotateCcw,
  Sparkles,
  Wrench,
  X,
} from "lucide-react";
import { api } from "../../api";
import type {
  RuntimeView,
  SharedSkill,
  StudioCopilotAttachment,
  StudioCopilotDeltaPayload,
  TranscriptItemRecord,
} from "../../types";
import { ChatComposer } from "../chat/ChatComposer";
import { MessagesTimeline } from "../chat/MessagesTimeline";
import {
  inferToolKind,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type ToolCallItem,
} from "../chat/chatTypes";
import { Badge, Button, Card, toast } from "../ui";
import type { StudioEdgeData, StudioNodeData, StudioWorkflowDoc } from "./studioModel";

interface Props {
  open: boolean;
  currentYaml: string;
  runtimeConfigs: RuntimeView[];
  sharedSkills?: SharedSkill[];
  readOnly?: boolean;
  onToggleOpen: (open: boolean) => void;
  onClose: () => void;
  onApplyYaml: (nextYaml: string, mode: "mutate" | "replace") => void;
}

interface NodeDiffItem {
  id: string;
  name: string;
  kind: "added" | "removed" | "modified";
  details: string[];
}

interface EdgeDiffItem {
  key: string;
  source: string;
  target: string;
  output: string;
  kind: "added" | "removed";
}

interface GraphDiffSummary {
  nodes: NodeDiffItem[];
  edges: EdgeDiffItem[];
  metaChanges: string[];
  addedCount: number;
  modifiedCount: number;
  removedCount: number;
}

interface CopilotProposal {
  id: number;
  proposedYaml: string;
  baseYaml: string | null;
  valid: boolean;
  error: string | null;
  changes: string[];
  warnings: string[];
  engineUsed: string;
  applied: boolean;
}

const QUICK_PROMPTS: { label: string; prompt: string }[] = [
  {
    label: "安全边界审计 + 门禁",
    prompt: "在交付前新增安全边界审计与合规门禁节点，要求强制人工评审通过后才可结束",
  },
  {
    label: "开发节点升级动态并行",
    prompt: "将核心开发实现节点升级为动态并行裂化，开启 Worktree 隔离与 PlanGate 审批",
  },
  {
    label: "开启过夜无人值守自愈",
    prompt: "开启无人值守过夜自愈策略，支持自动退避重试、备用模型降级与阻塞外部告警",
  },
  {
    label: "从零生成微服务交付流",
    prompt: "从零生成微服务工程交付流，包含技术方案设计、并发实现、安全边界审计、自动化测试与灰度发布",
  },
];

function safeParseDoc(raw: string): StudioWorkflowDoc | null {
  try {
    const parsed = yaml.load(raw) as StudioWorkflowDoc | null;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

function computeVisualGraphDiff(
  beforeYaml: string | null,
  afterYaml: string
): GraphDiffSummary | null {
  const afterDoc = safeParseDoc(afterYaml);
  if (!afterDoc) return null;
  const beforeDoc = beforeYaml ? safeParseDoc(beforeYaml) : null;

  const beforeNodes = new Map<string, StudioNodeData>(
    (beforeDoc?.nodes ?? []).map((n) => [n.id, n])
  );
  const afterNodes = new Map<string, StudioNodeData>(
    (afterDoc.nodes ?? []).map((n) => [n.id, n])
  );

  const nodeDiffs: NodeDiffItem[] = [];
  for (const [id, n] of afterNodes.entries()) {
    const prev = beforeNodes.get(id);
    if (!prev) {
      const details: string[] = [];
      if (n.dynamic) details.push("dynamic: true");
      if (n.review_gate) details.push("含人工评审门禁");
      if (n.worktree && n.worktree !== "none" && n.worktree !== "inherit") {
        details.push(`worktree: ${n.worktree}`);
      }
      if (n.artifacts?.length) {
        details.push(`${n.artifacts.length} 个交付件`);
      }
      nodeDiffs.push({ id, name: n.name || id, kind: "added", details });
    } else {
      const details: string[] = [];
      if ((prev.name || "") !== (n.name || "")) details.push(`名称: ${prev.name} → ${n.name}`);
      if (Boolean(prev.dynamic) !== Boolean(n.dynamic)) {
        details.push(`动态裂化: ${prev.dynamic ? "开" : "关"} → ${n.dynamic ? "开" : "关"}`);
      }
      if (Boolean(prev.review_gate) !== Boolean(n.review_gate)) {
        details.push(`人工门禁: ${prev.review_gate ? "开" : "关"} → ${n.review_gate ? "开" : "关"}`);
      }
      if ((prev.agent || "") !== (n.agent || "")) {
        details.push(`Agent: ${prev.agent || "跟随会话"} → ${n.agent || "跟随会话"}`);
      }
      if ((prev.runtime || "") !== (n.runtime || "")) {
        details.push(`Runtime: ${prev.runtime || "跟随会话"} → ${n.runtime || "跟随会话"}`);
      }
      if ((prev.model || "") !== (n.model || "")) {
        details.push(`Model: ${prev.model || "跟随会话"} → ${n.model || "跟随会话"}`);
      }
      if ((prev.worktree || "inherit") !== (n.worktree || "inherit")) {
        details.push(`Worktree: ${prev.worktree || "inherit"} → ${n.worktree || "inherit"}`);
      }
      if (details.length > 0) {
        nodeDiffs.push({ id, name: n.name || id, kind: "modified", details });
      }
    }
  }

  for (const [id, prev] of beforeNodes.entries()) {
    if (!afterNodes.has(id)) {
      nodeDiffs.push({
        id,
        name: prev.name || id,
        kind: "removed",
        details: ["从当前工作流拓扑中移除并自动桥接上下游"],
      });
    }
  }

  const edgeKey = (e: StudioEdgeData) => `${e.source}:${e.source_output || "next"}->${e.target}`;
  const beforeEdges = new Map<string, StudioEdgeData>(
    (beforeDoc?.edges ?? []).map((e) => [edgeKey(e), e])
  );
  const afterEdges = new Map<string, StudioEdgeData>(
    (afterDoc.edges ?? []).map((e) => [edgeKey(e), e])
  );

  const edgeDiffs: EdgeDiffItem[] = [];
  for (const [k, e] of afterEdges.entries()) {
    if (!beforeEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "added",
      });
    }
  }
  for (const [k, e] of beforeEdges.entries()) {
    if (!afterEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "removed",
      });
    }
  }

  const metaChanges: string[] = [];
  const beforeObj = beforeDoc as unknown as Record<string, unknown> | null;
  const afterObj = afterDoc as unknown as Record<string, unknown>;
  const beforeProfile = String(beforeObj?.autonomy_profile ?? "standard");
  const afterProfile = String(afterObj?.autonomy_profile ?? "standard");
  if (beforeDoc && beforeProfile !== afterProfile) {
    metaChanges.push(`介入档位：${beforeProfile} → ${afterProfile}`);
  } else if (!beforeDoc && afterProfile !== "standard") {
    metaChanges.push(`介入档位：${afterProfile}`);
  }

  const afterRes = afterObj?.resilience as Record<string, unknown> | undefined;
  const beforeRes = beforeObj?.resilience as Record<string, unknown> | undefined;
  if (afterRes && JSON.stringify(beforeRes ?? {}) !== JSON.stringify(afterRes ?? {})) {
    metaChanges.push(`容错自愈：重试 ${String(afterRes.max_auto_retries ?? 0)} 次`);
  }

  return {
    nodes: nodeDiffs,
    edges: edgeDiffs,
    metaChanges,
    addedCount: nodeDiffs.filter((n) => n.kind === "added").length,
    modifiedCount: nodeDiffs.filter((n) => n.kind === "modified").length,
    removedCount: nodeDiffs.filter((n) => n.kind === "removed").length,
  };
}

/** 将后端流式增量合并到与项目对话一致的 LiveStreamingTurn 状态中 */
function applyStudioDelta(
  prev: LiveStreamingTurn | null,
  d: StudioCopilotDeltaPayload
): LiveStreamingTurn {
  const next: LiveStreamingTurn = prev
    ? {
        ...prev,
        tool_calls: prev.tool_calls.map((t) => ({ ...t })),
        child_nodes: [...prev.child_nodes],
        work_entries: prev.work_entries.map((w) =>
          w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
        ),
        warnings: [...prev.warnings],
      }
    : {
        runtime_id: d.runtime_id,
        model_id: d.model_id ?? null,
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

  if (d.model_id) next.model_id = d.model_id;

  if (d.role === "thinking") {
    if (next.thinkingStartedAt == null) next.thinkingStartedAt = Date.now();
    next.thinking += d.content;
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking") {
      last.content += d.content;
    } else {
      next.work_entries.push({
        kind: "thinking",
        id: `th-${next.work_entries.length + 1}`,
        content: d.content,
        startedAt: Date.now(),
      });
    }
  } else if (d.role === "assistant") {
    if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
      next.thinkingDoneAt = Date.now();
    }
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking" && !last.duration_s && last.startedAt) {
      last.doneAt = Date.now();
      last.duration_s = Math.max(0.1, (last.doneAt - last.startedAt) / 1000);
    }
    next.content += d.content;
    const tail = next.work_entries[next.work_entries.length - 1];
    if (tail && tail.kind === "text") {
      tail.content += d.content;
    } else {
      next.work_entries.push({
        kind: "text",
        id: `txt-${next.work_entries.length + 1}`,
        content: d.content,
      });
    }
  } else if (d.role === "tool_call") {
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking" && !last.duration_s && last.startedAt) {
      last.doneAt = Date.now();
      last.duration_s = Math.max(0.1, (last.doneAt - last.startedAt) / 1000);
    }
    const callId = d.call_id || `tool-${next.tool_calls.length + 1}`;
    const title = d.tool_name || "Tool";
    const tool: ToolCallItem = {
      id: callId,
      kind: inferToolKind(title),
      title,
      target: d.content || undefined,
      input: d.tool_input || undefined,
      status: "running",
    };
    next.tool_calls.push(tool);
    next.work_entries.push({ kind: "tool", id: callId, tool });
  } else if (d.role === "tool_result") {
    const callId = d.call_id;
    const status = d.is_error ? "error" : "done";
    const found = [...next.tool_calls].reverse().find((t) => !callId || t.id === callId);
    if (found) {
      found.status = status;
      if (d.content) found.output = d.content;
    }
    const entry = [...next.work_entries]
      .reverse()
      .find((w) => w.kind === "tool" && (!callId || w.tool.id === callId));
    if (entry && entry.kind === "tool") {
      entry.tool.status = status;
      if (d.content) entry.tool.output = d.content;
    }
  }

  return next;
}

/** 将后端返回的 work_entries 归一化为 MessagesTimeline 支持的 entry_kind 结构 */
function normalizeRawWorkEntries(raw: unknown[]): unknown[] {
  return raw
    .map((item, idx) => {
      if (!item || typeof item !== "object") return null;
      const obj = item as Record<string, unknown>;
      const kind = String(obj.entry_kind ?? obj.type ?? "");
      if (kind === "thinking") {
        return {
          entry_kind: "thinking",
          id: obj.id ?? `th-${idx + 1}`,
          content: String(obj.content ?? ""),
          duration_s: typeof obj.duration_s === "number" ? obj.duration_s : undefined,
        };
      }
      if (kind === "tool" && obj.tool && typeof obj.tool === "object") {
        return { entry_kind: "tool", tool: obj.tool };
      }
      if (kind === "text") {
        return {
          entry_kind: "text",
          id: obj.id ?? `txt-${idx + 1}`,
          content: String(obj.content ?? ""),
        };
      }
      if (kind === "system") {
        return {
          entry_kind: "system",
          id: obj.id ?? `sys-${idx + 1}`,
          content: String(obj.content ?? ""),
          is_error: Boolean(obj.is_error),
        };
      }
      return null;
    })
    .filter(Boolean);
}

/**
 * 编排工坊右下角悬浮智能体气泡 + 类项目对话悬浮窗口。
 * 后端在 ZeroFlow 内置工作区（`$ZEROFLOW_HOME/studio_workspace/`）中携带内置 `zf-workflow-studio` 技能运行。
 */
export function StudioCopilotDrawer({
  open,
  currentYaml,
  runtimeConfigs,
  sharedSkills = [],
  readOnly = false,
  onToggleOpen,
  onClose,
  onApplyYaml,
}: Props) {
  const [sessionId, setSessionId] = useState(() => `studio-${Date.now().toString(36)}`);
  const [expanded, setExpanded] = useState(false);
  const [messages, setMessages] = useState<TranscriptItemRecord[]>([]);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);
  const [isBusy, setIsBusy] = useState(false);
  const [queuedMessages, setQueuedMessages] = useState<QueuedFollowupItem[]>([]);
  const interruptedByUserRef = useRef(false);
  const [workspaceDir, setWorkspaceDir] = useState<string>(
    "~/.zeroflow/studio_workspace"
  );
  const [proposal, setProposal] = useState<CopilotProposal | null>(null);
  const [proposalExpanded, setProposalExpanded] = useState(false);
  const [showYamlPreview, setShowYamlPreview] = useState(false);
  const [hasUnreadProposal, setHasUnreadProposal] = useState(false);
  const nextMsgIdRef = useRef(1);
  const openRef = useRef(open);
  openRef.current = open;

  const readyRuntimes = useMemo(
    () => runtimeConfigs.filter((r) => r.enabled && r.status === "ready"),
    [runtimeConfigs]
  );

  const [selectedRuntimeId, setSelectedRuntimeId] = useState<string>(
    () => readyRuntimes[0]?.runtime_id ?? runtimeConfigs[0]?.runtime_id ?? ""
  );
  const [selectedModelId, setSelectedModelId] = useState<string>(
    () =>
      readyRuntimes[0]?.default_model ??
      readyRuntimes[0]?.scan?.models?.[0]?.id ??
      runtimeConfigs[0]?.default_model ??
      ""
  );
  const [selectedEffort, setSelectedEffort] = useState<string>(
    () => readyRuntimes[0]?.default_reasoning_effort ?? ""
  );

  // 当运行时列表首次就绪且尚未选择时自动补默认
  useEffect(() => {
    if (!selectedRuntimeId && readyRuntimes.length > 0) {
      const first = readyRuntimes[0];
      setSelectedRuntimeId(first.runtime_id);
      setSelectedModelId(first.default_model ?? first.scan?.models?.[0]?.id ?? "");
      setSelectedEffort(first.default_reasoning_effort ?? "");
    }
  }, [readyRuntimes, selectedRuntimeId]);

  // 订阅流式增量事件
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void api
      .onStudioCopilotDelta((payload) => {
        if (disposed || payload.session_id !== sessionId) return;
        setLiveTurn((prev) => applyStudioDelta(prev, payload));
      })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [sessionId]);

  const graphDiff = useMemo(() => {
    if (!proposal || !proposal.valid) return null;
    return computeVisualGraphDiff(proposal.baseYaml, proposal.proposedYaml);
  }, [proposal]);

  const appendMessage = useCallback(
    (role: "human" | "assistant" | "system", content: string, metadata: Record<string, unknown>, runtimeId?: string, modelId?: string | null) => {
      const id = nextMsgIdRef.current++;
      const rec: TranscriptItemRecord = {
        id,
        flow_id: sessionId,
        channel: "studio_copilot",
        node_key: null,
        attempt: 1,
        role,
        runtime_id: runtimeId ?? null,
        model_id: modelId ?? null,
        content,
        metadata_json: JSON.stringify(metadata),
        created_at: new Date().toISOString(),
      };
      setMessages((prev) => [...prev, rec]);
      return id;
    },
    [sessionId]
  );

  const handleSend = useCallback(
    async ({ text, attachments }: { text: string; attachments: ChatAttachment[] }) => {
      const trimmed = text.trim();
      if (!trimmed || isBusy) return;
      interruptedByUserRef.current = false;

      const humanMsgId = appendMessage("human", trimmed, { attachments });
      setIsBusy(true);
      setLiveTurn({
        runtime_id: selectedRuntimeId || "studio-copilot",
        model_id: selectedModelId || null,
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

      const wireAttachments: StudioCopilotAttachment[] = attachments.map((a) => ({
        name: a.name,
        mime_type: a.mime || "application/octet-stream",
        content_base64: a.dataBase64 ?? null,
        text_preview: a.textPreview ?? null,
        path: a.relative_path ?? null,
      }));

      try {
        const res = await api.studioCopilotChat({
          session_id: sessionId,
          message: trimmed,
          current_yaml: currentYaml,
          runtime_id: selectedRuntimeId || null,
          model_id: selectedModelId || null,
          reasoning_effort: selectedEffort || null,
          attachments: wireAttachments,
        });

        setWorkspaceDir(res.workspace_dir);
        setLiveTurn(null);

        // 若本轮触发了跨运行时切换或原生会话降级重建，将分割线精确插入到本轮用户消息之前
        if (res.runtime_switch) {
          const switchRec: TranscriptItemRecord = {
            id: nextMsgIdRef.current++,
            flow_id: sessionId,
            channel: "studio_copilot",
            node_key: null,
            attempt: 1,
            role: "system",
            runtime_id: res.runtime_id ?? null,
            model_id: res.model_id ?? null,
            content: "",
            metadata_json: JSON.stringify({ runtime_switch: res.runtime_switch }),
            created_at: new Date().toISOString(),
          };
          setMessages((prev) => {
            const idx = prev.findIndex((m) => m.id === humanMsgId);
            if (idx < 0) return [...prev, switchRec];
            return [...prev.slice(0, idx), switchRec, ...prev.slice(idx)];
          });
        }

        const metadata: Record<string, unknown> = {
          model_id: res.model_id ?? undefined,
          duration_ms: res.duration_ms,
          interrupted: res.interrupted,
          tool_calls: res.tool_calls,
          work_entries: normalizeRawWorkEntries(res.work_entries),
          thinking: res.thinking
            ? {
                content: res.thinking,
                duration_s: res.thinking_duration_s ?? undefined,
              }
            : undefined,
          prompt_trace: res.prompt_trace ?? undefined,
        };
        appendMessage(
          "assistant",
          res.reply_markdown || (res.interrupted ? "已中止本轮编排推理。" : ""),
          metadata,
          res.runtime_id,
          res.model_id
        );

        if (res.proposed_yaml) {
          setProposal({
            id: Date.now(),
            proposedYaml: res.proposed_yaml,
            baseYaml: currentYaml,
            valid: res.proposal_valid,
            error: res.proposal_error ?? null,
            changes: res.changes,
            warnings: res.warnings,
            engineUsed: res.engine_used,
            applied: false,
          });
          setProposalExpanded(true);
          if (!openRef.current) setHasUnreadProposal(true);
        } else if (res.warnings.length > 0) {
          toast.warn(res.warnings[0]);
        }
      } catch (err) {
        setLiveTurn(null);
        appendMessage(
          "system",
          `编排助手调用失败：${String(err)}`,
          { is_error: true },
          selectedRuntimeId || undefined,
          selectedModelId || null
        );
      } finally {
        setIsBusy(false);
      }
    },
    [appendMessage, currentYaml, isBusy, selectedEffort, selectedModelId, selectedRuntimeId, sessionId]
  );

  // 当前轮次结束后自动发出编排助手队列中的下一条追加消息
  useEffect(() => {
    if (!isBusy && queuedMessages.length > 0 && !interruptedByUserRef.current) {
      const [nextItem, ...rest] = queuedMessages;
      setQueuedMessages(rest);
      void handleSend({ text: nextItem.text, attachments: nextItem.attachments });
    }
  }, [isBusy, queuedMessages, handleSend]);

  const handleQueueMessage = useCallback(
    (payload: { text: string; attachments: ChatAttachment[] }) => {
      interruptedByUserRef.current = false;
      setQueuedMessages((prev) => [
        ...prev,
        {
          id: `studio-q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
          text: payload.text,
          attachments: payload.attachments,
          createdAt: Date.now(),
        },
      ]);
    },
    []
  );

  const handleInterrupt = useCallback(() => {
    interruptedByUserRef.current = true;
    void api.studioCopilotInterrupt(sessionId).catch(() => {});
  }, [sessionId]);

  const handleResetSession = useCallback(async () => {
    await api.studioCopilotReset(sessionId).catch(() => {});
    setMessages([]);
    setQueuedMessages([]);
    setLiveTurn(null);
    setProposal(null);
    setProposalExpanded(false);
    setShowYamlPreview(false);
    setHasUnreadProposal(false);
    setIsBusy(false);
    setSessionId(`studio-${Date.now().toString(36)}`);
    toast.info("已开启新的编排助手会话");
  }, [sessionId]);

  const handleApplyProposal = useCallback(() => {
    if (!proposal || !proposal.valid) return;
    if (readOnly) {
      toast.warn("当前为只读内置模板，请先在顶栏点击「派生副本」后再应用修改");
      return;
    }
    onApplyYaml(proposal.proposedYaml, "mutate");
    setProposal((prev) => (prev ? { ...prev, applied: true } : null));
    setProposalExpanded(false);
    toast.ok("已将提案应用到画布（支持撤销）");
  }, [onApplyYaml, proposal, readOnly]);

  const handleToggleBubble = () => {
    const next = !open;
    if (next) setHasUnreadProposal(false);
    onToggleOpen(next);
  };

  return (
    <>
      {/* 悬浮智能体对话窗口 */}
      {open && (
        <div
          className={`zf-studio-copilot-popover zf-popover-in ${expanded ? "is-expanded" : ""}`.trim()}
          role="dialog"
          aria-label="编排工坊智能体助手"
        >
          <div className="zf-studio-copilot-header">
            <div className="zf-studio-copilot-header-left">
              <span className="zf-studio-copilot-avatar">
                <Bot size={14} strokeWidth={1.7} />
              </span>
              <strong>编排助手</strong>
              <Badge variant="accent">zf-workflow-studio</Badge>
              <span
                className="zf-studio-copilot-ws-pill zf-mono"
                title={`内置编排工作区：${workspaceDir}`}
              >
                <FolderGit2 size={11} />
                内置工作区
              </span>
            </div>
            <div className="zf-studio-copilot-header-actions">
              <Button
                variant="ghost"
                size="icon"
                title="新对话（清空内置会话上下文）"
                aria-label="新对话"
                disabled={isBusy}
                onClick={() => void handleResetSession()}
              >
                <RotateCcw size={13} strokeWidth={1.6} />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                title={expanded ? "还原尺寸" : "放大窗口"}
                aria-label={expanded ? "还原尺寸" : "放大窗口"}
                onClick={() => setExpanded((v) => !v)}
              >
                {expanded ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
              </Button>
              <Button
                variant="ghost"
                size="icon"
                title="收起到气泡"
                aria-label="收起"
                onClick={onClose}
              >
                <X size={14} />
              </Button>
            </div>
          </div>

          {/* 对话时间线（与项目会话共用 MessagesTimeline） */}
          <div className="zf-studio-copilot-timeline">
            {messages.length === 0 && !liveTurn ? (
              <div className="zf-studio-copilot-empty">
                <div className="zf-studio-copilot-empty-icon">
                  <Sparkles size={18} strokeWidth={1.6} />
                </div>
                <div className="zf-studio-copilot-empty-title">在内置编排工作区中编辑画布</div>
                <div className="zf-studio-copilot-empty-desc">
                  助手持有 <code>zf-workflow-studio</code> 技能与当前环境资产清单，可直接读取并修改{" "}
                  <code>draft.workflow.yaml</code>。
                </div>
                <div className="zf-studio-copilot-quick-grid">
                  {QUICK_PROMPTS.map((q) => (
                    <button
                      key={q.label}
                      type="button"
                      className="zf-copilot-chip"
                      disabled={isBusy}
                      onClick={() => void handleSend({ text: q.prompt, attachments: [] })}
                    >
                      {q.label}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <MessagesTimeline
                items={messages}
                liveTurn={liveTurn}
                emptyTitle="开始编排对话"
                runtimeConfigs={runtimeConfigs}
                readOnly
              />
            )}
          </div>

          {/* 可视化画布变更提案停靠卡片 */}
          {proposal && (
            <Card
              variant="subtle"
              padding="none"
              radius="md"
              className={`zf-studio-copilot-proposal ${!proposal.valid ? "is-invalid" : ""} ${
                proposal.applied ? "is-applied" : ""
              }`.trim()}
            >
              <button
                type="button"
                className="zf-studio-copilot-proposal-bar"
                onClick={() => setProposalExpanded((v) => !v)}
              >
                <span className="zf-copilot-diff-title">
                  {!proposal.valid ? (
                    <AlertTriangle size={13} style={{ color: "var(--zf-err)" }} />
                  ) : proposal.applied ? (
                    <Check size={13} style={{ color: "var(--zf-ok)" }} />
                  ) : (
                    <GitCompare size={13} style={{ color: "var(--zf-accent)" }} />
                  )}
                  <span>
                    {!proposal.valid
                      ? "草稿校验未通过"
                      : proposal.applied
                      ? "提案已应用到画布"
                      : "工作流变更提案"}
                  </span>
                </span>
                <span className="zf-copilot-diff-badges">
                  {proposal.valid && graphDiff && (
                    <>
                      {graphDiff.addedCount > 0 && <Badge variant="ok">+{graphDiff.addedCount}</Badge>}
                      {graphDiff.modifiedCount > 0 && <Badge variant="warn">~{graphDiff.modifiedCount}</Badge>}
                      {graphDiff.removedCount > 0 && <Badge variant="err">-{graphDiff.removedCount}</Badge>}
                    </>
                  )}
                  {proposalExpanded ? <ChevronDown size={13} /> : <ChevronUp size={13} />}
                </span>
              </button>

              {proposalExpanded && (
                <div className="zf-studio-copilot-proposal-body">
                  {!proposal.valid && proposal.error && (
                    <div className="zf-copilot-warning-item">
                      <AlertTriangle size={12} />
                      <span>{proposal.error}</span>
                    </div>
                  )}
                  {proposal.warnings.length > 0 && (
                    <div className="zf-copilot-warnings">
                      {proposal.warnings.map((w, i) => (
                        <div key={i} className="zf-copilot-warning-item">
                          <AlertTriangle size={12} />
                          <span>{w}</span>
                        </div>
                      ))}
                    </div>
                  )}
                  {graphDiff && graphDiff.nodes.length > 0 && (
                    <div className="zf-copilot-diff-list">
                      {graphDiff.nodes.map((nd) => (
                        <div key={`${nd.kind}-${nd.id}`} className={`zf-copilot-diff-node is-${nd.kind}`}>
                          <div className="zf-copilot-diff-node-head">
                            <span className="zf-copilot-diff-op">
                              {nd.kind === "added" ? <Plus size={12} /> : nd.kind === "removed" ? <Minus size={12} /> : "~"}
                            </span>
                            <strong>{nd.name}</strong>
                            <code className="zf-mono zf-studio-id-chip">{nd.id}</code>
                          </div>
                          {nd.details.length > 0 && (
                            <div className="zf-copilot-diff-node-details">
                              {nd.details.map((d, idx) => (
                                <span key={idx} className="zf-copilot-detail-tag">
                                  {d}
                                </span>
                              ))}
                            </div>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                  {graphDiff && graphDiff.edges.length > 0 && (
                    <div className="zf-copilot-edge-diffs">
                      {graphDiff.edges.slice(0, 8).map((ed) => (
                        <div key={`${ed.kind}-${ed.key}`} className={`zf-copilot-edge-item is-${ed.kind}`}>
                          <span className="zf-copilot-edge-sign">{ed.kind === "added" ? "+" : "-"}</span>
                          <code className="zf-mono">{ed.source}</code>
                          <ArrowRight size={11} />
                          <code className="zf-mono">{ed.target}</code>
                        </div>
                      ))}
                    </div>
                  )}

                  <div className="zf-copilot-yaml-toggle-row">
                    <Button variant="ghost" size="xs" onClick={() => setShowYamlPreview((v) => !v)}>
                      <Code2 size={12} />
                      {showYamlPreview ? "收起 YAML" : "查看 YAML"}
                    </Button>
                    <Badge variant="neutral" mono>
                      {proposal.engineUsed}
                    </Badge>
                  </div>
                  {showYamlPreview && (
                    <pre className="zf-copilot-yaml-pre zf-mono">{proposal.proposedYaml}</pre>
                  )}

                  <div className="zf-copilot-diff-footer">
                    <Button variant="ghost" size="xs" onClick={() => setProposal(null)}>
                      关闭提案
                    </Button>
                    {proposal.valid ? (
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={proposal.applied}
                        onClick={handleApplyProposal}
                      >
                        <Check size={13} /> {proposal.applied ? "已应用" : "应用到画布"}
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={isBusy}
                        onClick={() =>
                          void handleSend({
                            text: `刚才的 draft.workflow.yaml 静态校验失败，错误信息如下，请修正使其通过 zeroflow/v1 校验：\n${proposal.error ?? "未知错误"}`,
                            attachments: [],
                          })
                        }
                      >
                        <Wrench size={13} /> 让助手修复
                      </Button>
                    )}
                  </div>
                </div>
              )}
            </Card>
          )}

          {/* 底部输入区（与项目会话共用 ChatComposer） */}
          <div className="zf-studio-copilot-composer">
            <ChatComposer
              runtimeConfigs={runtimeConfigs}
              selectedRuntimeId={selectedRuntimeId}
              selectedModelId={selectedModelId}
              selectedEffort={selectedEffort}
              sharedSkills={sharedSkills}
              onSelectModel={(rt, model, eff) => {
                setSelectedRuntimeId(rt);
                setSelectedModelId(model);
                if (eff !== undefined) setSelectedEffort(eff);
              }}
              onSelectEffort={setSelectedEffort}
              onSend={handleSend}
              onClearSession={handleResetSession}
              onInterrupt={handleInterrupt}
              isBusy={isBusy}
              queuedMessages={queuedMessages}
              onQueueMessage={handleQueueMessage}
              onRemoveQueued={(id) =>
                setQueuedMessages((prev) => prev.filter((q) => q.id !== id))
              }
            />
          </div>
        </div>
      )}

      {/* 画布右下角悬浮智能体气泡 */}
      <button
        type="button"
        className={`zf-studio-copilot-fab ${open ? "is-open" : ""} ${isBusy ? "is-busy" : ""}`.trim()}
        title={open ? "收起编排助手" : "打开编排助手（在内置工作区中编辑画布）"}
        aria-label="编排助手"
        onClick={handleToggleBubble}
      >
        {isBusy ? (
          <Loader2 size={20} strokeWidth={1.8} className="zf-spin" />
        ) : open ? (
          <ChevronDown size={20} strokeWidth={1.8} />
        ) : (
          <Bot size={20} strokeWidth={1.8} />
        )}
        {hasUnreadProposal && !open && <span className="zf-studio-copilot-fab-dot" aria-hidden="true" />}
      </button>
    </>
  );
}
