import { memo, useMemo, useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import {
  highlightCodeToHtml,
  highlightLineToHtml,
  inferHighlightLanguage,
} from "../../utils/highlight";
import type { ToolCallItem } from "./chatTypes";
import { splitDisplayPath } from "./editToolDiff";
import type { FormattedAction } from "./timelineLogic";

const READ_VISIBLE_LINES = 160;
const CMD_VISIBLE_LINES = 200;
const CMD_COLLAPSE_LINES = 4;
const SEARCH_VISIBLE_ITEMS = 120;
const GENERIC_VISIBLE_LINES = 160;

/** 尝试将历史库中未解码的 Claude/CodeBuddy/MCP 内容块数组 `[{"type":"text","text":"..."}]` 还原为纯文本 */
export function decodeEmbeddedTextOutput(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("[")) return raw;
  try {
    const parsed = JSON.parse(trimmed);
    if (!Array.isArray(parsed) || parsed.length === 0) return raw;
    const isContentBlockArray = parsed.every(
      (item) =>
        item &&
        typeof item === "object" &&
        ("type" in item || "text" in item)
    );
    if (!isContentBlockArray) return raw;
    const parts: string[] = [];
    for (const item of parsed) {
      const rec = item as Record<string, unknown>;
      if (rec.type === "text" && typeof rec.text === "string") {
        parts.push(rec.text);
      } else if (rec.type === "image") {
        parts.push("[image]");
      } else if (typeof rec.text === "string") {
        parts.push(rec.text);
      } else {
        parts.push(JSON.stringify(rec));
      }
    }
    return parts.join("\n");
  } catch {
    return raw;
  }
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

function formatPrettyJsonIfPossible(raw: string): { formatted: string; isJson: boolean } {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) {
    return { formatted: raw, isJson: false };
  }
  try {
    const parsed = JSON.parse(trimmed);
    return { formatted: JSON.stringify(parsed, null, 2), isJson: true };
  } catch {
    return { formatted: raw, isJson: false };
  }
}

function CopyIconButton({
  text,
  title = "复制内容",
}: {
  text: string;
  title?: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    if (typeof navigator === "undefined" || !navigator.clipboard || !text) return;
    void navigator.clipboard.writeText(text).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    });
  };

  return (
    <button
      type="button"
      className="zf-edit-diff-copy"
      title={copied ? "已复制" : title}
      aria-label={copied ? "已复制" : title}
      onClick={handleCopy}
    >
      {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
    </button>
  );
}

function PathLabel({ path }: { path: string }) {
  const { dir, fileName } = useMemo(() => splitDisplayPath(path), [path]);
  return (
    <span className="zf-edit-diff-path" title={path}>
      {dir && <span className="zf-edit-diff-dir">{dir}</span>}
      <span className="zf-edit-diff-file">{fileName || path}</span>
    </span>
  );
}

/** 剥离 Claude/Pi/OpenCode Read 输出中常见的 `   12→` / `   12\t` / `12|` 行号前缀并还原真实行号 */
function parseReadOutputLines(
  raw: string,
  fallbackStartLine: number
): { lines: Array<{ ln: number; text: string }>; hasDetectedPrefix: boolean } {
  const rawLines = raw.replace(/\r\n/g, "\n").split("\n");
  if (rawLines.length > 0 && rawLines[rawLines.length - 1] === "") {
    rawLines.pop();
  }
  if (rawLines.length === 0) {
    return { lines: [], hasDetectedPrefix: false };
  }
  const prefixRe = /^\s*(\d+)(?:→|\t|\| ?)(.*)$/;
  let matchCount = 0;
  for (const l of rawLines.slice(0, 10)) {
    if (prefixRe.test(l)) matchCount += 1;
  }
  const sampleSize = Math.min(rawLines.length, 10);
  const hasDetectedPrefix = sampleSize > 0 && matchCount >= Math.max(1, Math.ceil(sampleSize * 0.6));
  if (hasDetectedPrefix) {
    let lastLn = fallbackStartLine;
    return {
      hasDetectedPrefix: true,
      lines: rawLines.map((l) => {
        const m = prefixRe.exec(l);
        if (m) {
          lastLn = Number(m[1]);
          return { ln: lastLn, text: m[2] };
        }
        lastLn += 1;
        return { ln: lastLn, text: l };
      }),
    };
  }
  return {
    hasDetectedPrefix: false,
    lines: rawLines.map((text, idx) => ({ ln: fallbackStartLine + idx, text })),
  };
}

/** 读取文件 / 获取网页详情卡片（借鉴 T3 Code FileReadResult） */
function ReadToolDetailCard({ tool }: { tool: ToolCallItem }) {
  const [showAll, setShowAll] = useState(false);
  const args = useMemo(
    () => tryParseJsonObject(tool.input) ?? tryParseJsonObject(tool.target),
    [tool.input, tool.target]
  );
  const isError = tool.status === "error";
  const isWebFetch = tool.title.toLowerCase().includes("webfetch") || tool.title.toLowerCase().includes("web_fetch");

  const filePath = useMemo(() => {
    const fromArgs =
      (typeof args?.file_path === "string" && args.file_path) ||
      (typeof args?.filePath === "string" && args.filePath) ||
      (typeof args?.path === "string" && args.path) ||
      (typeof args?.url === "string" && args.url) ||
      "";
    if (fromArgs) return fromArgs;
    if (tool.target && !tool.target.trim().startsWith("{")) return tool.target.trim();
    return "";
  }, [args, tool.target]);

  const startLineFromArgs = useMemo(() => {
    if (typeof args?.offset === "number" && args.offset > 0) return Math.floor(args.offset);
    if (typeof args?.start_line === "number" && args.start_line > 0) return Math.floor(args.start_line);
    return 1;
  }, [args]);

  const decodedOutput = useMemo(
    () => decodeEmbeddedTextOutput(tool.output ?? ""),
    [tool.output]
  );

  const parsed = useMemo(
    () => parseReadOutputLines(decodedOutput, startLineFromArgs),
    [decodedOutput, startLineFromArgs]
  );

  const lang = useMemo(
    () => (isWebFetch ? "markdown" : inferHighlightLanguage(filePath)),
    [filePath, isWebFetch]
  );

  const rangeBadge = useMemo(() => {
    if (parsed.lines.length === 0) return "";
    if (parsed.hasDetectedPrefix || startLineFromArgs > 1) {
      const first = parsed.lines[0].ln;
      const last = parsed.lines[parsed.lines.length - 1].ln;
      return first === last ? `L${first}` : `L${first}-${last}`;
    }
    return `共 ${parsed.lines.length} 行`;
  }, [parsed, startLineFromArgs]);

  const visibleLines = useMemo(
    () => (showAll ? parsed.lines : parsed.lines.slice(0, READ_VISIBLE_LINES)),
    [parsed.lines, showAll]
  );
  const hiddenCount = parsed.lines.length - visibleLines.length;

  return (
    <section className="zf-tool-card">
      <div className="zf-tool-card-head">
        <div className="zf-tool-card-head-left">
          <span className={`zf-edit-diff-op ${isError ? "is-delete" : ""}`.trim()}>
            {isWebFetch ? "网页" : "读取"}
          </span>
          {filePath ? <PathLabel path={filePath} /> : <span className="zf-tool-card-meta">文件内容</span>}
        </div>
        <div className="zf-tool-card-head-right">
          {rangeBadge && !isError && (
            <span className="zf-tool-card-meta zf-tabular">{rangeBadge}</span>
          )}
          {decodedOutput && <CopyIconButton text={decodedOutput} title="复制读取内容" />}
        </div>
      </div>

      {isError ? (
        <pre className="zf-tool-card-pre is-error">{decodedOutput || "读取失败"}</pre>
      ) : parsed.lines.length > 0 ? (
        <div className="zf-tool-card-body" role="region" aria-label={filePath || "文件内容"}>
          <div className="zf-tool-read-table">
            {visibleLines.map((row, idx) => (
              <div key={`${row.ln}-${idx}`} className="zf-tool-read-row">
                <span className="zf-tool-read-ln zf-tabular" aria-hidden="true">
                  {row.ln}
                </span>
                <code
                  className="zf-tool-read-code"
                  dangerouslySetInnerHTML={{ __html: highlightLineToHtml(row.text, lang) }}
                />
              </div>
            ))}
          </div>
          {hiddenCount > 0 && (
            <button
              type="button"
              className="zf-edit-diff-more"
              onClick={() => setShowAll(true)}
            >
              展开剩余 {hiddenCount} 行
            </button>
          )}
        </div>
      ) : (
        <div className="zf-tool-card-empty">
          {tool.status === "running" ? "正在读取…" : "无返回内容"}
        </div>
      )}
    </section>
  );
}

/** 提取命令末尾的 `[exit=N]` 状态码并剥离展示 */
function stripExitBadge(raw: string): { body: string; exitCode: number | null } {
  const m = /\n\[exit=(-?\d+)\]\s*$/.exec(raw);
  if (!m) return { body: raw, exitCode: null };
  return {
    body: raw.slice(0, m.index).trimEnd(),
    exitCode: Number(m[1]),
  };
}

/** 命令执行卡片（借鉴 T3 Code ShellCommandBlock） */
function CommandToolDetailCard({
  tool,
  fmt,
}: {
  tool: ToolCallItem;
  fmt: FormattedAction;
}) {
  const [cmdExpanded, setCmdExpanded] = useState(false);
  const [showAllOut, setShowAllOut] = useState(false);
  const args = useMemo(
    () => tryParseJsonObject(tool.input) ?? tryParseJsonObject(tool.target),
    [tool.input, tool.target]
  );

  const commandText = useMemo(() => {
    if (typeof args?.command === "string" && args.command.trim()) return args.command.trim();
    if (Array.isArray(args?.command)) {
      const joined = args.command.filter((x) => typeof x === "string").join(" ").trim();
      if (joined) return joined;
    }
    if (typeof args?.cmd === "string" && args.cmd.trim()) return args.cmd.trim();
    if (typeof args?.script === "string" && args.script.trim()) return args.script.trim();
    if (tool.target && !tool.target.trim().startsWith("{")) return tool.target.trim();
    if (fmt.detail && !fmt.detail.trim().startsWith("{")) return fmt.detail.trim();
    return "";
  }, [args, tool.target, fmt.detail]);

  const cwdText = typeof args?.cwd === "string" ? args.cwd.trim() : "";

  const decodedRawOutput = useMemo(
    () => decodeEmbeddedTextOutput(tool.output ?? ""),
    [tool.output]
  );
  const { body: outputBody, exitCode } = useMemo(
    () => stripExitBadge(decodedRawOutput),
    [decodedRawOutput]
  );

  const cmdLines = useMemo(() => commandText.split("\n"), [commandText]);
  const cmdIsLong = cmdLines.length > CMD_COLLAPSE_LINES;
  const shownCmd =
    cmdIsLong && !cmdExpanded ? cmdLines.slice(0, CMD_COLLAPSE_LINES).join("\n") : commandText;
  const cmdHtml = useMemo(() => highlightCodeToHtml(shownCmd, "bash"), [shownCmd]);

  const outLines = useMemo(() => {
    const t = outputBody.replace(/\r\n/g, "\n");
    if (!t.trim()) return [];
    const arr = t.split("\n");
    if (arr.length > 0 && arr[arr.length - 1] === "") arr.pop();
    return arr;
  }, [outputBody]);

  const shownOut = useMemo(
    () => (showAllOut ? outputBody : outLines.slice(0, CMD_VISIBLE_LINES).join("\n")),
    [showAllOut, outputBody, outLines]
  );
  const hiddenOutCount = outLines.length - CMD_VISIBLE_LINES;
  const isError = tool.status === "error" || (exitCode !== null && exitCode !== 0);

  return (
    <section className="zf-tool-card">
      <div className="zf-tool-cmd-bar">
        <span className="zf-tool-cmd-prompt" aria-hidden="true">
          $
        </span>
        <div className="zf-tool-cmd-content">
          <code
            className="zf-tool-cmd-code"
            dangerouslySetInnerHTML={{ __html: cmdHtml }}
          />
          {cmdIsLong && (
            <button
              type="button"
              className="zf-tool-cmd-toggle"
              onClick={() => setCmdExpanded((v) => !v)}
            >
              {cmdExpanded ? "收起命令" : `展开命令（共 ${cmdLines.length} 行）`}
            </button>
          )}
        </div>
        <div className="zf-tool-card-head-right">
          {cwdText && (
            <span className="zf-tool-card-meta zf-tool-cmd-cwd" title={cwdText}>
              {splitDisplayPath(cwdText).fileName || cwdText}
            </span>
          )}
          {exitCode !== null && exitCode !== 0 && (
            <span className="zf-edit-diff-op is-delete zf-tabular">exit {exitCode}</span>
          )}
          {commandText && <CopyIconButton text={commandText} title="复制命令" />}
        </div>
      </div>

      <div className="zf-tool-cmd-out-wrap">
        {outLines.length > 0 ? (
          <>
            <div className="zf-tool-cmd-out-head">
              <span className="zf-tool-card-meta">输出</span>
              <CopyIconButton text={outputBody} title="复制输出" />
            </div>
            <div className="zf-tool-card-body" role="region" aria-label="命令输出">
              <pre className={`zf-tool-card-pre ${isError ? "is-error" : ""}`.trim()}>
                {shownOut}
              </pre>
            </div>
            {!showAllOut && hiddenOutCount > 0 && (
              <button
                type="button"
                className="zf-edit-diff-more"
                onClick={() => setShowAllOut(true)}
              >
                展开剩余 {hiddenOutCount} 行
              </button>
            )}
          </>
        ) : (
          <div className="zf-tool-card-empty">
            {tool.status === "running" ? "正在执行…" : "无输出"}
          </div>
        )}
      </div>
    </section>
  );
}

/** 用 React 节点安全高亮搜索词（不使用 dangerouslySetInnerHTML，防止 XSS） */
function renderHighlightedMatches(text: string, matcher: RegExp | null): ReactNode {
  if (!matcher) return text;
  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let matchCount = 0;
  matcher.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = matcher.exec(text)) !== null) {
    if (m[0].length === 0) {
      matcher.lastIndex += 1;
      continue;
    }
    if (m.index > lastIndex) {
      nodes.push(text.slice(lastIndex, m.index));
    }
    nodes.push(
      <mark key={`${m.index}-${matchCount}`} className="zf-search-mark">
        {m[0]}
      </mark>
    );
    lastIndex = m.index + m[0].length;
    matchCount += 1;
    if (matchCount >= 24) break;
  }
  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }
  return nodes.length > 0 ? nodes : text;
}

function buildSearchMatcher(pattern?: string): RegExp | null {
  const raw = pattern?.trim();
  if (!raw || raw.length > 120) return null;
  try {
    return new RegExp(raw, "gi");
  } catch {
    try {
      const escaped = raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      return new RegExp(escaped, "gi");
    } catch {
      return null;
    }
  }
}

interface ParsedGrepGroup {
  filePath: string;
  matches: Array<{ line: number; text: string }>;
}

function parseSearchOutput(raw: string):
  | { mode: "grep"; groups: ParsedGrepGroup[]; totalItems: number }
  | { mode: "paths"; paths: string[]; totalItems: number }
  | { mode: "text"; text: string; totalItems: number } {
  const trimmed = raw.trim();
  if (!trimmed) return { mode: "text", text: "", totalItems: 0 };
  const lines = trimmed.replace(/\r\n/g, "\n").split("\n").filter((l) => l.length > 0);
  if (lines.length === 0) return { mode: "text", text: "", totalItems: 0 };

  // 1. 尝试识别 `path:line:content`（rg / grep -n 输出）
  const grepLineRe = /^(.+?):(\d+):(.*)$/;
  let grepHits = 0;
  for (const l of lines.slice(0, 12)) {
    if (grepLineRe.test(l)) grepHits += 1;
  }
  if (grepHits > 0 && grepHits >= Math.ceil(Math.min(lines.length, 12) * 0.6)) {
    const groupMap = new Map<string, ParsedGrepGroup>();
    for (const l of lines) {
      const m = grepLineRe.exec(l);
      if (!m) continue;
      const filePath = m[1];
      const lineNo = Number(m[2]);
      const content = m[3];
      let grp = groupMap.get(filePath);
      if (!grp) {
        grp = { filePath, matches: [] };
        groupMap.set(filePath, grp);
      }
      grp.matches.push({ line: lineNo, text: content });
    }
    if (groupMap.size > 0) {
      const groups = Array.from(groupMap.values());
      const totalItems = groups.reduce((sum, g) => sum + g.matches.length, 0);
      return { mode: "grep", groups, totalItems };
    }
  }

  // 2. 尝试识别纯文件路径列表（Glob 输出）
  const looksLikePath = (s: string) =>
    !s.includes(" ") && !s.startsWith("{") && !s.startsWith("[") && (s.includes("/") || s.includes("\\") || /\.[a-z0-9]{1,8}$/i.test(s));
  const pathSample = lines.slice(0, 12);
  if (
    lines.length >= 1 &&
    pathSample.every(looksLikePath) &&
    !trimmed.startsWith("http")
  ) {
    return { mode: "paths", paths: lines, totalItems: lines.length };
  }

  return { mode: "text", text: trimmed, totalItems: lines.length };
}

/** 搜索结果卡片（借鉴 T3 Code FileSearchResults） */
function SearchToolDetailCard({ tool }: { tool: ToolCallItem }) {
  const [showAll, setShowAll] = useState(false);
  const args = useMemo(
    () => tryParseJsonObject(tool.input) ?? tryParseJsonObject(tool.target),
    [tool.input, tool.target]
  );

  const pattern = useMemo(() => {
    const p =
      (typeof args?.pattern === "string" && args.pattern) ||
      (typeof args?.query === "string" && args.query) ||
      "";
    if (p) return p;
    if (tool.target && !tool.target.trim().startsWith("{")) return tool.target.trim();
    return "";
  }, [args, tool.target]);

  const filters = useMemo(() => {
    const list: string[] = [];
    if (typeof args?.path === "string" && args.path.trim()) list.push(`目录: ${args.path.trim()}`);
    if (typeof args?.glob === "string" && args.glob.trim()) list.push(`过滤: ${args.glob.trim()}`);
    if (typeof args?.type === "string" && args.type.trim()) list.push(`类型: ${args.type.trim()}`);
    return list;
  }, [args]);

  const decodedOutput = useMemo(
    () => decodeEmbeddedTextOutput(tool.output ?? ""),
    [tool.output]
  );
  const parsed = useMemo(() => parseSearchOutput(decodedOutput), [decodedOutput]);
  const matcher = useMemo(() => buildSearchMatcher(pattern), [pattern]);
  const isError = tool.status === "error";

  const prettyFallback = useMemo(
    () => (parsed.mode === "text" ? formatPrettyJsonIfPossible(parsed.text) : null),
    [parsed]
  );

  return (
    <section className="zf-tool-card">
      <div className="zf-tool-card-head">
        <div className="zf-tool-card-head-left">
          <span className={`zf-edit-diff-op ${isError ? "is-delete" : ""}`.trim()}>搜索</span>
          <span className="zf-tool-search-pattern" title={pattern}>
            {pattern || "*"}
          </span>
        </div>
        <div className="zf-tool-card-head-right">
          {!isError && parsed.totalItems > 0 && parsed.mode !== "text" && (
            <span className="zf-tool-card-meta zf-tabular">
              {parsed.totalItems} 条命中
            </span>
          )}
          {decodedOutput && <CopyIconButton text={decodedOutput} title="复制搜索结果" />}
        </div>
      </div>

      {filters.length > 0 && (
        <div className="zf-tool-search-filters">
          {filters.map((f, i) => (
            <span key={i} className="zf-tool-filter-tag">
              {f}
            </span>
          ))}
        </div>
      )}

      {isError ? (
        <pre className="zf-tool-card-pre is-error">{decodedOutput || "搜索失败"}</pre>
      ) : !decodedOutput.trim() ? (
        <div className="zf-tool-card-empty">
          {tool.status === "running" ? "正在搜索…" : "无匹配结果"}
        </div>
      ) : parsed.mode === "grep" ? (
        <div className="zf-tool-card-body" role="region" aria-label="搜索结果">
          {(() => {
            let remaining = showAll ? Number.POSITIVE_INFINITY : SEARCH_VISIBLE_ITEMS;
            const rendered = parsed.groups.map((grp) => {
              if (remaining <= 0) return null;
              const slice = grp.matches.slice(0, remaining);
              remaining -= slice.length;
              return (
                <div key={grp.filePath} className="zf-tool-search-group">
                  <div className="zf-tool-search-file">
                    <PathLabel path={grp.filePath} />
                    <span className="zf-tool-card-meta zf-tabular">{grp.matches.length} 处</span>
                  </div>
                  <div className="zf-tool-read-table">
                    {slice.map((hit, idx) => (
                      <div key={`${hit.line}-${idx}`} className="zf-tool-read-row">
                        <span className="zf-tool-read-ln zf-tabular" aria-hidden="true">
                          {hit.line}
                        </span>
                        <code className="zf-tool-search-line">
                          {renderHighlightedMatches(hit.text, matcher)}
                        </code>
                      </div>
                    ))}
                  </div>
                </div>
              );
            });
            return rendered;
          })()}
          {!showAll && parsed.totalItems > SEARCH_VISIBLE_ITEMS && (
            <button
              type="button"
              className="zf-edit-diff-more"
              onClick={() => setShowAll(true)}
            >
              展开剩余 {parsed.totalItems - SEARCH_VISIBLE_ITEMS} 条匹配
            </button>
          )}
        </div>
      ) : parsed.mode === "paths" ? (
        <div className="zf-tool-card-body" role="region" aria-label="匹配文件列表">
          <div className="zf-tool-search-paths">
            {(showAll ? parsed.paths : parsed.paths.slice(0, SEARCH_VISIBLE_ITEMS)).map(
              (p, idx) => (
                <div key={`${p}-${idx}`} className="zf-tool-search-path-item">
                  <PathLabel path={p} />
                </div>
              )
            )}
          </div>
          {!showAll && parsed.paths.length > SEARCH_VISIBLE_ITEMS && (
            <button
              type="button"
              className="zf-edit-diff-more"
              onClick={() => setShowAll(true)}
            >
              展开剩余 {parsed.paths.length - SEARCH_VISIBLE_ITEMS} 个文件
            </button>
          )}
        </div>
      ) : (
        <div className="zf-tool-card-body" role="region" aria-label="搜索结果">
          {prettyFallback?.isJson ? (
            <pre
              className="zf-tool-card-pre"
              dangerouslySetInnerHTML={{
                __html: highlightCodeToHtml(prettyFallback.formatted, "json"),
              }}
            />
          ) : (
            <pre className="zf-tool-card-pre">{parsed.text}</pre>
          )}
        </div>
      )}
    </section>
  );
}

/** 通用 / MCP / zf_* 工具卡片（借鉴 T3 Code ToolCallBody） */
function GenericToolDetailCard({
  tool,
  fmt,
}: {
  tool: ToolCallItem;
  fmt: FormattedAction;
}) {
  const [showAllOut, setShowAllOut] = useState(false);
  const isError = tool.status === "error";

  const rawInput = useMemo(() => {
    const candidate = (tool.input && tool.input.trim()) || (fmt.detail && fmt.detail.trim()) || "";
    if (!candidate || candidate === tool.title.trim()) return "";
    return candidate;
  }, [tool.input, fmt.detail, tool.title]);

  const inputFormatted = useMemo(
    () => (rawInput ? formatPrettyJsonIfPossible(rawInput) : null),
    [rawInput]
  );

  const decodedOutput = useMemo(
    () => decodeEmbeddedTextOutput(tool.output ?? "").trim(),
    [tool.output]
  );
  const outputFormatted = useMemo(
    () => (decodedOutput ? formatPrettyJsonIfPossible(decodedOutput) : null),
    [decodedOutput]
  );
  const outLines = useMemo(
    () => (outputFormatted ? outputFormatted.formatted.replace(/\r\n/g, "\n").split("\n") : []),
    [outputFormatted]
  );
  const outIsClipped = !showAllOut && outLines.length > GENERIC_VISIBLE_LINES;
  const shownOutput = useMemo(
    () =>
      outIsClipped
        ? outLines.slice(0, GENERIC_VISIBLE_LINES).join("\n")
        : outputFormatted?.formatted ?? "",
    [outIsClipped, outLines, outputFormatted]
  );

  return (
    <section className="zf-tool-card">
      {inputFormatted && (
        <div className="zf-tool-kv-section">
          <div className="zf-tool-card-head">
            <div className="zf-tool-card-head-left">
              <span className="zf-edit-diff-op">入参</span>
              <span className="zf-tool-card-meta">{tool.title}</span>
            </div>
            <div className="zf-tool-card-head-right">
              <CopyIconButton text={inputFormatted.formatted} title="复制入参" />
            </div>
          </div>
          <div className="zf-tool-card-body">
            {inputFormatted.isJson ? (
              <pre
                className="zf-tool-card-pre"
                dangerouslySetInnerHTML={{
                  __html: highlightCodeToHtml(inputFormatted.formatted, "json"),
                }}
              />
            ) : (
              <pre className="zf-tool-card-pre">{inputFormatted.formatted}</pre>
            )}
          </div>
        </div>
      )}

      {outputFormatted && (
        <div className="zf-tool-kv-section">
          <div className="zf-tool-card-head">
            <div className="zf-tool-card-head-left">
              <span className={`zf-edit-diff-op ${isError ? "is-delete" : ""}`.trim()}>
                {isError ? "错误" : "输出"}
              </span>
              <span className="zf-tool-card-meta zf-tabular">
                {outLines.length > 1 ? `共 ${outLines.length} 行` : ""}
              </span>
            </div>
            <div className="zf-tool-card-head-right">
              <CopyIconButton text={outputFormatted.formatted} title="复制输出" />
            </div>
          </div>
          <div className="zf-tool-card-body">
            {outputFormatted.isJson && !isError ? (
              <pre
                className="zf-tool-card-pre"
                dangerouslySetInnerHTML={{
                  __html: highlightCodeToHtml(shownOutput, "json"),
                }}
              />
            ) : (
              <pre className={`zf-tool-card-pre ${isError ? "is-error" : ""}`.trim()}>
                {shownOutput}
              </pre>
            )}
          </div>
          {outIsClipped && (
            <button
              type="button"
              className="zf-edit-diff-more"
              onClick={() => setShowAllOut(true)}
            >
              展开剩余 {outLines.length - GENERIC_VISIBLE_LINES} 行
            </button>
          )}
        </div>
      )}

      {!inputFormatted && !outputFormatted && (
        <div className="zf-tool-card-empty">
          {tool.status === "running" ? "正在执行…" : "无详情输出"}
        </div>
      )}
    </section>
  );
}

/** 统一工具展开详情卡片入口（非编辑类工具按 iconKind 分发至对应结构化视图） */
export const ToolDetailView = memo(function ToolDetailView({
  tool,
  fmt,
}: {
  tool: ToolCallItem;
  fmt: FormattedAction;
}) {
  const lower = (tool.title || "").toLowerCase();
  const isZfTool =
    lower.startsWith("zf_") ||
    lower.startsWith("mcp__zeroflow-ui__") ||
    lower.startsWith("mcp__zeroflow-core__");

  if (!isZfTool && fmt.iconKind === "read") {
    return (
      <div className="zf-tool-detail-wrap">
        <ReadToolDetailCard tool={tool} />
      </div>
    );
  }
  if (!isZfTool && fmt.iconKind === "command") {
    return (
      <div className="zf-tool-detail-wrap">
        <CommandToolDetailCard tool={tool} fmt={fmt} />
      </div>
    );
  }
  if (!isZfTool && fmt.iconKind === "search") {
    return (
      <div className="zf-tool-detail-wrap">
        <SearchToolDetailCard tool={tool} />
      </div>
    );
  }
  return (
    <div className="zf-tool-detail-wrap">
      <GenericToolDetailCard tool={tool} fmt={fmt} />
    </div>
  );
});
