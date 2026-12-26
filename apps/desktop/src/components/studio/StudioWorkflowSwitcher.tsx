import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, Lock, Workflow } from "lucide-react";
import type { MarketEntry } from "../../types";
import { Badge } from "../ui";
import { isBuiltinWorkflowEntry } from "./studioModel";

interface Props {
  marketEntries: MarketEntry[];
  activeEntryKey: string | null;
  currentWorkflowName: string;
  currentWorkflowId: string;
  currentWorkflowVersion: string;
  isBuiltinCurrent: boolean;
  isDirty: boolean;
  onSelectEntry: (entryKey: string) => void;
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

function sortEntries(list: MarketEntry[]): MarketEntry[] {
  return [...list].sort((a, b) => {
    const idCmp = a.id.localeCompare(b.id);
    if (idCmp !== 0) return idCmp;
    return compareSemverDesc(a.version, b.version);
  });
}

export function StudioWorkflowSwitcher({
  marketEntries,
  activeEntryKey,
  currentWorkflowName,
  currentWorkflowId,
  currentWorkflowVersion,
  isBuiltinCurrent,
  isDirty,
  onSelectEntry,
}: Props) {
  const [open, setOpen] = useState(false);
  const [menuPos, setMenuPos] = useState<{ top: number; left: number; maxHeight: number } | null>(
    null
  );
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const updateMenuPos = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl) return;
    const rect = triggerEl.getBoundingClientRect();
    const width = Math.min(300, window.innerWidth - 16);
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8));
    const top = rect.bottom + 6;
    const maxHeight = Math.max(160, Math.min(360, window.innerHeight - top - 12));
    setMenuPos({ top, left, maxHeight });
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setMenuPos(null);
      return;
    }
    updateMenuPos();
    const onScrollOrResize = () => updateMenuPos();
    window.addEventListener("resize", onScrollOrResize);
    window.addEventListener("scroll", onScrollOrResize, true);
    return () => {
      window.removeEventListener("resize", onScrollOrResize);
      window.removeEventListener("scroll", onScrollOrResize, true);
    };
  }, [open, updateMenuPos]);

  const { userWorkflows, builtinWorkflows } = useMemo(() => {
    const user: MarketEntry[] = [];
    const builtin: MarketEntry[] = [];
    for (const entry of marketEntries) {
      if (isBuiltinWorkflowEntry(entry)) {
        builtin.push(entry);
      } else {
        user.push(entry);
      }
    }
    return {
      userWorkflows: sortEntries(user),
      builtinWorkflows: sortEntries(builtin),
    };
  }, [marketEntries]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (ev: MouseEvent) => {
      const target = ev.target as Node;
      if (wrapRef.current?.contains(target)) return;
      if (menuRef.current?.contains(target)) return;
      setOpen(false);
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

  const renderEntryItem = (entry: MarketEntry, builtin: boolean) => {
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
          <span className="zf-studio-switcher-item-title-row">
            <span className="zf-studio-switcher-item-title">{entry.name}</span>
            {builtin && (
              <span className="zf-studio-switcher-builtin-tag" title="内置模板，不可直接修改">
                <Lock size={9} /> 内置
              </span>
            )}
          </span>
          <span className="zf-studio-switcher-item-meta zf-mono">{key}</span>
        </span>
        {isSelected && <Check size={13} className="zf-studio-switcher-check" />}
      </button>
    );
  };

  return (
    <div className="zf-studio-switcher" ref={wrapRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`zf-studio-switcher-trigger ${open ? "is-open" : ""} ${
          isDirty ? "is-dirty" : ""
        }`.trim()}
        aria-haspopup="listbox"
        aria-expanded={open}
        title={`${displayName} (${currentWorkflowId || "draft"}@${displayVer})${
          isBuiltinCurrent ? " · 市场内置工作流（不可覆盖）" : ""
        }`}
        onClick={() => setOpen((prev) => !prev)}
      >
        <Workflow size={14} strokeWidth={1.5} className="zf-studio-switcher-icon" />
        <span className="zf-studio-switcher-name">{displayName}</span>
        <span className="zf-studio-switcher-ver zf-mono">v{displayVer}</span>
        {isBuiltinCurrent && (
          <Lock size={12} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
        )}
        {isDirty && (
          <span
            className="zf-studio-dirty-dot"
            title="有未发布修改"
            aria-label="未发布修改"
          />
        )}
        <ChevronDown size={13} strokeWidth={1.5} className="zf-studio-switcher-caret" />
      </button>

      {open &&
        menuPos &&
        createPortal(
          <div
            ref={menuRef}
            className="zf-studio-switcher-menu"
            role="listbox"
            aria-label="切换工作流"
            style={{ top: menuPos.top, left: menuPos.left }}
          >
            <div className="zf-studio-switcher-scroll" style={{ maxHeight: menuPos.maxHeight }}>
              <div className="zf-studio-switcher-menu-head">
                <span>自定义工作流</span>
                <Badge variant="neutral" className="zf-tabular">
                  {userWorkflows.length}
                </Badge>
              </div>

              {userWorkflows.length === 0 ? (
                <div className="zf-studio-switcher-empty">暂无自定义工作流。</div>
              ) : (
                <div className="zf-studio-switcher-list">
                  {userWorkflows.map((entry) => renderEntryItem(entry, false))}
                </div>
              )}

              <div className="zf-studio-switcher-menu-head is-section">
                <span>资产插件工作流（只读）</span>
                <Badge variant="info" className="zf-tabular">
                  {builtinWorkflows.length}
                </Badge>
              </div>

              {builtinWorkflows.length === 0 ? (
                <div className="zf-studio-switcher-empty">暂无内置工作流。</div>
              ) : (
                <div className="zf-studio-switcher-list">
                  {builtinWorkflows.map((entry) => renderEntryItem(entry, true))}
                </div>
              )}
            </div>
          </div>,
          document.body
        )}
    </div>
  );
}
