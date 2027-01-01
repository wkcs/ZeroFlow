import type { RuntimeSwitchMeta, TranscriptItemRecord } from "../../types";

export type ToolKind = "read" | "edit" | "command" | "dispatch" | "search";
export type ToolStatus = "running" | "done" | "error";

export interface ToolCallItem {
  id: string;
  kind: ToolKind;
  title: string;
  target?: string;
  /** 工具原始结构化参数（用于编辑类工具展开展示 Diff/写入内容） */
  input?: string;
  status: ToolStatus;
  duration_ms?: number;
  diff_stat?: string;
  output?: string;
}

export interface ThinkingBlockData {
  duration_s?: number;
  content: string;
}

export interface ChildNodeActivity {
  id: string;
  node_key: string;
  message: string;
  status: "running" | "done" | "error";
  updatedAt: number;
}

export interface QueuedFollowupItem {
  id: string;
  text: string;
  attachments: ChatAttachment[];
  createdAt: number;
}

export interface AgentStreamDeltaPayload {
  flow_id: string;
  session_scope?: string;
  channel?: string;
  node_key: string;
  role: string;
  runtime_id: string;
  model_id?: string | null;
  call_id?: string | null;
  tool_name?: string | null;
  tool_input?: string | null;
  is_error?: boolean | null;
  /** 归属的原生子代理 ID（携带此字段的高频流事件路由至独立子分片存储） */
  subagent_id?: string | null;
  content: string;
}

export interface PromptTrace {
  user_prompt: string;
  user_prompt_bytes?: number;
}

export type WorkEntryItem =
  | {
      kind: "thinking";
      id: string;
      content: string;
      duration_s?: number;
      startedAt?: number;
      doneAt?: number;
    }
  | {
      kind: "tool";
      id: string;
      tool: ToolCallItem;
      childStatus?: string;
    }
  | {
      kind: "text";
      id: string;
      content: string;
    }
  | {
      kind: "system";
      id: string;
      content: string;
      isError?: boolean;
      isDispatchBrief?: boolean;
      dispatchHeader?: string;
      promptTrace?: PromptTrace;
    }
  | {
      kind: "child_node";
      id: string;
      node_key: string;
      message: string;
      status: "running" | "done" | "error";
    }
  | {
      kind: "subagent";
      id: string;
      subagent_id: string;
      title: string;
      role_label?: string | null;
      model_id?: string | null;
      status: string;
      tool_calls_count?: number;
    };

export interface LiveStreamingTurn {
  runtime_id: string;
  model_id: string | null;
  startedAt: number;
  thinking: string;
  thinkingStartedAt: number | null;
  thinkingDoneAt: number | null;
  tool_calls: ToolCallItem[];
  child_nodes: ChildNodeActivity[];
  work_entries: WorkEntryItem[];
  content: string;
  statusText: string | null;
  warnings: string[];
}

export function inferToolKind(name: string): ToolKind {
  const lower = name.toLowerCase();
  if (lower.includes("read") || lower.includes("view") || lower.includes("cat")) {
    return "read";
  }
  if (
    lower.includes("write") ||
    lower.includes("edit") ||
    lower.includes("patch") ||
    lower.includes("file_change") ||
    lower.includes("filechange") ||
    lower.includes("notebookedit") ||
    lower.includes("create_file") ||
    lower.includes("delete_file") ||
    lower.includes("replace_file")
  ) {
    return "edit";
  }
  if (
    lower.includes("search") ||
    lower.includes("grep") ||
    lower.includes("glob") ||
    lower.includes("find")
  ) {
    return "search";
  }
  if (lower.includes("dispatch") || lower.includes("expand")) {
    return "dispatch";
  }
  return "command";
}

/**
 * 合并本地乐观用户消息与已落盘记录：发送后端会在回合进行期间先落盘用户消息并触发刷新，
 * 一旦真实记录（ID 大于发送时刻的锚点）到达，就不再渲染乐观消息，避免同一条消息重复显示。
 */
export function mergeOptimisticHumanMessage(
  persisted: TranscriptItemRecord[],
  optimistic: TranscriptItemRecord | null,
  anchorId: number
): TranscriptItemRecord[] {
  if (!optimistic) return persisted;
  const persistedHumanArrived = persisted.some(
    (m) => m.role === "human" && m.id > anchorId
  );
  return persistedHumanArrived ? persisted : [...persisted, optimistic];
}

/** 计算发送时刻已有记录的最大 ID，作为乐观消息去重锚点。 */
export function latestTranscriptId(items: TranscriptItemRecord[]): number {
  return items.reduce((maxId, m) => (m.id > maxId ? m.id : maxId), 0);
}

export interface ChatAttachment {
  id: string;
  name: string;
  size: number;
  mime: string;
  kind?: "image" | "text" | "file";
  relative_path?: string;
  width?: number;
  height?: number;
  thumbnail_data_url?: string;
  /** Client-only ephemeral preview/data for composer drafts, optimistic UI, and legacy fallback */
  previewUrl?: string;
  dataBase64?: string;
  textPreview?: string;
}

export function isImageAttachment(att: Pick<ChatAttachment, "mime" | "name" | "kind">): boolean {
  if (att.kind === "image") return true;
  if (att.mime && att.mime.toLowerCase().startsWith("image/")) return true;
  const ext = att.name.toLowerCase().split(".").pop() ?? "";
  return ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"].includes(ext);
}

export function formatAttachmentSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function getAttachmentExtLabel(att: Pick<ChatAttachment, "name" | "mime">): string {
  const base = att.name.trim();
  const dotIdx = base.lastIndexOf(".");
  if (dotIdx > 0 && dotIdx < base.length - 1) {
    return base.slice(dotIdx + 1).toUpperCase().slice(0, 6);
  }
  if (base.startsWith(".") && base.length > 1) {
    const rest = base.slice(1);
    const innerDot = rest.lastIndexOf(".");
    if (innerDot > 0 && innerDot < rest.length - 1) {
      return rest.slice(innerDot + 1).toUpperCase().slice(0, 6);
    }
    return rest.toUpperCase().slice(0, 6);
  }
  if (att.mime.includes("/")) {
    return att.mime.split("/")[1].replace(/^x-/, "").toUpperCase().slice(0, 6);
  }
  return "FILE";
}

function inferMimeFromFilename(name: string): string {
  const lower = name.toLowerCase();
  const ext = lower.includes(".") ? lower.split(".").pop() ?? "" : "";
  const map: Record<string, string> = {
    png: "image/png",
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    gif: "image/gif",
    webp: "image/webp",
    svg: "image/svg+xml",
    bmp: "image/bmp",
    pdf: "application/pdf",
    json: "application/json",
    jsonc: "application/json",
    md: "text/markdown",
    markdown: "text/markdown",
    txt: "text/plain",
    log: "text/plain",
    yaml: "application/yaml",
    yml: "application/yaml",
    toml: "application/toml",
    xml: "application/xml",
    csv: "text/csv",
    html: "text/html",
    css: "text/css",
    js: "text/javascript",
    ts: "text/typescript",
    tsx: "text/typescript",
    jsx: "text/javascript",
    rs: "text/plain",
    py: "text/plain",
    go: "text/plain",
  };
  return map[ext] ?? "application/octet-stream";
}

function extractLegacyHumanAttachments(
  itemId: number,
  raw: string
): { cleanText: string; attachments: ChatAttachment[] } | null {
  const prefixMatch = /^\[files:([^\]]+)\]\s*/.exec(raw);
  if (!prefixMatch) return null;

  const names = prefixMatch[1]
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  if (names.length === 0) return null;

  const afterPrefix = raw.slice(prefixMatch[0].length);
  const blockRegex = /\r?\n\r?\n--- ([^\r\n]+?) ---\r?\n/g;
  const markers: Array<{ name: string; start: number; contentStart: number }> = [];
  let match: RegExpExecArray | null;
  while ((match = blockRegex.exec(afterPrefix)) !== null) {
    const markerName = match[1].trim();
    if (names.includes(markerName)) {
      markers.push({
        name: markerName,
        start: match.index,
        contentStart: match.index + match[0].length,
      });
    }
  }

  const contentByName = new Map<string, string>();
  for (let i = 0; i < markers.length; i++) {
    const cur = markers[i];
    const nextStart = i + 1 < markers.length ? markers[i + 1].start : afterPrefix.length;
    contentByName.set(cur.name, afterPrefix.slice(cur.contentStart, nextStart));
  }

  const cleanText = (markers.length > 0 ? afterPrefix.slice(0, markers[0].start) : afterPrefix).trim();
  const attachments: ChatAttachment[] = names.map((name, idx) => {
    const textPreview = contentByName.get(name);
    const mime = inferMimeFromFilename(name);
    const isImg = mime.startsWith("image/");
    const size = textPreview ? new TextEncoder().encode(textPreview).length : 0;
    return {
      id: `legacy-att-${itemId}-${idx}`,
      name,
      size,
      mime,
      kind: isImg ? "image" : textPreview !== undefined ? "text" : "file",
      textPreview,
    };
  });

  return { cleanText, attachments };
}

export interface SlashCommandDef {
  command: string;
  label: string;
  description: string;
  insertsText?: boolean;
}

export interface ParsedTurn {
  id: number;
  role: "human" | "assistant" | "tool";
  content: string;
  created_at: string;
  model_id: string | null;
  runtime_id: string | null;
  duration_ms?: number;
  interrupted?: boolean;
  steered?: boolean;
  session_boundary?: boolean;
  runtime_switch?: RuntimeSwitchMeta;
  thinking?: ThinkingBlockData;
  tool_calls: ToolCallItem[];
  child_nodes: ChildNodeActivity[];
  work_entries: WorkEntryItem[];
  attachments: ChatAttachment[];
  slash_command?: string;
  prompt_trace?: PromptTrace;
}

export const SLASH_COMMANDS: SlashCommandDef[] = [
  { command: "/model", label: "/model", description: "打开模型选择器切换模型与思考等级" },
  { command: "/clear", label: "/clear", description: "开启全新运行时会话" },
  { command: "/status", label: "/status", description: "汇报当前工作流节点与阻塞状态" },
  { command: "/dispatch", label: "/dispatch", description: "立即推进并派发下一个就绪节点" },
  { command: "/diff", label: "/diff", description: "切换至交付件面板查看变更 Diff" },
  { command: "/recover", label: "/recover", description: "扫描中断节点与挂起审批" },
];

type RawWorkEntry =
  | { entry_kind: "thinking"; id?: string; content: string; duration_s?: number }
  | { entry_kind: "tool"; tool: ToolCallItem }
  | { entry_kind: "text"; id?: string; content: string }
  | { entry_kind: "system"; id?: string; content: string; is_error?: boolean }
  | {
      entry_kind: "subagent";
      id?: string;
      subagent_id: string;
      title: string;
      role_label?: string | null;
      model_id?: string | null;
      status: string;
      tool_calls_count?: number;
    };

interface RawMetadata {
  thinking?: ThinkingBlockData;
  tool_calls?: ToolCallItem[];
  child_nodes?: ChildNodeActivity[];
  work_entries?: RawWorkEntry[];
  attachments?: ChatAttachment[];
  slash_command?: string;
  session_boundary?: boolean;
  runtime_switch?: RuntimeSwitchMeta;
  model_id?: string;
  duration_ms?: number;
  interrupted?: boolean;
  steered?: boolean;
  is_error?: boolean;
  session_id?: string | null;
  woken_by_message?: string;
  woken_by_approval?: string;
  agent_message_id?: string;
  is_dispatch_brief?: boolean;
  dispatch_header?: string;
  raw_brief?: string;
  dispatch_run_id?: string;
  prompt_trace?: PromptTrace;
  approval_result?: boolean;
  approval_id?: string;
  approval_kind?: string;
  approval_title?: string;
  tool_name?: string;
  verdict?: unknown;
}

const LEGACY_SUBAGENT_WAKE_PREFIX_RE = /^\*\*唤醒[^\r\n]+\*\*\r?\n\r?\n/;
const LEGACY_APPROVAL_WAKE_RE =
  /^人类已完成审批单\s*`([^`]+)`\s*的回复，裁决结果如下：\r?\n```json\r?\n([\s\S]*?)\r?\n```\r?\n请基于以上人类答复继续完成当前任务。$/;

function inferApprovalToolName(verdictObj: Record<string, unknown> | null, kind?: string): string {
  if (kind === "permission") return "mcp__zeroflow-ui__zf_permission_request";
  if (kind === "artifact_review") return "mcp__zeroflow-ui__zf_review_request";
  if (kind === "plan_gate") return "zf dynamic expand";
  if (kind === "question") return "mcp__zeroflow-ui__zf_ask";
  const v = typeof verdictObj?.verdict === "string" ? verdictObj.verdict : "";
  if (v === "allow_once" || v === "allow_for_node" || v === "allow_for_flow" || v === "deny") {
    return "mcp__zeroflow-ui__zf_permission_request";
  }
  if (v === "approve" || v === "request_changes" || v === "comment") {
    return "mcp__zeroflow-ui__zf_review_request";
  }
  return "mcp__zeroflow-ui__zf_ask";
}

function extractLegacyApprovalResult(item: TranscriptItemRecord): ToolCallItem | null {
  if (item.role !== "human" && item.role !== "system") return null;
  let text = (item.content ?? "").trim();
  if (item.role === "system") {
    text = text.replace(LEGACY_SUBAGENT_WAKE_PREFIX_RE, "").trim();
  }
  const match = LEGACY_APPROVAL_WAKE_RE.exec(text);
  if (!match) return null;
  const approvalId = match[1].trim();
  const verdictRaw = match[2].trim();
  let parsedVerdict: Record<string, unknown> | null = null;
  try {
    const val = JSON.parse(verdictRaw);
    if (val && typeof val === "object" && !Array.isArray(val)) {
      parsedVerdict = val as Record<string, unknown>;
    }
  } catch {
    parsedVerdict = null;
  }
  const toolName = inferApprovalToolName(parsedVerdict);
  const output = parsedVerdict
    ? JSON.stringify(
        {
          status: "approved",
          approval_id: approvalId,
          verdict: parsedVerdict,
        },
        null,
        2
      )
    : verdictRaw;
  return {
    id: approvalId || `apr-${item.id}`,
    kind: inferToolKind(toolName),
    title: toolName,
    target: JSON.stringify({ approval_id: approvalId }),
    status: "done",
    output,
  };
}

export function parseTranscriptItem(item: TranscriptItemRecord): ParsedTurn {
  let meta: RawMetadata = {};
  if (item.metadata_json && item.metadata_json !== "{}") {
    try {
      meta = JSON.parse(item.metadata_json) as RawMetadata;
    } catch {
      meta = {};
    }
  }

  let body = item.content ?? "";
  let parsedAttachments: ChatAttachment[] = Array.isArray(meta.attachments)
    ? meta.attachments
    : [];

  // 兼容历史会话：旧版审批超窗唤醒曾以 human / system 文本落盘，统一还原为工具消息呈现
  if (!meta.approval_result && parsedAttachments.length === 0) {
    const legacyApprovalTool = extractLegacyApprovalResult(item);
    if (legacyApprovalTool) {
      return {
        id: item.id,
        role: "tool",
        content: "",
        created_at: item.created_at,
        model_id: meta.model_id ?? item.model_id,
        runtime_id: item.runtime_id,
        duration_ms: meta.duration_ms,
        interrupted: false,
        steered: false,
        session_boundary: false,
        tool_calls: [legacyApprovalTool],
        child_nodes: [],
        work_entries: [{ kind: "tool", id: legacyApprovalTool.id, tool: legacyApprovalTool }],
        attachments: [],
      };
    }
  }

  if (item.role === "human" && parsedAttachments.length === 0 && body.startsWith("[files:")) {
    const legacy = extractLegacyHumanAttachments(item.id, body);
    if (legacy) {
      body = legacy.cleanText;
      parsedAttachments = legacy.attachments;
    }
  }

  const isToolMessage =
    item.role === "tool_result" || item.role === "tool" || Boolean(meta.approval_result);

  let thinking = meta.thinking;
  const toolCalls: ToolCallItem[] = Array.isArray(meta.tool_calls) ? [...meta.tool_calls] : [];

  // Fallback parser when Rust backend emits [ToolCall] / [Thinking] / [Status] lines directly
  if (
    !isToolMessage &&
    item.role !== "human" &&
    !thinking &&
    toolCalls.length === 0 &&
    body.includes("[")
  ) {
    const lines = body.split("\n");
    const keptLines: string[] = [];
    const thinkLines: string[] = [];

    lines.forEach((line, idx) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("[Thinking]")) {
        thinkLines.push(trimmed.replace(/^\[Thinking\]\s*/, ""));
      } else if (trimmed.startsWith("[ToolCall]")) {
        const rest = trimmed.replace(/^\[ToolCall\]\s*/, "");
        const spaceIdx = rest.indexOf(" ");
        const verb = spaceIdx > 0 ? rest.slice(0, spaceIdx) : "call";
        const target = spaceIdx > 0 ? rest.slice(spaceIdx + 1) : rest;
        const kind: ToolKind =
          verb.includes("read")
            ? "read"
            : verb.includes("write") || verb.includes("edit")
            ? "edit"
            : verb.includes("search") || verb.includes("grep")
            ? "search"
            : verb.includes("dispatch")
            ? "dispatch"
            : "command";
        toolCalls.push({
          id: `tc-${item.id}-${idx}`,
          kind,
          title: verb,
          target,
          status: "done",
        });
      } else if (trimmed.startsWith("[Status]")) {
        keptLines.push(trimmed.replace(/^\[Status\]\s*/, ""));
      } else {
        keptLines.push(line);
      }
    });

    if (thinkLines.length > 0) {
      thinking = { content: thinkLines.join("\n") };
    }
    body = keptLines.join("\n").trim();
  }

  const childNodes = Array.isArray(meta.child_nodes) ? meta.child_nodes : [];
  let workEntries: WorkEntryItem[] = [];
  if (Array.isArray(meta.work_entries) && meta.work_entries.length > 0) {
    workEntries = meta.work_entries.map((entry, idx): WorkEntryItem => {
      if (entry.entry_kind === "thinking") {
        return {
          kind: "thinking",
          id: entry.id ?? `th-${item.id}-${idx}`,
          content: entry.content ?? "",
          duration_s: entry.duration_s,
        };
      }
      if (entry.entry_kind === "text") {
        return {
          kind: "text",
          id: entry.id ?? `txt-${item.id}-${idx}`,
          content: entry.content ?? "",
        };
      }
      if (entry.entry_kind === "system") {
        return {
          kind: "system",
          id: entry.id ?? `sys-${item.id}-${idx}`,
          content: entry.content ?? "",
          isError: Boolean(entry.is_error),
        };
      }
      if (entry.entry_kind === "subagent") {
        return {
          kind: "subagent",
          id: entry.id ?? `sub-${entry.subagent_id}`,
          subagent_id: entry.subagent_id,
          title: entry.title,
          role_label: entry.role_label ?? null,
          model_id: entry.model_id ?? null,
          status: entry.status,
          tool_calls_count: entry.tool_calls_count ?? 0,
        };
      }
      return {
        kind: "tool",
        id: entry.tool.id ?? `tc-${item.id}-${idx}`,
        tool: {
          id: entry.tool.id ?? `tc-${item.id}-${idx}`,
          kind: inferToolKind(entry.tool.title ?? entry.tool.kind ?? ""),
          title: entry.tool.title ?? "tool",
          target: entry.tool.target,
          input: entry.tool.input,
          status: entry.tool.status ?? "done",
          duration_ms: entry.tool.duration_ms,
          diff_stat: entry.tool.diff_stat,
          output: entry.tool.output,
        },
      };
    });
    // 兼容旧版仅存 thinking/tool 而未将文本编入 work_entries 的历史记录
    if (
      !isToolMessage &&
      item.role !== "human" &&
      body.trim() &&
      !workEntries.some((e) => e.kind === "text" && e.content.trim().length > 0) &&
      !workEntries.some((e) => e.kind === "system" && e.content.trim().length > 0)
    ) {
      // 兼容旧版以 assistant 落盘但标记了 is_error 的失败记录
      workEntries.push(
        meta.is_error
          ? {
              kind: "system",
              id: `sys-${item.id}-tail`,
              content: body.trim(),
              isError: true,
            }
          : {
              kind: "text",
              id: `txt-${item.id}-tail`,
              content: body,
            }
      );
    }
  } else if (isToolMessage) {
    if (toolCalls.length > 0) {
      for (const tc of toolCalls) {
        workEntries.push({ kind: "tool", id: tc.id, tool: tc });
      }
    } else {
      const fallbackTitle =
        meta.tool_name ||
        inferApprovalToolName(
          meta.verdict && typeof meta.verdict === "object"
            ? (meta.verdict as Record<string, unknown>)
            : null,
          meta.approval_kind
        );
      const fallbackTarget =
        meta.approval_id || meta.approval_title
          ? JSON.stringify({
              ...(meta.approval_id ? { approval_id: meta.approval_id } : {}),
              ...(meta.approval_title ? { title: meta.approval_title } : {}),
            })
          : undefined;
      const fallbackTool: ToolCallItem = {
        id: meta.approval_id ?? `tc-${item.id}`,
        kind: inferToolKind(fallbackTitle),
        title: fallbackTitle,
        target: fallbackTarget,
        status: meta.is_error ? "error" : "done",
        output: body.trim() || undefined,
      };
      toolCalls.push(fallbackTool);
      workEntries.push({ kind: "tool", id: fallbackTool.id, tool: fallbackTool });
    }
  } else if (item.role === "system") {
    if (body.trim() || meta.prompt_trace) {
      const trimmedBody = body.trim();
      workEntries.push({
        kind: "system",
        id: `sys-${item.id}`,
        content: trimmedBody,
        isError:
          Boolean(meta.is_error) ||
          /^(调用失败|执行失败|推理失败|编排助手调用失败|Bot 推理超时|Error:|Failed:)/i.test(
            trimmedBody
          ),
        isDispatchBrief: Boolean(meta.is_dispatch_brief),
        dispatchHeader: meta.dispatch_header,
        promptTrace: meta.prompt_trace,
      });
    }
  } else {
    if (thinking && thinking.content.trim()) {
      workEntries.push({
        kind: "thinking",
        id: `th-${item.id}-0`,
        content: thinking.content,
        duration_s: thinking.duration_s,
      });
    }
    for (const tc of toolCalls) {
      workEntries.push({ kind: "tool", id: tc.id, tool: tc });
    }
    for (const cn of childNodes) {
      workEntries.push({
        kind: "child_node",
        id: cn.id,
        node_key: cn.node_key,
        message: cn.message,
        status: cn.status,
      });
    }
    if (item.role !== "human" && body.trim()) {
      // 兼容旧版以 assistant 落盘但 metadata.is_error 为 true 的报错记录，统一作为错误卡片渲染
      if (meta.is_error) {
        workEntries.push({
          kind: "system",
          id: `sys-${item.id}`,
          content: body.trim(),
          isError: true,
        });
      } else {
        workEntries.push({
          kind: "text",
          id: `txt-${item.id}`,
          content: body,
        });
      }
    }
  }

  const textEntries = workEntries
    .filter((e): e is Extract<WorkEntryItem, { kind: "text" }> => e.kind === "text")
    .map((e) => e.content.trim())
    .filter(Boolean);
  const fullContent = isToolMessage
    ? ""
    : item.role === "human"
    ? body
    : textEntries.length > 0
    ? textEntries.join("\n\n")
    : body;

  return {
    id: item.id,
    role: isToolMessage ? "tool" : item.role === "human" ? "human" : "assistant",
    content: fullContent,
    created_at: item.created_at,
    model_id: meta.model_id ?? item.model_id,
    runtime_id: item.runtime_id,
    duration_ms: meta.duration_ms,
    interrupted: meta.interrupted,
    steered: meta.steered,
    session_boundary: Boolean(meta.session_boundary),
    // 跨运行时切换分割线独立透传，绝不误标为 session_boundary
    runtime_switch:
      meta.runtime_switch && typeof meta.runtime_switch === "object"
        ? meta.runtime_switch
        : undefined,
    thinking,
    tool_calls: toolCalls,
    child_nodes: childNodes,
    work_entries: workEntries,
    attachments: parsedAttachments,
    slash_command: meta.slash_command,
    prompt_trace: meta.prompt_trace,
  };
}

function parseRawToolCall(item: TranscriptItemRecord): ToolCallItem {
  const raw = item.content ?? "";
  const colonIdx = raw.indexOf(":");
  let callId = `tc-${item.id}`;
  let spec = raw.trim();
  if (colonIdx > 0) {
    callId = raw.slice(0, colonIdx).trim() || callId;
    spec = raw.slice(colonIdx + 1).trim();
  }
  const specColonIdx = spec.indexOf(":");
  const specSpaceIdx = spec.indexOf(" ");
  let title = spec || "tool";
  let rawRest: string | undefined;
  if (specColonIdx > 0) {
    title = spec.slice(0, specColonIdx).trim();
    rawRest = spec.slice(specColonIdx + 1).trim() || undefined;
  } else if (specSpaceIdx > 0) {
    title = spec.slice(0, specSpaceIdx).trim();
    rawRest = spec.slice(specSpaceIdx + 1).trim() || undefined;
  }
  let target = rawRest;
  let input: string | undefined;
  if (rawRest && rawRest.startsWith("{")) {
    input = rawRest;
    try {
      const parsed = JSON.parse(rawRest) as Record<string, unknown>;
      for (const key of [
        "file_path",
        "filePath",
        "notebook_path",
        "path",
        "command",
        "cmd",
        "script",
        "pattern",
        "query",
        "url",
        "skill",
      ]) {
        const val = parsed[key];
        if (typeof val === "string" && val.trim()) {
          target = val.trim();
          break;
        }
      }
      if (target === rawRest && Array.isArray(parsed.changes) && parsed.changes.length > 0) {
        const first = parsed.changes[0] as Record<string, unknown> | undefined;
        if (first && typeof first.path === "string" && first.path.trim()) {
          target = first.path.trim();
        }
      }
    } catch {
      // 保留原始字符串，避免非法 JSON 导致解析中断
    }
  }
  return {
    id: callId,
    kind: inferToolKind(title),
    title,
    target,
    input,
    status: "done",
  };
}

function applyRawToolResult(toolCalls: ToolCallItem[], item: TranscriptItemRecord): void {
  const raw = item.content ?? "";
  const match = raw.match(/^([^\s]+)\s+\(err=(true|false)\):\s*([\s\S]*)$/);
  if (!match) return;
  const [, cid, errStr, output] = match;
  const isError = errStr === "true";
  const target = [...toolCalls].reverse().find((tc) => tc.id === cid) ?? toolCalls[toolCalls.length - 1];
  if (!target) return;
  target.status = isError ? "error" : "done";
  if (output.trim()) {
    target.output = output.trim();
  }
}

function hasStructuredTurnMetadata(item: TranscriptItemRecord): boolean {
  // 编排主对话通道每条记录本身就是独立回合（human / system 通知 / assistant 完整回合），禁止跨回合合并
  if (item.channel === "orchestrator") return true;
  if (!item.metadata_json || item.metadata_json === "{}") return false;
  try {
    const meta = JSON.parse(item.metadata_json) as RawMetadata;
    return Boolean(
      meta.thinking ||
        (Array.isArray(meta.work_entries) && meta.work_entries.length > 0) ||
        (Array.isArray(meta.tool_calls) && meta.tool_calls.length > 0) ||
        (Array.isArray(meta.attachments) && meta.attachments.length > 0) ||
        meta.slash_command ||
        meta.duration_ms != null ||
        meta.is_dispatch_brief ||
        Boolean(meta.approval_result) ||
        Boolean(meta.agent_message_id) ||
        Boolean(meta.is_error) ||
        Boolean(meta.prompt_trace) ||
        Boolean(meta.session_boundary) ||
        Boolean(meta.runtime_switch)
    );
  } catch {
    return false;
  }
}

export function groupTranscriptItems(items: TranscriptItemRecord[]): ParsedTurn[] {
  const turns: ParsedTurn[] = [];
  let activeGroupKey: string | null = null;
  let activeTurn: ParsedTurn | null = null;

  const flushActive = () => {
    if (activeTurn) {
      activeTurn.content = activeTurn.content.trim();
      turns.push(activeTurn);
      activeTurn = null;
      activeGroupKey = null;
    }
  };

  for (const item of items) {
    if (item.role === "human" || hasStructuredTurnMetadata(item)) {
      flushActive();
      turns.push(parseTranscriptItem(item));
      continue;
    }

    const groupKey = `${item.channel}|${item.node_key ?? ""}|${item.attempt}`;
    if (!activeTurn || activeGroupKey !== groupKey) {
      flushActive();
      activeGroupKey = groupKey;
      activeTurn = {
        id: item.id,
        role: "assistant",
        content: "",
        created_at: item.created_at,
        model_id: item.model_id,
        runtime_id: item.runtime_id,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        attachments: [],
      };
    }

    switch (item.role) {
      case "thinking": {
        const chunk = item.content ?? "";
        if (chunk) {
          activeTurn.thinking = {
            content: `${activeTurn.thinking?.content ?? ""}${chunk}`,
          };
          const lastEntry = activeTurn.work_entries[activeTurn.work_entries.length - 1];
          if (lastEntry && lastEntry.kind === "thinking") {
            lastEntry.content += chunk;
          } else {
            activeTurn.work_entries.push({
              kind: "thinking",
              id: `th-${item.id}`,
              content: chunk,
            });
          }
        }
        break;
      }
      case "tool_call": {
        const tc = parseRawToolCall(item);
        activeTurn.tool_calls.push(tc);
        activeTurn.work_entries.push({ kind: "tool", id: tc.id, tool: tc });
        break;
      }
      case "tool_result": {
        applyRawToolResult(activeTurn.tool_calls, item);
        break;
      }
      case "system": {
        const msg = (item.content ?? "").trim();
        if (msg) {
          let isErr = false;
          if (item.metadata_json && item.metadata_json !== "{}") {
            try {
              const m = JSON.parse(item.metadata_json) as RawMetadata;
              isErr = Boolean(m.is_error);
            } catch {
              isErr = false;
            }
          }
          activeTurn.work_entries.push({
            kind: "system",
            id: `sys-${item.id}`,
            content: msg,
            isError: isErr,
          });
        }
        break;
      }
      case "assistant":
      default: {
        const parsed = parseTranscriptItem(item);
        if (parsed.thinking?.content) {
          activeTurn.thinking = {
            content: `${activeTurn.thinking?.content ?? ""}${parsed.thinking.content}`,
          };
          const lastEntry = activeTurn.work_entries[activeTurn.work_entries.length - 1];
          if (lastEntry && lastEntry.kind === "thinking") {
            lastEntry.content += parsed.thinking.content;
          } else {
            activeTurn.work_entries.push({
              kind: "thinking",
              id: `th-${item.id}`,
              content: parsed.thinking.content,
            });
          }
        }
        if (parsed.tool_calls.length > 0) {
          activeTurn.tool_calls.push(...parsed.tool_calls);
          for (const tc of parsed.tool_calls) {
            activeTurn.work_entries.push({ kind: "tool", id: tc.id, tool: tc });
          }
        }
        if (parsed.content) {
          const lastEntry = activeTurn.work_entries[activeTurn.work_entries.length - 1];
          if (lastEntry && lastEntry.kind === "text") {
            lastEntry.content += parsed.content;
          } else {
            activeTurn.work_entries.push({
              kind: "text",
              id: `txt-${item.id}`,
              content: parsed.content,
            });
          }
          activeTurn.content = activeTurn.content
            ? `${activeTurn.content}\n\n${parsed.content}`
            : parsed.content;
        }
        break;
      }
    }
  }

  flushActive();
  return turns;
}

/**
 * 从当前会话纪元（最新 `session_boundary` 之后）的消息记录中，推导最近一次活跃的运行时 ID。
 * 仅依据 `assistant` 与 `runtime_switch` 记录判断，用于前端检测下一次发送是否将发生跨运行时切换。
 */
export function deriveLastActiveRuntimeId(items: TranscriptItemRecord[]): string | null {
  let start = 0;
  for (let i = items.length - 1; i >= 0; i--) {
    try {
      const meta = items[i].metadata_json ? JSON.parse(items[i].metadata_json) : null;
      if (meta && meta.session_boundary === true) {
        start = i + 1;
        break;
      }
    } catch {
      // 忽略损坏的 metadata JSON
    }
  }
  for (let i = items.length - 1; i >= start; i--) {
    const it = items[i];
    if (it.role === "assistant" && it.runtime_id && it.runtime_id.trim()) {
      return it.runtime_id.trim();
    }
    try {
      const meta = it.metadata_json ? JSON.parse(it.metadata_json) : null;
      const toRt = meta?.runtime_switch?.to_runtime;
      if (typeof toRt === "string" && toRt.trim()) {
        return toRt.trim();
      }
    } catch {
      // 忽略损坏的 metadata JSON
    }
  }
  return null;
}
