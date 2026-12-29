import { memo, useMemo, useState } from "react";
import { Check, Copy } from "lucide-react";
import { highlightLineToHtml, inferHighlightLanguage } from "../../utils/highlight";
import {
  splitDisplayPath,
  type EditFileDiff,
  type EditFileOperation,
  type ParsedEditToolContent,
} from "./editToolDiff";

const OP_LABEL: Record<EditFileOperation, string> = {
  edit: "编辑",
  write: "写入",
  create: "新建",
  delete: "删除",
  patch: "补丁",
};

const DEFAULT_VISIBLE_LINES = 160;

/** 紧凑的 `+N -M` 变更行数徽标（借鉴 t3code DiffStatLabel） */
export const DiffStatBadge = memo(function DiffStatBadge({
  additions,
  deletions,
  className = "",
}: {
  additions: number;
  deletions: number;
  className?: string;
}) {
  if (additions === 0 && deletions === 0) return null;
  return (
    <span
      className={`zf-tl-diff-stat zf-tabular ${className}`.trim()}
      role="group"
      aria-label={`新增 ${additions} 行，删除 ${deletions} 行`}
    >
      {additions > 0 && <span className="is-add">+{additions}</span>}
      {deletions > 0 && <span className="is-del">-{deletions}</span>}
    </span>
  );
});

function buildCopyText(file: EditFileDiff): string {
  return file.lines
    .map((line) => {
      if (line.kind === "add") return `+${line.text}`;
      if (line.kind === "del") return `-${line.text}`;
      if (line.kind === "hunk") return line.text;
      return ` ${line.text}`;
    })
    .join("\n");
}

function EditFileDiffCard({ file }: { file: EditFileDiff }) {
  const [showAll, setShowAll] = useState(false);
  const [copied, setCopied] = useState(false);

  const { dir, fileName } = useMemo(() => splitDisplayPath(file.path), [file.path]);
  const lang = useMemo(() => inferHighlightLanguage(file.path), [file.path]);
  const visibleLines = useMemo(
    () => (showAll ? file.lines : file.lines.slice(0, DEFAULT_VISIBLE_LINES)),
    [file.lines, showAll]
  );
  const hiddenCount = file.lines.length - visibleLines.length;

  const handleCopy = () => {
    if (typeof navigator === "undefined" || !navigator.clipboard) return;
    void navigator.clipboard.writeText(buildCopyText(file)).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    });
  };

  return (
    <section className="zf-edit-diff-card">
      <div className="zf-edit-diff-head">
        <div className="zf-edit-diff-head-left" title={file.path}>
          <span className={`zf-edit-diff-op is-${file.operation}`}>
            {OP_LABEL[file.operation]}
          </span>
          <span className="zf-edit-diff-path">
            {dir && <span className="zf-edit-diff-dir">{dir}</span>}
            <span className="zf-edit-diff-file">{fileName || file.path}</span>
          </span>
        </div>
        <div className="zf-edit-diff-head-right">
          <DiffStatBadge additions={file.additions} deletions={file.deletions} />
          <button
            type="button"
            className="zf-edit-diff-copy"
            title="复制 Diff 内容"
            aria-label="复制 Diff 内容"
            onClick={handleCopy}
          >
            {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
          </button>
        </div>
      </div>

      {file.lines.length > 0 && (
        <div className="zf-edit-diff-body" role="region" aria-label={`${fileName || file.path} 变更内容`}>
          <div className="zf-edit-diff-table">
            {visibleLines.map((line, idx) => {
              if (line.kind === "hunk") {
                return (
                  <div key={idx} className="zf-edit-diff-row is-hunk">
                    <span className="zf-edit-diff-ln" />
                    <span className="zf-edit-diff-ln" />
                    <span className="zf-edit-diff-sign" aria-hidden="true" />
                    <code className="zf-edit-diff-code">{line.text}</code>
                  </div>
                );
              }
              const highlighted = highlightLineToHtml(line.text, lang);
              const sign = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
              return (
                <div key={idx} className={`zf-edit-diff-row is-${line.kind}`}>
                  <span className="zf-edit-diff-ln zf-tabular" aria-hidden="true">
                    {line.oldLine ?? ""}
                  </span>
                  <span className="zf-edit-diff-ln zf-tabular" aria-hidden="true">
                    {line.newLine ?? ""}
                  </span>
                  <span className="zf-edit-diff-sign" aria-hidden="true">
                    {sign}
                  </span>
                  <code
                    className="zf-edit-diff-code"
                    dangerouslySetInnerHTML={{ __html: highlighted }}
                  />
                </div>
              );
            })}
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
      )}
    </section>
  );
}

/** 编辑工具展开后的紧凑 Diff 面板 */
export const EditToolDiffPanel = memo(function EditToolDiffPanel({
  content,
  isError = false,
}: {
  content: ParsedEditToolContent;
  isError?: boolean;
}) {
  return (
    <div className="zf-edit-diff-panel">
      {content.files.map((file, idx) => (
        <EditFileDiffCard key={`${file.path}-${idx}`} file={file} />
      ))}
      {content.extraOutput && (
        <pre className={`zf-edit-diff-extra ${isError ? "is-error" : ""}`.trim()}>
          {content.extraOutput}
        </pre>
      )}
    </div>
  );
});
