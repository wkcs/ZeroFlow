import {
  groupTranscriptItems,
  type ChatAttachment,
  type LiveStreamingTurn,
  type ParsedTurn,
  type PromptTrace,
  type ToolCallItem,
  type WorkEntryItem,
} from "./chatTypes";
import type { RuntimeSwitchMeta, TranscriptItemRecord } from "../../types";

export interface WorkSummary {
  entries: WorkEntryItem[];
  warnings: string[];
  totalEntries: number;
  hasWork: boolean;
  hasProcessSteps: boolean;
  isSystemOnly: boolean;
}

export interface TimelineTurn {
  key: string;
  id: number;
  role: "human" | "assistant" | "tool";
  content: string;
  created_at: string;
  streaming: boolean;
  interrupted: boolean;
  steered: boolean;
  session_boundary?: boolean;
  runtime_switch?: RuntimeSwitchMeta;
  duration_ms?: number;
  startedAt?: number;
  statusText?: string | null;
  attachments: ChatAttachment[];
  prompt_trace?: PromptTrace;
  work: WorkSummary;
}

export type ActionIconKind = "search" | "read" | "command" | "edit" | "dispatch" | "tool";

export interface FormattedAction {
  iconKind: ActionIconKind;
  label: string;
  detail?: string;
}

export function formatWorkDurationZh(ms?: number): string {
  if (ms === undefined || ms === null || Number.isNaN(ms)) return "";
  if (ms < 1000) return `${Math.max(1, Math.round(ms))} 毫秒`;
  const totalSec = Math.floor(ms / 1000);
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  if (mins === 0) return `${totalSec} 秒`;
  if (secs === 0) return `${mins} 分`;
  return `${mins} 分 ${secs} 秒`;
}

function shortenPath(raw?: string): string {
  if (!raw) return "";
  const clean = raw.replace(/^["']|["']$/g, "").trim();
  const normalized = clean.replace(/\\/g, "/");
  const parts = normalized.split("/").filter(Boolean);
  if (parts.length <= 3) return parts.join("/");
  return parts.slice(-3).join("/");
}

function parseJsonObject(raw?: string): Record<string, unknown> | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{")) return null;
  try {
    return JSON.parse(trimmed) as Record<string, unknown>;
  } catch {
    return null;
  }
}

function parseApprovalOutputObject(output?: string): Record<string, unknown> | null {
  if (!output) return null;
  const trimmed = output.trim();
  const direct = parseJsonObject(trimmed);
  if (direct) return direct;
  if (trimmed.startsWith("[")) {
    try {
      const arr = JSON.parse(trimmed);
      if (Array.isArray(arr)) {
        for (const item of arr) {
          if (item && typeof item === "object" && typeof item.text === "string") {
            const inner = parseJsonObject(item.text);
            if (inner) return inner;
          }
        }
      }
    } catch {
      return null;
    }
  }
  return null;
}

function isSuspendedApprovalOutput(output?: string): boolean {
  if (!output) return false;
  if (output.includes("suspended_waiting_human")) return true;
  const parsed = parseApprovalOutputObject(output);
  return parsed?.status === "suspended";
}

function summarizeApprovalVerdict(output?: string): string {
  const parsed = parseApprovalOutputObject(output);
  if (!parsed) return "";
  const verdictObj =
    parsed.verdict && typeof parsed.verdict === "object" && !Array.isArray(parsed.verdict)
      ? (parsed.verdict as Record<string, unknown>)
      : typeof parsed.verdict === "string"
        ? parsed
        : null;
  if (!verdictObj || typeof verdictObj.verdict !== "string") return "";

  switch (verdictObj.verdict) {
    case "answered": {
      const answers = verdictObj.answers;
      if (answers && typeof answers === "object" && !Array.isArray(answers)) {
        const entries = Object.entries(answers as Record<string, unknown>)
          .map(([key, val]) => {
            const valStr = Array.isArray(val)
              ? val.map(String).join("、")
              : typeof val === "boolean"
                ? val
                  ? "是"
                  : "否"
                : val == null
                  ? ""
                  : String(val).trim();
            return { key, val: valStr };
          })
          .filter((e) => e.val.length > 0);
        if (entries.length === 1) return entries[0].val;
        if (entries.length > 1) return entries.map((e) => `${e.key}: ${e.val}`).join("；");
      }
      return "已回答";
    }
    case "dismissed": {
      const reason =
        typeof verdictObj.reason === "string" && verdictObj.reason.trim()
          ? verdictObj.reason.trim()
          : "";
      return reason && reason !== "用户跳过" ? `已跳过（${reason}）` : "已跳过";
    }
    case "allow_once":
      return "允许本次";
    case "allow_for_node":
      return "本节点允许";
    case "allow_for_flow":
      return "本工作流允许";
    case "deny": {
      const reason =
        typeof verdictObj.reason === "string" && verdictObj.reason.trim()
          ? verdictObj.reason.trim()
          : "";
      return reason ? `已拒绝（${reason}）` : "已拒绝";
    }
    case "approve": {
      const summary =
        typeof verdictObj.summary === "string" && verdictObj.summary.trim()
          ? verdictObj.summary.trim()
          : "";
      return summary ? `已通过（${summary}）` : "已通过";
    }
    case "request_changes": {
      const summary =
        typeof verdictObj.summary === "string" && verdictObj.summary.trim()
          ? verdictObj.summary.trim()
          : "";
      return summary ? `打回修改（${summary}）` : "打回修改";
    }
    case "comment": {
      const summary =
        typeof verdictObj.summary === "string" && verdictObj.summary.trim()
          ? verdictObj.summary.trim()
          : "";
      return summary ? `已批注（${summary}）` : "已批注";
    }
    default:
      return "";
  }
}

export function normalizeThinkingMarkdown(raw: string): string {
  // Fix occasional boundary glues like "Reading files directly我正准备..." or "**Title**正文"
  return raw
    .replace(/([A-Za-z0-9.,:;!?])([\u4e00-\u9fff])/g, "$1\n\n$2")
    .trim();
}

export function extractThinkingPreview(raw: string): string {
  const cleaned = normalizeThinkingMarkdown(raw)
    .replace(/^#{1,6}\s+/gm, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
  if (cleaned.length <= 96) return cleaned;
  return `${cleaned.slice(0, 96)}...`;
}

export function formatActionRow(tool: ToolCallItem, childStatus?: string): FormattedAction {
  const title = (tool.title || "").trim();
  const lower = title.toLowerCase();
  const rawTarget = (tool.target || "").trim();
  const jsonArgs = parseJsonObject(rawTarget);

  const zfFn = lower.startsWith("mcp__zeroflow-ui__")
    ? lower.replace("mcp__zeroflow-ui__", "")
    : lower.startsWith("mcp__zeroflow-core__")
      ? lower.replace("mcp__zeroflow-core__", "")
      : lower.startsWith("zf_")
        ? lower
        : null;

  if (zfFn) {
    const fn = zfFn;
    const targetNode =
      (typeof jsonArgs?.target === "string" && jsonArgs.target) ||
      (typeof jsonArgs?.target_node === "string" && jsonArgs.target_node) ||
      (typeof jsonArgs?.node === "string" && jsonArgs.node) ||
      (typeof jsonArgs?.node_key === "string" && jsonArgs.node_key) ||
      "";
    switch (fn) {
      case "zf_context":
        return {
          iconKind: "search",
          label: `已获取节点上下文 ${targetNode}`.trim(),
          detail: rawTarget,
        };
      case "zf_flow_status":
        return { iconKind: "search", label: "已查询工作流状态", detail: rawTarget };
      case "zf_flow_note":
        return {
          iconKind: "edit",
          label: "已追加编排备注",
          detail: typeof jsonArgs?.append === "string" ? jsonArgs.append : rawTarget,
        };
      case "zf_flow_archive":
        return { iconKind: "dispatch", label: "已打包归档工作流", detail: rawTarget };
      case "zf_dispatch": {
        const action = typeof jsonArgs?.action === "string" ? jsonArgs.action : "run";
        const running = tool.status === "running";
        const suffix = childStatus ? `（${childStatus}）` : "";
        if (action === "resume") {
          return {
            iconKind: "dispatch",
            label: `${running ? "正在异步唤醒节点" : "已异步唤醒节点"} ${targetNode || "task"}${suffix}`,
            detail: typeof jsonArgs?.message === "string" ? jsonArgs.message : rawTarget,
          };
        }
        if (action === "cancel") {
          return {
            iconKind: "dispatch",
            label: `已中止节点 ${targetNode || "task"}`,
            detail: rawTarget,
          };
        }
        return {
          iconKind: "dispatch",
          label: `${running ? "正在异步派发节点" : "已异步派发节点"} ${targetNode || "task"}${suffix}`,
          detail: typeof jsonArgs?.brief === "string" ? jsonArgs.brief : rawTarget,
        };
      }
      case "zf_node_rework":
        return {
          iconKind: "dispatch",
          label: `已触发节点返工 ${targetNode}`.trim(),
          detail: typeof jsonArgs?.reason === "string" ? jsonArgs.reason : rawTarget,
        };
      case "zf_node_report":
        return {
          iconKind: "dispatch",
          label: `已上报节点完成（出口: ${typeof jsonArgs?.output === "string" ? jsonArgs.output : "next"}）`,
          detail: typeof jsonArgs?.summary === "string" ? jsonArgs.summary : rawTarget,
        };
      case "zf_node_block":
        return {
          iconKind: "dispatch",
          label: "已上报节点阻断",
          detail: typeof jsonArgs?.reason === "string" ? jsonArgs.reason : rawTarget,
        };
      case "zf_dynamic_expand":
        return { iconKind: "dispatch", label: `已展开动态节点 ${targetNode}`.trim(), detail: rawTarget };
      case "zf_node_complete":
        return {
          iconKind: "dispatch",
          label: `${tool.status === "running" ? "等待评审/提交节点" : "已完成节点"} ${targetNode}`.trim(),
          detail: rawTarget,
        };
      case "zf_graph_patch":
        return { iconKind: "edit", label: "已提交受控图补丁", detail: rawTarget };
      case "zf_artifact_register":
        return {
          iconKind: "edit",
          label: `已登记交付件 ${typeof jsonArgs?.name === "string" ? jsonArgs.name : ""}`.trim(),
          detail: rawTarget,
        };
      case "zf_artifact_read": {
        const mode = typeof jsonArgs?.mode === "string" ? jsonArgs.mode : "list";
        const modeLabel =
          mode === "list"
            ? "已列出交付件清单"
            : mode === "diff"
              ? `已对比交付件 Diff ${targetNode}`.trim()
              : `已读取交付件(${mode}) ${targetNode}`.trim();
        return { iconKind: mode === "list" ? "search" : "read", label: modeLabel, detail: rawTarget };
      }
      case "zf_ask": {
        const titlePart =
          typeof jsonArgs?.title === "string" && jsonArgs.title.trim()
            ? ` · ${jsonArgs.title.trim()}`
            : "";
        if (tool.status === "running") {
          return { iconKind: "tool", label: `等待人工回答${titlePart}`, detail: rawTarget };
        }
        if (isSuspendedApprovalOutput(tool.output)) {
          return {
            iconKind: "tool",
            label: `已挂起等待人工回答${titlePart}`,
            detail: rawTarget,
          };
        }
        const verdictSummary = summarizeApprovalVerdict(tool.output);
        return {
          iconKind: "tool",
          label: `已完成人工确认${titlePart}${verdictSummary ? `：${verdictSummary}` : ""}`,
          detail: rawTarget,
        };
      }
      case "zf_permission_request": {
        const titlePart =
          typeof jsonArgs?.title === "string" && jsonArgs.title.trim()
            ? ` · ${jsonArgs.title.trim()}`
            : "";
        if (tool.status === "running") {
          return { iconKind: "tool", label: `等待权限审批${titlePart}`, detail: rawTarget };
        }
        if (isSuspendedApprovalOutput(tool.output)) {
          return {
            iconKind: "tool",
            label: `已挂起等待权限审批${titlePart}`,
            detail: rawTarget,
          };
        }
        const verdictSummary = summarizeApprovalVerdict(tool.output);
        return {
          iconKind: "tool",
          label: `已完成权限审批${titlePart}${verdictSummary ? `：${verdictSummary}` : ""}`,
          detail: rawTarget,
        };
      }
      // 历史会话兼容回显
      case "zf_flow_init":
        return { iconKind: "dispatch", label: "已初始化工作流状态与 README.md", detail: rawTarget };
      case "zf_node_info":
        return { iconKind: "search", label: `已查询节点详情 ${targetNode}`.trim(), detail: rawTarget };
      case "zf_dispatch_run": {
        const running = tool.status === "running";
        const suffix = childStatus ? `（${childStatus}）` : "";
        return {
          iconKind: "dispatch",
          label: `${running ? "正在异步派发节点" : "已异步派发节点"} ${targetNode || "task"}${suffix}`,
          detail: typeof jsonArgs?.brief === "string" ? jsonArgs.brief : rawTarget,
        };
      }
      case "zf_node_resume":
        return {
          iconKind: "dispatch",
          label: `${tool.status === "running" ? "正在异步唤醒节点" : "已异步唤醒节点"} ${targetNode}`,
          detail: rawTarget,
        };
      case "zf_node_send":
        return {
          iconKind: "dispatch",
          label: `已向节点 ${targetNode} 发送消息`,
          detail: typeof jsonArgs?.message === "string" ? jsonArgs.message : rawTarget,
        };
      case "zf_agent_send": {
        const toSess =
          (typeof jsonArgs?.to_session === "string" && jsonArgs.to_session) ||
          (typeof jsonArgs?.to === "string" && jsonArgs.to) ||
          "";
        return {
          iconKind: "dispatch",
          label: `已向会话 ${toSess || "agent"} 发送消息`,
          detail: typeof jsonArgs?.message === "string" ? jsonArgs.message : rawTarget,
        };
      }
      case "zf_dynamic_split":
        return { iconKind: "dispatch", label: `已动态拆分节点 ${targetNode}`, detail: rawTarget };
      case "zf_dispatch_cancel":
        return { iconKind: "dispatch", label: `已停止节点 ${targetNode}`, detail: rawTarget };
      case "zf_artifact_list":
        return { iconKind: "search", label: "已列出交付件清单", detail: rawTarget };
      case "zf_artifact_inspect":
        return { iconKind: "search", label: `已查看交付件 ${targetNode}`, detail: rawTarget };
      case "zf_artifact_recall":
        return { iconKind: "read", label: `已召回交付件 ${targetNode}`, detail: rawTarget };
      case "zf_artifact_verify":
        return { iconKind: "search", label: "已核查交付件齐全性", detail: rawTarget };
      case "zf_review_request":
      case "zf_review_submit": {
        const artName =
          (typeof jsonArgs?.artifact === "string" && jsonArgs.artifact.trim()) ||
          targetNode;
        const titlePart =
          typeof jsonArgs?.title === "string" && jsonArgs.title.trim()
            ? ` · ${jsonArgs.title.trim()}`
            : artName
              ? ` ${artName}`
              : "";
        if (tool.status === "running") {
          return { iconKind: "tool", label: `等待人工评审${titlePart}`, detail: rawTarget };
        }
        if (isSuspendedApprovalOutput(tool.output)) {
          return { iconKind: "tool", label: `已挂起等待人工评审${titlePart}`, detail: rawTarget };
        }
        const verdictSummary = summarizeApprovalVerdict(tool.output);
        return {
          iconKind: "tool",
          label: `已完成人工评审${titlePart}${verdictSummary ? `：${verdictSummary}` : ""}`,
          detail: rawTarget,
        };
      }
      default:
        return { iconKind: "tool", label: fn, detail: rawTarget };
    }
  }

  if (lower === "toolsearch") {
    return {
      iconKind: "search",
      label: `已发现工具 ${rawTarget ? rawTarget.replace(/^select:/, "") : ""}`.trim(),
      detail: rawTarget,
    };
  }
  if (lower === "read" || tool.kind === "read") {
    const p = (typeof jsonArgs?.file_path === "string" && jsonArgs.file_path) || rawTarget;
    return { iconKind: "read", label: `已读取 ${shortenPath(p) || "文件"}`, detail: rawTarget };
  }
  if (lower === "grep" || lower === "glob" || tool.kind === "search") {
    const q =
      (typeof jsonArgs?.pattern === "string" && jsonArgs.pattern) ||
      (typeof jsonArgs?.path === "string" && shortenPath(jsonArgs.path)) ||
      shortenPath(rawTarget);
    return { iconKind: "search", label: `已搜索 ${q || "*"}`, detail: rawTarget };
  }
  if (lower === "edit" || lower === "write" || tool.kind === "edit") {
    const p = (typeof jsonArgs?.file_path === "string" && jsonArgs.file_path) || rawTarget;
    return { iconKind: "edit", label: `已编辑 ${shortenPath(p) || "文件"}`, detail: rawTarget };
  }
  if (lower === "bash" || lower === "ran" || tool.kind === "command") {
    const cmd = ((typeof jsonArgs?.command === "string" && jsonArgs.command) || rawTarget || title).trim();
    const zfMatch = /^(?:[^\s]*\/)?zf(?:\.exe)?\s+(.+)$/i.exec(cmd);
    if (zfMatch) {
      const rest = zfMatch[1].trim();
      const lowerRest = rest.toLowerCase();
      if (lowerRest.startsWith("context")) {
        return { iconKind: "search", label: "zf context · 获取节点上下文", detail: cmd };
      }
      if (lowerRest.startsWith("flow status")) {
        return { iconKind: "search", label: "zf flow status · 查询工作流状态", detail: cmd };
      }
      if (lowerRest.startsWith("flow archive")) {
        return { iconKind: "dispatch", label: "zf flow archive · 归档工作流", detail: cmd };
      }
      if (lowerRest.startsWith("artifact register")) {
        return { iconKind: "edit", label: "zf artifact register · 登记交付件", detail: cmd };
      }
      if (lowerRest.startsWith("artifact read")) {
        return { iconKind: "read", label: "zf artifact read · 读取交付件", detail: cmd };
      }
      if (lowerRest.startsWith("node finish") || lowerRest.startsWith("node report")) {
        return { iconKind: "dispatch", label: "zf node finish · 提交节点完成", detail: cmd };
      }
      if (lowerRest.startsWith("node block")) {
        return { iconKind: "dispatch", label: "zf node block · 上报节点阻断", detail: cmd };
      }
      if (lowerRest.startsWith("node accept") || lowerRest.startsWith("node complete")) {
        return { iconKind: "dispatch", label: "zf node accept · 接受节点并路由", detail: cmd };
      }
      if (lowerRest.startsWith("node rework")) {
        return { iconKind: "dispatch", label: "zf node rework · 触发定向返工", detail: cmd };
      }
      if (lowerRest.startsWith("dispatch ")) {
        return { iconKind: "dispatch", label: `zf ${rest.split(/\s+/).slice(0, 2).join(" ")} · 调度节点`, detail: cmd };
      }
      if (lowerRest.startsWith("dynamic expand")) {
        return { iconKind: "dispatch", label: "zf dynamic expand · 展开动态节点", detail: cmd };
      }
      if (lowerRest.startsWith("wf ")) {
        return { iconKind: "edit", label: `zf ${rest.split(/\s+/).slice(0, 3).join(" ")}`, detail: cmd };
      }
      return { iconKind: "command", label: cmd, detail: cmd };
    }
    return { iconKind: "command", label: cmd, detail: rawTarget };
  }
  if (tool.kind === "dispatch") {
    return { iconKind: "dispatch", label: `已调度 ${rawTarget || title}`, detail: rawTarget };
  }
  return { iconKind: "tool", label: rawTarget ? `${title} ${shortenPath(rawTarget)}` : title, detail: rawTarget };
}

export function formatWorkSummaryZh(entries: WorkEntryItem[]): string {
  let searches = 0;
  let reads = 0;
  let commands = 0;
  let edits = 0;
  let dispatches = 0;
  let others = 0;

  for (const e of entries) {
    if (e.kind === "thinking" || e.kind === "text" || e.kind === "system") continue;
    if (e.kind === "child_node") {
      dispatches += 1;
      continue;
    }
    const fmt = formatActionRow(e.tool, e.childStatus);
    switch (fmt.iconKind) {
      case "search":
        searches += 1;
        break;
      case "read":
        reads += 1;
        break;
      case "command":
        commands += 1;
        break;
      case "edit":
        edits += 1;
        break;
      case "dispatch":
        dispatches += 1;
        break;
      default:
        others += 1;
        break;
    }
  }

  const parts: string[] = [];
  if (searches > 0) parts.push(`已搜索 ${searches} 次`);
  if (reads > 0) parts.push(`已读取 ${reads} 个文件`);
  if (edits > 0) parts.push(`已编辑 ${edits} 处文件`);
  if (commands > 0) parts.push(`已运行 ${commands} 条命令`);
  if (dispatches > 0) parts.push(`已调度 ${dispatches} 个节点`);
  if (others > 0) parts.push(`已执行 ${others} 项其他操作`);
  if (parts.length === 0) {
    return entries.some((e) => e.kind === "thinking") ? "已完成阶段推演" : "工作记录";
  }
  if (parts.length === 1) return parts[0];
  return `${parts.slice(0, -1).join("、")} 和 ${parts[parts.length - 1]}`;
}

function summarizeWork(entries: WorkEntryItem[], warnings: string[]): WorkSummary {
  const meaningful = entries.filter((e) => {
    if (e.kind === "thinking" || e.kind === "text" || e.kind === "system") {
      return e.content.trim().length > 0;
    }
    return true;
  });
  const hasProcessSteps = meaningful.some(
    (e) => e.kind === "thinking" || e.kind === "tool" || e.kind === "child_node"
  );
  const isSystemOnly =
    meaningful.length > 0 && meaningful.every((e) => e.kind === "system");
  const totalEntries = meaningful.length + warnings.length;
  return {
    entries: meaningful,
    warnings,
    totalEntries,
    hasWork: totalEntries > 0,
    hasProcessSteps,
    isSystemOnly,
  };
}

function parsedToTimelineTurn(turn: ParsedTurn): TimelineTurn {
  const entries = [...turn.work_entries];
  if (
    turn.role !== "human" &&
    turn.role !== "tool" &&
    turn.content.trim() &&
    !entries.some((e) => e.kind === "text" && e.content.trim().length > 0) &&
    !entries.some((e) => e.kind === "system" && e.content.trim().length > 0)
  ) {
    entries.push({
      kind: "text",
      id: `txt-turn-${turn.id}`,
      content: turn.content,
    });
  }
  return {
    key: `msg-${turn.id}`,
    id: turn.id,
    role: turn.role,
    content: turn.content,
    created_at: turn.created_at,
    streaming: false,
    interrupted: Boolean(turn.interrupted),
    steered: Boolean(turn.steered),
    session_boundary: Boolean(turn.session_boundary),
    runtime_switch: turn.runtime_switch,
    duration_ms: turn.duration_ms,
    attachments: turn.attachments,
    prompt_trace: turn.prompt_trace,
    work: summarizeWork(entries, []),
  };
}

export function buildTimelineTurns(
  items: TranscriptItemRecord[],
  liveTurn: LiveStreamingTurn | null
): TimelineTurn[] {
  const grouped = groupTranscriptItems(items);
  const turns: TimelineTurn[] = grouped.map(parsedToTimelineTurn);

  if (liveTurn) {
    const entries: WorkEntryItem[] =
      liveTurn.work_entries.length > 0
        ? [...liveTurn.work_entries]
        : [
            ...(liveTurn.thinking.trim()
              ? [
                  {
                    kind: "thinking" as const,
                    id: "live-thinking",
                    content: liveTurn.thinking,
                  },
                ]
              : []),
            ...liveTurn.tool_calls.map((t) => ({ kind: "tool" as const, id: t.id, tool: t })),
            ...(liveTurn.content.trim()
              ? [
                  {
                    kind: "text" as const,
                    id: "live-text",
                    content: liveTurn.content,
                  },
                ]
              : []),
          ];
    if (
      liveTurn.content.trim() &&
      !entries.some((e) => e.kind === "text" && e.content.trim().length > 0)
    ) {
      entries.push({
        kind: "text",
        id: "live-text-tail",
        content: liveTurn.content,
      });
    }
    const textJoined = entries
      .filter((e): e is Extract<WorkEntryItem, { kind: "text" }> => e.kind === "text")
      .map((e) => e.content.trim())
      .filter(Boolean)
      .join("\n\n");
    turns.push({
      key: `live-${liveTurn.startedAt}`,
      id: -1,
      role: "assistant",
      content: textJoined || liveTurn.content,
      created_at: new Date(liveTurn.startedAt).toISOString(),
      streaming: true,
      interrupted: false,
      steered: false,
      startedAt: liveTurn.startedAt,
      statusText: liveTurn.statusText,
      attachments: [],
      // warnings 已按时间顺序写入 liveTurn.work_entries（kind: "system"），避免重复渲染
      work: summarizeWork(entries, []),
    });
  }

  return turns;
}

export function deriveDefaultWorkOpen(
  turn: TimelineTurn,
  isLatestAssistantTurn: boolean
): boolean {
  if (turn.streaming) return true;
  if (isLatestAssistantTurn && turn.interrupted) return true;
  return false;
}
