/**
 * 运行时原生轮次变更（Turn Diff）查看器（`TurnDiffSheet`）。
 *
 * 诚实边界：
 * - 仅展示运行时自身原生上报的 `TurnDiffRecord[]`（如 Codex `turn/diff/updated`、Grok 工具 diff），
 *   绝不自跑 `git diff` 伪造变更；
 * - 支持两种宿主形态：
 *   1. `variant="tab"`（Workflow 右侧内容浏览器 `"diff"` 标签页）；
 *   2. `variant="drawer"`（PlainChat 右侧克制抽屉，Portal + `modalStack` + 输入法安全 `Esc`）。
 * - 统一 diff 行渲染全部走 `tokens.css` diff 语义令牌（零 `#hex`、数字 `.zf-tabular`、零原生 `<select>`）。
 */

import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { Check, Copy, FileDiff, RefreshCw, X } from "lucide-react";
import { useI18n } from "../../i18n";
import type { FileDiffEntry, TurnDiffRecord } from "../../types";
import { highlightLineToHtml, inferHighlightLanguage } from "../../utils/highlight";
import { isNativeImeKeyEvent } from "../../utils/ime";
import { isTopModal, registerModal } from "../ui/modalStack";
import {
  parseUnifiedDiffToFiles,
  splitDisplayPath,
  type EditDiffLine,
  type EditFileOperation,
} from "./editToolDiff";
import { DiffStatBadge } from "./EditToolDiffView";

const DEFAULT_VISIBLE_LINES = 200;

export interface TurnDiffSheetProps {
  /** 渲染形态：`"tab"` 直接铺满内容浏览器标签页，`"drawer"` 作为 PlainChat 右侧滑出面板 */
  variant?: "tab" | "drawer";
  /** 仅 `variant="drawer"` 时生效 */
  open?: boolean;
  /** 仅 `variant="drawer"` 时优先挂载至当前对话窗格容器，缺省回退至 `document.body` */
  portalContainer?: HTMLElement | null;
  turnDiffs: TurnDiffRecord[];
  loading?: boolean;
  onRefresh?: () => Promise<void> | void;
  onClose?: () => void;
}

function mapFileStatusToOp(status: string): EditFileOperation {
  const lower = status.trim().toLowerCase();
  if (lower === "added" || lower === "create" || lower === "created") return "create";
  if (lower === "deleted" || lower === "delete" || lower === "removed") return "delete";
  return "edit";
}

function formatStatusBadge(status: string): { code: string; className: string } {
  const lower = status.trim().toLowerCase();
  if (lower === "added" || lower === "create" || lower === "created") {
    return { code: "A", className: "is-added" };
  }
  if (lower === "deleted" || lower === "delete" || lower === "removed") {
    return { code: "D", className: "is-deleted" };
  }
  if (lower === "renamed" || lower === "rename") {
    return { code: "R", className: "is-renamed" };
  }
  return { code: "M", className: "is-modified" };
}

/**
 * 从单条 `TurnDiffRecord` 提取规范化的文件变更条目列表：
 * 优先使用后端结构化 `files`；若为空则兼容回退解析 `files_json` 或 `unified_diff`。
 */
export function resolveTurnDiffFiles(record: TurnDiffRecord | null): FileDiffEntry[] {
  if (!record) return [];
  if (Array.isArray(record.files) && record.files.length > 0) {
    return record.files;
  }
  if (record.files_json && record.files_json.trim()) {
    try {
      const parsed: unknown = JSON.parse(record.files_json);
      if (Array.isArray(parsed)) {
        const list: FileDiffEntry[] = [];
        for (const item of parsed) {
          if (!item || typeof item !== "object") continue;
          const obj = item as Record<string, unknown>;
          if (typeof obj.path !== "string" || !obj.path.trim()) continue;
          list.push({
            path: obj.path,
            old_path: typeof obj.old_path === "string" ? obj.old_path : null,
            status: typeof obj.status === "string" && obj.status.trim() ? obj.status : "modified",
            unified_diff: typeof obj.unified_diff === "string" ? obj.unified_diff : "",
            additions:
              typeof obj.additions === "number" && Number.isFinite(obj.additions)
                ? Math.max(0, obj.additions)
                : 0,
            deletions:
              typeof obj.deletions === "number" && Number.isFinite(obj.deletions)
                ? Math.max(0, obj.deletions)
                : 0,
          });
        }
        if (list.length > 0) return list;
      }
    } catch {
      // 忽略畸形 JSON，继续尝试 unified_diff 回退解析
    }
  }
  if (record.unified_diff && record.unified_diff.trim()) {
    const parsedFiles = parseUnifiedDiffToFiles(record.unified_diff, "", "edit");
    return parsedFiles.map((f) => ({
      path: f.path,
      old_path: null,
      status: f.operation === "create" ? "added" : f.operation === "delete" ? "deleted" : "modified",
      unified_diff: f.lines
        .map((line) => {
          if (line.kind === "add") return `+${line.text}`;
          if (line.kind === "del") return `-${line.text}`;
          if (line.kind === "hunk") return line.text;
          return ` ${line.text}`;
        })
        .join("\n"),
      additions: f.additions,
      deletions: f.deletions,
    }));
  }
  return [];
}

/**
 * 解析单文件 `FileDiffEntry` 中的 unified diff 行：
 * 仅清理首尾纯换行符，严禁调用 `.trim()` 剥离首行上下文的引导空格（`" "`）。
 */
export function parseEntryDiffLines(entry: FileDiffEntry): EditDiffLine[] {
  const raw = entry.unified_diff ?? "";
  if (!raw.trim()) return [];
  const normalized = raw.replace(/\r\n/g, "\n").replace(/^\n+|\n+$/g, "");
  if (!normalized) return [];
  const parsed = parseUnifiedDiffToFiles(normalized, entry.path, mapFileStatusToOp(entry.status));
  if (parsed.length > 0) {
    return parsed.flatMap((f) => f.lines);
  }
  // 极简兜底：无 hunk 头的纯行文本
  const fallbackKind: "add" | "del" | "context" =
    entry.status === "added" ? "add" : entry.status === "deleted" ? "del" : "context";
  return normalized.split("\n").map((line, idx) => ({
    kind: fallbackKind,
    oldLine: fallbackKind === "add" ? null : idx + 1,
    newLine: fallbackKind === "del" ? null : idx + 1,
    text: line,
  }));
}

export interface NormalizedTurnDiffFile {
  entry: FileDiffEntry;
  lines: EditDiffLine[];
  additions: number;
  deletions: number;
}

/**
 * 统一规范化单轮文件变更的解析行与有效增删行数：当原始 `additions` 与 `deletions`
 * 均为 0 且存在解析行时回退按真实 `add`/`del` 行计数，确保顶栏、文件索引与文件卡片口径一致。
 */
export function normalizeTurnDiffFiles(entries: FileDiffEntry[]): NormalizedTurnDiffFile[] {
  return entries.map((entry) => {
    const lines = parseEntryDiffLines(entry);
    let additions = entry.additions;
    let deletions = entry.deletions;
    if (additions === 0 && deletions === 0 && lines.length > 0) {
      let parsedAdd = 0;
      let parsedDel = 0;
      for (const line of lines) {
        if (line.kind === "add") parsedAdd += 1;
        else if (line.kind === "del") parsedDel += 1;
      }
      additions = parsedAdd;
      deletions = parsedDel;
    }
    return { entry, lines, additions, deletions };
  });
}

function formatTurnPillLabel(diff: TurnDiffRecord, index: number): string {
  const rawId = diff.turn_id.trim();
  const numMatch = rawId.match(/(\d+)$/);
  if (numMatch) {
    return `#${numMatch[1]}`;
  }
  if (rawId && rawId !== "_turn" && rawId.length <= 12) {
    return rawId;
  }
  return `#${index + 1}`;
}

const TurnDiffFileCard = memo(function TurnDiffFileCard({
  item,
  cardIndex,
}: {
  item: NormalizedTurnDiffFile;
  cardIndex: number;
}) {
  const { entry, lines, additions, deletions } = item;
  const { t } = useI18n();
  const [showAll, setShowAll] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const { dir, fileName } = useMemo(() => splitDisplayPath(entry.path), [entry.path]);
  const lang = useMemo(() => inferHighlightLanguage(entry.path), [entry.path]);
  const visibleLines = useMemo(
    () => (showAll ? lines : lines.slice(0, DEFAULT_VISIBLE_LINES)),
    [lines, showAll]
  );
  const hiddenCount = lines.length - visibleLines.length;
  const statusMeta = formatStatusBadge(entry.status);

  const handleCopy = useCallback(() => {
    const payload = entry.unified_diff || "";
    if (!payload || typeof navigator === "undefined" || !navigator.clipboard) return;
    void navigator.clipboard
      .writeText(payload)
      .then(() => {
        setCopied(true);
        if (copyTimerRef.current !== null) {
          window.clearTimeout(copyTimerRef.current);
        }
        copyTimerRef.current = window.setTimeout(() => {
          copyTimerRef.current = null;
          setCopied(false);
        }, 1400);
      })
      .catch(() => {});
  }, [entry.unified_diff]);

  return (
    <section data-tdiff-card={cardIndex} className="zf-tdiff-file-card">
      <div className="zf-tdiff-file-head">
        <div className="zf-tdiff-file-head-left" title={entry.old_path ? `${entry.old_path} -> ${entry.path}` : entry.path}>
          <span className={`zf-tdiff-status-badge ${statusMeta.className}`}>{statusMeta.code}</span>
          <span className="zf-edit-diff-path">
            {dir && <span className="zf-edit-diff-dir">{dir}</span>}
            <span className="zf-edit-diff-file">{fileName || entry.path}</span>
          </span>
          {entry.old_path && entry.old_path !== entry.path && (
            <span className="zf-tdiff-rename-from zf-mono" title={entry.old_path}>
              ← {entry.old_path}
            </span>
          )}
        </div>
        <div className="zf-tdiff-file-head-right">
          <DiffStatBadge additions={additions} deletions={deletions} />
          {entry.unified_diff && (
            <button
              type="button"
              className="zf-edit-diff-copy"
              title={t("runtimeV3.turnDiff.copyDiff")}
              aria-label={t("runtimeV3.turnDiff.copyDiff")}
              onClick={handleCopy}
            >
              {copied ? (
                <Check size={13} strokeWidth={1.5} aria-hidden="true" />
              ) : (
                <Copy size={13} strokeWidth={1.5} aria-hidden="true" />
              )}
            </button>
          )}
        </div>
      </div>

      {lines.length > 0 && (
        <div className="zf-edit-diff-body" role="region" aria-label={entry.path}>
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
              {t("runtimeV3.turnDiff.expandMoreLines", { count: hiddenCount })}
            </button>
          )}
        </div>
      )}
    </section>
  );
});

export function TurnDiffSheet({
  variant = "tab",
  open = true,
  portalContainer = null,
  turnDiffs,
  loading = false,
  onRefresh,
  onClose,
}: TurnDiffSheetProps) {
  const { t } = useI18n();
  const [selectedTurnId, setSelectedTurnId] = useState<string | null>(null);
  const [selectedFilePath, setSelectedFilePath] = useState<string | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("turn-diff-drawer");
  }

  const isDrawer = variant === "drawer";
  const isVisible = isDrawer ? open : true;

  // 若选中轮次不再存在（如切换会话或回退清空），自动归位至最新一轮
  useEffect(() => {
    if (turnDiffs.length === 0) {
      setSelectedTurnId(null);
      setSelectedFilePath(null);
      return;
    }
    if (selectedTurnId && !turnDiffs.some((d) => d.turn_id === selectedTurnId)) {
      setSelectedTurnId(null);
      setSelectedFilePath(null);
    }
  }, [turnDiffs, selectedTurnId]);

  // 抽屉模式注册全局 modalStack，确保 Esc 仅关闭顶层浮层且尊重输入法组合态
  useLayoutEffect(() => {
    if (!isDrawer || !open) return;
    const id = modalIdRef.current!;
    return registerModal(id);
  }, [isDrawer, open]);

  useEffect(() => {
    if (!isDrawer || !open) return;
    const id = modalIdRef.current!;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (isNativeImeKeyEvent(e)) return;
      if (!isTopModal(id)) return;
      e.preventDefault();
      e.stopPropagation();
      onCloseRef.current?.();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [isDrawer, open]);

  const activeRecord = useMemo<TurnDiffRecord | null>(() => {
    if (turnDiffs.length === 0) return null;
    if (selectedTurnId) {
      const found = turnDiffs.find((d) => d.turn_id === selectedTurnId);
      if (found) return found;
    }
    return turnDiffs[turnDiffs.length - 1] ?? null;
  }, [turnDiffs, selectedTurnId]);

  const files = useMemo(
    () => normalizeTurnDiffFiles(resolveTurnDiffFiles(activeRecord)),
    [activeRecord]
  );

  const turnFileCounts = useMemo(
    () => turnDiffs.map((diff) => resolveTurnDiffFiles(diff).length),
    [turnDiffs]
  );

  const totals = useMemo(() => {
    let additions = 0;
    let deletions = 0;
    for (const f of files) {
      additions += f.additions;
      deletions += f.deletions;
    }
    return { additions, deletions };
  }, [files]);

  const handleJumpToFile = useCallback((filePath: string, cardIndex: number) => {
    setSelectedFilePath(filePath);
    const target = bodyRef.current?.querySelector<HTMLElement>(
      `[data-tdiff-card="${cardIndex}"]`
    );
    target?.scrollIntoView({ behavior: "smooth", block: "start" });
  }, []);

  // 所有 Hooks 必须位于提前 return 之前
  if (!isVisible) return null;

  const content = (
    <div
      className={`zf-tdiff-root ${isDrawer ? "is-drawer" : "is-tab"}`}
      role={isDrawer ? undefined : "region"}
      aria-label={t("runtimeV3.turnDiff.title")}
    >
      <header className="zf-tdiff-header">
        <div className="zf-tdiff-header-left">
          <FileDiff size={14} strokeWidth={1.5} className="zf-tdiff-header-icon" aria-hidden="true" />
          <strong className="zf-tdiff-title">{t("runtimeV3.turnDiff.title")}</strong>
          {activeRecord?.is_cumulative && (
            <span className="zf-tdiff-cumulative-tag">
              {t("runtimeV3.turnDiff.cumulativeTag")}
            </span>
          )}
          {files.length > 0 && (
            <span className="zf-tdiff-count zf-tabular">
              {t("runtimeV3.turnDiff.fileCount", { count: files.length })}
            </span>
          )}
          {(totals.additions > 0 || totals.deletions > 0) && (
            <DiffStatBadge additions={totals.additions} deletions={totals.deletions} />
          )}
        </div>

        <div className="zf-tdiff-header-actions">
          {onRefresh && (
            <button
              type="button"
              className="zf-tdiff-icon-btn"
              disabled={loading}
              title={loading ? t("runtimeV3.turnDiff.loading") : t("runtimeV3.turnDiff.refresh")}
              aria-label={
                loading ? t("runtimeV3.turnDiff.loading") : t("runtimeV3.turnDiff.refresh")
              }
              onClick={() => void onRefresh()}
            >
              <RefreshCw
                size={13}
                strokeWidth={1.5}
                className={loading ? "zf-spin-icon" : ""}
                aria-hidden="true"
              />
            </button>
          )}
          {isDrawer && onClose && (
            <button
              type="button"
              className="zf-tdiff-icon-btn"
              title={t("runtimeV3.turnDiff.close")}
              aria-label={t("runtimeV3.turnDiff.close")}
              onClick={onClose}
            >
              <X size={14} strokeWidth={1.5} aria-hidden="true" />
            </button>
          )}
        </div>
      </header>

      {turnDiffs.length > 1 && (
        <nav
          className="zf-tdiff-turn-bar"
          aria-label={t("runtimeV3.turnDiff.turnSelector")}
        >
          {turnDiffs.map((diff, idx) => {
            const isSelected = activeRecord?.turn_id === diff.turn_id;
            const fileCount = turnFileCounts[idx] ?? 0;
            return (
              <button
                key={`${diff.turn_id}-${idx}`}
                type="button"
                className={`zf-tdiff-turn-pill ${isSelected ? "is-active" : ""}`.trim()}
                aria-pressed={isSelected}
                title={diff.turn_id}
                onClick={() => {
                  setSelectedTurnId(diff.turn_id);
                  setSelectedFilePath(null);
                }}
              >
                <span className="zf-tabular">{formatTurnPillLabel(diff, idx)}</span>
                {fileCount > 0 && (
                  <span className="zf-tdiff-turn-pill-count zf-tabular">{fileCount}</span>
                )}
              </button>
            );
          })}
        </nav>
      )}

      <div ref={bodyRef} className="zf-tdiff-body">
        {loading && turnDiffs.length === 0 ? (
          <div className="zf-tdiff-empty">
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
            <span>{t("runtimeV3.turnDiff.loading")}</span>
          </div>
        ) : !activeRecord || files.length === 0 ? (
          <div className="zf-tdiff-empty">
            <FileDiff size={15} strokeWidth={1.5} aria-hidden="true" />
            <span>{t("runtimeV3.turnDiff.empty")}</span>
          </div>
        ) : (
          <>
            {files.length > 1 && (
              <div className="zf-tdiff-file-index" role="list">
                {files.map((item, idx) => {
                  const f = item.entry;
                  const { dir, fileName } = splitDisplayPath(f.path);
                  const statusMeta = formatStatusBadge(f.status);
                  const isActiveFile = selectedFilePath === f.path;
                  return (
                    <button
                      key={`${f.path}-${idx}`}
                      type="button"
                      role="listitem"
                      className={`zf-tdiff-file-index-row ${isActiveFile ? "is-active" : ""}`.trim()}
                      title={f.path}
                      onClick={() => handleJumpToFile(f.path, idx)}
                    >
                      <span className={`zf-tdiff-status-badge ${statusMeta.className}`}>
                        {statusMeta.code}
                      </span>
                      <span className="zf-tdiff-file-index-path zf-truncate">
                        {dir && <span className="zf-edit-diff-dir">{dir}</span>}
                        <span className="zf-edit-diff-file">{fileName || f.path}</span>
                      </span>
                      <DiffStatBadge additions={item.additions} deletions={item.deletions} />
                    </button>
                  );
                })}
              </div>
            )}

            <div className="zf-tdiff-cards">
              {files.map((item, idx) => (
                <TurnDiffFileCard
                  key={`${activeRecord.turn_id}:${item.entry.path}:${idx}`}
                  item={item}
                  cardIndex={idx}
                />
              ))}
            </div>
          </>
        )}
      </div>
    </div>
  );

  if (!isDrawer) {
    return content;
  }

  const targetContainer =
    portalContainer ?? (typeof document !== "undefined" ? document.body : null);
  if (!targetContainer) return null;

  const isPaneScoped = Boolean(portalContainer);

  return createPortal(
    <div
      className={`zf-tdiff-drawer-layer ${isPaneScoped ? "is-pane" : "is-viewport"}`}
      role="dialog"
      aria-modal="true"
      aria-label={t("runtimeV3.turnDiff.title")}
    >
      <div className="zf-tdiff-drawer-backdrop" onClick={onClose} />
      <aside className="zf-tdiff-drawer-panel">{content}</aside>
    </div>,
    targetContainer
  );
}
