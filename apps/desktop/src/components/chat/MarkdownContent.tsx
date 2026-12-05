import { Fragment, type ReactNode } from "react";
import { CodeBlock } from "../ui";

function renderInline(text: string): ReactNode[] {
  const parts: ReactNode[] = [];
  const regex = /(`[^`]+`|\*\*[^*]+\*\*)/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let key = 0;

  while ((match = regex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parts.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      parts.push(
        <code key={`c-${key++}`} className="zf-inline-code">
          {token.slice(1, -1)}
        </code>
      );
    } else if (token.startsWith("**") && token.endsWith("**")) {
      parts.push(<strong key={`b-${key++}`}>{token.slice(2, -2)}</strong>);
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    parts.push(text.slice(lastIndex));
  }
  return parts;
}

function renderTextBlock(block: string, blockKey: number): ReactNode {
  const lines = block.split("\n");
  const nodes: ReactNode[] = [];
  let listItems: Array<{ ordered: boolean; text: string }> = [];
  let listOrdered = false;

  const flushList = (keySuffix: number) => {
    if (listItems.length === 0) return;
    const Tag = listOrdered ? "ol" : "ul";
    nodes.push(
      <Tag key={`list-${blockKey}-${keySuffix}`} className="zf-md-list">
        {listItems.map((item, idx) => (
          <li key={idx}>{renderInline(item.text)}</li>
        ))}
      </Tag>
    );
    listItems = [];
  };

  lines.forEach((line, idx) => {
    const trimmed = line.trim();
    if (!trimmed) {
      flushList(idx);
      return;
    }

    const headingMatch = /^(#{1,3})\s+(.+)$/.exec(trimmed);
    if (headingMatch) {
      flushList(idx);
      const level = headingMatch[1].length;
      nodes.push(
        <div key={`h-${blockKey}-${idx}`} className={`zf-md-heading is-h${level}`}>
          {renderInline(headingMatch[2])}
        </div>
      );
      return;
    }

    const ulMatch = /^[-*]\s+(.+)$/.exec(trimmed);
    if (ulMatch) {
      if (listItems.length > 0 && listOrdered) flushList(idx);
      listOrdered = false;
      listItems.push({ ordered: false, text: ulMatch[1] });
      return;
    }

    const olMatch = /^\d+\.\s+(.+)$/.exec(trimmed);
    if (olMatch) {
      if (listItems.length > 0 && !listOrdered) flushList(idx);
      listOrdered = true;
      listItems.push({ ordered: true, text: olMatch[1] });
      return;
    }

    flushList(idx);
    nodes.push(
      <p key={`p-${blockKey}-${idx}`} className="zf-md-p">
        {renderInline(line)}
      </p>
    );
  });

  flushList(lines.length);
  return <Fragment key={blockKey}>{nodes}</Fragment>;
}

export function MarkdownContent({ content }: { content: string }) {
  if (!content.trim()) return null;

  const segments: Array<{ type: "text" | "code"; lang?: string; body: string }> = [];
  const fenceRegex = /```([a-zA-Z0-9_-]*)\n([\s\S]*?)```/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = fenceRegex.exec(content)) !== null) {
    if (match.index > lastIndex) {
      segments.push({ type: "text", body: content.slice(lastIndex, match.index) });
    }
    segments.push({ type: "code", lang: match[1] || "text", body: match[2].replace(/\n$/, "") });
    lastIndex = fenceRegex.lastIndex;
  }

  if (lastIndex < content.length) {
    segments.push({ type: "text", body: content.slice(lastIndex) });
  }

  return (
    <div className="zf-md">
      {segments.map((seg, i) =>
        seg.type === "code" ? (
          <CodeBlock key={i} language={seg.lang} code={seg.body} maxHeight={260} />
        ) : (
          renderTextBlock(seg.body, i)
        )
      )}
    </div>
  );
}
