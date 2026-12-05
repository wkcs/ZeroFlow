import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button } from "./Button";

export function CodeBlock({
  code,
  title,
  language,
  maxHeight,
}: {
  code: string;
  title?: string;
  language?: string;
  maxHeight?: number | string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // ignore clipboard errors
    }
  };

  return (
    <div className="zf-codeblock">
      {(title || language) && (
        <div className="zf-codeblock-header">
          <span className="zf-mono" style={{ display: "inline-flex", gap: 8, alignItems: "center" }}>
            {title && <strong style={{ color: "var(--zf-text-secondary)", fontWeight: 500 }}>{title}</strong>}
            {language && <span>{language}</span>}
          </span>
          <Button variant="ghost" size="xs" onClick={() => void handleCopy()}>
            {copied ? <Check size={12} /> : <Copy size={12} />}
            {copied ? "已复制" : "复制"}
          </Button>
        </div>
      )}
      <pre
        className="zf-codeblock-pre"
        style={maxHeight ? { maxHeight, overflowY: "auto" } : undefined}
      >
        {code}
      </pre>
    </div>
  );
}
