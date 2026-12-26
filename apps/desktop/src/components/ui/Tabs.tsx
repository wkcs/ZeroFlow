import type { ReactNode } from "react";

export interface TabItem<T extends string> {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  count?: number | string;
  disabled?: boolean;
}

export interface TabsProps<T extends string> {
  value: T;
  items: Array<TabItem<T>>;
  onChange: (next: T) => void;
  variant?: "underline" | "pill";
  ariaLabel?: string;
  className?: string;
}

/**
 * 统一页签组件：
 * - underline：用于设置顶栏、属性检查器与详情抽屉等平铺导航
 * - pill：用于紧凑胶囊式视图切换
 */
export function Tabs<T extends string>({
  value,
  items,
  onChange,
  variant = "underline",
  ariaLabel,
  className = "",
}: TabsProps<T>) {
  return (
    <div
      className={`zf-tabs zf-tabs-${variant} ${className}`.trim()}
      role="tablist"
      aria-label={ariaLabel}
    >
      {items.map((item) => {
        const active = item.value === value;
        return (
          <button
            key={item.value}
            type="button"
            role="tab"
            disabled={item.disabled}
            aria-selected={active}
            className={`zf-tab-item ${active ? "is-active" : ""}`.trim()}
            onClick={() => {
              if (!item.disabled) onChange(item.value);
            }}
          >
            {item.icon && <span className="zf-tab-icon">{item.icon}</span>}
            <span className="zf-tab-label">{item.label}</span>
            {item.count !== undefined && item.count !== "" && (
              <span className="zf-tab-count zf-tabular">{item.count}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
