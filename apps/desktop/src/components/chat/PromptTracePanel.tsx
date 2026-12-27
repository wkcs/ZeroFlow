import { useMemo, useState } from "react";
import { Check, Copy, Terminal } from "lucide-react";
import { MarkdownContent } from "./MarkdownContent";
import type { PromptTrace } from "./chatTypes";

function formatBytes(bytes?: number): string {
  if (!bytes || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

function CopyTextButton({
  text,
  label = "复制",
  title,
}: {
  text: string;
  label?: string;
  title?: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    if (typeof navigator !== "undefined" && navigator.clipboard && text) {
      void navigator.clipboard.writeText(text).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  return (
    <button
      type="button"
      className="zf-prompt-copy-btn"
      title={title ?? label}
      aria-label={title ?? label}
      onClick={(e) => {
        e.stopPropagation();
        handleCopy();
      }}
    >
      {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
      <span>{copied ? "已复制" : label}</span>
    </button>
  );
}

/** 轻量「实际发送消息」展开面板：仅展示发送给 AI 的那条消息全文，不含系统提示词或装配清单。 */
export function PromptTracePanel({ trace }: { trace: PromptTrace }) {
  const text = trace.user_prompt ?? "";
  const bytes = trace.user_prompt_bytes ?? new TextEncoder().encode(text).length;

  return (
    <div className="zf-prompt-panel" role="region" aria-label="实际发送给 AI 的消息">
      <div className="zf-prompt-panel-head">
        <span className="zf-prompt-panel-title">
          <Terminal size={12} strokeWidth={1.5} />
          <span>实际发送消息</span>
          <span className="zf-prompt-tab-size zf-tabular">{formatBytes(bytes)}</span>
        </span>
        <CopyTextButton text={text} label="复制" title="复制实际发送给 AI 的消息" />
      </div>
      <pre className="zf-prompt-pre zf-mono">{text || "（空）"}</pre>
    </div>
  );
}

/** 节点任务派发 / 唤醒节点续跑 / Agent 消息通知卡片正文：直接完整展示实际发送给 AI 的消息全文。 */
export function DispatchPromptCardBody({
  content,
  dispatchHeader,
  promptTrace,
}: {
  content: string;
  dispatchHeader?: string;
  promptTrace?: PromptTrace;
}) {
  const userPrompt = promptTrace?.user_prompt?.trim() ? promptTrace.user_prompt : "";

  // 解析卡片标题行：优先使用结构化 dispatchHeader，否则从历史 Markdown 首行提取
  const { headerText, fallbackBody } = useMemo(() => {
    if (dispatchHeader && dispatchHeader.trim()) {
      return { headerText: dispatchHeader.trim(), fallbackBody: content };
    }
    const m = /^\*\*([^\r\n]+)\*\*\r?\n\r?\n([\s\S]*)$/.exec(content);
    if (m) {
      return { headerText: m[1].trim(), fallbackBody: m[2] };
    }
    return { headerText: "", fallbackBody: content };
  }, [content, dispatchHeader]);

  const displayedPrompt = userPrompt || fallbackBody;
  const bytes =
    promptTrace?.user_prompt_bytes ?? new TextEncoder().encode(displayedPrompt).length;

  return (
    <div className="zf-dispatch-card">
      <div className="zf-dispatch-card-head">
        <div className="zf-dispatch-card-title">{headerText || "节点任务派发"}</div>
        <div className="zf-dispatch-card-actions">
          <span className="zf-dispatch-card-size zf-tabular">{formatBytes(bytes)}</span>
          <CopyTextButton
            text={displayedPrompt}
            label="复制"
            title="复制实际发送给 AI 的消息"
          />
        </div>
      </div>

      <div className="zf-dispatch-card-body">
        <MarkdownContent content={displayedPrompt} compact />
      </div>
    </div>
  );
}
