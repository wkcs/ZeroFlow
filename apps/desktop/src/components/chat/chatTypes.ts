import type { TranscriptItemRecord } from "../../types";

export type ToolKind = "read" | "edit" | "command" | "dispatch" | "search";
export type ToolStatus = "running" | "done" | "error";

export interface ToolCallItem {
  id: string;
  kind: ToolKind;
  title: string;
  target?: string;
  status: ToolStatus;
  duration_ms?: number;
  diff_stat?: string;
  output?: string;
}

export interface ThinkingBlockData {
  duration_s?: number;
  content: string;
}

export interface AgentStreamDeltaPayload {
  flow_id: string;
  channel?: string;
  node_key: string;
  step_key: string | null;
  role: string;
  runtime_id: string;
  model_id?: string | null;
  call_id?: string | null;
  tool_name?: string | null;
  is_error?: boolean | null;
  content: string;
}

export interface LiveStreamingTurn {
  runtime_id: string;
  model_id: string | null;
  startedAt: number;
  thinking: string;
  thinkingStartedAt: number | null;
  thinkingDoneAt: number | null;
  tool_calls: ToolCallItem[];
  content: string;
  statusText: string | null;
  warnings: string[];
}

export function inferToolKind(name: string): ToolKind {
  const lower = name.toLowerCase();
  if (lower.includes("read") || lower.includes("view") || lower.includes("cat")) {
    return "read";
  }
  if (lower.includes("write") || lower.includes("edit") || lower.includes("patch")) {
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

export interface ChatAttachment {
  id: string;
  name: string;
  size: number;
  mime: string;
  previewUrl?: string;
  textPreview?: string;
}

export interface SlashCommandDef {
  command: string;
  label: string;
  description: string;
  insertsText?: boolean;
}

export interface ParsedTurn {
  id: number;
  role: "human" | "assistant";
  content: string;
  created_at: string;
  model_id: string | null;
  runtime_id: string | null;
  thinking?: ThinkingBlockData;
  tool_calls: ToolCallItem[];
  attachments: ChatAttachment[];
  slash_command?: string;
}

export const SLASH_COMMANDS: SlashCommandDef[] = [
  { command: "/status", label: "/status", description: "汇报当前工作流节点与阻塞状态" },
  { command: "/expand", label: "/expand", description: "展开当前就绪的 dynamic_dag 节点" },
  { command: "/dispatch", label: "/dispatch", description: "派发下一个就绪节点执行" },
  { command: "/rework", label: "/rework", description: "对当前选中节点触发局部返工" },
  { command: "/diff", label: "/diff", description: "切换至交付件面板查看变更 Diff" },
  { command: "/recover", label: "/recover", description: "扫描中断步骤与挂起审批" },
  { command: "/clear", label: "/clear", description: "清空输入框与已选附件" },
];

interface RawMetadata {
  thinking?: ThinkingBlockData;
  tool_calls?: ToolCallItem[];
  attachments?: ChatAttachment[];
  slash_command?: string;
  model_id?: string;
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
  let thinking = meta.thinking;
  const toolCalls: ToolCallItem[] = Array.isArray(meta.tool_calls) ? [...meta.tool_calls] : [];

  // Fallback parser when Rust backend emits [ToolCall] / [Thinking] / [Status] lines directly
  if (!thinking && toolCalls.length === 0 && body.includes("[")) {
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

  return {
    id: item.id,
    role: item.role === "human" ? "human" : "assistant",
    content: body,
    created_at: item.created_at,
    model_id: meta.model_id ?? item.model_id,
    runtime_id: item.runtime_id,
    thinking,
    tool_calls: toolCalls,
    attachments: Array.isArray(meta.attachments) ? meta.attachments : [],
    slash_command: meta.slash_command,
  };
}
