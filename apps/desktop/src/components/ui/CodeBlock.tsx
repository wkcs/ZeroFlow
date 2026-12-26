import { useMemo, useState } from "react";
import { Check, Copy } from "lucide-react";
import { highlightCodeToHtml, normalizeHighlightLang } from "../../utils/highlight";
import { Button } from "./Button";

export function CodeBlock({
  code,
  title,
  language,
  maxHeight,
  fill = false,
}: {
  code: string;
  title?: string;
  language?: string;
  maxHeight?: number | string;
  fill?: boolean;
}) {
  const [copied, setCopied] = useState(false);

  const normalizedLang = useMemo(() => normalizeHighlightLang(language), [language]);
  const highlightedHtml = useMemo(
    () => (normalizedLang && normalizedLang !== "plaintext" ? highlightCodeToHtml(code, normalizedLang) : null),
    [code, normalizedLang]
  );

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
    <div className={`zf-codeblock ${fill ? "is-fill" : ""}`.trim()}>
      {(title || language) && (
        <div className="zf-codeblock-header">
          <span className="zf-mono" style={{ display: "inline-flex", gap: 8, alignItems: "center", minWidth: 0 }}>
            {title && (
              <strong
                style={{
                  color: "var(--zf-text-secondary)",
                  fontWeight: 500,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {title}
              </strong>
            )}
            {language && <span style={{ flexShrink: 0 }}>{language}</span>}
          </span>
          <Button variant="ghost" size="xs" onClick={() => void handleCopy()}>
            {copied ? <Check size={12} /> : <Copy size={12} />}
            {copied ? "已复制" : "复制"}
          </Button>
        </div>
      )}
      <pre
        className="zf-codeblock-pre"
        style={!fill && maxHeight ? { maxHeight, overflowY: "auto" } : undefined}
      >
        {highlightedHtml !== null ? (
          <code
            className={`hljs language-${normalizedLang}`}
            dangerouslySetInnerHTML={{ __html: highlightedHtml }}
          />
        ) : (
          code
        )}
      </pre>
    </div>
  );
}
