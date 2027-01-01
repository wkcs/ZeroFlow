import { Fragment, useRef, type KeyboardEvent, type ReactNode } from "react";

export interface TabItem<T extends string> {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  count?: number | string;
  /** 纵向导航模式下可选分组名称，相邻同组项归属同一分组标题 */
  group?: string;
  disabled?: boolean;
}

export interface TabsProps<T extends string> {
  value: T;
  items: Array<TabItem<T>>;
  onChange: (next: T) => void;
  variant?: "underline" | "pill" | "quiet";
  /** 标签排列方向：horizontal（横向，默认）或 vertical（纵向导航轨） */
  orientation?: "horizontal" | "vertical";
  ariaLabel?: string;
  className?: string;
}

/**
 * 统一页签组件：
 * - horizontal + underline：用于属性检查器与详情抽屉等平铺导航
 * - horizontal + pill：用于紧凑胶囊式视图切换
 * - vertical：用于设置弹窗、资产中心与运维与度量的左侧纵向分类导航栏
 */
export function Tabs<T extends string>({
  value,
  items,
  onChange,
  variant = "underline",
  orientation = "horizontal",
  ariaLabel,
  className = "",
}: TabsProps<T>) {
  const buttonRefs = useRef<Record<string, HTMLButtonElement | null>>({});

  const enabledItems = items.filter((item) => !item.disabled);

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const isVertical = orientation === "vertical";
    const nextKey = isVertical ? "ArrowDown" : "ArrowRight";
    const prevKey = isVertical ? "ArrowUp" : "ArrowLeft";
    if (e.key !== nextKey && e.key !== prevKey && e.key !== "Home" && e.key !== "End") {
      return;
    }
    if (enabledItems.length === 0) return;

    const currentIndex = enabledItems.findIndex((item) => item.value === value);
    let targetIndex = currentIndex === -1 ? 0 : currentIndex;

    if (e.key === nextKey) {
      targetIndex = (targetIndex + 1) % enabledItems.length;
    } else if (e.key === prevKey) {
      targetIndex = (targetIndex - 1 + enabledItems.length) % enabledItems.length;
    } else if (e.key === "Home") {
      targetIndex = 0;
    } else if (e.key === "End") {
      targetIndex = enabledItems.length - 1;
    }

    const nextItem = enabledItems[targetIndex];
    if (!nextItem) return;
    e.preventDefault();
    onChange(nextItem.value);
    buttonRefs.current[nextItem.value]?.focus();
  };

  let lastGroup: string | undefined;

  return (
    <div
      className={[
        "zf-tabs",
        orientation === "vertical" ? "zf-tabs-vertical" : `zf-tabs-${variant}`,
        className,
      ]
        .filter(Boolean)
        .join(" ")}
      role="tablist"
      aria-orientation={orientation}
      aria-label={ariaLabel}
      onKeyDown={handleKeyDown}
    >
      {items.map((item, idx) => {
        const active = item.value === value;
        const showGroupHeader =
          orientation === "vertical" && Boolean(item.group) && item.group !== lastGroup;
        if (orientation === "vertical" && item.group) {
          lastGroup = item.group;
        }
        return (
          <Fragment key={item.value}>
            {showGroupHeader && (
              <div
                className={`zf-tabs-group-label ${idx === 0 ? "is-first" : ""}`.trim()}
                role="presentation"
              >
                {item.group}
              </div>
            )}
            <button
              ref={(el) => {
                buttonRefs.current[item.value] = el;
              }}
              type="button"
              role="tab"
              disabled={item.disabled}
              aria-selected={active}
              className={`zf-tab-item ${active ? "is-active" : ""}`.trim()}
              onClick={() => {
                if (!item.disabled) onChange(item.value);
              }}
            >
              <span className="zf-tab-main">
                {item.icon && <span className="zf-tab-icon">{item.icon}</span>}
                <span className="zf-tab-label">{item.label}</span>
              </span>
              {item.count !== undefined && item.count !== "" && (
                <span className="zf-tab-count zf-tabular">{item.count}</span>
              )}
            </button>
          </Fragment>
        );
      })}
    </div>
  );
}
