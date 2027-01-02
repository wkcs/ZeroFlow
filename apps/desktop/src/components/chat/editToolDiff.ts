import type { ToolCallItem } from "./chatTypes";

export type EditFileOperation = "edit" | "write" | "create" | "delete" | "patch";

export interface EditDiffLine {
  kind: "context" | "add" | "del" | "hunk";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

export interface EditFileDiff {
  path: string;
  operation: EditFileOperation;
  lines: EditDiffLine[];
  additions: number;
  deletions: number;
}

export interface ParsedEditToolContent {
  files: EditFileDiff[];
  totalAdditions: number;
  totalDeletions: number;
  extraOutput?: string;
}

const CONTEXT_RADIUS = 3;
const MAX_LCS_CELLS = 250_000;
const HUNK_HEADER_RE = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/;
const DIFF_GIT_RE = /^diff --git a\/(.+?) b\/(.+)$/;

/** 拆分文件路径为目录前缀与文件名（借鉴 t3code FileToolResultPath） */
export function splitDisplayPath(rawPath: string): { dir: string; fileName: string } {
  const normalized = rawPath.replace(/\\/g, "/").trim();
  const slash = normalized.lastIndexOf("/");
  if (slash < 0) return { dir: "", fileName: normalized };
  return {
    dir: normalized.slice(0, slash + 1),
    fileName: normalized.slice(slash + 1),
  };
}

function splitLinesNormalized(text: string): string[] {
  const normalized = text.replace(/\r\n/g, "\n");
  if (normalized === "") return [];
  const lines = normalized.split("\n");
  // 去掉末尾空换行避免多算一行空改动
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  return lines;
}

function normalizeDiffHeaderPath(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === "/dev/null") return "";
  if (trimmed.startsWith("a/") || trimmed.startsWith("b/")) {
    return trimmed.slice(2);
  }
  return trimmed;
}

function normalizeOperation(raw: unknown, fallback: EditFileOperation = "edit"): EditFileOperation {
  if (typeof raw !== "string") return fallback;
  const lower = raw.toLowerCase();
  if (lower.includes("add") || lower.includes("create") || lower.includes("new")) return "create";
  if (lower.includes("del") || lower.includes("remove")) return "delete";
  if (lower.includes("write") || lower.includes("overwrite")) return "write";
  if (lower.includes("patch")) return "patch";
  return "edit";
}

function collapseContextLines(rawLines: EditDiffLine[]): EditDiffLine[] {
  if (rawLines.length === 0) return [];
  const keep = new Array<boolean>(rawLines.length).fill(false);
  for (let i = 0; i < rawLines.length; i++) {
    if (rawLines[i].kind !== "context") {
      const start = Math.max(0, i - CONTEXT_RADIUS);
      const end = Math.min(rawLines.length - 1, i + CONTEXT_RADIUS);
      for (let j = start; j <= end; j++) {
        keep[j] = true;
      }
    }
  }
  // 若全部都是 context（内容未变化），保留前 12 行作为预览
  if (!keep.some(Boolean)) {
    const previewCount = Math.min(rawLines.length, 12);
    const out = rawLines.slice(0, previewCount);
    if (rawLines.length > previewCount) {
      out.push({
        kind: "hunk",
        oldLine: null,
        newLine: null,
        text: `… 未变更 ${rawLines.length - previewCount} 行`,
      });
    }
    return out;
  }

  const collapsed: EditDiffLine[] = [];
  let hiddenCount = 0;
  const flushHidden = () => {
    if (hiddenCount > 0) {
      collapsed.push({
        kind: "hunk",
        oldLine: null,
        newLine: null,
        text: `@@ … 省略 ${hiddenCount} 行未变更上下文 @@`,
      });
      hiddenCount = 0;
    }
  };
  for (let i = 0; i < rawLines.length; i++) {
    if (keep[i]) {
      flushHidden();
      collapsed.push(rawLines[i]);
    } else {
      hiddenCount += 1;
    }
  }
  flushHidden();
  return collapsed;
}

/** 计算轻量行级 LCS Diff，带行列号并自动折叠大块未变更上下文 */
export function computeLineDiff(oldText: string, newText: string): EditDiffLine[] {
  const a = splitLinesNormalized(oldText);
  const b = splitLinesNormalized(newText);

  if (a.length === 0 && b.length === 0) return [];
  if (a.length === 0) {
    return b.map((text, idx) => ({ kind: "add", oldLine: null, newLine: idx + 1, text }));
  }
  if (b.length === 0) {
    return a.map((text, idx) => ({ kind: "del", oldLine: idx + 1, newLine: null, text }));
  }

  // 裁剪共同前后缀，降低 LCS 表尺寸
  let prefix = 0;
  while (prefix < a.length && prefix < b.length && a[prefix] === b[prefix]) {
    prefix += 1;
  }
  let suffix = 0;
  while (
    suffix < a.length - prefix &&
    suffix < b.length - prefix &&
    a[a.length - 1 - suffix] === b[b.length - 1 - suffix]
  ) {
    suffix += 1;
  }

  const midA = a.slice(prefix, a.length - suffix);
  const midB = b.slice(prefix, b.length - suffix);
  const raw: EditDiffLine[] = [];

  for (let i = 0; i < prefix; i++) {
    raw.push({ kind: "context", oldLine: i + 1, newLine: i + 1, text: a[i] });
  }

  if (midA.length * midB.length > MAX_LCS_CELLS) {
    // 极大片段退化为删除块 + 新增块，防止阻塞主线程
    midA.forEach((text, i) => {
      raw.push({ kind: "del", oldLine: prefix + i + 1, newLine: null, text });
    });
    midB.forEach((text, i) => {
      raw.push({ kind: "add", oldLine: null, newLine: prefix + i + 1, text });
    });
  } else {
    const m = midA.length;
    const n = midB.length;
    const width = n + 1;
    const dp = new Uint32Array((m + 1) * width);
    for (let i = m - 1; i >= 0; i--) {
      for (let j = n - 1; j >= 0; j--) {
        const idx = i * width + j;
        if (midA[i] === midB[j]) {
          dp[idx] = dp[(i + 1) * width + (j + 1)] + 1;
        } else {
          const down = dp[(i + 1) * width + j];
          const right = dp[i * width + (j + 1)];
          dp[idx] = down >= right ? down : right;
        }
      }
    }
    let i = 0;
    let j = 0;
    while (i < m && j < n) {
      if (midA[i] === midB[j]) {
        raw.push({
          kind: "context",
          oldLine: prefix + i + 1,
          newLine: prefix + j + 1,
          text: midA[i],
        });
        i += 1;
        j += 1;
      } else if (dp[(i + 1) * width + j] >= dp[i * width + (j + 1)]) {
        raw.push({ kind: "del", oldLine: prefix + i + 1, newLine: null, text: midA[i] });
        i += 1;
      } else {
        raw.push({ kind: "add", oldLine: null, newLine: prefix + j + 1, text: midB[j] });
        j += 1;
      }
    }
    while (i < m) {
      raw.push({ kind: "del", oldLine: prefix + i + 1, newLine: null, text: midA[i] });
      i += 1;
    }
    while (j < n) {
      raw.push({ kind: "add", oldLine: null, newLine: prefix + j + 1, text: midB[j] });
      j += 1;
    }
  }

  for (let i = 0; i < suffix; i++) {
    raw.push({
      kind: "context",
      oldLine: a.length - suffix + i + 1,
      newLine: b.length - suffix + i + 1,
      text: a[a.length - suffix + i],
    });
  }

  return collapseContextLines(raw);
}

function countDiffLines(lines: EditDiffLine[]): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  for (const l of lines) {
    if (l.kind === "add") additions += 1;
    else if (l.kind === "del") deletions += 1;
  }
  return { additions, deletions };
}

function buildFileDiff(path: string, operation: EditFileOperation, lines: EditDiffLine[]): EditFileDiff {
  const { additions, deletions } = countDiffLines(lines);
  return { path, operation, lines, additions, deletions };
}

/** 解析标准 Unified Diff（支持多文件 diff --git 或单文件 hunk） */
export function parseUnifiedDiffToFiles(diffText: string, fallbackPath: string, fallbackOp: EditFileOperation): EditFileDiff[] {
  const lines = diffText.replace(/\r\n/g, "\n").split("\n");
  const files: EditFileDiff[] = [];
  let currentPath = fallbackPath;
  let currentOp: EditFileOperation = fallbackOp;
  let currentLines: EditDiffLine[] = [];
  let oldLine = 0;
  let newLine = 0;
  let sawAnyHunkOrChange = false;

  const flush = () => {
    if (currentLines.length > 0 || sawAnyHunkOrChange) {
      files.push(buildFileDiff(currentPath || fallbackPath || "文件", currentOp, currentLines));
    }
    currentLines = [];
    sawAnyHunkOrChange = false;
    oldLine = 0;
    newLine = 0;
  };

  for (const raw of lines) {
    const gitMatch = DIFF_GIT_RE.exec(raw);
    if (gitMatch) {
      if (currentLines.length > 0) flush();
      currentPath = gitMatch[2];
      currentOp = fallbackOp;
      continue;
    }
    if (raw.startsWith("new file mode ")) {
      currentOp = "create";
      continue;
    }
    if (raw.startsWith("deleted file mode ")) {
      currentOp = "delete";
      continue;
    }
    if (raw.startsWith("--- ")) {
      const p = normalizeDiffHeaderPath(raw.slice(4));
      if (!p && raw.includes("/dev/null")) currentOp = "create";
      else if (p && !currentPath) currentPath = p;
      continue;
    }
    if (raw.startsWith("+++ ")) {
      const p = normalizeDiffHeaderPath(raw.slice(4));
      if (!p && raw.includes("/dev/null")) currentOp = "delete";
      else if (p) currentPath = p;
      continue;
    }
    const hunkMatch = HUNK_HEADER_RE.exec(raw);
    if (hunkMatch) {
      sawAnyHunkOrChange = true;
      oldLine = Number(hunkMatch[1]);
      newLine = Number(hunkMatch[2]);
      currentLines.push({ kind: "hunk", oldLine: null, newLine: null, text: raw });
      continue;
    }
    if (raw.startsWith("+")) {
      sawAnyHunkOrChange = true;
      const ln = newLine > 0 ? newLine : currentLines.length + 1;
      currentLines.push({ kind: "add", oldLine: null, newLine: ln, text: raw.slice(1) });
      newLine = ln + 1;
      continue;
    }
    if (raw.startsWith("-")) {
      sawAnyHunkOrChange = true;
      const ln = oldLine > 0 ? oldLine : currentLines.length + 1;
      currentLines.push({ kind: "del", oldLine: ln, newLine: null, text: raw.slice(1) });
      oldLine = ln + 1;
      continue;
    }
    if (raw.startsWith(" ")) {
      const ol = oldLine > 0 ? oldLine : null;
      const nl = newLine > 0 ? newLine : null;
      currentLines.push({ kind: "context", oldLine: ol, newLine: nl, text: raw.slice(1) });
      if (oldLine > 0) oldLine += 1;
      if (newLine > 0) newLine += 1;
      continue;
    }
    // 忽略 index / similarity / rename 等元数据行
  }
  flush();
  return files;
}

/** 解析 Codex apply_patch 补丁格式 */
function parseApplyPatchToFiles(patchText: string): EditFileDiff[] {
  const lines = patchText.replace(/\r\n/g, "\n").split("\n");
  const files: EditFileDiff[] = [];
  let currentPath = "";
  let currentOp: EditFileOperation = "patch";
  let currentLines: EditDiffLine[] = [];

  const flush = () => {
    if (currentPath && currentLines.length > 0) {
      files.push(buildFileDiff(currentPath, currentOp, currentLines));
    }
    currentPath = "";
    currentLines = [];
  };

  for (const raw of lines) {
    if (raw.startsWith("*** Begin Patch") || raw.startsWith("*** End Patch")) {
      continue;
    }
    if (raw.startsWith("*** Update File:")) {
      flush();
      currentPath = raw.slice("*** Update File:".length).trim();
      currentOp = "edit";
      continue;
    }
    if (raw.startsWith("*** Add File:")) {
      flush();
      currentPath = raw.slice("*** Add File:".length).trim();
      currentOp = "create";
      continue;
    }
    if (raw.startsWith("*** Delete File:")) {
      flush();
      currentPath = raw.slice("*** Delete File:".length).trim();
      currentOp = "delete";
      continue;
    }
    if (raw.startsWith("*** Move to:")) {
      currentPath = raw.slice("*** Move to:".length).trim() || currentPath;
      continue;
    }
    if (!currentPath) continue;
    if (raw.startsWith("@@")) {
      currentLines.push({ kind: "hunk", oldLine: null, newLine: null, text: raw });
    } else if (raw.startsWith("+")) {
      currentLines.push({ kind: "add", oldLine: null, newLine: null, text: raw.slice(1) });
    } else if (raw.startsWith("-")) {
      currentLines.push({ kind: "del", oldLine: null, newLine: null, text: raw.slice(1) });
    } else if (raw.startsWith(" ")) {
      currentLines.push({ kind: "context", oldLine: null, newLine: null, text: raw.slice(1) });
    }
  }
  flush();
  return files;
}

/** 解析 ACP `[diff] <path>\n- ...\n+ ...` 文本输出 */
function parseAcpDiffOutput(output: string): EditFileDiff[] {
  const blocks = output.replace(/\r\n/g, "\n").split(/(?=^\[diff\] )/m);
  const files: EditFileDiff[] = [];
  for (const block of blocks) {
    const trimmed = block.trim();
    if (!trimmed.startsWith("[diff] ")) continue;
    const rawLines = trimmed.split("\n");
    const path = rawLines[0].slice("[diff] ".length).trim() || "文件";
    const bodyLines = rawLines.slice(1);
    const oldLines: string[] = [];
    const newLines: string[] = [];
    for (const l of bodyLines) {
      if (l.startsWith("- ")) oldLines.push(l.slice(2));
      else if (l.startsWith("+ ")) newLines.push(l.slice(2));
    }
    if (oldLines.length === 0 && newLines.length === 0) continue;
    const diffLines = computeLineDiff(oldLines.join("\n"), newLines.join("\n"));
    const op: EditFileOperation =
      oldLines.length === 0 ? "create" : newLines.length === 0 ? "delete" : "edit";
    files.push(buildFileDiff(path, op, diffLines));
  }
  return files;
}

function tryParseJsonObject(raw?: string): Record<string, unknown> | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{")) return null;
  try {
    const val = JSON.parse(trimmed);
    return val && typeof val === "object" && !Array.isArray(val)
      ? (val as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

function pickString(obj: Record<string, unknown>, keys: string[]): string | undefined {
  for (const k of keys) {
    const v = obj[k];
    if (typeof v === "string") return v;
  }
  return undefined;
}

function isTrivialSuccessOutput(output?: string): boolean {
  if (!output) return true;
  const trimmed = output.trim();
  if (!trimmed) return true;
  const lower = trimmed.toLowerCase();
  if (lower === "completed" || lower === "ok" || lower === "done" || lower === "success") {
    return true;
  }
  if (/^the file .+ has been (?:updated|created|written|modified) successfully\.?$/i.test(trimmed)) {
    return true;
  }
  if (/^file (?:created|updated|written) successfully/i.test(trimmed)) {
    return true;
  }
  return false;
}

function looksLikeUnifiedDiff(text: string): boolean {
  return (
    text.includes("\n@@ ") ||
    text.startsWith("@@ ") ||
    text.startsWith("diff --git ") ||
    (text.includes("\n--- ") && text.includes("\n+++ "))
  );
}

function extractFilesFromJson(
  obj: Record<string, unknown>,
  toolTitleLower: string,
  fallbackPath: string
): EditFileDiff[] {
  const defaultPath =
    pickString(obj, ["file_path", "filePath", "notebook_path", "path"]) || fallbackPath || "文件";

  // 1. Codex fileChange: { changes: [{ path, kind, diff }] }
  if (Array.isArray(obj.changes) && obj.changes.length > 0) {
    const files: EditFileDiff[] = [];
    for (const item of obj.changes) {
      if (!item || typeof item !== "object") continue;
      const rec = item as Record<string, unknown>;
      const path = pickString(rec, ["path", "file_path", "filePath"]) || defaultPath;
      const rawKind =
        typeof rec.kind === "string"
          ? rec.kind
          : rec.kind && typeof rec.kind === "object"
            ? (rec.kind as Record<string, unknown>).type
            : undefined;
      const op = normalizeOperation(rawKind, "edit");
      const diffStr = pickString(rec, ["diff", "patch"]);
      if (diffStr && diffStr.trim()) {
        if (diffStr.includes("*** Begin Patch")) {
          files.push(...parseApplyPatchToFiles(diffStr));
        } else if (looksLikeUnifiedDiff(diffStr)) {
          files.push(...parseUnifiedDiffToFiles(diffStr, path, op));
        } else {
          const lines = splitLinesNormalized(diffStr).map((text, idx) => ({
            kind: (op === "delete" ? "del" : "add") as "add" | "del",
            oldLine: op === "delete" ? idx + 1 : null,
            newLine: op === "delete" ? null : idx + 1,
            text,
          }));
          files.push(buildFileDiff(path, op, lines));
        }
      } else {
        files.push(buildFileDiff(path, op, []));
      }
    }
    if (files.some((f) => f.lines.length > 0)) return files;
  }

  // 2. Claude MultiEdit: { file_path, edits: [{ old_string, new_string }] }
  if (Array.isArray(obj.edits) && obj.edits.length > 0) {
    const combined: EditDiffLine[] = [];
    for (let i = 0; i < obj.edits.length; i++) {
      const item = obj.edits[i];
      if (!item || typeof item !== "object") continue;
      const rec = item as Record<string, unknown>;
      const oldStr = pickString(rec, ["old_string", "oldString", "oldText", "old_str"]) ?? "";
      const newStr = pickString(rec, ["new_string", "newString", "newText", "new_str"]) ?? "";
      if (!oldStr && !newStr) continue;
      if (obj.edits.length > 1) {
        combined.push({
          kind: "hunk",
          oldLine: null,
          newLine: null,
          text: `@@ 替换片段 ${i + 1} / ${obj.edits.length} @@`,
        });
      }
      combined.push(...computeLineDiff(oldStr, newStr));
    }
    if (combined.length > 0) {
      return [buildFileDiff(defaultPath, "edit", combined)];
    }
  }

  // 3. 单次替换：Edit / NotebookEdit / OpenCode / Pi
  const hasOld =
    "old_string" in obj ||
    "oldString" in obj ||
    "oldText" in obj ||
    "old_str" in obj ||
    "target" in obj;
  const hasNew =
    "new_string" in obj ||
    "newString" in obj ||
    "newText" in obj ||
    "new_str" in obj ||
    "replacement" in obj;
  if (hasOld || hasNew) {
    const oldStr = pickString(obj, ["old_string", "oldString", "oldText", "old_str", "target"]) ?? "";
    const newStr =
      pickString(obj, ["new_string", "newString", "newText", "new_str", "replacement"]) ?? "";
    if (oldStr || newStr) {
      const lines = computeLineDiff(oldStr, newStr);
      const op: EditFileOperation = !oldStr ? "create" : !newStr ? "delete" : "edit";
      return [buildFileDiff(defaultPath, op, lines)];
    }
  }

  // 4. 整文件写入：Write / write_file / create_file / NotebookEdit
  const content = pickString(obj, ["content", "file_content", "text", "new_source"]);
  if (content !== undefined) {
    const lines: EditDiffLine[] = splitLinesNormalized(content).map((text, idx) => ({
      kind: "add",
      oldLine: null,
      newLine: idx + 1,
      text,
    }));
    const op: EditFileOperation = toolTitleLower.includes("create") ? "create" : "write";
    return [buildFileDiff(defaultPath, op, lines)];
  }

  // 5. JSON patch / patchText / diff 字段
  const patchText = pickString(obj, ["patch", "patchText", "diff"]);
  if (patchText && patchText.trim()) {
    if (patchText.includes("*** Begin Patch")) {
      const files = parseApplyPatchToFiles(patchText);
      if (files.length > 0) return files;
    }
    if (looksLikeUnifiedDiff(patchText)) {
      const files = parseUnifiedDiffToFiles(patchText, defaultPath, "patch");
      if (files.length > 0) return files;
    }
  }

  return [];
}

/**
 * 解析编辑类工具调用的 Diff / 写入内容，兼容 Claude / Codex / Pi / OpenCode / ACP。
 * 未解析出结构化编辑内容时返回 null（调用方自动回退为原始详情文本）。
 */
export function parseEditToolContent(tool: ToolCallItem): ParsedEditToolContent | null {
  const titleLower = (tool.title || "").trim().toLowerCase();
  const fallbackPath =
    tool.target && !tool.target.trim().startsWith("{") && !tool.target.includes("\n")
      ? tool.target.trim()
      : "";

  let files: EditFileDiff[] = [];
  let outputConsumedAsDiff = false;

  // 优先解析工具原始输入（input），其次兼容旧记录放在 target 中的 JSON / patch 文本
  const jsonSource = tryParseJsonObject(tool.input) ?? tryParseJsonObject(tool.target);
  if (jsonSource) {
    files = extractFilesFromJson(jsonSource, titleLower, fallbackPath);
  }

  if (files.length === 0) {
    const rawPatchCandidates = [tool.input, tool.target].filter(
      (s): s is string => typeof s === "string" && s.trim().length > 0
    );
    for (const raw of rawPatchCandidates) {
      if (raw.includes("*** Begin Patch")) {
        files = parseApplyPatchToFiles(raw);
        if (files.length > 0) break;
      }
      if (looksLikeUnifiedDiff(raw)) {
        files = parseUnifiedDiffToFiles(raw, fallbackPath, "patch");
        if (files.length > 0) break;
      }
    }
  }

  // 若输入未携带正文（如仅含文件路径的 Codex/ACP 事件），从 output 中解析 unified diff / apply_patch / ACP [diff]
  const rawOutput = (tool.output || "").trim();
  if (files.length === 0 && rawOutput) {
    if (rawOutput.includes("*** Begin Patch")) {
      files = parseApplyPatchToFiles(rawOutput);
      outputConsumedAsDiff = files.length > 0;
    } else if (rawOutput.startsWith("[diff] ") || rawOutput.includes("\n[diff] ")) {
      files = parseAcpDiffOutput(rawOutput);
      outputConsumedAsDiff = files.length > 0;
    } else if (looksLikeUnifiedDiff(rawOutput)) {
      files = parseUnifiedDiffToFiles(rawOutput, fallbackPath, "patch");
      outputConsumedAsDiff = files.length > 0;
    }
  }

  if (files.length === 0) return null;

  let totalAdditions = 0;
  let totalDeletions = 0;
  for (const f of files) {
    totalAdditions += f.additions;
    totalDeletions += f.deletions;
  }

  const showExtraOutput =
    !outputConsumedAsDiff &&
    rawOutput.length > 0 &&
    (tool.status === "error" || !isTrivialSuccessOutput(rawOutput));

  return {
    files,
    totalAdditions,
    totalDeletions,
    extraOutput: showExtraOutput ? rawOutput : undefined,
  };
}
