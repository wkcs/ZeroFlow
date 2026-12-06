import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, FilePlus2, Workflow } from "lucide-react";
import type { MarketEntry } from "../../types";
import { Badge } from "../ui";
import { isBuiltinWorkflowEntry } from "./studioModel";

interface Props {
  marketEntries: MarketEntry[];
  activeEntryKey: string | null;
  currentWorkflowName: string;
  currentWorkflowId: string;
  currentWorkflowVersion: string;
  isDirty: boolean;
  onSelectEntry: (entryKey: string) => void;
  onCreateNew: () => void;
}

function compareSemverDesc(a: string, b: string): number {
  const pa = a.split(".").map((x) => Number.parseInt(x, 10) || 0);
  const pb = b.split(".").map((x) => Number.parseInt(x, 10) || 0);
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i++) {
    const diff = (pb[i] ?? 0) - (pa[i] ?? 0);
    if (diff !== 0) return diff;
  }
  return b.localeCompare(a);
}

export function StudioWorkflowSwitcher({
  marketEntries,
  activeEntryKey,
  currentWorkflowName,
  currentWorkflowId,
  currentWorkflowVersion,
  isDirty,
  onSelectEntry,
  onCreateNew,
}: Props) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  // Strictly exclude builtin templates — only show user-published workflows.
  const userWorkflows = useMemo(() => {
    return marketEntries
      .filter((m) => !isBuiltinWorkflowEntry(m))
      .sort((a, b) => {
        const idCmp = a.id.localeCompare(b.id);
        if (idCmp !== 0) return idCmp;
        return compareSemverDesc(a.version, b.version);
      });
  }, [marketEntries]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(ev.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const displayName = currentWorkflowName.trim() || currentWorkflowId.trim() || "未命名工作流";
  const displayVer = currentWorkflowVersion.trim() || "1.0.0";

  return (
    <div className="zf-studio-switcher" ref={wrapRef}>
      <button
        type="button"
        className={`zf-studio-switcher-trigger ${open ? "is-open" : ""} ${
          isDirty ? "is-dirty" : ""
        }`.trim()}
        aria-haspopup="listbox"
        aria-expanded={open}
        title={`${displayName} (${currentWorkflowId || "draft"}@${displayVer})`}
        onClick={() => setOpen((prev) => !prev)}
      >
        <Workflow size={14} className="zf-studio-switcher-icon" />
        <span className="zf-studio-switcher-name">{displayName}</span>
        <span className="zf-studio-switcher-ver zf-mono">v{displayVer}</span>
        {isDirty && (
          <span
            className="zf-studio-dirty-dot"
            title="当前工作流有未发布的修改"
            aria-label="未发布修改"
          />
        )}
        <ChevronDown size={13} className="zf-studio-switcher-caret" />
      </button>

      {open && (
        <div className="zf-studio-switcher-menu" role="listbox" aria-label="已发布工作流">
          <div className="zf-studio-switcher-menu-head">
            <span>已发布工作流</span>
            <Badge variant="neutral" className="zf-tabular">
              {userWorkflows.length}
            </Badge>
          </div>

          {userWorkflows.length === 0 ? (
            <div className="zf-studio-switcher-empty">
              暂无已发布工作流，编辑完成后点击右上角「发布」即可保存至此列表。
            </div>
          ) : (
            <div className="zf-studio-switcher-list">
              {userWorkflows.map((entry) => {
                const key = `${entry.id}@${entry.version}`;
                const isSelected = activeEntryKey === key;
                return (
                  <button
                    key={key}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    className={`zf-studio-switcher-item ${isSelected ? "is-selected" : ""}`.trim()}
                    onClick={() => {
                      setOpen(false);
                      if (!isSelected) {
                        onSelectEntry(key);
                      }
                    }}
                  >
                    <span className="zf-studio-switcher-item-main">
                      <span className="zf-studio-switcher-item-title">{entry.name}</span>
                      <span className="zf-studio-switcher-item-meta zf-mono">
                        {entry.id}@{entry.version}
                      </span>
                    </span>
                    {isSelected && <Check size={13} className="zf-studio-switcher-check" />}
                  </button>
                );
              })}
            </div>
          )}

          <div className="zf-studio-switcher-menu-foot">
            <button
              type="button"
              className="zf-studio-switcher-new-btn"
              onClick={() => {
                setOpen(false);
                onCreateNew();
              }}
            >
              <FilePlus2 size={13} />
              <span>新建空白工作流</span>
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
