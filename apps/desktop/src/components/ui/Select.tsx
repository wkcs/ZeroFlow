import {
  Children,
  Fragment,
  isValidElement,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactElement,
  type ReactNode,
} from "react";
import { Check, ChevronDown, Search } from "lucide-react";
import { Popover } from "./Popover";

export interface SelectOption {
  value: string;
  label: ReactNode;
  /** 纯文本标签，用于 tooltip 与搜索过滤 */
  textLabel?: string;
  disabled?: boolean;
  meta?: ReactNode;
}

export interface SelectOptionGroup {
  label: string;
  options: SelectOption[];
}

export type SelectOptionOrGroup = SelectOption | SelectOptionGroup;

/** 兼容原生 HTMLSelectElement onChange 的轻量事件结构 */
export interface SelectChangeEvent {
  target: { value: string; name?: string };
  currentTarget: { value: string; name?: string };
}

export interface SelectProps {
  value?: string | number;
  defaultValue?: string | number;
  onChange?: (event: SelectChangeEvent) => void;
  onValueChange?: (value: string) => void;
  options?: SelectOptionOrGroup[];
  children?: ReactNode;
  placeholder?: string;
  disabled?: boolean;
  size?: "sm" | "md";
  /** 视觉变体：default 带常规边界，quiet 为工具栏无框静默选择器 */
  variant?: "default" | "quiet";
  searchable?: boolean;
  searchPlaceholder?: string;
  emptyText?: string;
  align?: "start" | "end";
  placement?: "bottom" | "top";
  menuMinWidth?: number;
  menuMaxWidth?: number;
  menuMaxHeight?: number;
  className?: string;
  style?: CSSProperties;
  id?: string;
  name?: string;
  title?: string;
  required?: boolean;
  "aria-label"?: string;
}

function isOptionGroup(item: SelectOptionOrGroup): item is SelectOptionGroup {
  return "options" in item && Array.isArray(item.options);
}

/** 递归提取 ReactNode 中的纯文本（用于 tooltip 与搜索） */
function extractText(node: ReactNode): string {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(extractText).join("");
  if (isValidElement<{ children?: ReactNode }>(node)) {
    return extractText(node.props.children);
  }
  return "";
}

/** 递归解析 <option> / <optgroup> / Fragment / 数组 */
function parseChildrenToItems(children: ReactNode): SelectOptionOrGroup[] {
  const result: SelectOptionOrGroup[] = [];

  Children.forEach(children, (child) => {
    if (child == null || typeof child === "boolean") return;
    if (Array.isArray(child)) {
      result.push(...parseChildrenToItems(child));
      return;
    }
    if (!isValidElement(child)) return;

    const el = child as ReactElement<{
      value?: string | number;
      disabled?: boolean;
      label?: string;
      children?: ReactNode;
    }>;

    if (el.type === Fragment) {
      result.push(...parseChildrenToItems(el.props.children));
      return;
    }

    if (el.type === "optgroup") {
      const groupLabel = el.props.label ?? "";
      const innerItems = parseChildrenToItems(el.props.children);
      const flatOpts: SelectOption[] = [];
      for (const inner of innerItems) {
        if (isOptionGroup(inner)) {
          flatOpts.push(...inner.options);
        } else {
          flatOpts.push(inner);
        }
      }
      if (flatOpts.length > 0) {
        result.push({ label: groupLabel, options: flatOpts });
      }
      return;
    }

    if (el.type === "option") {
      const text = extractText(el.props.children);
      const val =
        el.props.value !== undefined && el.props.value !== null
          ? String(el.props.value)
          : text;
      result.push({
        value: val,
        label: el.props.children ?? val,
        textLabel: text || val,
        disabled: Boolean(el.props.disabled),
      });
    }
  });

  return result;
}

/**
 * 统一自定义下拉选择框：
 * - 完全替代原生 <select>，彻底消除 macOS WKWebView 覆盖触发框、位置跳动与滚动异常
 * - 同时兼容声明式 options/onValueChange 与传统 <option>/<optgroup>/onChange 用法
 * - 完整支持键盘导航、分组、选中对勾、可选搜索过滤与自动上下翻转
 */
export function Select({
  value,
  defaultValue,
  onChange,
  onValueChange,
  options,
  children,
  placeholder = "请选择",
  disabled = false,
  size = "md",
  variant = "default",
  searchable = false,
  searchPlaceholder = "搜索...",
  emptyText = "无匹配项",
  align = "start",
  placement = "bottom",
  menuMinWidth,
  menuMaxWidth = 420,
  menuMaxHeight = 280,
  className = "",
  style,
  id,
  name,
  title,
  "aria-label": ariaLabel,
}: SelectProps) {
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const listboxId = useId();

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [uncontrolledValue, setUncontrolledValue] = useState<string>(
    defaultValue !== undefined ? String(defaultValue) : ""
  );
  const [activeIndex, setActiveIndex] = useState<number>(-1);

  const isControlled = value !== undefined;
  const currentValue = isControlled ? String(value ?? "") : uncontrolledValue;

  const items = useMemo<SelectOptionOrGroup[]>(() => {
    if (options) return options;
    return parseChildrenToItems(children);
  }, [options, children]);

  // 展平选项列表，用于选中查找和键盘导航
  const allFlatOptions = useMemo<SelectOption[]>(() => {
    const flat: SelectOption[] = [];
    for (const item of items) {
      if (isOptionGroup(item)) {
        flat.push(...item.options);
      } else {
        flat.push(item);
      }
    }
    return flat;
  }, [items]);

  const filteredItems = useMemo<SelectOptionOrGroup[]>(() => {
    const q = query.trim().toLowerCase();
    if (!searchable || !q) return items;
    const next: SelectOptionOrGroup[] = [];
    for (const item of items) {
      if (isOptionGroup(item)) {
        const matched = item.options.filter((opt) => {
          const text = (opt.textLabel ?? extractText(opt.label)).toLowerCase();
          return text.includes(q) || opt.value.toLowerCase().includes(q);
        });
        if (matched.length > 0) {
          next.push({ label: item.label, options: matched });
        }
      } else {
        const text = (item.textLabel ?? extractText(item.label)).toLowerCase();
        if (text.includes(q) || item.value.toLowerCase().includes(q)) {
          next.push(item);
        }
      }
    }
    return next;
  }, [items, query, searchable]);

  const visibleFlatOptions = useMemo<SelectOption[]>(() => {
    const flat: SelectOption[] = [];
    for (const item of filteredItems) {
      if (isOptionGroup(item)) {
        flat.push(...item.options);
      } else {
        flat.push(item);
      }
    }
    return flat;
  }, [filteredItems]);

  const selectedOption = useMemo(
    () => allFlatOptions.find((opt) => opt.value === currentValue) ?? null,
    [allFlatOptions, currentValue]
  );

  // 打开时重置搜索并定位高亮到当前选中项
  useEffect(() => {
    if (!open) {
      setQuery("");
      setActiveIndex(-1);
      return;
    }
    const selIdx = visibleFlatOptions.findIndex((opt) => opt.value === currentValue && !opt.disabled);
    const firstEnabled = visibleFlatOptions.findIndex((opt) => !opt.disabled);
    setActiveIndex(selIdx >= 0 ? selIdx : firstEnabled);

    const frame = window.requestAnimationFrame(() => {
      if (searchable) {
        searchRef.current?.focus();
      }
      const listEl = listRef.current;
      const selectedEl = listEl?.querySelector<HTMLElement>("[aria-selected='true']");
      selectedEl?.scrollIntoView({ block: "nearest" });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [open]);

  // 搜索变化时重置高亮到首个可用项
  useEffect(() => {
    if (!open || !searchable) return;
    const firstEnabled = visibleFlatOptions.findIndex((opt) => !opt.disabled);
    setActiveIndex(firstEnabled);
  }, [query, open, searchable, visibleFlatOptions]);

  // 键盘移动时确保高亮项可见
  useEffect(() => {
    if (!open || activeIndex < 0) return;
    const listEl = listRef.current;
    const target = listEl?.querySelector<HTMLElement>(`[data-opt-idx="${activeIndex}"]`);
    target?.scrollIntoView({ block: "nearest" });
  }, [open, activeIndex]);

  const commitValue = (nextVal: string) => {
    if (!isControlled) {
      setUncontrolledValue(nextVal);
    }
    if (nextVal !== currentValue) {
      onValueChange?.(nextVal);
      onChange?.({
        target: { value: nextVal, name },
        currentTarget: { value: nextVal, name },
      });
    }
    setOpen(false);
    triggerRef.current?.focus();
  };

  const moveActive = (delta: 1 | -1) => {
    if (visibleFlatOptions.length === 0) return;
    let idx = activeIndex;
    for (let step = 0; step < visibleFlatOptions.length; step++) {
      idx = (idx + delta + visibleFlatOptions.length) % visibleFlatOptions.length;
      if (!visibleFlatOptions[idx]?.disabled) {
        setActiveIndex(idx);
        return;
      }
    }
  };

  const jumpActive = (edge: "start" | "end") => {
    if (visibleFlatOptions.length === 0) return;
    if (edge === "start") {
      const idx = visibleFlatOptions.findIndex((opt) => !opt.disabled);
      if (idx >= 0) setActiveIndex(idx);
    } else {
      for (let i = visibleFlatOptions.length - 1; i >= 0; i--) {
        if (!visibleFlatOptions[i]?.disabled) {
          setActiveIndex(i);
          return;
        }
      }
    }
  };

  const handleTriggerKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (!open) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        setOpen(true);
      }
      return;
    }

    if (e.key === "ArrowDown") {
      e.preventDefault();
      moveActive(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      moveActive(-1);
    } else if (e.key === "Home") {
      e.preventDefault();
      jumpActive("start");
    } else if (e.key === "End") {
      e.preventDefault();
      jumpActive("end");
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      const target = visibleFlatOptions[activeIndex];
      if (target && !target.disabled) {
        commitValue(target.value);
      }
    } else if (e.key === "Tab") {
      setOpen(false);
    }
  };

  const handleSearchKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      moveActive(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      moveActive(-1);
    } else if (e.key === "Enter") {
      e.preventDefault();
      const target = visibleFlatOptions[activeIndex];
      if (target && !target.disabled) {
        commitValue(target.value);
      }
    } else if (e.key === "Tab") {
      setOpen(false);
    }
  };

  const displayText = selectedOption ? (selectedOption.textLabel ?? extractText(selectedOption.label)) : placeholder;
  let runningIdx = 0;

  const renderOption = (opt: SelectOption) => {
    const idx = runningIdx++;
    const isSelected = opt.value === currentValue;
    const isActive = idx === activeIndex;
    const optText = opt.textLabel ?? extractText(opt.label);
    return (
      <button
        key={`${idx}:${opt.value}`}
        type="button"
        role="option"
        aria-selected={isSelected}
        disabled={opt.disabled}
        data-opt-idx={idx}
        title={optText || undefined}
        className={`zf-dropdown-option ${isSelected ? "is-selected" : ""} ${
          isActive ? "is-active" : ""
        }`.trim()}
        onMouseEnter={() => {
          if (!opt.disabled) setActiveIndex(idx);
        }}
        onClick={() => {
          if (!opt.disabled) commitValue(opt.value);
        }}
      >
        <span className="zf-dropdown-option-label">{opt.label}</span>
        {opt.meta && <span className="zf-dropdown-option-meta">{opt.meta}</span>}
        <span className="zf-dropdown-option-check" aria-hidden="true">
          {isSelected && <Check size={13} strokeWidth={1.5} />}
        </span>
      </button>
    );
  };

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        name={name}
        type="button"
        disabled={disabled}
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        aria-label={ariaLabel}
        title={title ?? displayText}
        style={style}
        className={`zf-select-trigger zf-select-trigger-${size} ${
          variant === "quiet" ? "zf-select-trigger-quiet" : ""
        } ${open ? "is-open" : ""} ${!selectedOption ? "is-placeholder" : ""} ${className}`.trim()}
        onClick={() => {
          if (!disabled) setOpen((prev) => !prev);
        }}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className="zf-select-value">
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <ChevronDown size={13} strokeWidth={1.5} className="zf-select-caret" aria-hidden="true" />
      </button>

      <Popover
        open={open && !disabled}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        placement={placement}
        align={align}
        sideOffset={4}
        matchTriggerWidth
        minWidth={menuMinWidth ?? (searchable ? 220 : undefined)}
        maxWidth={menuMaxWidth}
        maxHeight={menuMaxHeight}
        className="zf-dropdown-panel"
        role="listbox"
        ariaLabel={ariaLabel}
      >
        {searchable && (
          <div className="zf-dropdown-search">
            <Search size={13} strokeWidth={1.5} className="zf-dropdown-search-icon" />
            <input
              ref={searchRef}
              type="text"
              className="zf-dropdown-search-input"
              placeholder={searchPlaceholder}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={handleSearchKeyDown}
            />
          </div>
        )}
        <div ref={listRef} id={listboxId} className="zf-dropdown-list">
          {filteredItems.length === 0 ? (
            <div className="zf-dropdown-empty">{emptyText}</div>
          ) : (
            filteredItems.map((item, groupIdx) =>
              isOptionGroup(item) ? (
                <div key={`g-${groupIdx}-${item.label}`} className="zf-dropdown-group" role="group" aria-label={item.label}>
                  {item.label && <div className="zf-dropdown-group-label">{item.label}</div>}
                  {item.options.map(renderOption)}
                </div>
              ) : (
                renderOption(item)
              )
            )
          )}
        </div>
      </Popover>
    </>
  );
}
