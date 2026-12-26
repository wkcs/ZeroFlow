import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Lock, Plus, Search, X } from "lucide-react";
import { Button } from "../ui";

export interface AssetPickerItem {
  id: string;
  name: string;
  meta?: string;
  badge?: string;
  locked?: boolean;
}

interface Props {
  label: string;
  items: AssetPickerItem[];
  selectedIds: string[];
  onChange: (next: string[]) => void;
  disabled?: boolean;
  addLabel?: string;
  searchPlaceholder?: string;
  emptyText?: string;
  compact?: boolean;
}

/** 已选列表 + 搜索添加浮层，替代平铺胶囊墙 */
export function AssetPickerList({
  label,
  items,
  selectedIds,
  onChange,
  disabled = false,
  addLabel = "添加",
  searchPlaceholder = "搜索",
  emptyText = "暂未添加",
  compact = false,
}: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const containerRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  // 点击浮层外部或按下 Esc 自动关闭
  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  useEffect(() => {
    if (open) {
      setQuery("");
      requestAnimationFrame(() => searchRef.current?.focus());
    }
  }, [open]);

  const itemMap = useMemo(() => {
    const m = new Map<string, AssetPickerItem>();
    for (const item of items) m.set(item.id, item);
    return m;
  }, [items]);

  // 合并已选 ID（兼容列表中暂未定义的历史或插件 ID）
  const selectedRows = useMemo<AssetPickerItem[]>(() => {
    return selectedIds.map((id) => {
      const found = itemMap.get(id);
      if (found) return found;
      return { id, name: id, meta: id };
    });
  }, [selectedIds, itemMap]);

  const filteredItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (item) =>
        item.name.toLowerCase().includes(q) ||
        item.id.toLowerCase().includes(q) ||
        (item.meta ?? "").toLowerCase().includes(q) ||
        (item.badge ?? "").toLowerCase().includes(q)
    );
  }, [items, query]);

  const toggleItem = (item: AssetPickerItem) => {
    if (disabled || item.locked) return;
    const exists = selectedIds.includes(item.id);
    const next = exists
      ? selectedIds.filter((x) => x !== item.id)
      : [...selectedIds, item.id];
    onChange(next);
  };

  const removeItem = (item: AssetPickerItem) => {
    if (disabled || item.locked) return;
    onChange(selectedIds.filter((x) => x !== item.id));
  };

  return (
    <div
      ref={containerRef}
      className={`zf-asset-picker ${compact ? "is-compact" : ""}`.trim()}
    >
      <div className="zf-asset-picker-head">
        <div className="zf-asset-picker-title-group">
          <span className="zf-asset-picker-label">{label}</span>
          <span className="zf-asset-picker-count zf-mono zf-tabular">
            {selectedRows.length}
          </span>
        </div>
        {!disabled && (
          <Button
            variant="ghost"
            size="xs"
            onClick={() => setOpen((prev) => !prev)}
            aria-expanded={open}
          >
            <Plus size={14} strokeWidth={1.6} /> {addLabel}
          </Button>
        )}
      </div>

      {open && !disabled && (
        <div className="zf-asset-picker-popover" role="listbox" aria-multiselectable="true">
          <div className="zf-asset-picker-search">
            <Search size={14} strokeWidth={1.6} className="zf-asset-picker-search-icon" />
            <input
              ref={searchRef}
              type="text"
              className="zf-asset-picker-search-input"
              placeholder={searchPlaceholder}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <div className="zf-asset-picker-options">
            {filteredItems.length === 0 ? (
              <div className="zf-asset-picker-empty">无匹配项</div>
            ) : (
              filteredItems.map((item) => {
                const checked = Boolean(item.locked || selectedIds.includes(item.id));
                return (
                  <button
                    key={item.id}
                    type="button"
                    role="option"
                    aria-selected={checked}
                    disabled={Boolean(item.locked)}
                    className={`zf-asset-picker-option ${checked ? "is-selected" : ""}`.trim()}
                    onClick={() => toggleItem(item)}
                  >
                    <span className="zf-asset-picker-check">
                      {item.locked ? (
                        <Lock size={12} strokeWidth={1.6} />
                      ) : checked ? (
                        <Check size={14} strokeWidth={1.6} />
                      ) : null}
                    </span>
                    <span className="zf-asset-picker-option-main">
                      <span className="zf-asset-picker-option-name">{item.name}</span>
                      {(item.meta || item.id) && (
                        <span className="zf-asset-picker-option-meta zf-mono">
                          {item.meta ?? item.id}
                        </span>
                      )}
                    </span>
                    {item.badge && (
                      <span className="zf-asset-picker-badge">{item.badge}</span>
                    )}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}

      {selectedRows.length === 0 ? (
        <div className="zf-asset-picker-empty-inline">{emptyText}</div>
      ) : (
        <div className="zf-asset-picker-list">
          {selectedRows.map((item) => (
            <div key={item.id} className="zf-asset-picker-row">
              <div className="zf-asset-picker-row-main">
                <span className="zf-asset-picker-row-name">{item.name}</span>
                {item.badge && (
                  <span className="zf-asset-picker-badge">{item.badge}</span>
                )}
                {item.meta && item.meta !== item.name && (
                  <span className="zf-asset-picker-row-meta zf-mono">{item.meta}</span>
                )}
              </div>
              {item.locked ? (
                <span className="zf-asset-picker-lock" title="内核固定挂载">
                  <Lock size={12} strokeWidth={1.6} />
                </span>
              ) : (
                !disabled && (
                  <button
                    type="button"
                    className="zf-asset-picker-remove"
                    aria-label={`移除 ${item.name}`}
                    onClick={() => removeItem(item)}
                  >
                    <X size={14} strokeWidth={1.6} />
                  </button>
                )
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
