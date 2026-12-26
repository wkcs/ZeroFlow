import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Lock, Plus, Search, X } from "lucide-react";
import { useI18n } from "../../i18n";
import { Button, Popover } from "../ui";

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

/** 已选列表 + 统一 Portal Popover 搜索添加浮层，避免被滚动容器裁剪或点击外部失效。 */
export function AssetPickerList({
  label,
  items,
  selectedIds,
  onChange,
  disabled = false,
  addLabel,
  searchPlaceholder,
  emptyText,
  compact = false,
}: Props) {
  const { t } = useI18n();
  const resolvedAddLabel = addLabel ?? t("common.add");
  const resolvedSearchPlaceholder = searchPlaceholder ?? t("common.search");
  const resolvedEmptyText = emptyText ?? t("common.none");
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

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
    <div className={`zf-asset-picker ${compact ? "is-compact" : ""}`.trim()}>
      <div className="zf-asset-picker-head">
        <div className="zf-asset-picker-title-group">
          <span className="zf-asset-picker-label">{label}</span>
          <span className="zf-asset-picker-count zf-mono zf-tabular">
            {selectedRows.length}
          </span>
        </div>
        {!disabled && (
          <Button
            ref={triggerRef}
            variant="ghost"
            size="xs"
            onClick={() => setOpen((prev) => !prev)}
            aria-expanded={open}
          >
            <Plus size={14} strokeWidth={1.6} /> {resolvedAddLabel}
          </Button>
        )}
      </div>

      <Popover
        open={open && !disabled}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        align="end"
        placement="bottom"
        sideOffset={4}
        minWidth={320}
        maxWidth={380}
        maxHeight={300}
        role="listbox"
        ariaMultiselectable
        className="zf-dropdown-panel"
      >
        <div className="zf-dropdown-search">
          <Search size={13} strokeWidth={1.6} className="zf-dropdown-search-icon" />
          <input
            ref={searchRef}
            type="text"
            className="zf-dropdown-search-input"
            placeholder={resolvedSearchPlaceholder}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <div className="zf-dropdown-list">
          {filteredItems.length === 0 ? (
            <div className="zf-dropdown-empty">—</div>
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
      </Popover>

      {selectedRows.length === 0 ? (
        <div className="zf-asset-picker-empty-inline">{resolvedEmptyText}</div>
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
                <span className="zf-asset-picker-lock" title="Locked">
                  <Lock size={12} strokeWidth={1.6} />
                </span>
              ) : (
                !disabled && (
                  <button
                    type="button"
                    className="zf-asset-picker-remove"
                    aria-label={`Remove ${item.name}`}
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
