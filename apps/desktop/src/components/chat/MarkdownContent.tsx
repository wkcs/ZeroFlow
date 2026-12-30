import { Fragment, memo, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { CodeBlock } from "../ui";

type Align = "left" | "center" | "right" | undefined;

function isWordChar(ch: string | undefined): boolean {
  if (!ch) return false;
  return /[a-zA-Z0-9_]/.test(ch);
}

function findMatchingDelimiter(
  text: string,
  from: number,
  delim: string,
  wordBoundaryOnly = false
): number {
  let i = from;
  while (i < text.length) {
    if (text[i] === "\\") {
      i += 2;
      continue;
    }
    if (text[i] === "`") {
      const closeTick = text.indexOf("`", i + 1);
      i = closeTick >= 0 ? closeTick + 1 : i + 1;
      continue;
    }
    if (text.startsWith(delim, i)) {
      if (i > from && text[i - 1] !== " ") {
        if (!wordBoundaryOnly || !isWordChar(text[i + delim.length])) {
          return i;
        }
      }
    }
    i += 1;
  }
  return -1;
}

function renderInline(
  text: string,
  keyPrefix = "in",
  transformText?: (text: string, keyPrefix: string) => ReactNode[]
): ReactNode[] {
  const out: ReactNode[] = [];
  let buf = "";
  let idx = 0;
  let k = 0;

  const flushText = () => {
    if (buf) {
      if (transformText) {
        out.push(...transformText(buf, `${keyPrefix}-tx-${k++}`));
      } else {
        out.push(buf);
      }
      buf = "";
    }
  };

  while (idx < text.length) {
    const ch = text[idx];

    // 1. Backslash escapes
    if (ch === "\\" && idx + 1 < text.length && /[\\`*_{}[\]()#+\-.!~|]/.test(text[idx + 1])) {
      buf += text[idx + 1];
      idx += 2;
      continue;
    }

    // 2. Inline code spans (``...`` or `...`)
    if (ch === "`") {
      let tickLen = 1;
      while (text[idx + tickLen] === "`") tickLen += 1;
      const ticks = "`".repeat(tickLen);
      const end = text.indexOf(ticks, idx + tickLen);
      if (end > idx) {
        flushText();
        const codeText = text.slice(idx + tickLen, end).replace(/^\s+|\s+$/g, (m) =>
          m.length > 1 ? " " : m
        );
        out.push(
          <code key={`${keyPrefix}-c-${k++}`} className="zf-inline-code">
            {codeText}
          </code>
        );
        idx = end + tickLen;
        continue;
      }
    }

    // 3. Markdown images ![alt](href)
    if (ch === "!" && text[idx + 1] === "[") {
      const closeBracket = text.indexOf("]", idx + 2);
      if (closeBracket > idx + 1 && text[closeBracket + 1] === "(") {
        const closeParen = text.indexOf(")", closeBracket + 2);
        if (closeParen > closeBracket + 1) {
          const alt = text.slice(idx + 2, closeBracket);
          const href = text.slice(closeBracket + 2, closeParen).trim();
          const safeImg =
            /^https?:\/\//i.test(href) || /^data:image\/(png|jpe?g|gif|webp|bmp|svg\+xml);base64,/i.test(href);
          if (safeImg) {
            flushText();
            out.push(
              <img
                key={`${keyPrefix}-img-${k++}`}
                className="zf-md-img"
                src={href}
                alt={alt}
                loading="lazy"
              />
            );
            idx = closeParen + 1;
            continue;
          }
        }
      }
    }

    // 4. Markdown links [label](href)
    if (ch === "[") {
      const closeBracket = text.indexOf("]", idx + 1);
      if (closeBracket > idx && text[closeBracket + 1] === "(") {
        const closeParen = text.indexOf(")", closeBracket + 2);
        if (closeParen > closeBracket + 1) {
          const label = text.slice(idx + 1, closeBracket);
          const href = text.slice(closeBracket + 2, closeParen).trim();
          const safe =
            href &&
            !/^\s*javascript:/i.test(href) &&
            !/^\s*data:/i.test(href);
          if (safe) {
            flushText();
            out.push(
              <a
                key={`${keyPrefix}-a-${k++}`}
                className="zf-md-link"
                href={href}
                target="_blank"
                rel="noreferrer"
              >
                {renderInline(label, `${keyPrefix}-al-${k}`, transformText)}
              </a>
            );
            idx = closeParen + 1;
            continue;
          }
        }
      }
    }

    // 4. Bare HTTP(S) URLs
    if ((text.startsWith("https://", idx) || text.startsWith("http://", idx)) && (idx === 0 || /[\s(]/.test(text[idx - 1]))) {
      const urlMatch = /^(https?:\/\/[^\s<>()]+)/.exec(text.slice(idx));
      if (urlMatch) {
        const cleanUrl = urlMatch[1].replace(/[.,;:!?]+$/, "");
        flushText();
        out.push(
          <a
            key={`${keyPrefix}-u-${k++}`}
            className="zf-md-link"
            href={cleanUrl}
            target="_blank"
            rel="noreferrer"
          >
            {cleanUrl}
          </a>
        );
        idx += cleanUrl.length;
        continue;
      }
    }

    // 5. Bold + Italic ***...***
    if (text.startsWith("***", idx) && text[idx + 3] && text[idx + 3] !== " ") {
      const end = findMatchingDelimiter(text, idx + 3, "***");
      if (end > idx + 3) {
        flushText();
        const inner = text.slice(idx + 3, end);
        out.push(
          <strong key={`${keyPrefix}-bi-${k++}`}>
            <em>{renderInline(inner, `${keyPrefix}-bii-${k}`, transformText)}</em>
          </strong>
        );
        idx = end + 3;
        continue;
      }
    }

    // 6. Bold **...**
    if (text.startsWith("**", idx) && text[idx + 2] && text[idx + 2] !== " ") {
      const end = findMatchingDelimiter(text, idx + 2, "**");
      if (end > idx + 2) {
        flushText();
        const inner = text.slice(idx + 2, end);
        out.push(
          <strong key={`${keyPrefix}-b-${k++}`}>
            {renderInline(inner, `${keyPrefix}-bi-${k}`, transformText)}
          </strong>
        );
        idx = end + 2;
        continue;
      }
    }

    // 7. Strikethrough ~~...~~
    if (text.startsWith("~~", idx) && text[idx + 2] && text[idx + 2] !== " ") {
      const end = findMatchingDelimiter(text, idx + 2, "~~");
      if (end > idx + 2) {
        flushText();
        const inner = text.slice(idx + 2, end);
        out.push(
          <del key={`${keyPrefix}-s-${k++}`}>
            {renderInline(inner, `${keyPrefix}-si-${k}`, transformText)}
          </del>
        );
        idx = end + 2;
        continue;
      }
    }

    // 8. Italic *...*
    if (ch === "*" && text[idx + 1] !== "*" && text[idx + 1] && text[idx + 1] !== " ") {
      const end = findMatchingDelimiter(text, idx + 1, "*");
      if (end > idx + 1) {
        flushText();
        const inner = text.slice(idx + 1, end);
        out.push(
          <em key={`${keyPrefix}-e-${k++}`}>
            {renderInline(inner, `${keyPrefix}-ei-${k}`, transformText)}
          </em>
        );
        idx = end + 1;
        continue;
      }
    }

    // 9. Word-boundary _..._ (never touches mcp__zeroflow-ui__zf_review_request)
    if (
      ch === "_" &&
      text[idx + 1] !== "_" &&
      !isWordChar(text[idx - 1]) &&
      text[idx + 1] &&
      text[idx + 1] !== " "
    ) {
      const end = findMatchingDelimiter(text, idx + 1, "_", true);
      if (end > idx + 1) {
        flushText();
        const inner = text.slice(idx + 1, end);
        out.push(
          <em key={`${keyPrefix}-eu-${k++}`}>
            {renderInline(inner, `${keyPrefix}-eui-${k}`, transformText)}
          </em>
        );
        idx = end + 1;
        continue;
      }
    }

    buf += ch;
    idx += 1;
  }

  flushText();
  return out;
}

const FENCE_OPEN_RE = /^\s{0,3}(`{3,}|~{3,})\s*([^\s]*)\s*$/;
const HEADING_RE = /^\s{0,3}(#{1,6})\s+(.+?)\s*#*$/;
const HR_RE = /^\s{0,3}(?:---+|\*\*\*+|___+)\s*$/;
const QUOTE_RE = /^\s{0,3}>\s?(.*)$/;
const TABLE_SEP_RE = /^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)*\|?\s*$/;
const LIST_ITEM_RE = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;

function splitTableRow(line: string): string[] {
  let trimmed = line.trim();
  if (trimmed.startsWith("|")) trimmed = trimmed.slice(1);
  if (trimmed.endsWith("|") && !trimmed.endsWith("\\|")) {
    trimmed = trimmed.slice(0, -1);
  }
  const cells: string[] = [];
  let cur = "";
  for (let i = 0; i < trimmed.length; i += 1) {
    if (trimmed[i] === "\\" && trimmed[i + 1] === "|") {
      cur += "|";
      i += 1;
    } else if (trimmed[i] === "|") {
      cells.push(cur.trim());
      cur = "";
    } else {
      cur += trimmed[i];
    }
  }
  cells.push(cur.trim());
  return cells;
}

function parseTableAligns(sepLine: string): Align[] {
  return splitTableRow(sepLine).map((cell) => {
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    if (left) return "left";
    return undefined;
  });
}

function isBlockStart(lines: string[], idx: number): boolean {
  const line = lines[idx];
  if (!line.trim()) return true;
  if (FENCE_OPEN_RE.test(line)) return true;
  if (HEADING_RE.test(line)) return true;
  if (HR_RE.test(line)) return true;
  if (QUOTE_RE.test(line)) return true;
  if (LIST_ITEM_RE.test(line)) return true;
  if (line.includes("|") && idx + 1 < lines.length && TABLE_SEP_RE.test(lines[idx + 1])) {
    return true;
  }
  return false;
}

function parseList(
  lines: string[],
  startIdx: number,
  baseIndent: number,
  keyPrefix: string,
  transformText?: (text: string, keyPrefix: string) => ReactNode[]
): { node: ReactNode; nextIdx: number } {
  const firstMatch = LIST_ITEM_RE.exec(lines[startIdx])!;
  const ordered = /^\d+/.test(firstMatch[2]);
  const Tag = ordered ? "ol" : "ul";

  interface ParsedItem {
    text: string;
    taskChecked: boolean | null;
    children: ReactNode[];
  }
  const items: ParsedItem[] = [];
  let i = startIdx;

  while (i < lines.length) {
    if (!lines[i].trim()) {
      // Check whether the next non-blank line continues this list at baseIndent
      let peek = i + 1;
      while (peek < lines.length && !lines[peek].trim()) peek += 1;
      const nextMatch = peek < lines.length ? LIST_ITEM_RE.exec(lines[peek]) : null;
      if (nextMatch && nextMatch[1].length >= baseIndent) {
        i = peek;
        continue;
      }
      break;
    }

    const m = LIST_ITEM_RE.exec(lines[i]);
    if (!m) break;
    const indent = m[1].length;
    const itemOrdered = /^\d+/.test(m[2]);

    if (indent < baseIndent || (indent === baseIndent && itemOrdered !== ordered)) {
      break;
    }

    if (indent > baseIndent) {
      if (items.length > 0) {
        const sub = parseList(lines, i, indent, `${keyPrefix}-sub-${i}`, transformText);
        items[items.length - 1].children.push(sub.node);
        i = sub.nextIdx;
        continue;
      }
    }

    let rawText = m[3];
    let taskChecked: boolean | null = null;
    const taskMatch = /^\[([ xX])\]\s+(.*)$/.exec(rawText);
    if (taskMatch) {
      taskChecked = taskMatch[1].toLowerCase() === "x";
      rawText = taskMatch[2];
    }

    // Collect continuation indented lines belonging to the same list item
    i += 1;
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !isBlockStart(lines, i)
    ) {
      rawText += `\n${lines[i].trim()}`;
      i += 1;
    }

    items.push({ text: rawText, taskChecked, children: [] });
  }

  const node = (
    <Tag key={`${keyPrefix}-l-${startIdx}`}>
      {items.map((item, idx) => (
        <li key={idx}>
          {item.taskChecked !== null && (
            <input type="checkbox" readOnly checked={item.taskChecked} />
          )}
          {item.text.split("\n").map((seg, si) => (
            <Fragment key={si}>
              {si > 0 && <br />}
              {renderInline(seg, `${keyPrefix}-li-${idx}-${si}`, transformText)}
            </Fragment>
          ))}
          {item.children}
        </li>
      ))}
    </Tag>
  );

  return { node, nextIdx: i };
}

interface FrontmatterEntry {
  key: string;
  value: string;
}

function extractFrontmatter(rawLines: string[]): {
  frontmatter: FrontmatterEntry[];
  frontmatterRaw: string;
  bodyLines: string[];
  bodyLineOffset: number;
} {
  if (rawLines.length < 3 || rawLines[0].trim() !== "---") {
    return { frontmatter: [], frontmatterRaw: "", bodyLines: rawLines, bodyLineOffset: 0 };
  }
  const maxScan = Math.min(rawLines.length, 48);
  let closeIdx = -1;
  for (let i = 1; i < maxScan; i += 1) {
    const t = rawLines[i].trim();
    if (t === "---" || t === "...") {
      closeIdx = i;
      break;
    }
  }
  if (closeIdx < 1) {
    return { frontmatter: [], frontmatterRaw: "", bodyLines: rawLines, bodyLineOffset: 0 };
  }

  const block = rawLines.slice(1, closeIdx);
  const entries: FrontmatterEntry[] = [];
  let hasKeyValue = false;
  for (const line of block) {
    if (!line.trim() || line.trim().startsWith("#")) continue;
    const m = /^([A-Za-z0-9_.-]+)\s*:\s*(.*)$/.exec(line);
    if (m) {
      hasKeyValue = true;
      const val = m[2].trim();
      if (val) {
        entries.push({ key: m[1], value: val.replace(/^["']|["']$/g, "") });
      }
    } else if (/^\s+/.test(line)) {
      // Nested YAML line inside frontmatter (e.g. zf_template)
      continue;
    } else {
      // Not valid YAML frontmatter; treat original document as normal markdown
      return { frontmatter: [], frontmatterRaw: "", bodyLines: rawLines, bodyLineOffset: 0 };
    }
  }
  if (!hasKeyValue) {
    return { frontmatter: [], frontmatterRaw: "", bodyLines: rawLines, bodyLineOffset: 0 };
  }
  return {
    frontmatter: entries,
    frontmatterRaw: rawLines.slice(1, closeIdx).join("\n"),
    bodyLines: rawLines.slice(closeIdx + 1),
    bodyLineOffset: closeIdx + 1,
  };
}

function stripHtmlCommentsOutsideFences(lines: string[], preserveLineCount = false): string[] {
  const out: string[] = [];
  let fenceChar: string | null = null;
  let fenceLen = 0;
  let inComment = false;

  for (const line of lines) {
    if (fenceChar) {
      out.push(line);
      const trimmed = line.trim();
      if (
        trimmed.startsWith(fenceChar.repeat(fenceLen)) &&
        trimmed.split("").every((c) => c === fenceChar)
      ) {
        fenceChar = null;
        fenceLen = 0;
      }
      continue;
    }

    const fenceOpen = FENCE_OPEN_RE.exec(line);
    if (fenceOpen && !inComment) {
      fenceChar = fenceOpen[1][0];
      fenceLen = fenceOpen[1].length;
      out.push(line);
      continue;
    }

    if (inComment) {
      const endIdx = line.indexOf("-->");
      if (endIdx >= 0) {
        inComment = false;
        const rest = line.slice(endIdx + 3);
        if (rest.trim()) out.push(rest);
      }
      continue;
    }

    // Strip single-line HTML comments or enter multi-line HTML comment (respecting inline code spans)
    let outLine = "";
    let idx = 0;
    let hadComment = false;
    while (idx < line.length) {
      if (line[idx] === "`") {
        let tickLen = 1;
        while (line[idx + tickLen] === "`") tickLen += 1;
        const ticks = "`".repeat(tickLen);
        const end = line.indexOf(ticks, idx + tickLen);
        if (end > idx) {
          outLine += line.slice(idx, end + tickLen);
          idx = end + tickLen;
          continue;
        }
      }
      if (line.startsWith("<!--", idx)) {
        hadComment = true;
        const endIdx = line.indexOf("-->", idx + 4);
        if (endIdx >= 0) {
          idx = endIdx + 3;
          continue;
        }
        inComment = true;
        break;
      }
      outLine += line[idx];
      idx += 1;
    }

    if (hadComment && !outLine.trim()) {
      if (preserveLineCount) out.push("");
      continue;
    }
    out.push(outLine);
  }
  return out;
}

export interface MarkdownBlockMeta {
  /** 原文 1-indexed 起始行号 */
  lineStart: number;
  /** 原文 1-indexed 结束行号（含） */
  lineEnd: number;
  /** 该块原文首行摘要（用于行内批注 quoted_snippet） */
  rawText: string;
  blockIndex: number;
}

export type MarkdownBlockWrapper = (meta: MarkdownBlockMeta, children: ReactNode) => ReactNode;

function parseBlocks(
  lines: string[],
  compact: boolean,
  codeMaxHeight: number,
  keyPrefix = "b",
  lineOffset = 0,
  wrapBlock?: MarkdownBlockWrapper,
  transformText?: (text: string, keyPrefix: string) => ReactNode[]
): ReactNode[] {
  const nodes: ReactNode[] = [];
  let i = 0;
  let blockIdx = 0;

  const pushBlock = (startIdx: number, endIdxExclusive: number, element: ReactNode) => {
    if (!wrapBlock) {
      nodes.push(element);
      return;
    }
    const lineStart = lineOffset + startIdx + 1;
    const lineEnd = lineOffset + Math.max(startIdx + 1, endIdxExclusive);
    const firstNonEmpty =
      lines.slice(startIdx, endIdxExclusive).find((l) => l.trim().length > 0)?.trim() ?? "";
    const curBlock = blockIdx;
    blockIdx += 1;
    nodes.push(
      <Fragment key={`${keyPrefix}-wrap-${curBlock}-${lineStart}`}>
        {wrapBlock(
          {
            lineStart,
            lineEnd,
            rawText: firstNonEmpty.slice(0, 140),
            blockIndex: curBlock,
          },
          element
        )}
      </Fragment>
    );
  };

  while (i < lines.length) {
    const line = lines[i];

    if (!line.trim()) {
      i += 1;
      continue;
    }

    const startI = i;

    // 1. Fenced code block (also gracefully renders unclosed streaming fence)
    const fenceOpen = FENCE_OPEN_RE.exec(line);
    if (fenceOpen) {
      const fenceChar = fenceOpen[1][0];
      const fenceLen = fenceOpen[1].length;
      const lang = fenceOpen[2] || "text";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length) {
        const trimmed = lines[i].trim();
        if (
          trimmed.startsWith(fenceChar.repeat(fenceLen)) &&
          trimmed.split("").every((c) => c === fenceChar)
        ) {
          i += 1;
          break;
        }
        codeLines.push(lines[i]);
        i += 1;
      }
      pushBlock(
        startI,
        i,
        <CodeBlock
          key={`${keyPrefix}-code-${i}`}
          language={lang}
          code={codeLines.join("\n")}
          maxHeight={codeMaxHeight}
        />
      );
      continue;
    }

    // 2. ATX Heading (H1-H6)
    const heading = HEADING_RE.exec(line);
    if (heading) {
      const level = heading[1].length;
      const HeadingTag = `h${level}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
      i += 1;
      pushBlock(
        startI,
        i,
        <HeadingTag key={`${keyPrefix}-h-${startI}`}>
          {renderInline(heading[2], `${keyPrefix}-hi-${startI}`, transformText)}
        </HeadingTag>
      );
      continue;
    }

    // 3. Horizontal rule
    if (HR_RE.test(line)) {
      i += 1;
      pushBlock(startI, i, <hr key={`${keyPrefix}-hr-${startI}`} className="zf-md-hr" />);
      continue;
    }

    // 4. GFM Table
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      TABLE_SEP_RE.test(lines[i + 1])
    ) {
      const headers = splitTableRow(line);
      const aligns = parseTableAligns(lines[i + 1]);
      const rows: string[][] = [];
      let r = i + 2;
      while (r < lines.length && lines[r].trim() && lines[r].includes("|")) {
        rows.push(splitTableRow(lines[r]));
        r += 1;
      }
      i = r;
      pushBlock(
        startI,
        i,
        <div key={`${keyPrefix}-tbl-${startI}`} className="zf-md-table-wrap">
          <table className="zf-md-table">
            <thead>
              <tr>
                {headers.map((h, ci) => (
                  <th key={ci} style={aligns[ci] ? { textAlign: aligns[ci] } : undefined}>
                    {renderInline(h, `${keyPrefix}-th-${startI}-${ci}`, transformText)}
                  </th>
                ))}
              </tr>
            </thead>
            {rows.length > 0 && (
              <tbody>
                {rows.map((row, ri) => (
                  <tr key={ri}>
                    {headers.map((_, ci) => (
                      <td
                        key={ci}
                        style={aligns[ci] ? { textAlign: aligns[ci] } : undefined}
                      >
                        {renderInline(row[ci] ?? "", `${keyPrefix}-td-${startI}-${ri}-${ci}`, transformText)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
      );
      continue;
    }

    // 5. Blockquote
    if (QUOTE_RE.test(line)) {
      const innerLines: string[] = [];
      while (i < lines.length) {
        const qm = QUOTE_RE.exec(lines[i]);
        if (!qm) break;
        innerLines.push(qm[1]);
        i += 1;
      }
      pushBlock(
        startI,
        i,
        <blockquote key={`${keyPrefix}-q-${startI}`} className="zf-md-quote">
          {parseBlocks(innerLines, compact, codeMaxHeight, `${keyPrefix}-qi-${startI}`, 0, undefined, transformText)}
        </blockquote>
      );
      continue;
    }

    // 6. List (ordered, unordered, nested, task)
    const lm = LIST_ITEM_RE.exec(line);
    if (lm) {
      const parsed = parseList(lines, i, lm[1].length, `${keyPrefix}-lst-${i}`, transformText);
      i = parsed.nextIdx;
      pushBlock(startI, i, parsed.node);
      continue;
    }

    // 7. Paragraph
    const paraLines: string[] = [];
    while (i < lines.length && lines[i].trim() !== "" && !isBlockStart(lines, i)) {
      paraLines.push(lines[i]);
      i += 1;
    }
    if (paraLines.length > 0) {
      pushBlock(
        startI,
        i,
        <p key={`${keyPrefix}-p-${startI}`}>
          {paraLines.map((pl, pi) => (
            <Fragment key={pi}>
              {pi > 0 && <br />}
              {renderInline(pl, `${keyPrefix}-pi-${startI}-${pi}`, transformText)}
            </Fragment>
          ))}
        </p>
      );
    } else {
      i += 1;
    }
  }

  return nodes;
}

export const MarkdownContent = memo(function MarkdownContent({
  content,
  compact = false,
  variant = "chat",
  renderBlockWrapper,
  transformText,
}: {
  content: string;
  compact?: boolean;
  variant?: "chat" | "document";
  /** 可选块级包装器：用于 Gerrit 风格 Markdown 原位批注，接收精确原文 1-indexed 行区间 */
  renderBlockWrapper?: MarkdownBlockWrapper;
  /** 可选纯文本转换器：用于群聊 `@成员` 显示名高亮等行内渲染（自动跳过代码与 URL）。 */
  transformText?: (text: string, keyPrefix: string) => ReactNode[];
}) {
  if (!content.trim()) return null;
  const rawLines = content.replace(/\r\n/g, "\n").split("\n");
  const { frontmatter, frontmatterRaw, bodyLines, bodyLineOffset } = extractFrontmatter(rawLines);
  const cleanedLines = stripHtmlCommentsOutsideFences(bodyLines, Boolean(renderBlockWrapper));
  const codeMaxHeight = compact ? 180 : variant === "document" ? 520 : 320;
  const cls = [
    "zf-md",
    compact ? "is-compact" : "",
    variant === "document" ? "is-document" : "",
    renderBlockWrapper ? "is-annotatable" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={cls}>
      {frontmatter.length > 0 && (
        <details className="zf-md-frontmatter" aria-label="文档元数据">
          <summary className="zf-md-fm-summary">
            <ChevronRight className="zf-md-fm-chevron" size={12} strokeWidth={1.5} aria-hidden="true" />
            <span>元数据</span>
            <span className="zf-md-fm-count zf-tabular">{frontmatter.length} 项</span>
          </summary>
          <pre className="zf-md-fm-code">{frontmatterRaw}</pre>
        </details>
      )}
      {parseBlocks(
        cleanedLines,
        compact,
        codeMaxHeight,
        "b",
        bodyLineOffset,
        renderBlockWrapper,
        transformText
      )}
    </div>
  );
});
