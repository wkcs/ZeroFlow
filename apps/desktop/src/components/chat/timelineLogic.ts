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
  const jsonArgs = parseJsonObject(rawTarget) ?? parseJsonObject(tool.input);
  const fullDetail = (tool.input && tool.input.trim()) || rawTarget;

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
          detail: fullDetail,
        };
      case "zf_flow_status":
        return { iconKind: "search", label: "已查询工作流状态", detail: fullDetail };
      case "zf_flow_note":
        return {
          iconKind: "edit",
          label: "已追加编排备注",
          detail: typeof jsonArgs?.append === "string" ? jsonArgs.append : fullDetail,
        };
      case "zf_flow_archive":
        return { iconKind: "dispatch", label: "已打包归档工作流", detail: fullDetail };
      case "zf_dispatch": {
        const action = typeof jsonArgs?.action === "string" ? jsonArgs.action : "run";
        const running = tool.status === "running";
        const suffix = childStatus ? `（${childStatus}）` : "";
        if (action === "resume") {
          return {
            iconKind: "dispatch",
            label: `${running ? "正在异步唤醒节点" : "已异步唤醒节点"} ${targetNode || "task"}${suffix}`,
            detail: typeof jsonArgs?.message === "string" ? jsonArgs.message : fullDetail,
          };
        }
        if (action === "cancel") {
          return {
            iconKind: "dispatch",
            label: `已中止节点 ${targetNode || "task"}`,
            detail: fullDetail,
          };
        }
        return {
          iconKind: "dispatch",
          label: `${running ? "正在异步派发节点" : "已异步派发节点"} ${targetNode || "task"}${suffix}`,
          detail: typeof jsonArgs?.brief === "string" ? jsonArgs.brief : fullDetail,
        };
      }
      case "zf_node_rework":
        return {
          iconKind: "dispatch",
          label: `已触发节点返工 ${targetNode}`.trim(),
          detail: typeof jsonArgs?.reason === "string" ? jsonArgs.reason : fullDetail,
        };
      case "zf_node_report":
        return {
          iconKind: "dispatch",
          label: `已上报节点完成（出口: ${typeof jsonArgs?.output === "string" ? jsonArgs.output : "next"}）`,
          detail: typeof jsonArgs?.summary === "string" ? jsonArgs.summary : fullDetail,
        };
      case "zf_node_block":
        return {
          iconKind: "dispatch",
          label: "已上报节点阻断",
          detail: typeof jsonArgs?.reason === "string" ? jsonArgs.reason : fullDetail,
        };
      case "zf_dynamic_expand":
        return { iconKind: "dispatch", label: `已展开动态节点 ${targetNode}`.trim(), detail: fullDetail };
      case "zf_node_complete":
        return {
          iconKind: "dispatch",
          label: `${tool.status === "running" ? "等待评审/提交节点" : "已完成节点"} ${targetNode}`.trim(),
          detail: fullDetail,
        };
      case "zf_graph_patch":
        return { iconKind: "edit", label: "已提交受控图补丁", detail: fullDetail };
      case "zf_artifact_register":
        return {
          iconKind: "edit",
          label: `已登记交付件 ${typeof jsonArgs?.name === "string" ? jsonArgs.name : ""}`.trim(),
          detail: fullDetail,
        };
      case "zf_artifact_read": {
        const mode = typeof jsonArgs?.mode === "string" ? jsonArgs.mode : "list";
        const modeLabel =
          mode === "list"
            ? "已列出交付件清单"
            : mode === "diff"
              ? `已对比交付件 Diff ${targetNode}`.trim()
              : `已读取交付件(${mode}) ${targetNode}`.trim();
        return { iconKind: mode === "list" ? "search" : "read", label: modeLabel, detail: fullDetail };
      }
      case "zf_ask": {
        const titlePart =
          typeof jsonArgs?.title === "string" && jsonArgs.title.trim()
            ? ` · ${jsonArgs.title.trim()}`
            : "";
        if (tool.status === "running") {
          return { iconKind: "tool", label: `等待人工回答${titlePart}`, detail: fullDetail };
        }
        if (isSuspendedApprovalOutput(tool.output)) {
          return {
            iconKind: "tool",
            label: `已挂起等待人工回答${titlePart}`,
            detail: fullDetail,
          };
        }
        const verdictSummary = summarizeApprovalVerdict(tool.output);
        return {
          iconKind: "tool",
          label: `已完成人工确认${titlePart}${verdictSummary ? `：${verdictSummary}` : ""}`,
          detail: fullDetail,
        };
      }
      case "zf_permission_request": {
        const titlePart =
          typeof jsonArgs?.title === "string" && jsonArgs.title.trim()
            ? ` · ${jsonArgs.title.trim()}`
            : "";
        if (tool.status === "running") {
          return { iconKind: "tool", label: `等待权限审批${titlePart}`, detail: fullDetail };
        }
        if (isSuspendedApprovalOutput(tool.output)) {
          return {
            iconKind: "tool",
            label: `已挂起等待权限审批${titlePart}`,
            detail: fullDetail,
          };
        }
        const verdictSummary = summarizeApprovalVerdict(tool.output);
        return {
          iconKind: "tool",
          label: `已完成权限审批${titlePart}${verdictSummary ? `：${verdictSummary}` : ""}`,
          detail: fullDetail,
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
        return { iconKind: "tool", label: fn, detail: fullDetail };
    }
  }

  if (lower === "toolsearch") {
    return {
      iconKind: "search",
      label: `已发现工具 ${rawTarget ? rawTarget.replace(/^select:/, "") : ""}`.trim(),
      detail: fullDetail,
    };
  }
  if (lower === "skill") {
    const skillName =
      (typeof jsonArgs?.skill === "string" && jsonArgs.skill.trim()) ||
      (!rawTarget.startsWith("{") ? rawTarget : "") ||
      "技能";
    const verb = tool.status === "running" ? "正在加载技能" : "已加载技能";
    return {
      iconKind: "read",
      label: `${verb} ${skillName}`,
      detail: fullDetail,
    };
  }
  if (lower === "webfetch" || lower === "web_fetch") {
    const url = (typeof jsonArgs?.url === "string" && jsonArgs.url) || rawTarget;
    return {
      iconKind: "read",
      label: `${tool.status === "running" ? "正在获取" : "已获取"} ${url || "网页"}`,
      detail: fullDetail,
    };
  }
  if (lower === "read" || tool.kind === "read") {
    const p =
      (typeof jsonArgs?.file_path === "string" && jsonArgs.file_path) ||
      (typeof jsonArgs?.filePath === "string" && jsonArgs.filePath) ||
      (typeof jsonArgs?.path === "string" && jsonArgs.path) ||
      (rawTarget.startsWith("{") ? "" : rawTarget);
    const offsetRaw =
      typeof jsonArgs?.offset === "number"
        ? jsonArgs.offset
        : typeof jsonArgs?.start_line === "number"
          ? jsonArgs.start_line
          : undefined;
    const limitRaw = typeof jsonArgs?.limit === "number" ? jsonArgs.limit : undefined;
    const endRaw = typeof jsonArgs?.end_line === "number" ? jsonArgs.end_line : undefined;
    let rangeSuffix = "";
    if (offsetRaw !== undefined && endRaw !== undefined && endRaw >= offsetRaw) {
      rangeSuffix = ` (L${offsetRaw}-${endRaw})`;
    } else if (offsetRaw !== undefined && limitRaw !== undefined && limitRaw > 0) {
      rangeSuffix = ` (L${offsetRaw}-${offsetRaw + limitRaw - 1})`;
    } else if (offsetRaw !== undefined) {
      rangeSuffix = ` (L${offsetRaw}+)`;
    } else if (limitRaw !== undefined && limitRaw > 0) {
      rangeSuffix = ` (前 ${limitRaw} 行)`;
    }
    const verb = tool.status === "running" ? "正在读取" : "已读取";
    return {
      iconKind: "read",
      label: `${verb} ${shortenPath(p) || "文件"}${rangeSuffix}`,
      detail: fullDetail,
    };
  }
  if (lower === "web_search" || lower === "websearch") {
    const q =
      (typeof jsonArgs?.query === "string" && jsonArgs.query) ||
      (typeof jsonArgs?.pattern === "string" && jsonArgs.pattern) ||
      (rawTarget.startsWith("{") ? "" : rawTarget);
    return {
      iconKind: "search",
      label: `${tool.status === "running" ? "正在搜索" : "已搜索"} ${q || "网页"}`,
      detail: fullDetail,
    };
  }
  if (lower === "grep" || lower === "glob" || tool.kind === "search") {
    const q =
      (typeof jsonArgs?.pattern === "string" && jsonArgs.pattern) ||
      (typeof jsonArgs?.query === "string" && jsonArgs.query) ||
      (typeof jsonArgs?.path === "string" && shortenPath(jsonArgs.path)) ||
      (rawTarget.startsWith("{") ? "" : shortenPath(rawTarget));
    return {
      iconKind: "search",
      label: `${tool.status === "running" ? "正在搜索" : "已搜索"} ${q || "*"}`,
      detail: fullDetail,
    };
  }
  const isEditTool =
    lower === "edit" ||
    lower === "write" ||
    lower === "multiedit" ||
    lower === "notebookedit" ||
    lower === "apply_patch" ||
    lower === "file_change" ||
    lower === "filechange" ||
    lower === "create_file" ||
    lower === "write_file" ||
    lower === "edit_file" ||
    lower === "delete_file" ||
    tool.kind === "edit";
  if (isEditTool) {
    const inputObj = parseJsonObject(tool.input);
    const activeArgs = jsonArgs ?? inputObj;
    const isRunning = tool.status === "running";
    const isDelete = lower.includes("delete") || lower.includes("remove");
    const isWrite =
      lower === "write" || lower === "write_file" || lower === "create_file";
    const verb = isDelete
      ? isRunning
        ? "正在删除"
        : "已删除"
      : isWrite
        ? isRunning
          ? "正在写入"
          : "已写入"
        : isRunning
          ? "正在编辑"
          : "已编辑";

    let primaryPath =
      (typeof activeArgs?.file_path === "string" && activeArgs.file_path) ||
      (typeof activeArgs?.filePath === "string" && activeArgs.filePath) ||
      (typeof activeArgs?.notebook_path === "string" && activeArgs.notebook_path) ||
      (typeof activeArgs?.path === "string" && activeArgs.path) ||
      "";
    let extraCount = 0;

    if (Array.isArray(activeArgs?.changes) && activeArgs.changes.length > 0) {
      const first = activeArgs.changes[0] as Record<string, unknown> | undefined;
      if (!primaryPath && first && typeof first.path === "string") {
        primaryPath = first.path;
      }
      extraCount = Math.max(0, activeArgs.changes.length - 1);
    }

    if (!primaryPath && rawTarget && !rawTarget.startsWith("{") && !rawTarget.includes("\n")) {
      primaryPath = rawTarget;
    }

    const shortPath = shortenPath(primaryPath);
    const pathLabel = shortPath
      ? extraCount > 0
        ? `${shortPath} 等 ${extraCount + 1} 个文件`
        : shortPath
      : "文件";
    return {
      iconKind: "edit",
      label: `${verb} ${pathLabel}`,
      detail: primaryPath || (rawTarget.startsWith("{") ? "" : rawTarget),
    };
  }
  if (
    lower === "bash" ||
    lower === "ran" ||
    lower === "command" ||
    lower === "commandexecution" ||
    lower === "shell" ||
    tool.kind === "command"
  ) {
    const cmdFromJson =
      typeof jsonArgs?.command === "string"
        ? jsonArgs.command
        : Array.isArray(jsonArgs?.command)
          ? jsonArgs.command.filter((x) => typeof x === "string").join(" ")
          : typeof jsonArgs?.cmd === "string"
            ? jsonArgs.cmd
            : typeof jsonArgs?.script === "string"
              ? jsonArgs.script
              : "";
    const cmd = (cmdFromJson || (rawTarget.startsWith("{") ? "" : rawTarget) || title).trim();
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
  let subagents = 0;
  let others = 0;

  for (const e of entries) {
    if (e.kind === "thinking" || e.kind === "text" || e.kind === "system") continue;
    if (e.kind === "child_node") {
      dispatches += 1;
      continue;
    }
    if (e.kind === "subagent") {
      subagents += 1;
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
  if (subagents > 0) parts.push(`已调用 ${subagents} 个子代理`);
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
    (e) =>
      e.kind === "thinking" ||
      e.kind === "tool" ||
      e.kind === "child_node" ||
      e.kind === "subagent"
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

export type StepWorkEntry = Extract<
  WorkEntryItem,
  { kind: "thinking" | "tool" | "child_node" }
>;

export type TimelineSegment =
  | {
      kind: "steps";
      key: string;
      items: Array<{
        entry: StepWorkEntry;
        index: number;
      }>;
    }
  | {
      kind: "text";
      key: string;
      entry: Extract<WorkEntryItem, { kind: "text" }>;
    }
  | {
      kind: "system";
      key: string;
      entry: Extract<WorkEntryItem, { kind: "system" }>;
    }
  | {
      kind: "subagents";
      key: string;
      entries: Array<Extract<WorkEntryItem, { kind: "subagent" }>>;
    };

export function buildChronologicalSegments(entries: WorkEntryItem[]): TimelineSegment[] {
  const segments: TimelineSegment[] = [];
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (entry.kind === "text") {
      segments.push({ kind: "text", key: entry.id, entry });
    } else if (entry.kind === "system") {
      segments.push({ kind: "system", key: entry.id, entry });
    } else if (entry.kind === "subagent") {
      const last = segments[segments.length - 1];
      if (last && last.kind === "subagents") {
        last.entries.push(entry);
      } else {
        segments.push({
          kind: "subagents",
          key: `subagents-${entry.id}`,
          entries: [entry],
        });
      }
    } else {
      const last = segments[segments.length - 1];
      if (last && last.kind === "steps") {
        last.items.push({ entry, index: i });
      } else {
        segments.push({
          kind: "steps",
          key: `steps-${entry.id}`,
          items: [{ entry, index: i }],
        });
      }
    }
  }
  return segments;
}

/** 判断步骤分组内是否仍有执行中的工具调用或子节点活动 */
export function hasRunningStepEntry(
  items: ReadonlyArray<{ entry: StepWorkEntry }>
): boolean {
  return items.some(
    ({ entry }) =>
      (entry.kind === "tool" && entry.tool.status === "running") ||
      (entry.kind === "child_node" && entry.status === "running")
  );
}

/**
 * 判断某个工具/思考步骤分组是否处于活跃执行态：
 * - 非流式（已完成、历史记录、已打断）回合一律返回 `false`，默认折叠；
 * - 流式回合中，末尾步骤分组保持活跃展开，避免连续工具调用之间闪动；
 * - 若该分组后已产出正文回复，则视为本段工具执行完成并自动折叠；
 * - 若其后仅穿插系统提示且组内仍有运行中工具或子节点，则保持展开直至完成。
 */
export function isStepSegmentActive(
  segments: ReadonlyArray<TimelineSegment>,
  segIdx: number,
  turnStreaming: boolean
): boolean {
  if (!turnStreaming) return false;
  const seg = segments[segIdx];
  if (!seg || seg.kind !== "steps") return false;
  if (segIdx === segments.length - 1) return true;
  const hasSubsequentText = segments
    .slice(segIdx + 1)
    .some((next) => next.kind === "text");
  if (hasSubsequentText) return false;
  return hasRunningStepEntry(seg.items);
}

/** 结合用户手动展开/折叠覆盖态与活跃执行态，计算步骤分组当前是否展开 */
export function resolveStepGroupOpen(
  manualOpen: boolean | null,
  isActive: boolean
): boolean {
  return manualOpen ?? isActive;
}
